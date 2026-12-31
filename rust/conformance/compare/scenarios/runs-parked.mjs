/** Runs that stop where they stand, and steps that go on by themselves (#2597, #2599). */
import { hello, hire, launch, line, rest, seen, stage, story } from "./runs-nodes.mjs";

export const about = "runs whose starter may no longer go on while agents ask, and branches answered while others work";

/** Each agent asks for a file of its own name, so that the questions differ. */
const asks = (kind) => ({ askPermission: true, permissionPath: `/elsewhere/${kind}.md`, body: "Occurrence {n}." });
const KINDS = ["alone", "left", "right", "work", "more"];
const write = (kind) => ({
  type: "agent",
  agent: "asker",
  prompt: `Write ${kind}.`,
  produces: [{ kind, path: `.orrery/parked/${kind}.md` }],
});
const gate = (question) => ({ type: "gate", question });
const end = { type: "end" };
/** One branch begins after the other, so that there is one order to compare: one that waits at a gate has begun. */
const branches = (named) => ({
  type: "parallel",
  concurrency: 1,
  branches: Object.fromEntries(
    Object.entries(named).map(([name, steps]) => {
      const { start, nodes, edges } = line(name, { ...steps, end });
      return [name, { graph: { start, nodes, edges } }];
    }),
  ),
});
const WORKFLOWS = [
  line("asking", { early: { type: "set", vars: { early: true } }, write: write("alone"), end }),
  line("asking-twice", {
    both: branches({ left: { ask: gate("Left?"), write: write("left") }, right: { write: write("right") } }),
    end,
  }),
  line("answered-early", { both: branches({ ask: { ask: gate("Go on?") }, work: { write: write("work") } }), end }),
  line("answered-late", {
    all: branches({ one: { ask: gate("One?") }, two: { ask: gate("Two?") }, work: { write: write("more") } }),
    end,
  }),
];

export function prepare(workspace) {
  stage(workspace, {
    workflows: WORKFLOWS,
    playbook: { kinds: Object.fromEntries(KINDS.map((kind) => [kind, [asks(kind)]])) },
    edit: (config) => hire(config, "asker", { cancelGraceMs: 500 }),
  });
}

