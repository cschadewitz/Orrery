/** Loops and workflows within a run: each round is a run of its own, and how it ends decides for its parent. */
import { begin, choose, graph, hello, line, stage, story } from "./runs-nodes.mjs";

export const about = "loops and subworkflows, the runs below them, and a question from the inside of one";

/** A child that ends as `how` says for its item or its count. */
export const child = (how) => ({
  graph: graph(
    {
      look: { type: "set", vars: { seen: "=vars.item", at: "=vars.iteration", index: "=vars.index" } },
      which: { type: "decision", source: { kind: "expression", expr: how }, options: ["true", "false"] },
      bad: { type: "end", outcome: "failure", message: "Item {{ vars.seen }} is bad." },
      good: { type: "end" },
    },
    [{ from: "which", to: "good", when: "choice == 'true'" }],
  ),
});
export const ends = (outcome) => ({ graph: graph({ end: { type: "end", outcome } }) });
const good = ends("success");

const loop = (mode, more) => ({ type: "loop", mode, ...more });

const CASES = {
  while: loop("while", { condition: "iteration < vars.n", body: child("true") }),
  // The condition of `until` sees the child that just ended.
  until: loop("until", { condition: "child.run.vars.at >= 1", body: child("true"), indexVar: "turn" }),
  // Never false, so its limit ends it, and well.
  limit: loop("while", { condition: "true", maxIterations: 2, body: good }),
  items: loop("forEach", { items: "vars.items", itemVar: "item", body: child("vars.item != 'bad'") }),
  anyway: loop("forEach", { items: "vars.items", body: child("vars.item != 'bad'"), breakOnFailure: false }),
  object: loop("forEach", { items: "vars.pair", itemVar: "value", body: good }),
  none: loop("forEach", { items: "vars.nothing", body: good }),
  sub: { type: "subworkflow", workflow: "inner", vars: { item: "=vars.n + 1", kept: "as it is" } },
  // Its child may have done something, so it is not tried again.
  subFails: { type: "subworkflow", workflow: "inner", vars: { fail: true }, maxAttempts: 2 },
  // Each round asks before the next one starts.
  asks: loop("forEach", {
    items: "vars.items",
    itemVar: "item",
    body: {
      graph: graph(
        {
          ask: { type: "gate", question: "Go on after {{ vars.item }}?", options: ["on", "off"] },
          no: { type: "end", outcome: "cancelled" },
          yes: { type: "end" },
        },
        [{ from: "ask", to: "yes", when: "choice == 'on'" }],
      ),
    },
  }),
};

const INNER = line(
  "inner",
  {
    look: { type: "set", vars: { twice: "=default(vars.item, 0) * 2" } },
    deeper: loop("while", { condition: "iteration < 1", body: good }),
    done: { type: "end", outcome: "success", message: "Twice {{ vars.item }} is {{ vars.twice }}." },
    no: { type: "end", outcome: "failure", message: "As asked." },
  },
  { version: "3", vars: { fail: false, own: "its own" }, edges: [{ from: "look", to: "no", when: "vars.fail" }] },
);

const LOOPS = choose(
  "loops",
  CASES,
  { kept: { type: "set", vars: { result: "=step.result.data" } }, done: { type: "end" } },
  { vars: { n: 2, items: ["a", "bad", "c"], pair: { first: 1, second: 2 } } },
);

export function prepare(workspace) {
  stage(workspace, { workflows: [LOOPS, INNER] });
}

/** A run and every run below it, oldest first. */
export async function family(daemon, runId) {
  await story(daemon, runId);
  const { result } = await daemon.call("runs.list", { parentRunId: runId });
  for (const { id } of [...(result?.runs ?? [])].reverse()) await family(daemon, id);
}

export async function run(daemon) {
  const { call } = daemon;
  await hello(daemon);
  for (const name of Object.keys(CASES).filter((name) => name !== "asks"))
    await family(daemon, await begin(daemon, "loops", { case: name }));

  // The question is the child's; the answer sends the whole run on, to the next question.
  const runId = await begin(daemon, "loops", { case: "asks" });
  const open = async (id) => (await call("inputs.list", { runId: id })).result?.inputs[0];
  const first = await open(runId);
  await open(first?.runId);
  await call("inputs.answer", { requestId: first?.id, optionId: "on" });
  const second = await open(runId);
  // Going on with the child goes on with its parent: the question is asked again.
  await call("runs.resume", { runId: second?.runId });
  const again = await open(runId);
  await call("inputs.answer", { requestId: again?.id, optionId: "off", resume: false });
  await call("runs.get", { runId });
  await call("runs.resume", { runId });
  await family(daemon, runId);
  await call("runs.list", { workflowId: "loops", roots: true, limit: 100 });
}
