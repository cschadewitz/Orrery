/** The steps that turn an agent's breakdown into a plan and its items into runs, one item at a time. */
import { begin, graph, hello, line, rest, stage, story } from "./runs-nodes.mjs";
import { family } from "./runs-loops.mjs";

export const about =
  "registering, deciding, scheduling, dispatching and awaiting the items of a plan from within a run";

const planner = { role: "planner" };
const breakdown = (kind) => ({
  type: "agent",
  agent: { role: "decomposer" },
  prompt: "Break {{ request.title }} down.",
  produces: [{ kind, name: "breakdown", path: `.orrery/plan/${kind}.md` }],
});

const PLANNED = line("planned", {
  decompose: breakdown("decomposition"),
  register: {
    type: "custom:plan-register",
    artifact: "breakdown",
    plan: "compared",
    planName: "Of {{ request.title }}",
  },
  weigh: {
    type: "agent",
    agent: planner,
    prompt: "Weigh {{ vars.openDecisions[0].question }}",
    produces: [{ kind: "decision-matrix", name: "weighed", path: ".orrery/plan/weighed.md" }],
  },
  decide: { type: "custom:decision-matrix", artifact: "weighed", decision: "{{ vars.openDecisions[0].key }}" },
  schedule: { type: "custom:plan-schedule", artifactPath: ".orrery/plan/schedule.md" },
  look: { type: "gate", question: "Dispatch {{ join(pluck(vars.schedule.ready, 'slug'), ', ') }}?" },
  dispatch: { type: "custom:plan-dispatch", workflow: "piece", concurrency: 1 },
  done: { type: "end" },
});

/**
 * What is done for one item. Only one of them waits for what its item needs by then, which does not come: a wait that
 * ends well tells how many milliseconds it took, which are never the same.
 */
const PIECE = line(
  "piece",
  {
    ready: { type: "custom:plan-await", phase: "build", pollMs: 100, timeoutMs: 1_500 },
    done: { type: "end" },
    bad: { type: "end", outcome: "failure" },
  },
  {
    edges: [
      { from: "start", to: "bad", when: "workItem.slug == 'bad'" },
      { from: "start", to: "done", when: "workItem.slug != 'hasty'" },
    ],
  },
);

/** The same without a plan: the items are made, and a plain fan-out goes through them. */
const PLAIN = line("material", {
  decompose: breakdown("pieces"),
  make: { type: "custom:materialize-work-items", artifact: "breakdown" },
  each: {
    type: "parallel",
    concurrency: 1,
    forEach: {
      items: "vars.leafWorkItems",
      itemVar: "piece",
      key: "piece.slug",
      dependsOn: "piece.dependsOn",
      workItemId: "piece.id",
      body: { graph: graph({ done: { type: "end", message: "Done." } }) },
    },
  },
  done: { type: "end" },
});

/** Each on its own, without what it needs. */
const LONELY = Object.entries({
  "no-breakdown": { type: "custom:plan-register" },
  "no-matrix": { type: "custom:decision-matrix" },
  "no-plan": { type: "custom:plan-schedule" },
  "no-items": { type: "custom:plan-dispatch", workflow: "piece" },
  "no-item": { type: "custom:plan-await" },
  "no-material": { type: "custom:materialize-work-items" },
  "other-plan": { type: "custom:plan-schedule", plan: "no-such-plan" },
}).map(([id, node]) => line(id, { only: node, done: { type: "end" } }));
const BADLY = ["shapeless", "aimless"].map((kind) =>
  line(kind, {
    decompose: breakdown(kind),
    register: { type: "custom:plan-register", artifact: "breakdown" },
    done: { type: "end" },
  }),
);

const PLAYBOOK = {
  kinds: {
    decomposition: [
      {
        data: {
          rationale: "Small pieces.",
          items: [
            { slug: "base", title: "The base", estimate: "S", priority: "high", risks: ["late"] },
            {
              slug: "next",
              title: "What comes next",
              dependsOn: ["base", "decision:store"],
              description: "On the base.",
            },
            { slug: "bad", title: "It fails", priority: "low", dependsOn: ["next"] },
            { slug: "after", title: "After the one that fails", priority: "low", dependsOn: ["bad"] },
            { slug: "hasty", title: "Starts too early", priority: "low", dependsOn: ["next", "external:paper#build"] },
            {
              slug: "waits",
              title: "Waits for somebody",
              dependsOn: [{ on: "external:paper", rationale: "They print." }],
            },
          ],
          risks: [
            { key: "late", title: "It is late", likelihood: 4, impact: 3, mitigation: "Hurry.", affects: ["next"] },
          ],
          decisions: [
            {
              key: "store",
              title: "Where to keep it",
              question: "File or table?",
              criteria: [{ key: "speed", name: "Speed" }],
              options: [
                { key: "file", name: "A file" },
                { key: "table", name: "A table" },
              ],
              blocks: ["next"],
            },
          ],
        },
        body: "Six pieces.",
      },
    ],
    "decision-matrix": [
      {
        data: {
          key: "store",
          title: "Where to keep it",
          criteria: [
            { key: "speed", name: "Speed", weight: 3 },
            { key: "cost", name: "Cost", weight: 1, direction: "minimize" },
          ],
          options: [
            { key: "file", name: "A file", scores: { speed: 4, cost: 1 } },
            { key: "table", name: "A table", scores: { speed: 6, cost: 7 } },
          ],
        },
        body: "Weighed.",
      },
    ],
    pieces: [
      {
        data: {
          items: [
            { slug: "whole", title: "All of it", kind: "epic" },
            { slug: "part-b", title: "The second part", parent: "whole", dependsOn: ["part-a"] },
            { slug: "part-a", title: "The first part", parent: "whole" },
          ],
        },
        body: "Three pieces.",
      },
    ],
    shapeless: [{ data: { items: [{ slug: "Not A Slug" }] }, body: "No good." }],
    aimless: [{ data: { items: [{ slug: "one", title: "One", dependsOn: ["nobody"] }] }, body: "No good." }],
  },
};

export function prepare(workspace) {
  stage(workspace, { workflows: [PLANNED, PIECE, PLAIN, ...LONELY, ...BADLY], playbook: PLAYBOOK });
}

export async function run(daemon) {
  const { call } = daemon;
  await hello(daemon);
  const submit = async (title, workflowId) => {
    const { result } = await call("requests.submit", { title, body: "As small as can be.", workflowId });
    if (result?.runId) await rest(daemon, result.runId);
    return result?.runId ?? "none";
  };

  const runId = await submit("Something large", "planned");
  const { result: asked } = await call("inputs.list", { runId });
  const { plans } = (await call("plans.list", {})).result ?? {};
  const planId = plans?.find(({ key }) => key === "compared")?.id ?? "none";
  const plan = async () => {
    await call("plan.get", { planId });
    // Items made in one moment are listed in the order of their random ids, so each is asked for alone.
    for (const { slug } of PLAYBOOK.kinds.decomposition[0].data.items) await call("items.list", { planId, text: slug });
    for (const list of ["dependencies.list", "decisions.list", "risks.list"]) await call(list, { planId });
  };
  await plan();
  await call("inputs.answer", { requestId: asked?.inputs[0]?.id ?? "none", optionId: "approve", resume: false });
  void call("runs.resume", { runId }, { quiet: true });
  await rest(daemon, runId);
  await family(daemon, runId);
  await plan();
  await call("claims.list", {});

  await family(daemon, await submit("Something smaller", "material"));
  for (const { id } of [...LONELY, ...BADLY]) await story(daemon, await begin(daemon, id));
}
