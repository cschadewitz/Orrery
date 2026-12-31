/** Branches of a run: which are started, in what order, what the others' ends mean, and work items only one may have. */
import { begin, choose, graph, hello, line, stage, story } from "./runs-nodes.mjs";
import { child, ends, family } from "./runs-loops.mjs";

export const about = "parallel branches, their joins, dependencies and claims, and cancelling a run while they wait";

const good = ends("success");
const bad = ends("failure");
const gone = ends("cancelled");

/** One at a time, so that there is one order to compare. */
const branches = (named, more) => ({ type: "parallel", concurrency: 1, branches: named, ...more });
const each = (forEach, more) => ({ type: "parallel", concurrency: 1, forEach, ...more });

const CASES = {
  // Three branches, the middle one fails.
  all: branches({ one: good, two: bad, three: good }, { failFast: false }),
  allFast: branches({ one: good, two: bad, three: good }),
  any: branches({ one: bad, two: good, three: good }, { join: "any" }),
  anyLate: branches({ one: bad, two: good, three: gone }, { join: "any", failFast: false }),
  anyNone: branches({ one: bad, two: gone }, { join: "any" }),

  // Items with a name, that wait for each other, one of them with a workflow of its own.
  ordered: each({
    items: "vars.tasks",
    itemVar: "task",
    key: "task.key",
    dependsOn: "task.after",
    workflow: "task.workflow",
    body: child("true"),
  }),
  blocked: each(
    { items: "vars.chain", itemVar: "item", key: "item.key", dependsOn: "item.after", body: child("vars.item.fine") },
    { failFast: false },
  ),
  sameKey: each({ items: "vars.words", key: "'one'", body: good }),
  noBody: each({ items: "vars.words", workflow: "vars.nothing" }),
  // A name in the workflow itself is looked up when the daemon starts, one from its values only here.
  unknown: each({ items: "vars.words", workflow: "vars.nowhere" }),
  empty: each({ items: "[]", body: good }),
};

const PLAIN = line("plain", { done: { type: "end", outcome: "success", message: "Nothing to it." } });

const BRANCHES = choose(
  "branches",
  CASES,
  { kept: { type: "set", vars: { result: "=step.result.data" } }, done: { type: "end" } },
  {
    vars: {
      nowhere: "no-such-workflow",
      words: ["a", "b"],
      tasks: [
        { key: "last", after: ["first", "middle"] },
        { key: "middle", after: "first", workflow: "plain" },
        { key: "first" },
      ],
      chain: [
        { key: "a", fine: true },
        { key: "b", fine: false, after: ["a"] },
        { key: "c", fine: true, after: ["b"] },
        { key: "d", fine: true, after: ["c"] },
        { key: "e", fine: true, after: ["nobody"] },
        { key: "f", fine: true },
      ],
    },
  },
);

/** Every item is somebody's work, and waits for a person. */
const CLAIMING = line("claiming", {
  all: each(
    {
      items: "vars.items",
      itemVar: "item",
      key: "item.slug",
      workItemId: "item.id",
      body: {
        graph: graph(
          {
            ask: { type: "gate", question: "Is {{ workItem.slug }} done?" },
            no: { type: "end", outcome: "failure" },
            yes: { type: "end" },
          },
          [{ from: "ask", to: "yes", when: "choice == 'approve'" }],
        ),
      },
    },
    { failFast: false },
  ),
  done: { type: "end" },
});

export function prepare(workspace) {
  stage(workspace, { workflows: [BRANCHES, CLAIMING, PLAIN] });
}

export async function run(daemon) {
  const { call, must } = daemon;
  await hello(daemon);
  for (const name of Object.keys(CASES)) await family(daemon, await begin(daemon, "branches", { case: name }));

  // The demo's items have an owner each, whose run is over. Two are given back, so that a run can have those only.
  const [{ id: planId }] = (await must("plans.list", {})).plans;
  const items = (await must("items.list", { planId })).items.map(({ id, slug }) => ({ id, slug }));
  const { claims } = await must("claims.list", {});
  for (const { workItemId } of [claims[0], claims[2]]) await must("claims.release", { workItemId });
  const claim = () => begin(daemon, "claiming", { items });
  const owner = await claim();
  const { result: held } = await call("claims.list", {});
  await call("runs.list", { workItemId: claims[0].workItemId });
  // A second run finds them taken, whatever became of the others.
  const late = await claim();
  if (late) await story(daemon, late);
  const mine = held?.claims.find(({ runId }) => runId === owner);
  if (mine) await call("claims.release", { workItemId: mine.workItemId });
  // Everything below it is cancelled with it, and what it had is free.
  await call("runs.cancel", { runId: owner, reason: "Enough." });
  await call("inputs.list", {});
  await call("claims.list", {});
  await family(daemon, owner);
  await call("items.list", { planId });
}
