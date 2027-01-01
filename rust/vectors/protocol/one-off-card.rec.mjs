// The arguments of a one-off workflow that its approval card refuses, and why (packages/protocol/src/one-off-card.ts).
// The daemon proposes none of those; the card itself is the app's and the command line's. A case is what to change in
// the example that the protocol ships.
import { ONE_OFF_ACTION_EXAMPLE, readOneOffCard } from "../../../packages/protocol/src/index.js";
import { edited, paths } from "../core/edits.mjs";

const EXAMPLE = structuredClone(ONE_OFF_ACTION_EXAMPLE);
const at = (path) => path.reduce((node, key) => node[key], EXAMPLE);
const GRAPH = ["graph", "nodes"];
const HIDDEN = "a\u202eb\u200b\n\t\u{e0041}\u00ad";
const inner = (workflow) => ({
  start: "s",
  nodes: { s: { type: "start" }, fan: { type: "parallel", branches: { b: { workflow } } }, e: { type: "end" } },
  edges: [
    { from: "s", to: "fan" },
    { from: "fan", to: "e" },
  ],
});
const suite = { path: "graph.nodes.twice.branches.a.graph.nodes.fan.branches.b", id: "test-suite" };
const twice = {
  type: "parallel",
  branches: { a: { graph: inner("test-suite") }, "a.graph.nodes.fan.branches.b": { workflow: "test-suite" } },
};
const runs = [...EXAMPLE.checked.runs, suite];

/** Values of every kind, and what the graph and its check hold elsewhere. */
const VALUES = [
  ...[null, true, 0, 7, "", "x", HIDDEN, "=1 +", [], ["x"], {}, { a: 1 }, "test-suite", "update-docs", "keep", "code"],
  ...[{ type: "end" }, { type: "gate", question: "Go on?" }, { type: "agent", agent: "claude", prompt: "p" }],
  ...[{ type: "decision", options: ["a", "b"], source: { kind: "human", question: "Which?" } }],
  ...[{ type: "subworkflow", workflow: "test-suite" }, { type: `custom:${HIDDEN}` }, { workflow: "test-suite" }],
  ...[{ graph: inner("test-suite") }, { kind: "human" }, { kind: "agent", agent: "claude", prompt: "p" }],
  ...[{ type: "loop", mode: "until", condition: "true", body: { workflow: HIDDEN } }],
  ...[{ type: "parallel", forEach: { items: "[1]", workflow: "vars.pick" } }],
];

const run = (edits) => {
  const { ok, reason } = readOneOffCard(edited(EXAMPLE, edits));
  return ok ? { ok } : { ok, reason };
};

/**
 * Changes to the example. Left out by `cases`: those at which the schema of a workflow itself breaks, as it does for a
 * nested graph that is none. Rust says there that the graph is no workflow, and the daemon has checked it before.
 */
function* changes(random) {
  const one = (list) => list[Math.floor(random() * list.length)];
  yield [];
  yield [[[...GRAPH, "twice"], twice]];
  yield [
    [[...GRAPH, "twice"], twice],
    [["checked", "runs"], runs],
  ];
  for (const name of ["id", "version", "name", "description", "hooks", "more"])
    for (const value of ["x", 5, null]) yield [[["graph", name], value]];
  yield [[["maxTurns"], EXAMPLE.checked.turnLimit.max]];
  yield [[["maxTurns"], 5]];

  const all = paths(EXAMPLE);
  for (const path of all) {
    yield [[path]];
    yield [[path, one(VALUES)]];
    yield [[path, structuredClone(at(one(all)))]];
    const below = at(path);
    if (Array.isArray(below)) yield [[[...path, below.length], structuredClone(one(below))]];
    else if (typeof below === "object" && below !== null) yield [[[...path, "extra"], one(VALUES)]];
  }
  // A step and what was checked of it, changed together.
  const steps = all.filter((path) => path.at(-2) === "nodes");
  const checked = all.filter((path) => path[0] === "checked" && path.length === 3);
  for (let i = 0; i < 400; i++) {
    const more = one(checked);
    yield [
      [one(steps), structuredClone(random() < 0.5 ? one(VALUES) : at(one(steps)))],
      one([[more], [more, structuredClone(at(one(checked)))]]),
    ];
  }
}

export default {
  refusal: {
    run,
    *cases({ random }) {
      for (const input of changes(random)) if (run(input).reason !== "its graph could not be read") yield { input };
    },
  },
};
