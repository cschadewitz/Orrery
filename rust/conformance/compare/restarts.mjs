/** Runs that a daemon leaves in the middle and its successor takes up: what `recovery` and `handover` play. */
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const line = (nodes) => {
  const names = ["start", ...Object.keys(nodes), "done"];
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...nodes, done: { type: "end" } },
    edges: names.slice(1).map((to, i) => ({ from: names[i], to })),
  };
};
const write = (name, kind = "note") => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${name}. Before: {{ inputs.first.path }} {{ vars.answer }}`,
  inputs: [{ name: "first", required: false }],
  produces: [{ kind, name, path: `restarts/${name}.md` }],
});
const gate = (question) => ({ type: "gate", question });

const WORKFLOWS = {
  asks: line({
    first: write("first"),
    ask: gate("Go on with {{ request.title }}?"),
    answered: { type: "set", vars: { answer: "=choice" } },
    second: write("second"),
  }),
  "asks-inside": line({
    each: {
      type: "loop",
      mode: "forEach",
      items: "['one', 'two']",
      body: { graph: line({ ask: gate("Do {{ vars.item }}?") }) },
    },
    beside: {
      type: "parallel",
      concurrency: 1,
      branches: {
        asks: { graph: line({ ask: gate("Do the branch?") }) },
        writes: { graph: line({ write: write("branch") }) },
      },
    },
  }),
  slow: line({ first: write("first"), slow: write("slow", "slow"), after: write("after") }),
};

const playbookWith = (workspace, slow) => {
  const file = join(workspace, "demo-playbook.yaml");
  const kinds = { note: [{ body: "A note, {n}." }], slow: [{ body: "It took its time.", ...slow }] };
  const lines = Object.entries(kinds).map(([kind, entries]) => `  ${kind}: ${JSON.stringify(entries)}\n`);
  const text = readFileSync(file, "utf8").replaceAll(/^ {2}(note|slow): .*\n/gm, "");
  writeFileSync(file, text.replace(/^kinds:\n/m, `kinds:\n${lines.join("")}`));
};

export function prepare(workspace) {
  for (const [id, graph] of Object.entries(WORKFLOWS))
    writeFileSync(
      join(workspace, `restarts-${id}.yaml`),
      JSON.stringify({ id, name: `Restarts: ${id}`, version: "1", ...graph }),
    );
  playbookWith(workspace, {});
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "restarts-*.yaml")}\n`),
  );
}

/** Ended, and let go by its daemon, which may still write in its log for a moment after the end. */
const settled = ({ run }) =>
  ["succeeded", "failed", "cancelled"].includes(run.status) && run.operations.owner === undefined;

