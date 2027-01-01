/**
 * What happens at once: two starts with one key, two answers to one question of an agent, two that cancel one
 * run; and a question that is open while an update waits for the daemon to be idle.
 */
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { launch, line, rest, stage } from "./runs-nodes.mjs";
import { HELLO, credentialsOf } from "./wire-auth.mjs";

export const about = "starts, answers and cancels that come at the same moment, and an open question during a drain";

const NAMES = ["both", "drained", "cancelled"];
const step = (kind) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${kind}.`,
  produces: [{ kind, path: `.orrery/live/${kind}.md` }],
  completion: { maxFollowUps: 1 },
});
const DAY = 86_400_000;

export function prepare(workspace) {
  const kinds = NAMES.map((name) => [
    name,
    [{ askPermission: true, permissionPath: `${workspace}/deep/${name}.md`, body: "Allowed." }],
  ]);
  stage(workspace, {
    workflows: [
      line("wire-waits", { ask: { type: "gate", question: "Go on?" }, done: { type: "end" } }),
      ...NAMES.map((name) => line(`wire-${name}`, { work: step(name), done: { type: "end" } })),
    ],
    playbook: { kinds: Object.fromEntries(kinds) },
    edit(config) {
      config.agents[0].permissions = { default: "ask", rules: [{ match: { kind: "read" }, decision: "allow" }] };
    },
  });
}

/** The rules that the owner's answers left, in their file beside the configuration. */
function rules(workspace) {
  const file = join(workspace, "orrery.permissions.json");
  return existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : "none";
}

export async function run(daemon) {
  const { must, record, until, workspace } = daemon;
  const { issue } = credentialsOf(daemon);
  const people = {};
  for (const [name, principal, options] of [
    ["alice", "alice", { preset: "owner" }],
    ["bob", "bob", { preset: "owner" }],
  ])
    people[name] = await issue(principal, options);
  const as = (name, method, params, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const quietly = (name, method, params) => as(name, method, params, { quiet: true });
  const asked = async (runId) => {
    const { result } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0, 60_000);
    return result.inputs[0];
  };

  // One person asks twice at the same moment, with one key, for one run. Another's with that key is another run.
  const gate = { workflowId: "wire-waits", vars: {}, idempotencyKey: "one key" };
  const start = async (name) => {
    // One of them locks the list of admissions for longer than another waits, or is not done yet: who is told so asks
    // again.
    for (let tries = 0; ; tries++) {
      const answer = await quietly(name, "runs.admit", gate);
      const { code, details } = answer.error ?? {};
      if (!(code === "STORE_LOCK_TIMEOUT" || details?.state === "in-progress") || tries === 50) return answer;
      await new Promise((next) => setTimeout(next, 100));
    }
  };
  const starts = await Promise.all([start("alice"), start("alice")]);
  starts.push(await start("bob"));
  const [alices, again, bobs] = starts.map(({ result }) => result?.runId);
  record("two starts at once, and one after them", {
    states: starts.map(({ result, error }) => result?.state ?? error),
    apart: alices !== bobs,
    once: alices === again,
  });
  for (const runId of [alices, bobs]) {
    await rest(daemon, runId);
    await as("alice", "runs.get", { runId });
  }

  // One question answered twice at once, for good both times: one answer counts, and one rule is kept.
  const { result: both } = await launch(daemon, "runs.admit", { workflowId: "wire-both", vars: {} });
  const first = await asked(both.runId);
  const ref = first.standing?.allow?.ref;
  const answer = (input, always) => ({
    requestId: input.id,
    optionId: "allow",
    live: input.live?.target,
    ...(always && { always: { decision: "allow", ...always } }),
  });
  await as("alice", "inputs.answer", answer(first, { previewRef: ref, durationMs: 91 * DAY }));
  await as("alice", "inputs.answer", { ...answer(first, { previewRef: ref }), optionId: "perhaps" });
  await as("alice", "inputs.answer", { ...answer(first, { previewRef: ref }), runId: bobs });
  record("what is kept of what was refused", rules(workspace));
  const kept = answer(first, { previewRef: ref, durationMs: 90 * DAY });
  const answers = await Promise.all(["alice", "alice"].map((name) => quietly(name, "inputs.answer", kept)));
  record(
    "two answers at once",
    answers.map(({ ok, error }) => (ok ? "taken" : error.code)).sort((a) => (a === "taken" ? -1 : 1)),
  );
  record("what is kept of the answer", rules(workspace));
  await rest(daemon, both.runId);
  await as("alice", "runs.get", { runId: both.runId });

  // Cancelled by one and at once by another: it is the first of them who did it, once.
  const doomed = (await launch(daemon, "runs.admit", { workflowId: "wire-cancelled", vars: {} })).result.runId;
  await asked(doomed);
  const cancelled = [];
  for (const name of ["alice", "bob"]) {
    const { ok, error } = await quietly(name, "runs.cancel", { runId: doomed, reason: `${name} says so.` });
    cancelled.push(ok ? "taken" : error.code);
  }
  record("two that cancel, one right after the other", cancelled);
  await rest(daemon, doomed);
  await as("alice", "runs.get", { runId: doomed });
  await as("alice", "runs.events", { runId: doomed, types: ["run.cancelled"] });

  // An update that waits for idleness lets the question that is open be answered, and nothing new begin.
  const open = (await launch(daemon, "runs.admit", { workflowId: "wire-drained", vars: {} })).result.runId;
  const last = await asked(open);
  const { identity, processId } = await must("hello", HELLO);
  const target = { ...identity, processId };
  const drain = { action: "drain", token: "one", target };
  // Every five seconds the daemon looks after continued runs, and that counts while it lasts.
  const itsOwn = ({ active }) => !active.includes("recovery") && active.length === 3;
  await until("maintenance.runtime", { ...drain, action: "prepare" }, itsOwn);
  await until("maintenance.runtime", drain, (now) => now.outcome === "draining" && itsOwn(now));
  await daemon.call("runs.admit", { ...gate, idempotencyKey: "another" });
  await daemon.call("runs.start", { workflowId: "wire-waits", vars: {} });
  const { result: still } = await as("alice", "inputs.list", { runId: open }, { quiet: true });
  record(
    "the question during the drain",
    still.inputs.map(({ live }) => live?.state),
  );
  await as("bob", "inputs.answer", answer(last));
  // It waits for the runs that wait for a person, too, until they go on to their end or are given up.
  await until("maintenance.runtime", drain, ({ unfinished }) => unfinished.length > 0);
  await as("alice", "inputs.answer", { requestId: (await asked(alices)).id, optionId: "approve" });
  await as("bob", "runs.cancel", { runId: bobs });
  await until("maintenance.runtime", drain, ({ outcome }) => outcome === "held");
  await as("alice", "runs.get", { runId: open });
  await as("alice", "runs.resume", { runId: open });
  for (const action of ["defer", "resume"]) await daemon.call("maintenance.runtime", { ...drain, action });
  const { result: after } = await launch(daemon, "runs.admit", { workflowId: "wire-waits", vars: {} });
  await rest(daemon, after.runId);
}
