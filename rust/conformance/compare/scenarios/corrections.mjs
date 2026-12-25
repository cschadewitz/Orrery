/** A correction on its way back to an agent, given and changed with the `orrery revisions` command. */
import { readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { prepare as gated } from "./work.mjs";

export const about = "corrections by `orrery revisions`: replayed, changed, refused, over a lost answer and a restart";

const WORKFLOW = {
  id: "revise",
  name: "Revise",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    gate: {
      type: "gate",
      question: "Continue?",
      options: ["changes", "done"],
      revision: {
        actionId: "changes",
        destinationNodeId: "agent",
        payload: { kind: "text", maxBytes: 64 },
        composition: "replace-revision-slot",
      },
    },
    agent: { type: "agent", agent: { role: "builder" }, prompt: "Original" },
    end: { type: "end" },
  },
  edges: [
    { from: "start", to: "gate" },
    { from: "gate", to: "agent", when: "choice == 'changes'" },
    { from: "gate", to: "end", when: "choice == 'done'" },
    { from: "agent", to: "end" },
  ],
};

export function prepare(workspace) {
  gated(workspace);
  const file = join(workspace, "revise.yaml");
  writeFileSync(file, JSON.stringify(WORKFLOW, undefined, 2));
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n  - ${file}\n`));
}

const PRINCIPALS = [
  ["alice", "--preset", "client", "--runs-scope", "owned"],
  ["alice", "--preset", "client", "--runs-scope", "owned", "--permission", "runs.read"],
  ["bob", "--preset", "client", "--runs-scope", "owned"],
];

/** Passes requests on to `daemon`, and hangs up in place of the first answer to `method`. */
async function losingTheAnswerTo(method, daemon) {
  let lost = false;
  const server = createServer(async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = Buffer.concat(chunks).toString("utf8");
    const { authorization } = request.headers;
    const answer = await daemon.exchange({ headers: { authorization, "content-type": "application/json" }, body });
    if (!lost && JSON.parse(body).method === method) {
      lost = true;
      response.destroy();
    } else {
      response.writeHead(answer.status, { "content-type": "application/json" });
      response.end(JSON.stringify(answer.body));
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { url: `http://127.0.0.1:${server.address().port}`, close: () => server.close() };
}

export const session = (tools) => play(tools, []);

/**
 * One correction through three daemons: the first takes it, the second changes it, the third gives it to
 * the agent. `daemons` says for each whether it is the TypeScript one whichever is under comparison ("node").
 */
export async function play({ workspace, start, cli }, daemons) {
  const issued = [];
  for (const [name, ...options] of PRINCIPALS)
    issued.push(JSON.parse(await cli(["auth", "issue", name, ...options, "--json"])));
  const [writer, reader, other] = issued.map(({ token }) => token);
  const serve = (turn) => start({ by: daemons[turn] });
  let daemon = await serve(0);

  /** One `orrery revisions` command. Resolves with what it printed, or nothing when it was refused. */
  const revisions = async (action, body, { key, as = writer, at = daemon.url.origin } = {}) => {
    const file = `${action}.json`;
    if (typeof body === "object") writeFileSync(join(workspace, file), JSON.stringify(body));
    const input = typeof body === "object" ? ["--body-file", file] : [body];
    const retry = key === undefined ? [] : ["--idempotency-key", key];
    const said = await cli(["revisions", action, ...input, ...retry, "--endpoint", at], { ORRERY_DAEMON_TOKEN: as });
    return said ? JSON.parse(said) : undefined;
  };

  const admitted = await daemon.must("runs.admit", { workflowId: "revise", idempotencyKey: "one" }, { as: writer });
  const { runId } = admitted;
  await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  const { boundaries } = await revisions("discover", runId);
  const text = (value) => ({ kind: "text", text: value });
  const correction = { target: boundaries[0].target, actionId: "changes", payload: text("PRIVATE CORRECTION") };

  // One key is one correction, whatever is sent with it later.
  const first = await revisions("submit", correction, { key: " retained key " });
  await revisions("submit", correction, { key: " retained key " });
  await revisions("submit", { ...correction, payload: text("different") }, { key: " retained key " });
  await revisions("submit", correction, { key: "another key" });
  const { revisionId, attemptId, expectedRevision, target } = first.result;
  const pending = { runId, revisionId, destinationId: target.destinationId, attemptId };
  await revisions("inspect", pending);
  await revisions("discover", runId);

  // The next daemon knows it, though this one was killed.
  await daemon.stop("SIGKILL");
  daemon = await serve(1);
  await revisions("submit", correction, { key: " retained key " });

  // It is changed once, though the answer was lost, and only where it is as the caller saw it.
  const replacement = { target: pending, expectedRevision, payload: text("PRIVATE REPLACEMENT") };
  await revisions("replace", { ...replacement, payload: text("é".repeat(33)) }, { key: "too long" });
  await revisions("replace", { ...replacement, expectedRevision: "older" }, { key: "stale" });
  const lossy = await losingTheAnswerTo("inputs.replaceRevision", daemon);
  await revisions("replace", replacement, { key: "replacement", at: lossy.url });
  const changed = await revisions("replace", replacement, { key: "replacement", at: lossy.url });
  lossy.close();
  const current = { ...pending, revisionId: changed.result.revisionId };
  await revisions("inspect", pending);
  await revisions("inspect", current);

  // Who may only read is not shown the words, and another caller is told of no such run.
  await revisions("inspect", current, { as: reader });
  await revisions("submit", correction, { as: reader, key: "denied" });
  await revisions("inspect", current, { as: other });
  const retry = { idempotencyKey: "denied" };
  for (const as of [reader, other, "unknown", null]) {
    await daemon.call("inputs.list", { runId, revisionRunIds: [runId] }, { as });
    await daemon.call("inputs.revisionPending", { target: current }, { as });
    await daemon.call("inputs.revise", { command: correction, retry }, { as });
    await daemon.call("inputs.replaceRevision", { command: { ...replacement, target: current }, retry }, { as });
  }

  // None of this let the run go on. The last daemon still has the correction, and the agent gets it.
  await daemon.call("runs.get", { runId });
  await daemon.stop();
  daemon = await serve(2);
  await revisions("inspect", current);
  await revisions("replace", replacement, { key: "replacement" });
  const { continuation } = (await daemon.call("runs.get", { runId }, { as: writer })).result;
  const go = (more, key) => {
    const command = { runId, expectedBoundary: continuation.expectedBoundary, ...more };
    return daemon.call("runs.continue", { command, retry: { idempotencyKey: key } }, { as: writer });
  };
  await go({ decision: { requestId: target.requestId, optionId: "changes" } }, "decided already");
  await go({}, "go");
  // That the continuation is over is noted after the end of the run.
  const over = (events) =>
    events.some(({ type }) => type === "run.completed") && events.at(-1).type !== "run.completed";
  await daemon.until("runs.events", { runId }, ({ events }) => over(events), 20_000);
  await daemon.call("runs.get", { runId });
  await revisions("inspect", current);

  await cli(["auth", "revoke", issued[0].credential.id]);
  await revisions("inspect", current);
  await daemon.stop();
}
