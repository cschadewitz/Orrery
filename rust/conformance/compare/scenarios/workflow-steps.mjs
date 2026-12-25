/** Every kind of step a workflow can have, and how each fails, one branch at a time. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { asks } from "./steps.mjs";

export const about = "loops, branches, decisions, retries and sub-workflows, and what fails in them";

const note = (name, more = {}) => ({ kind: "note", name, path: `steps/${name}.md`, ...more });
const agent = (prompt, produces, more = {}) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt,
  produces,
  ...more,
});
/** A line of nodes from `start` to `done`. */
const line = (nodes, more = {}) => {
  const names = ["start", ...Object.keys(nodes), "done"];
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...nodes, done: { type: "end", ...more } },
    edges: names.slice(1).map((to, i) => ({ from: names[i], to })),
  };
};
const set = (vars) => ({ type: "set", vars });

const WORKFLOWS = {
  loops: line({
    begin: set({ n: 0, mixed: ["a", { deep: [1, 2] }] }),
    count: {
      type: "loop",
      mode: "while",
      condition: "iteration < 2",
      body: { graph: line({ add: set({ n: "=vars.n + vars.iteration + 1" }) }) },
    },
    until: {
      type: "loop",
      mode: "until",
      condition: "child.run.vars.m >= 2",
      indexVar: "round",
      maxIterations: 4,
      body: { graph: line({ add: set({ m: "=vars.round + 1" }) }) },
    },
    each: {
      type: "loop",
      mode: "forEach",
      items: "vars.mixed",
      itemVar: "it",
      body: { graph: line({ keep: set({ last: "=vars.it", at: "=vars.index" }) }) },
    },
    none: { type: "loop", mode: "forEach", items: "[]", body: { graph: line({}) } },
    all: set({ sum: "=vars.n + 1", kept: "=vars.mixed[1].deep", text: "{{ vars.n }} of {{ len(vars.mixed) }}" }),
  }),
  "loop-too-long": line({
    ever: { type: "loop", mode: "while", condition: "true", maxIterations: 2, body: { graph: line({}) } },
    after: set({ came: "=true" }),
  }),
  "loop-not-a-list": line({
    each: { type: "loop", mode: "forEach", items: "vars.nothing", body: { graph: line({}) } },
  }),
  "loop-breaks": line({
    each: {
      type: "loop",
      mode: "forEach",
      items: "[1, 2, 3]",
      body: {
        graph: {
          start: "start",
          nodes: {
            start: { type: "start" },
            good: { type: "end" },
            bad: { type: "end", outcome: "failure", message: "Two is {{ vars.item }} too many." },
          },
          edges: [
            { from: "start", to: "bad", when: "vars.item == 2" },
            { from: "start", to: "good" },
          ],
        },
      },
    },
  }),
  branches: line({
    both: {
      type: "parallel",
      concurrency: 1,
      branches: {
        left: { graph: line({ mark: set({ side: "left" }) }) },
        right: {
          graph: line({ mark: set({ side: "right" }), write: agent("Write the right side.", [note("right")]) }),
        },
      },
    },
    list: set({ pieces: [{ id: "c", needs: ["a", "b"] }, { id: "b", needs: "a" }, { id: "a" }] }),
    ordered: {
      type: "parallel",
      concurrency: 1,
      forEach: {
        items: "vars.pieces",
        key: "item.id",
        dependsOn: "item.needs",
        body: { graph: line({ mark: set({ done: "=vars.item.id" }) }) },
      },
    },
    any: {
      type: "parallel",
      concurrency: 1,
      join: "any",
      branches: {
        first: { graph: line({}, { outcome: "failure", message: "Not this one." }) },
        second: { graph: line({}) },
        third: { graph: line({}) },
      },
    },
    after: set({ results: "=steps" }),
  }),
  "branches-fail": line({
    both: {
      type: "parallel",
      concurrency: 1,
      branches: {
        first: { graph: line({}, { outcome: "failure", message: "The first fails." }) },
        second: { graph: line({}) },
      },
    },
  }),
  "branches-all-run": line({
    both: {
      type: "parallel",
      concurrency: 1,
      failFast: false,
      branches: {
        first: { graph: line({}, { outcome: "failure", message: "The first fails." }) },
        second: { graph: line({ mark: set({ second: true }) }) },
      },
    },
  }),
  "branches-circle": line({
    list: set({
      pieces: [
        { id: "a", needs: "b" },
        { id: "b", needs: "a" },
        { id: "c", needs: "nobody" },
      ],
    }),
    circle: {
      type: "parallel",
      concurrency: 1,
      forEach: {
        items: "vars.pieces",
        key: "item.id",
        dependsOn: "item.needs",
        body: { graph: line({}) },
      },
    },
  }),
  "branches-same-key": line({
    twice: {
      type: "parallel",
      concurrency: 1,
      forEach: { items: "[1, 1]", key: "'k' + item", body: { graph: line({}) } },
    },
  }),
  calls: line({
    call: { type: "subworkflow", workflow: "corrected", vars: { n: 1, given: "=1 + 1" } },
    named: { type: "loop", mode: "forEach", items: "[1]", body: { workflow: "no-way-on" }, breakOnFailure: false },
  }),
  "calls-one-that-fails": line({ call: { type: "subworkflow", workflow: "loop-breaks" } }),
  decisions: {
    start: "start",
    nodes: {
      start: { type: "start" },
      asked: agent("Give a verdict.", [{ kind: "verdict", name: "verdict", path: ".orrery/steps/verdict.md" }]),
      read: {
        type: "decision",
        source: { kind: "artifact", artifact: "verdict", field: "answers.colour" },
        options: ["red", { id: "blue", label: "Blue", consequence: "It is blue." }],
      },
      "by-agent": {
        type: "decision",
        source: { kind: "agent", agent: { role: "reviewer" }, prompt: "Choose one of the options." },
        options: ["left", "right"],
      },
      "by-person": {
        type: "decision",
        source: { kind: "human", question: "Which, {{ request.title }}?" },
        options: [{ id: "approve", label: "Yes", consequence: "It goes on.", destructive: true }, "no"],
      },
      fallback: {
        type: "decision",
        source: { kind: "expression", expr: "'neither'" },
        options: ["one", "two"],
        defaultOption: "two",
      },
      truth: { type: "decision", source: { kind: "expression", expr: "1 < 2" }, options: ["true", "false"] },
      gate: {
        type: "gate",
        question: "Go on with {{ vars.nothing }}?",
        autoApproveWhen: "choice == 'true'",
        autoOption: "reject",
      },
      done: { type: "end" },
      wrong: { type: "end", outcome: "failure", message: "Went the wrong way." },
    },
    edges: [
      { from: "start", to: "asked" },
      { from: "asked", to: "read" },
      { from: "read", to: "by-agent", when: "choice == 'blue'", label: "blue" },
      { from: "read", to: "wrong" },
      { from: "by-agent", to: "by-person", when: "choice == 'right'" },
      { from: "by-agent", to: "wrong" },
      { from: "by-person", to: "fallback" },
      { from: "fallback", to: "truth", when: "choice == 'two'" },
      { from: "fallback", to: "wrong" },
      { from: "truth", to: "gate" },
      { from: "gate", to: "done", when: "choice == 'reject'" },
      { from: "gate", to: "wrong" },
    ],
  },
  "no-such-option": line({
    pick: { type: "decision", source: { kind: "expression", expr: "'neither'" }, options: ["one", "two"] },
  }),
  "no-way-on": {
    start: "start",
    nodes: { start: { type: "start" }, pick: set({ a: 1 }), done: { type: "end" } },
    edges: [
      { from: "start", to: "pick" },
      { from: "pick", to: "done", when: "vars.a == 2" },
    ],
  },
  "bad-expression": line({ work: set({ a: "=vars.a.b.c", b: "=nosuch(1)" }) }),
  matrix: line({
    fill: agent("Fill in the matrix.", [
      { kind: "decision-matrix", name: "decisionMatrix", path: ".orrery/steps/matrix.md" },
    ]),
    choose: { type: "decision", source: { kind: "matrix" }, options: ["cookie", "redis"] },
  }),
  corrected: line({
    flaky: agent("Write the note, at the second try.", [
      { kind: "flaky", name: "flaky", path: ".orrery/steps/flaky.md", validate: { requiredFields: ["status"] } },
    ]),
  }),
  "never-right": line({
    wrong: agent(
      "Write what never fits.",
      [
        {
          kind: "wrong",
          name: "wrong",
          path: ".orrery/steps/wrong.md",
          validate: { requiredFields: ["status", "risk"], minBodyLength: 400 },
        },
      ],
      { completion: { maxFollowUps: 1, maxAttempts: 2 } },
    ),
  }),
  missing: line({
    absent: agent("Write nothing.", [{ kind: "absent", name: "absent", path: ".orrery/steps/absent.md" }], {
      completion: { maxFollowUps: 0 },
    }),
  }),
  optional: line({
    absent: agent("Write nothing.", [
      { kind: "absent", name: "absent", path: ".orrery/steps/optional.md", required: false },
      note("present"),
    ]),
    reads: agent("Read it: {{ inputs.kept.body }} {{ inputs.absent.path }}", [note("reads")], {
      inputs: [
        { name: "present", as: "kept" },
        { name: "absent", required: false },
      ],
      vars: { more: "=1 + 1", plain: "text" },
    }),
  }),
  "input-missing": line({ reads: agent("Read it.", [note("reads")], { inputs: [{ name: "nowhere" }] }) }),
  refused: line({ write: agent("Refuse.", [{ kind: "refusal", path: ".orrery/steps/refusal.md" }]) }),
  outside: line({ write: agent("Write.", [note("out", { path: "../outside.md" })]) }),
};

