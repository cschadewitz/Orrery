/** `orrery revisions`: a correction found, written, read and replaced from files, and an answer that is lost. */
import { writeFileSync } from "node:fs";
import { createServer, request as ask } from "node:http";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { credentialsOf } from "./wire-auth.mjs";
import { correctable, pendingOf, prepare } from "./wire-revisions.mjs";

export const about = "orrery revisions against a daemon: discover, submit, inspect, replace, a lost answer, refusals";
export const env = everyFeature;
export { prepare };

export async function session({ start, home, cli }) {
  const daemon = await start();
  const { record } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const own = { workflows: "*", runs: "owned" };
  const may = ["runs.read", "runs.start", "inputs.answer", "runs.control"];
  const alice = await issue("alice", { permissions: may, scope: own });
  const bob = await issue("bob", { permissions: may, scope: own });
  const reader = await issue("reader", {
    permissions: ["runs.read"],
    scope: { workflows: "*", runs: "all" },
  });
  const { runId, command } = await correctable(daemon, { as: alice.token });

  let files = 0;
  const file = (content) => {
    const path = join(home, `body-${++files}.json`);
    writeFileSync(path, JSON.stringify(content));
    return path;
  };
  const url = daemon.url.origin;
  const line = (words, { token = alice.token, at = url, more } = {}) =>
    cli(["revisions", ...words], { ...env, ORRERY_DAEMON_URL: at, ORRERY_DAEMON_TOKEN: token, ...more });
  const from = (words, body, key, options) =>
    line([words, "--body-file", file(body), ...(key ? ["--idempotency-key", key] : [])], options);

  // Something between the command and the daemon, which can lose an answer that the daemon has given.
  const seen = [];
  let loses = false;
  const between = createServer((request, response) => {
    const chunks = [];
    request.on("data", (chunk) => chunks.push(chunk));
    request.on("end", () => {
      const body = Buffer.concat(chunks);
      const { method } = JSON.parse(body.toString("utf8"));
      seen.push(method);
      const { authorization } = request.headers;
      const headers = { "content-type": "application/json", "content-length": body.length, authorization };
      const sent = ask(`${url}/rpc`, { method: "POST", headers, agent: false }, (answer) => {
        const parts = [];
        answer.on("data", (part) => parts.push(part));
        answer.on("end", () => {
          if (loses && method === "inputs.revise") return response.destroy();
          response.writeHead(answer.statusCode, { "content-type": "application/json" });
          response.end(Buffer.concat(parts));
        });
      });
      sent.end(body);
    });
  });
  await new Promise((ready) => between.listen(0, "127.0.0.1", ready));
  const there = `http://127.0.0.1:${between.address().port}`;
  const sent = (step) => record(`what was sent, where ${step}`, seen.splice(0));

  // From the gate to what waits for the step after it. An answer that is lost is asked for again with the same key.
  await line(["discover", runId]);
  await line(["discover", runId], { token: reader.token });
  await line(["discover", runId], { token: bob.token });
  loses = true;
  await from("submit", command, "kept", { at: there });
  sent("the answer was lost");
  loses = false;
  await line(["discover", runId]);
  const first = JSON.parse(await from("submit", command, "kept", { at: there })).result;
  sent("it is asked for again");
  await from("submit", { ...command, payload: { kind: "text", text: "Different." } }, "kept");
  await from("submit", command, "denied", { token: reader.token });
  const target = pendingOf(first);
  await from("inspect", target);
  await from("inspect", target, undefined, { token: reader.token });
  await from("inspect", target, undefined, { token: bob.token });
  const replacement = {
    target,
    expectedRevision: first.expectedRevision,
    payload: { kind: "text", text: "Red — or {{ braces }}." },
  };
  await from("replace", { ...replacement, expectedRevision: "stale" }, "replace-1");
  const second = JSON.parse(await from("replace", replacement, "replace")).result;
  await from("replace", replacement, "replace");
  await from("inspect", pendingOf(second));

  between.close();

  await revoke(alice.id);
  await from("inspect", pendingOf(second));
  await daemon.stop();
}
