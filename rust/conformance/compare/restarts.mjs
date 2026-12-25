/** Runs that a daemon leaves in the middle and its successor takes up: what `recovery` and `handover` play. */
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
  prompt: `Write ${name}. Before: {{ inputs.first.path }} {{ vars }}`,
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
  playbookWith(workspace, { delayMs: 60_000 });
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "restarts-*.yaml")}\n`),
  );
}

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);
const idle = ({ run }) => run.operations?.owner === undefined;

/** `by` names what serves in each of the three turns: "node", or nothing for the daemon under comparison. */
export async function play({ workspace, start }, by) {
  const hello = (daemon) => daemon.call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const submit = async (daemon, workflowId, title) =>
    (await daemon.must("requests.submit", { title, body: "Across a restart.", workflowId })).runId;
  const asked = async (daemon, params = {}) =>
    (await daemon.until("inputs.list", params, ({ inputs }) => inputs.length > 0)).result.inputs[0];
  const answer = async (daemon, runId, optionId = "approve") => {
    const { id: requestId } = await asked(daemon, { runId });
    await daemon.call("inputs.answer", { requestId, optionId });
  };
  const story = async (daemon, runId) => {
    // A run that has just ended may be its daemon's for a moment longer.
    await daemon.until("runs.get", { runId, operations: true }, idle);
    await daemon.call("runs.events", { runId });
    await daemon.call("runs.recovery", { runId });
  };

  const first = await start({ by: by[0] });
  await hello(first);
  const kept = await submit(first, "asks", "kept waiting");
  await asked(first, { runId: kept });
  const refused = await submit(first, "asks", "refused later");
  await asked(first, { runId: refused });
  const inside = await submit(first, "asks-inside", "waiting inside");
  const { runId: child } = await asked(first, { workflowId: "asks-inside::each" });
  const slow = await submit(first, "slow", "cut off");
  // In its second turn, and as far in it as the agent goes before it waits.
  const turns = ({ events }) => events.filter(({ type }) => type === "agent.turn.started").length;
  await first.until(
    "runs.events",
    { runId: slow },
    (all) => turns(all) === 2 && all.events.at(-1).type === "agent.update",
  );
  await new Promise((resolve) => setTimeout(resolve, 1_000));
  await first.stop("SIGKILL");

  playbookWith(workspace, {});
  const second = await start({ by: by[1] });
  await hello(second);
  await second.call("runs.list", { limit: 10 });
  await second.call("inputs.list", {});
  for (const runId of [kept, inside, child, slow]) {
    await second.call("runs.get", { runId, operations: true });
    await second.call("runs.recovery", { runId });
  }
  await answer(second, kept);
  await second.until("runs.get", { runId: kept }, settled);
  await story(second, kept);
  await answer(second, child);
  const next = await asked(second, { workflowId: "asks-inside::each" });
  await second.call("runs.resume", { runId: slow });
  await second.stop("SIGTERM");

  const third = await start({ by: by[2] });
  await hello(third);
  await third.call("inputs.list", {});
  await answer(third, refused, "reject");
  await third.until("runs.get", { runId: refused }, settled);
  await story(third, refused);
  await answer(third, next.runId);
  await third.call("runs.cancel", { runId: slow, reason: "Enough." });
  await story(third, slow);
  await story(third, inside);
  await third.call("runs.list", { limit: 20 });
  await third.stop();
}