/**
 * None asks for permission: the run's own writes and the note of what was decided wait for the same lock,
 * each a random while, so where the note falls, and whether it comes before the run ends, is chance.
 */
const KINDS = {
  note: [{ data: { status: "done" }, body: "A note, {n}, at {path}." }],
  verdict: [{ data: { answers: { colour: "blue" } }, body: "Blue." }],
  decision: [{ data: { choice: "right" }, body: "Right it is." }],
  flaky: [{ body: "No status yet." }, { data: { status: "done" }, body: "Now with one.", say: "I forgot it." }],
  wrong: [{ data: { status: "done" }, body: "Too short." }],
  absent: [{ skip: true }],
  refusal: [{ skip: true, stopReason: "refusal" }],
};

export function prepare(workspace) {
  for (const [id, graph] of Object.entries(WORKFLOWS))
    writeFileSync(
      join(workspace, `steps-${id}.yaml`),
      JSON.stringify({ id, name: `Steps: ${id}`, version: "1", ...graph }, undefined, 2),
    );
  const playbook = join(workspace, "demo-playbook.yaml");
  // YAML reads JSON, and the last of two equal keys would be an error: these kinds are not the demo's.
  const kinds = Object.entries(KINDS).map(([kind, entries]) => `  ${kind}: ${JSON.stringify(entries)}\n`);
  writeFileSync(playbook, readFileSync(playbook, "utf8").replace(/^kinds:\n/m, `kinds:\n${kinds.join("")}`));
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "steps-*.yaml")}\n`),
  );
}

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function run(daemon) {
  const { call, must, until } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("workflows.list", {});
  const of = async (runId) => {
    await call("runs.get", { runId, operations: true });
    await call("runs.events", { runId });
  };
  for (const workflowId of Object.keys(WORKFLOWS)) {
    await call("workflows.get", { id: workflowId });
    const answer = await call("requests.submit", { title: `Steps ${workflowId}`, body: "", workflowId });
    if (!answer.ok) continue;
    const { runId } = answer.result;
    if (workflowId === "decisions" && (await asks(daemon, runId))) {
      const { inputs } = (await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0)).result;
      await call("inputs.answer", { requestId: inputs[0].id, optionId: "approve" });
    }
    await until("runs.get", { runId }, settled, 20_000);
    await of(runId);
    await call("artifacts.list", { runId });
    // Children of children too, each after its parent.
    const { runs } = await must("runs.list", { limit: 100 });
    const parents = [runId];
    for (const parent of parents)
      for (const child of runs.filter(({ parentRunId }) => parentRunId === parent)) {
        parents.push(child.id);
        await of(child.id);
      }
  }
}
