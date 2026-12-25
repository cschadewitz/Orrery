/**
 * `orrery peers`, `orrery hooks` and `orrery revisions` as clients of a running daemon: what is read from a
 * run and what is done to it. The peers and the hooks are those of the scenarios that are named after them.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ask, askWithout, blur, clientOf, inTurn, issue, MILLISECONDS } from "../command-line.mjs";
import { everyFeature } from "../features.mjs";
import { prepare as withHooks } from "./hooks.mjs";
import { prepare as withPeers } from "./peers.mjs";

export const about = "the commands peers, hooks and revisions against a daemon";
export const env = everyFeature;

/**
 * A gate whose first option sends the work back with a correction. The second correction is a secret of the
 * run from its start: a record names the secrets that came later in the order of their random ids.
 */
const SECOND = "Much shorter.";
const REVISED = {
  id: "revised",
  name: "Revised",
  version: "1",
  inputSchema: { fields: { second: { type: "string", sensitive: true, default: SECOND } } },
  start: "start",
  nodes: {
    start: { type: "start" },
    ask: {
      type: "gate",
      question: "Right?",
      options: ["changes", "done"],
      revision: {
        actionId: "changes",
        destinationNodeId: "write",
        payload: { kind: "text", maxBytes: 1000 },
        composition: "replace-revision-slot",
      },
    },
    write: { type: "agent", agent: { id: "scripted" }, prompt: "Write it." },
    done: { type: "end" },
  },
  edges: [
    { from: "start", to: "ask" },
    { from: "ask", to: "write", when: "choice == 'changes'" },
    { from: "ask", to: "done", when: "choice == 'done'" },
    { from: "write", to: "done" },
  ],
};

