/** Who may trust hooks and see what they did, and requests to a receiver that refuses, answers wrongly and comes back. */
import { createHmac } from "node:crypto";
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";
import { HELLO, auditOf, credentialsOf, withWorkflows } from "./wire-auth.mjs";

export const about =
  "hooks by principal: trust, views, deliveries that fail for good and are tried again, HTTP receivers";
const KEY = "a signing key that is long enough";
export const env = { ...everyFeature, WIRE_SIGNING: KEY };

/** What stands for somebody else's service. Each path answers what it was told to, and all requests are kept. */
let receiver;
async function receiving() {
  if (receiver) return receiver;
  const got = [];
  const says = new Map();
  const server = createServer((request, response) => {
    const chunks = [];
    request.on("data", (chunk) => chunks.push(chunk));
    request.on("end", () => {
      const body = Buffer.concat(chunks).toString("utf8");
      got.push({ path: request.url, method: request.method, headers: request.headers, body });
      const told = says.get(request.url) ?? {};
      const { status = 200, answer = '{"decision":"continue"}', headers = {}, once = 0 } = told;
      told.once = 0;
      setTimeout(() => {
        response.writeHead(status, { "content-type": "application/json", ...headers });
        response.end(answer);
      }, once);
    });
  });
  await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
  server.unref();
  receiver = { got, says, url: `http://127.0.0.1:${server.address().port}` };
  return receiver;
}
await receiving();

export function prepare(workspace, home) {
  needsPosix("its hooks are shell scripts");
  withWorkflows(workspace);
  receiver.got.length = 0;
  receiver.says.clear();
  const dir = join(home, "hooks");
  mkdirSync(dir);
  const script = (name, text) => {
    writeFileSync(join(dir, name), `#!/bin/sh\n${text}\n`);
    chmodSync(join(dir, name), 0o755);
    return { program: join(dir, name), interpreter: "/bin/sh" };
  };
  const event = "run.finished";
  const http = (path, more) => ({ url: `${receiver.url}/${path}`, ...more });
  const list = [
    { id: "note", event, command: script("note.sh", "cat >/dev/null; echo '{}'") },
    { id: "started", event: "daemon.started", command: script("started.sh", "cat >/dev/null; echo '{}'") },
    { id: "off", event, command: script("off.sh", "echo '{}'"), enabled: false },
    { id: "signed", event, http: http("signed", { signingKey: { secret: "signing" }, headers: { "x-wire": "yes" } }) },
    { id: "refused", event, http: http("refused") },
    { id: "nonsense", event, http: http("nonsense") },
    { id: "moved", event, http: http("moved") },
  ];
  const hooks = { http: { allowedUrls: [`${receiver.url}/*`] }, list };
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8").replace("version: 1", "version: 3");
  const secrets = "secrets:\n  signing: { host: local, provider: env, name: WIRE_SIGNING }\n";
  writeFileSync(config, `${text.trimEnd()}\n${secrets}hooks: ${JSON.stringify(hooks)}\n`);
}

