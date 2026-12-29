/** Every kind of step a workflow may have, run to its end with the demo's scripted agent. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { rest } from "./runs-nodes.mjs";

export const about = "loops, branches, child runs, decisions, retries, permissions, timeouts and a restart";

const end = { type: "end", outcome: "success" };
const failed = { type: "end", outcome: "failure", message: "Went the wrong way." };
const start = { type: "start" };
/** Steps in a line, so that events have one possible order. */
const line = (nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  const edges = ids.slice(1).map((to, i) => ({ from: ids[i], to }));
  return { start: "start", nodes: { start, ...nodes, end }, edges };
};
const workflow = (id, graph, more = {}) => ({ id, name: `Steps ${id}`, version: "1", ...graph, ...more });
const written = (id, more = {}) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${id} for {{ run.id }}.`,
  produces: [{ kind: id, name: id, path: `.orrery/steps/{{ run.id }}/${id}.md` }],
  ...more,
});
const wordOf = { graph: line({ note: { type: "set", vars: { word: "=item", twice: "=index * 2" } } }) };

const WORKFLOWS = [
  workflow(
    "loops",
    line({
      each: { type: "loop", mode: "forEach", items: "vars.words", itemVar: "item", indexVar: "index", body: wordOf },
      until: {
        type: "loop",
        mode: "until",
        condition: "iteration >= 3",
        body: { graph: line({ count: { type: "set", vars: { count: "=iteration" } } }) },
      },
      nothing: { type: "loop", mode: "forEach", items: "[]", body: wordOf },
    }),
    { vars: { words: ["one", "two", "three"] } },
  ),
  workflow(
    "endless",
    line({
      forever: { type: "loop", mode: "while", condition: "true", maxIterations: 2, body: wordOf },
    }),
  ),
  workflow(
    "breaks",
    line({
      goes: { type: "loop", mode: "forEach", items: "[1, 2]", breakOnFailure: false, body: { workflow: "fails" } },
      stops: { type: "loop", mode: "forEach", items: "[1, 2]", body: { workflow: "fails" } },
    }),
  ),
  workflow("fails", { start: "start", nodes: { start, failed }, edges: [{ from: "start", to: "failed" }] }),
  workflow(
    "branches",
    line({
      named: {
        type: "parallel",
        concurrency: 1,
        branches: {
          left: { graph: line({ left: { type: "set", vars: { side: "left" } } }) },
          right: { graph: line({ right: written("branch-note") }) },
        },
      },
      items: {
        type: "parallel",
        concurrency: 1,
        forEach: {
          items: "vars.items",
          key: "item.key",
          dependsOn: "item.after",
          body: { graph: line({ note: { type: "set", vars: { key: "=item.key" } } }) },
        },
      },
      any: {
        type: "parallel",
        concurrency: 1,
        join: "any",
        branches: { bad: { workflow: "fails" }, good: wordOf, late: wordOf },
      },
    }),
    {
      vars: {
        items: [
          { key: "b", after: ["a"] },
          { key: "a", after: [] },
          { key: "c", after: ["a", "b"] },
        ],
      },
    },
  ),
  workflow(
    "cycle",
    line({
      items: {
        type: "parallel",
        concurrency: 1,
        forEach: { items: "['a', 'b']", key: "item", dependsOn: "item == 'a' ? 'b' : 'a'", body: wordOf },
      },
    }),
  ),
  workflow(
    "all-or-nothing",
    line({
      all: {
        type: "parallel",
        concurrency: 1,
        branches: { good: wordOf, bad: { workflow: "fails" }, never: wordOf },
      },
    }),
  ),
  workflow(
    "parent",
    line({
      child: { type: "subworkflow", workflow: "child", vars: { topic: "=vars.topic", fixed: [1, "two"] } },
      after: { type: "set", vars: { seen: "=steps.child.status" } },
    }),
    { vars: { topic: "gulls" } },
  ),
  workflow(
    "child",
    line({
      write: written("child-note", { vars: { shout: "=vars.topic + '!'" }, prompt: "Write about {{ vars.shout }}." }),
      review: written("child-review", {
        inputs: [{ name: "child-note" }],
        prompt: "Review {{ artifacts.child-note.path }}.",
      }),
    }),
  ),
  workflow("decisions", {
    start: "start",
    nodes: {
      start,
      review: written("verdict"),
      read: {
        type: "decision",
        source: { kind: "artifact", artifact: "verdict", field: "deep.choice" },
        options: ["yes", "no"],
      },
      asked: {
        type: "decision",
        source: { kind: "agent", agent: { role: "reviewer" }, prompt: "Yes or no?" },
        options: ["yes", "no"],
        defaultOption: "no",
      },
      person: { type: "decision", source: { kind: "human", question: "Which of them?" }, options: ["yes", "no"] },
      auto: { type: "gate", question: "Go on?", autoApproveWhen: "vars.sure", autoOption: "reject" },
      end,
      failed,
    },
    edges: [
      { from: "start", to: "review" },
      { from: "review", to: "read" },
      { from: "read", to: "asked", when: "choice == 'yes'" },
      { from: "read", to: "failed" },
      { from: "asked", to: "person" },
      { from: "person", to: "auto", when: "choice == 'yes'" },
      { from: "person", to: "failed", when: "choice == 'no'" },
      { from: "auto", to: "end" },
    ],
    vars: { sure: true },
  }),
  workflow("nowhere", {
    start: "start",
    nodes: {
      start,
      which: { type: "decision", source: { kind: "expression", expr: "'maybe'" }, options: ["yes"] },
      end,
    },
    edges: [
      { from: "start", to: "which" },
      { from: "which", to: "end", when: "choice == 'yes'" },
    ],
  }),
  workflow(
    "retries",
    line({
      late: written("late-note", { completion: { maxFollowUps: 2, maxAttempts: 2 } }),
      broken: written("broken-note", {
        produces: [
          {
            kind: "broken-note",
            name: "broken",
            path: ".orrery/steps/{{ run.id }}/broken.md",
            validate: {
              requiredFields: ["verdict", "by.whom"],
              fieldValues: { verdict: ["yes", "no"] },
              minBodyLength: 12,
            },
          },
        ],
        completion: { maxFollowUps: 3 },
      }),
    }),
  ),
  workflow("missing", line({ gone: written("gone-note", { completion: { maxFollowUps: 0 } }) })),
  workflow("refusal", line({ no: written("refused-note") })),
  workflow(
    "permission",
    line({
      ask: written("asked-note", { produces: [{ kind: "asked-note", name: "asked", path: "asked/{{ run.id }}.md" }] }),
    }),
  ),
  workflow("question", line({ ask: written("question-note") })),
  workflow("slow", line({ hangs: written("hanging-note", { completion: { timeoutMs: 1500 } }) })),
  workflow("broken-template", line({ write: written("note", { prompt: "Write {{ vars.never.said }}." }) })),
  workflow("broken-expression", line({ sum: { type: "set", vars: { sum: "=vars.nothing.at.all" } } })),
  workflow("long", line({ works: written("long-note") })),
  workflow(
    "waits",
    line({
      before: written("before-note"),
      ask: { type: "gate", question: "Still there?" },
      after: written("after-note", { inputs: [{ name: "before-note" }] }),
    }),
  ),
];

const PLAYBOOK = {
  "branch-note": [{ body: "A branch's note, number {n}." }],
  verdict: [{ data: { deep: { choice: "yes" } }, body: "Yes." }],
  decision: [{ data: { choice: "no", rationale: "Not today." }, body: "No." }],
  "late-note": [{ skip: true, say: "Nothing yet." }, { skip: true }, { body: "Here it is." }],
  "broken-note": [
    { content: "---\nverdict: [\n---\nNot even YAML." },
    { data: { verdict: "perhaps" }, body: "Short." },
    { data: { verdict: "yes", by: { whom: "" } }, body: "Long enough at last." },
    { data: { verdict: "yes", by: { whom: "me" } }, body: "Long enough at last." },
  ],
  "gone-note": [{ skip: true }],
  "refused-note": [{ skip: true, stopReason: "refusal" }],
  "asked-note": [{ askPermission: true, body: "After asking." }],
  "question-note": [
    {
      elicit: {
        message: "Which color?",
        requestedSchema: { type: "object", properties: { color: { type: "string" } }, required: ["color"] },
      },
      body: "The answer was {answer}.",
    },
  ],
  "long-note": [{ delayMs: 20_000 }],
  "hanging-note": [{ hang: true }],
};

export function prepare(workspace) {
  const files = WORKFLOWS.map((definition) => {
    const file = join(workspace, `steps-${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n")
      .replace(/cancelGraceMs: \d+/, "cancelGraceMs: 300")
      .replace(/^ {4}permissions:\n/m, "    permissions:\n      default: ask\n"),
  );
  const playbook = join(workspace, "demo-playbook.yaml");
  const kinds = Object.entries(PLAYBOOK).map(([kind, entries]) => `  ${kind}: ${JSON.stringify(entries)}\n`);
  writeFileSync(playbook, readFileSync(playbook, "utf8").replace(/^kinds:\n/m, `kinds:\n${kinds.join("")}`));
}