function configure({ workspace, home }) {
  withHooks(workspace, home);
  withPeers(workspace, home);
  writeFileSync(join(workspace, "revised.yaml"), JSON.stringify(REVISED, undefined, 2));
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8")
    .replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "revised.yaml")}\n`)
    // An agent that writes what would act on a terminal, as JSON in a JSON string.
    .replace("Port 8080.", "Port \\\\u001b[31m8080.");
  writeFileSync(config, text);
}

async function peers(session, daemon) {
  const { must, until } = daemon;
  let participants = [];
  // A person is shown the last six characters of a participant's id.
  const command = async (line) => {
    await clientOf(session, daemon)("peers")(line);
    for (const { label, participantId } of participants)
      blur(session, new RegExp(`\\b${label} ${participantId.slice(-6)}\\b`, "g"), `${label} <short id>`);
  };
  const lines = inTurn(command);
  const { runId } = await must("runs.admit", { workflowId: "peers", vars: {}, idempotencyKey: "peers" });
  const listening = ({ label, presence }) => label === "answers" && presence === "listening";
  await until("peers.participants.list", { runId }, (list) => list.participants.some(listening));
  await lines(`list ${runId}`, `messages ${runId}`);
  const { result: asked } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await must("inputs.answer", { requestId: asked.inputs[0].id, optionId: "yes" });
  const { result } = await until("peers.messages.list", { runId }, ({ messages }) => messages.length === 3, 20_000);
  // The last one waits for somebody who no longer reads, and who ends a few seconds later.
  const { messages: waiting } = await must("peers.messages.list", { runId, state: "pending" });
  const late = waiting[0].messageId;
  ({ participants } = await must("peers.participants.list", { runId }, { quiet: true }));
  await lines(`cancel ${late} --run ${runId}`);
  await until("runs.events", { runId }, ({ events }) => events.some(({ type }) => type === "run.paused"), 20_000);

  const [{ messageId }] = result.messages;
  const { participantId } = participants[0];
  await lines(`cancel ${late} --run ${runId}`, `cancel ${messageId} --run ${runId} --json`);
  await lines(`list ${runId}`, `list ${runId} --json`, `messages ${runId}`, `messages ${runId} --json`);
  for (const one of result.messages) await command(`show ${one.messageId} --run ${runId}`);
  await lines(`show ${messageId} --run ${runId} --json`, `messages ${runId} --participant ${participantId}`);
  await lines(
    `messages ${runId} --state acknowledged`,
    `messages ${runId} --state read`,
    `messages ${runId} --limit 0`,
  );
  await command(`messages ${runId} --limit 2`);
  const { nextCursor } = await must("peers.messages.list", { runId, limit: 2 });
  await lines(`messages ${runId} --limit 2 --cursor ${nextCursor}`, `messages ${runId} --cursor x`);
  await lines("list none", `show none --run ${runId}`, `show ${messageId} --run none`, `cancel none --run ${runId}`);
  const { runs } = await must("runs.list", {}, { quiet: true });
  // The oldest run is one of the demo store, which has no peers.
  await command(`list ${runs.at(-1).id}`);
  await lines("list", `show ${messageId}`, "nothing");
  await must("runs.resume", { runId });
  await until("runs.get", { runId }, ({ run }) => run.status === "succeeded", 20_000);
}

async function hooks(session, daemon) {
  const { must, until, workspace } = daemon;
  const command = clientOf(session, daemon)("hooks");
  const lines = inTurn(command);
  await lines("list", "list --json", "list --event run.finished", "list --scope workflow --workflow compare");
  await lines("list --event nothing", "show daemon/note", "show daemon/note --json", "show daemon/none", "pending");
  await lines("trust daemon/note", "trust daemon/none");
  for (const hookRef of ["daemon/note", "daemon/fail", "daemon/talk"]) {
    const { review } = JSON.parse(await command(`trust ${hookRef} --json`));
    const { definitionDigest, programDigest, interpreterPath } = review;
    const trust = `trust ${hookRef} --program ${programDigest} --interpreter ${interpreterPath} --definition`;
    if (hookRef === "daemon/note") await command(`${trust} sha256:${"0".repeat(64)}`);
    await command(`${trust} ${definitionDigest}`);
  }
  await lines("list", "show daemon/note");

  const payload = { status: "completed", outcome: "success", durationMs: 12 };
  const event = { version: 1, name: "run.finished", at: "2026-12-11T00:00:00.000Z", runId: "run-fixture", payload };
  const run = { id: "run-fixture", rootRunId: "run-fixture", workflowId: "compare", workflowVersion: "1" };
  writeFileSync(join(workspace, "finished.json"), JSON.stringify({ event, run }));
  writeFileSync(join(workspace, "unfinished.json"), JSON.stringify({ event: { ...event, payload: {} }, run }));
  const test = async (line) => {
    await command(`test ${line}`);
    blur(session, MILLISECONDS, "some ms");
  };
  await test("daemon/note --fixture finished.json");
  for (const id of ["note", "fail", "untrusted", "none"]) await test(`daemon/${id} --fixture finished.json --yes`);
  await test("daemon/note --fixture finished.json --yes --json");
  await test("daemon/note --fixture unfinished.json --yes");

  const vars = { topic: { slug: "hooked", title: "hooked" } };
  const { runId } = await must("runs.start", { workflowId: "compare", vars });
  const { result: asked } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await must("inputs.answer", { requestId: asked.inputs[0].id, optionId: "approve" });
  await until("runs.get", { runId }, ({ run }) => run.status === "succeeded");
  // A delivery that failed is tried again after 1, 4 and 16 seconds: after three it rests a while.
  const rests = ({ state, attempts }) => state !== "running" && (state !== "pending" || attempts === 3);
  const logs = async (line) => {
    await command(`logs --run ${runId} ${line}`);
    blur(session, MILLISECONDS, "some ms");
  };
  // One hook at a time: the program that is done first is a matter of speed.
  for (const [id, count] of Object.entries({ note: 2, talk: 1, fail: 1 })) {
    const all = ({ deliveries }) => deliveries.length === count && deliveries.every(rests);
    await until("hooks.deliveries.list", { runId, hookRef: `daemon/${id}` }, all, 20_000);
    await logs(`--hook daemon/${id}`);
  }
  await logs("--hook daemon/note --limit 1 --json");
  await logs("--state skipped --json");
  await lines("revoke daemon/fail", "logs --state nothing", "logs --run none");
  const { events } = await must("runs.events", { runId }, { quiet: true });
  const { seq } = events.find(({ type }) => type === "run.finished") ?? events.at(-1);
  await test(`daemon/note --from-run ${runId} --seq ${seq} --yes`);
  await test(`daemon/note --from-run ${runId} --seq 9999 --yes`);

  // A program that has changed since it was trusted.
  writeFileSync(join(daemon.home, "hooks", "note.sh"), "#!/bin/sh\necho changed\n");
  await lines("list", "revoke daemon/note", "revoke daemon/note", "revoke daemon/talk --json", "revoke daemon/none");
  await lines("list", "validate", "nothing");
}

async function revisions(session, daemon) {
  const { must, until, workspace } = daemon;
  const reader = await issue(session, "reader", "runs.read");
  const revise = (args, as = daemon.token) => clientOf(session, daemon)("revisions")(args, { as });
  const { runId } = await must("runs.admit", { workflowId: "revised", vars: {}, idempotencyKey: "revised" });
  await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  const { boundaries } = JSON.parse(await revise(`discover ${runId}`));
  const file = (name, body) => writeFileSync(join(workspace, `${name}.json`), JSON.stringify(body));
  const correction = { target: boundaries[0].target, actionId: "changes" };
  file("submit", { ...correction, payload: { kind: "text", text: "Shorter, please." } });
  file("other", { ...correction, payload: { kind: "text", text: "Longer, please." } });
  file("long", { ...correction, payload: { kind: "text", text: "x".repeat(1001) } });
  await revise("submit --body-file long.json --idempotency-key long");
  await revise("submit --body-file submit.json --idempotency-key denied", reader);
  const { result } = JSON.parse(await revise("submit --body-file submit.json --idempotency-key first"));
  for (const line of ["submit.json --idempotency-key first", "other.json --idempotency-key first"])
    await revise(`submit --body-file ${line}`);
  await revise("submit --body-file other.json --idempotency-key second");
  await revise(`discover ${runId}`);

  const { revisionId, attemptId, expectedRevision } = result;
  const target = { runId, revisionId, destinationId: result.target.destinationId, attemptId };
  file("target", target);
  file("replace", { target, expectedRevision, payload: { kind: "text", text: SECOND } });
  await revise("inspect --body-file target.json");
  await revise("inspect --body-file target.json", reader);
  const changed = JSON.parse(await revise("replace --body-file replace.json --idempotency-key third")).result;
  await revise("replace --body-file replace.json --idempotency-key third");
  await revise("replace --body-file replace.json --idempotency-key fourth");
  await revise("inspect --body-file target.json");
  file("target", { ...target, revisionId: changed.revisionId });
  await revise("inspect --body-file target.json");
  await revise("submit --body-file absent.json --idempotency-key fifth");
  await revise("submit --body-file submit.json");
  await revise("discover none");
  await revise(`discover ${runId}`, `orca1.${"A".repeat(12)}.${"b".repeat(43)}`);
}

export async function session(session) {
  const lines = ["peers list none", "peers cancel none --run none", "hooks list", "hooks revoke daemon/note"];
  await askWithout(session, lines);
  configure(session);
  const daemon = await session.start();
  try {
    await peers(session, daemon);
    await hooks(session, daemon);
    await revisions(session, daemon);
  } finally {
    await daemon.stop();
  }
  await ask(session, { args: ["--read-only"] }, lines);
}