export async function session({ start, attempt, workspace }) {
  let daemon = await start();
  const { record } = daemon;
  const { issue } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const people = {};
  const all = { workflows: "*", runs: "all" };
  for (const [name, options] of [
    ["owner", { preset: "owner" }],
    ["operator", { preset: "operator" }],
    ["viewer", { preset: "viewer" }],
    ["configured", { permissions: ["config.read"], scope: all }],
    ["both", { permissions: ["config.read", "runs.read"], scope: all }],
    ["trusting", { permissions: ["config.read", "hooks.trust"], scope: all }],
  ])
    people[name] = await issue(name, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const must = (method, params = {}) => daemon.must(method, params, { as: people.owner.token });
  const METHODS = /^hooks\./;
  const at = "2026-12-11T00:00:00.000Z";
  const payload = { status: "completed", outcome: "success", durationMs: 12 };
  const event = { version: 1, name: "run.finished", at, runId: "run-fixture", payload };
  const run = { id: "run-fixture", rootRunId: "run-fixture", workflowId: "wire-gate", workflowVersion: "1" };
  const fixture = { event, run };
  // The hook for the daemon's own start is looked at once the daemon serves already.
  const lookedAt = ({ deliveries }) => deliveries.length > 0 && deliveries.every(({ state }) => state !== "pending");
  await daemon.until("hooks.deliveries.list", {}, lookedAt);
  const sockets = {};
  for (const name of ["owner", "configured", "viewer"]) {
    const headers = { authorization: `Bearer ${people[name].token}` };
    sockets[name] = await daemon.socket(`${name} opens a socket`, { headers });
    await sockets[name].request("told", "subscribe", {});
    sockets[name].drain(`${name} wants to know`);
  }
  /** How many times each was told since the last time. */
  const told = async (step) => {
    const counts = {};
    for (const [name, socket] of Object.entries(sockets)) {
      await socket.request("done", "hello", HELLO);
      counts[name] = socket.messages.splice(0).filter(({ method }) => method === "hooks.changed").length;
    }
    record(`told of hooks: ${step}`, counts);
  };

  for (const name of Object.keys(people)) {
    const { result } = await as(name, "hello", HELLO, { quiet: true });
    record(
      `what ${name} may do with hooks`,
      result.methods.filter((method) => METHODS.test(method)),
    );
    await as(name, "hooks.list");
    await as(name, "hooks.get", { hookRef: "daemon/signed" });
    for (const [method, params] of [
      ["hooks.trust", { hookRef: "daemon/none" }],
      ["hooks.revoke", { hookRef: "daemon/none" }],
      ["hooks.test", { hookRef: "daemon/none", fixture }],
      ["hooks.deliveries.retry", { deliveryId: "hd_01JFZ0000000000000000000ZZ" }],
      ["hooks.deliveries.list", {}],
    ])
      await as(name, method, params);
  }
  await audit("hooks by principal");

  // Trust is told of, and only when it changes something.
  const trust = async (hookRef) => {
    const { review } = (await as("owner", "hooks.trust", { hookRef })).result ?? {};
    if (!review) return;
    const { asOf: _, hookRef: __, ...reviewed } = review;
    const keep = Object.entries(reviewed).filter(([key]) =>
      /^(definitionDigest|programDigest|interpreterPath)$/.test(key),
    );
    return as("owner", "hooks.trust", { hookRef, reviewed: Object.fromEntries(keep) });
  };
  const names = ["note", "started", "off", "signed", "refused", "nonsense", "moved"];
  await as("owner", "hooks.test", { hookRef: "daemon/note", fixture });
  await told("nothing yet");
  await trust("daemon/note");
  await told("one trusted");
  await must("hooks.revoke", { hookRef: "daemon/note" });
  await told("and revoked");
  await must("hooks.revoke", { hookRef: "daemon/note" });
  await told("and revoked again");
  for (const name of names) await trust(`daemon/${name}`);
  receiver.says.set("/refused", { status: 503, answer: "not now" });
  receiver.says.set("/nonsense", { answer: "not json" });
  receiver.says.set("/moved", { status: 302, headers: { location: `${receiver.url}/signed` } });
  for (const name of names) await as("owner", "hooks.test", { hookRef: `daemon/${name}`, fixture });
  await as("owner", "hooks.test", { hookRef: "daemon/note" });
  await as("owner", "hooks.test", { hookRef: "daemon/note", fixture, recorded: { runId: "run_none", seq: 0 } });
  await as("owner", "hooks.test", { hookRef: "daemon/note", recorded: { runId: "run_none", seq: 0 } });
  const requests = (step) => {
    const seen = receiver.got.splice(0).map(({ path, method, headers, body }) => {
      const signed = headers["orrery-signature"];
      const good = `sha256=${createHmac("sha256", KEY).update(body).digest("hex")}`;
      return {
        path,
        method,
        headers: Object.keys(headers).sort(),
        type: headers["content-type"],
        agent: headers["user-agent"],
        wire: headers["x-wire"],
        signedRight: signed === undefined ? "not signed" : signed === good,
        delivery: headers["orrery-delivery"],
        body: JSON.parse(body),
      };
    });
    record(
      `what the receiver got: ${step}`,
      seen.sort((one, other) => (one.path < other.path ? -1 : 1)),
    );
  };
  requests("tests");
  await audit("hooks tried");

  // A run's end goes to all of them at once, so the receiver takes its time, and for each a different one: what became
  // of them is written down as it comes. What fails for good is tried again only when somebody asks.
  for (const [place, path] of ["/signed", "/nonsense", "/moved", "/refused"].entries())
    receiver.says.set(path, { ...receiver.says.get(path), once: 700 * (place + 1) });
  const { runId } = await must("runs.start", { workflowId: "wire-gate" });
  const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await must("inputs.answer", { requestId: result.inputs[0].id, optionId: "ship" });
  await daemon.until("runs.get", { runId }, ({ run: { status } }) => status === "succeeded");
  const known = ({ state }) => ["succeeded", "failed", "skipped"].includes(state);
  // The one that is refused waits longer after its second time than all that is asked here takes.
  const ends = (one) => known(one) || (one.state === "pending" && one.attempts === 2);
  const settled = ({ deliveries }) => deliveries.length >= 6 && deliveries.every(ends);
  for (const end = Date.now() + 30_000; Date.now() < end; await new Promise((next) => setTimeout(next, 50))) {
    const { result: now } = await as("owner", "hooks.deliveries.list", { runId }, { quiet: true });
    if (settled(now)) break;
  }
  receiver.says.delete("/refused");
  receiver.says.delete("/moved");
  const { result: later } = await as("owner", "hooks.deliveries.list", { runId }, { quiet: true });
  const byHook = (one, other) => (one.hookRef < other.hookRef ? -1 : 1);
  record(
    "its deliveries",
    later.deliveries.map((one) => (known(one) ? one : { hookRef: one.hookRef, state: "waits" })).sort(byHook),
  );
  for (const { deliveryId, state } of [...later.deliveries].sort(byHook))
    if (state !== "pending") {
      // Only who may trust hooks and also see the run.
      for (const name of ["trusting", "operator", "owner"]) await as(name, "hooks.deliveries.retry", { deliveryId });
    }
  const over = ({ deliveries }) => deliveries.every(known);
  for (const end = Date.now() + 40_000; Date.now() < end; await new Promise((next) => setTimeout(next, 100))) {
    const { result: now } = await as("owner", "hooks.deliveries.list", { runId }, { quiet: true });
    if (over(now)) break;
  }
  for (const name of ["owner", "configured", "both", "operator", "viewer"]) {
    const { result: seen, error } = await as(name, "hooks.deliveries.list", { runId }, { quiet: true });
    record(
      `the run's deliveries as ${name} sees them`,
      error ??
        seen.deliveries
          .map(({ hookRef, state, reasonCode, event: of }) => ({ hookRef, state, reasonCode, event: of }))
          .sort(byHook),
    );
    const { result: every } = await as(name, "hooks.deliveries.list", { hookRef: "daemon/started" }, { quiet: true });
    record(
      `the daemon's own as ${name} sees them`,
      every?.deliveries.map(({ hookRef, state, source }) => ({ hookRef, state, source })) ?? "none",
    );
    await as(name, "hooks.get", { hookRef: "daemon/note" });
  }
  // The run's own events say which hooks ran, to clients that know of such events; the others count the same places.
  for (const minor of [77, 130, 131]) {
    const protocol = { major: 2, minor };
    const { result: page } = await as("owner", "runs.events", { runId, protocol, limit: 500 }, { quiet: true });
    const older = await daemon.socket(`a client of 2.${minor} opens a socket`, {
      headers: { authorization: `Bearer ${people.owner.token}` },
    });
    await older.request(1, "subscribe", { runId, since: 0, methods: ["event.appended"], protocol });
    await older.request(2, "hello", HELLO);
    const told = older.messages.splice(0).filter(({ method }) => method === "event.appended");
    older.close();
    for (const [how, events] of [
      ["reads", page.events],
      ["is told", told.map(({ params }) => params.event)],
    ]) {
      const ran = events.filter(({ type }) => type === "hook.ran");
      record(`what a client of 2.${minor} ${how} of the run`, {
        others: events.filter((event) => !ran.includes(event)).map(({ type }) => type),
        ran: ran.map(({ payload }) => `${payload.hookRef} ${payload.outcome}`).sort(),
        places: new Set(events.map(({ seq }) => seq)).size === events.length,
      });
    }
    record(`the last place a client of 2.${minor} reads of`, page.lastSeq);
  }
  await as("owner", "hooks.deliveries.list", { limit: 0 });
  await as("owner", "hooks.deliveries.list", { state: "nothing" });
  requests("a run's end");
  for (const socket of Object.values(sockets)) socket.close();
  await daemon.stop();

  // Where nothing may be changed, and where hooks are off.
  daemon = await start({ args: ["--read-only"] });
  const offered = async (step) => {
    const { result: hello } = await as("owner", "hello", HELLO, { quiet: true });
    daemon.record(
      step,
      hello.methods.filter((method) => METHODS.test(method)),
    );
  };
  await offered("what of hooks a reader offers");
  await as("owner", "hooks.trust", { hookRef: "daemon/note" });
  await as("owner", "hooks.list");
  await daemon.stop();

  // A daemon does not start with a hook it could never send, nor with hooks where they are off.
  const config = join(workspace, "orrery.config.yaml");
  const configured = readFileSync(config, "utf8");
  const here = ["--port", "0", "--cwd", workspace];
  writeFileSync(config, configured.replace(`${receiver.url}/moved`, "http://127.0.0.2:1/moved"));
  await attempt("serve with a hook for a URL that is not allowed", here);
  writeFileSync(config, configured.replace('"secret":"signing"', '"secret":"none"'));
  await attempt("serve with a hook signed by no secret", here);
  writeFileSync(config, configured.replace(/^hooks: .*\n/m, "").replace("version: 3", "version: 1"));
  daemon = await start({ env: { ORRERY_EXPERIMENTAL: "peer-collaboration", ORRERY_INCUBATING: "" } });
  await offered("what of hooks there is with the flag off");
  await as("owner", "hooks.list");
  await daemon.stop();
}