export async function session({ start, cli }) {
  const issue = async (name) =>
    JSON.parse(await cli(["auth", "issue", name, "--preset", "client", "--runs-scope", "owned", "--json"]));
  const daemon = await start();
  const { call, record } = daemon;
  await hello(daemon);

  /** Ask until the answer is as `done` wants it. Only an answer that never is gets recorded. */
  const settled = async (method, params, done) => {
    for (let tries = 0; ; tries++) {
      const answer = await call(method, params, { quiet: true });
      if (answer.result && done(answer.result)) return answer.result;
      if (tries === 600) return void record(`${method} that never was as it had to be`, answer);
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  };
  /** The open questions below a run, once there are `count` and none of `old`, in the order of their words. */
  const questions = async (runId, count, old = []) => {
    const known = new Set(old.map(({ id }) => id));
    const all = ({ inputs }) => inputs.length === count && !inputs.some(({ id }) => known.has(id));
    const { inputs } = (await settled("inputs.list", { runId }, all)) ?? { inputs: [] };
    inputs.sort((a, b) => (a.question < b.question ? -1 : 1));
    record("the questions", inputs);
    return inputs;
  };
  const approve = ({ id, runId }, more) =>
    call("inputs.answer", { requestId: id, optionId: "approve", runId, resume: false }, more);
  const allow = (input) =>
    call("inputs.answer", { requestId: input.id, runId: input.runId, optionId: "allow", live: input.live?.target });
  const stories = async (runIds) => {
    for (const runId of runIds) await story(daemon, runId);
  };

  /** A run whose starter has two credentials, so that one is left when the other is revoked. */
  const starting = async (workflowId) => {
    const lost = await issue(`${workflowId}-starter`);
    const kept = await issue(`${workflowId}-starter`);
    const params = { workflowId, vars: {}, idempotencyKey: workflowId };
    const { runId } = (await call("runs.admit", params, { as: lost.token })).result;
    return { runId, lost, as: { as: kept.token } };
  };
  /** The credential that these questions hang on ends. Nothing is written, and the agents hear nothing. */
  const revoked = async ({ runId, lost }, inputs) => {
    await cli(["auth", "revoke", lost.credential.id]);
    const over = ({ inputs: [now] }) => now?.live?.state !== "pending";
    for (const input of inputs) await settled("inputs.list", { runId: input.runId }, over);
    const runs = new Set([runId, ...inputs.map((input) => input.runId)]);
    // The log does not say it, and they are let go a moment later.
    const free = ({ assessment }) => !JSON.stringify(assessment).includes('"leased"');
    for (const one of runs) await settled("runs.recovery", { runId: one }, free);
    await stories(runs);
    for (const input of inputs) await allow(input);
    await call("runs.recovery", { runId });
    await call("runs.resume", { runId });
    for (const { stepRunId, runId: asking } of inputs)
      await call("runs.reviewEffect", { runId: asking, stepRunId, decision: "run-again" });
    await call("runs.recovery", { runId });
    // The owner may not go on with what another one started.
    await call("runs.resume", { runId });
  };

  const alone = await starting("asking");
  const [asked] = await questions(alone.runId, 1);
  await revoked(alone, [asked]);
  const again = call("runs.resume", { runId: alone.runId }, { ...alone.as, quiet: true });
  for (const input of await questions(alone.runId, 1, [asked])) await allow(input);
  record("the answer to runs.resume", await again);
  await story(daemon, alone.runId);

  // Both branches ask, one of them resumed with the credential that is left. They stop as one.
  const twice = await starting("asking-twice");
  const [left] = await questions(twice.runId, 2);
  await rest(daemon, left.runId);
  await approve(left, twice.as);
  const branch = call("runs.resume", { runId: left.runId }, { ...twice.as, quiet: true });
  const both = await questions(twice.runId, 2, [left]);
  await revoked(twice, both);
  record("the answer to runs.resume of the branch", await branch);
  const resumed = call("runs.resume", { runId: twice.runId }, { ...twice.as, quiet: true });
  const known = [...both];
  for (const { runId } of both) {
    const [input] = await questions(runId, 1, known);
    if (input) await allow(input);
  }
  record("the answer to runs.resume", await resumed);
  await stories([twice.runId, ...both.map(({ runId }) => runId)]);

  // A gate is answered while an agent still works in the other branch: its branch ends, and the step waits for the rest.
  const early = (await launch(daemon, "runs.admit", { workflowId: "answered-early", vars: {} })).result.runId;
  const [open, working] = await questions(early, 2);
  await rest(daemon, open.runId);
  await approve(open);
  await call("runs.resume", { runId: open.runId });
  await stories([early, open.runId]);
  await allow(working);
  await seen(daemon, early, (events) => events.at(-1).type === "run.completed");
  await stories([early, open.runId, working.runId]);

  // Another gate is still open when the agent is done. The step goes on for the branch that ended, asks that one anew
  // and waits again. This time the answer itself resumes the branch, and the step after it.
  const late = (await launch(daemon, "runs.admit", { workflowId: "answered-late", vars: {} })).result.runId;
  const [one, two, more] = await questions(late, 3);
  for (const { runId } of [one, two]) await rest(daemon, runId);
  await approve(one);
  await call("runs.resume", { runId: one.runId });
  await allow(more);
  const paused = ({ type }) => type === "run.paused";
  await seen(daemon, late, (events) => events.filter(paused).length === 2 && paused(events.at(-1)));
  await stories([late, one.runId]);
  const [anew] = await questions(late, 1, [two]);
  await approve(two);
  await call("inputs.answer", { requestId: anew.id, optionId: "approve", runId: anew.runId });
  await stories([late, one.runId, two.runId, more.runId]);
  await daemon.stop();
}