/** `by` names what serves in each of the three turns: "node", or nothing for the daemon under comparison. */
export async function play({ workspace, start, record }, by) {
  const hello = (daemon) => daemon.call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const submit = async (daemon, workflowId, title) =>
    (await daemon.must("requests.submit", { title, body: "Across a restart.", workflowId })).runId;
  /** The first question that is asked in `runs`, or in none of them when `others` is set. */
  const asked = async (daemon, runs, others = false) => {
    const mine = ({ runId }) => runs.includes(runId) !== others;
    return (await daemon.until("inputs.list", {}, ({ inputs }) => inputs.some(mine))).result.inputs.find(mine);
  };
  /** After a restart an answer is recorded, and the run goes on once it is told to with new authority. */
  const answer = async (daemon, { id: requestId, runId }, optionId = "approve") => {
    await daemon.call("inputs.answer", { requestId, optionId });
    await daemon.call("runs.resume", { runId });
  };
  /** The same in one step, which names the state that it was decided on. */
  const decide = async (daemon, { id: requestId, runId }, optionId = "approve") => {
    const { continuation } = await daemon.must("runs.get", { runId });
    const command = { runId, expectedBoundary: continuation?.expectedBoundary ?? "none" };
    await daemon.call("runs.continue", { command: { ...command, expectedBoundary: "another" } });
    await daemon.call("runs.continue", { command: { ...command, decision: { requestId, optionId: "neither" } } });
    await daemon.call("runs.continue", { command: { ...command, decision: { requestId, optionId } } });
  };
  const story = async (daemon, runId) => {
    await daemon.until("runs.get", { runId, operations: true }, settled, 20_000);
    await daemon.call("runs.events", { runId });
    await daemon.call("runs.recovery", { runId });
  };

  /** A run in its second turn, where the agent notes its prompt and waits before it does anything else. */
  const cutOff = async (daemon, title) => {
    playbookWith(workspace, { delayMs: 60_000 });
    const runId = await submit(daemon, "slow", title);
    for (let left = 200; ; left--) {
      const { events } = await daemon.must("runs.events", { runId }, { quiet: true });
      if (events.filter(({ type }) => type === "agent.turn.started").length === 2) break;
      if (left === 0) throw new Error(`${title}: no second turn`);
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
    return runId;
  };

  /**
   * Record whether the daemon left agents behind, and end those: one that waits in its turn has the lock
   * on the state of them all, which the next agent needs.
   */
  const noAgents = async (when) => {
    await new Promise((resolve) => setTimeout(resolve, 1_000));
    const { status } = spawnSync("pkill", ["-KILL", "-f", join(workspace, "demo-playbook.yaml")]);
    record(`agents left ${when}`, status === 0);
  };

  const first = await start({ by: by[0] });
  await hello(first);
  const kept = await submit(first, "asks", "kept waiting");
  await asked(first, [kept]);
  const refused = await submit(first, "asks", "refused later");
  await asked(first, [refused]);
  const inside = await submit(first, "asks-inside", "waiting inside");
  const { runId: child } = await asked(first, [kept, refused], true);
  const slow = await cutOff(first, "cut off");
  await first.stop("SIGKILL");
  await noAgents("after SIGKILL");

  playbookWith(workspace, {});
  const second = await start({ by: by[1] });
  await hello(second);
  await second.call("runs.list", { limit: 10 });
  await second.call("inputs.list", {});
  for (const runId of [kept, inside, child, slow]) {
    await second.call("runs.get", { runId, operations: true });
    await second.call("runs.recovery", { runId });
  }
  await answer(second, await asked(second, [kept]));
  await story(second, kept);
  // A run inside another has no boundary of its own: it is answered, and then both are told to go on.
  await decide(second, await asked(second, [child]));
  await answer(second, await asked(second, [child]));
  await second.call("runs.resume", { runId: inside });
  const next = await asked(second, [kept, refused, child], true);
  // What the slow step did before it was cut off nobody knows, so a person has to say.
  await second.call("runs.resume", { runId: slow });
  const { steps } = await second.must("runs.get", { runId: slow });
  const { id: stepRunId } = steps.find(({ nodeId }) => nodeId === "slow");
  await second.call("runs.reviewEffect", { runId: slow, stepRunId, decision: "run-again", note: "It did nothing." });
  await second.call("runs.recovery", { runId: slow });
  await second.call("runs.resume", { runId: slow });
  await story(second, slow);
  const stopped = await cutOff(second, "stopped in time");
  await second.stop("SIGTERM");
  await noAgents("after SIGTERM");

  const third = await start({ by: by[2] });
  await hello(third);
  await third.call("inputs.list", {});
  await decide(third, await asked(third, [refused]), "reject");
  await story(third, refused);
  await answer(third, next);
  await third.call("runs.resume", { runId: inside });
  const last = await asked(third, [kept, refused, child, next.runId], true);
  await answer(third, last);
  await third.call("runs.resume", { runId: inside });
  await third.call("runs.recovery", { runId: stopped });
  await third.call("runs.cancel", { runId: stopped, reason: "Enough." });
  await story(third, stopped);
  await story(third, inside);
  await third.call("runs.list", { limit: 20 });
  await third.stop();
}