/** The answer to the scripted agent's form (`encodeElicitationAnswer`). */
const FORM = JSON.stringify({ action: "accept", content: { color: "green" } });
const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

/**
 * Whether a run gets to its question. In a store in SQLite an agent's decision has no folder for its answer, because
 * a file stands where `.orrery/runs` was: there the run fails before it asks.
 */
export async function asks({ call }, runId) {
  const asked = ({ steps }) =>
    steps.some(({ status, waitingOn }) => status === "waiting" && waitingOn === "human-input");
  const end = Date.now() + 60_000;
  for (;;) {
    const { result } = await call("runs.get", { runId }, { quiet: true });
    if (settled(result) || asked(result) || Date.now() > end) return !settled(result);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

export async function session({ start: serve }) {
  let daemon = await serve();
  const begin = async (workflowId, vars = {}) => {
    const idempotencyKey = `steps-${workflowId}`;
    return (await daemon.call("runs.admit", { workflowId, vars, idempotencyKey })).result?.runId;
  };
  const story = async (runId, { log = true } = {}) => {
    await daemon.until("runs.get", { runId }, settled);
    if (log) await daemon.call("runs.events", { runId });
    await daemon.call("artifacts.list", { runId });
  };
  /** Answer the question that the run asks now, with each of `options` until one is taken. */
  const answer = async (runId, ...options) => {
    const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    const [{ id: requestId, live }] = result.inputs;
    for (const option of options)
      await daemon.call("inputs.answer", { requestId, ...(live && { live: live.target }), ...option });
  };

  for (const { id } of WORKFLOWS) {
    if (["child", "waits", "slow", "long"].includes(id)) continue;
    const runId = await begin(id);
    if (!runId) continue;
    if (id === "decisions" && (await asks(daemon, runId))) await answer(runId, { optionId: "yes" });
    if (id === "permission") await answer(runId, { optionId: "allow" });
    if (id === "question") await answer(runId, { optionId: "not a form" }, { optionId: FORM });
    // The order of a live question among the agent's updates is not fixed: the file is compared without it.
    await story(runId, { log: id !== "permission" && id !== "question" });
  }

  // A daemon that ends while a run waits for a person leaves the run to the next one.
  const waits = await begin("waits");
  await daemon.until("inputs.list", { runId: waits }, ({ inputs }) => inputs.length > 0);
  await rest(daemon, waits);
  await daemon.stop("SIGKILL");
  daemon = await serve();
  await daemon.call("runs.get", { runId: waits });
  await daemon.call("runs.recovery", { runId: waits });
  await answer(waits, { optionId: "approve" });
  await daemon.call("runs.resume", { runId: waits });
  await story(waits);

  // Cancelled while its agent works, and then asked to go on.
  const cancelled = await begin("long");
  await daemon.until("runs.get", { runId: cancelled }, ({ steps }) =>
    steps.some(({ nodeId, status }) => nodeId === "works" && status === "waiting"),
  );
  await daemon.call("runs.cancel", { runId: cancelled, reason: "Enough." });
  await story(cancelled);
  await daemon.call("runs.resume", { runId: cancelled });
  await daemon.call("runs.recovery", { runId: cancelled });

  // Last, for the agent dies with the lock on its playbook's state.
  await story(await begin("slow"));
  await daemon.call("runs.list", { limit: 50 });
  await daemon.stop();
}
