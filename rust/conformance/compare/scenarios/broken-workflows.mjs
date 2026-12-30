/** Workflow files that `serve` must refuse, and what it says is wrong with each. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const about = "workflow files with every kind of mistake in them";

const start = { type: "start" };
const done = { type: "end" };
/** A graph of `start`, `work` and `done`, in a line. */
const around = (work, more = {}) => ({
  start: "start",
  nodes: { start, work, done },
  edges: [
    { from: "start", to: "work" },
    { from: "work", to: "done" },
  ],
  ...more,
});
const agent = (more) => ({ type: "agent", agent: { role: "builder" }, prompt: "Work.", ...more });
const typed = (fields, more = {}) => ({ ...around({ type: "set", vars: {} }), inputSchema: { fields, ...more } });
const decision = (more) => ({
  type: "decision",
  source: { kind: "expression", expr: "'a'" },
  options: ["a", "b"],
  ...more,
});

/** Mistakes that only a look at the whole set shows: all of them are told of at once. */
const TOGETHER = {
  "no-start": { ...around(agent()), start: "nowhere" },
  "start-is-not-a-start": { ...around(agent()), start: "work" },
  "edge-to-nowhere": around(agent(), {
    edges: [
      { from: "start", to: "work" },
      { from: "work", to: "nowhere" },
      { from: "elsewhere", to: "done" },
    ],
  }),
  unreachable: around(agent(), { edges: [{ from: "start", to: "done" }] }),
  "no-end": { start: "start", nodes: { start, work: agent() }, edges: [{ from: "start", to: "work" }] },
  "from-the-end": around(agent(), {
    edges: [
      { from: "start", to: "work" },
      { from: "work", to: "done" },
      { from: "done", to: "work" },
    ],
  }),
  "back-to-the-start": around(agent(), {
    edges: [
      { from: "start", to: "work" },
      { from: "work", to: "start" },
    ],
  }),
  "bad-condition": around(agent(), {
    edges: [
      { from: "start", to: "work", when: "a ==" },
      { from: "work", to: "done", when: "((" },
    ],
  }),
  "no-prompt": around(agent({ prompt: undefined })),
  "two-prompts": around(agent({ template: "sdlc/design" })),
  "no-such-template": around(agent({ prompt: undefined, template: "no/such" })),
  "bad-template": around(agent({ prompt: "{{ a b }} {{#if}} {{/each}}" })),
  "no-such-role": around(agent({ agent: { role: "nobody" } })),
  "no-such-agent": around(agent({ agent: { id: "nobody" } })),
  "bad-expression": around({ type: "set", vars: { a: "=1 +", b: "=(", c: "={{ x }}", d: "=nosuch(1)" } }),
  "eval-only-step": around({ type: "custom:eval-given" }),
  "no-such-default": around(decision({ defaultOption: "c" })),
  "same-option-twice": around(decision({ options: ["a", "a"] })),
  "edge-for-no-option": {
    ...around(decision()),
    edges: [
      { from: "start", to: "work" },
      { from: "work", to: "done", when: "choice == 'c'" },
    ],
  },
  "option-without-edge": {
    ...around(decision()),
    edges: [
      { from: "start", to: "work" },
      { from: "work", to: "done", when: "choice == 'a'" },
    ],
  },
  "bad-auto": around({ type: "gate", question: "Go?", autoOption: "maybe", autoApproveWhen: "1 ==" }),
  "while-without-condition": around({ type: "loop", mode: "while", body: { workflow: "ai-sdlc" } }),
  "each-without-items": around({ type: "loop", mode: "forEach", body: { workflow: "ai-sdlc" } }),
  "no-such-body": around({ type: "loop", mode: "until", condition: "true", body: { workflow: "nowhere" } }),
  "bad-body": around({
    type: "loop",
    mode: "until",
    condition: "true",
    body: { graph: around(agent({ prompt: "" })) },
  }),
  "nothing-in-parallel": around({ type: "parallel" }),
  "both-in-parallel": around({
    type: "parallel",
    branches: { a: { workflow: "ai-sdlc" } },
    forEach: { items: "[1]", body: { workflow: "ai-sdlc" } },
  }),
  "each-without-body": around({ type: "parallel", forEach: { items: "[1]", key: "==" } }),
  "no-such-workflow": around({ type: "subworkflow", workflow: "nowhere", vars: { a: "=(" } }),
  "calls-itself": around({ type: "subworkflow", workflow: "calls-itself" }),
  "calls-a": around({ type: "subworkflow", workflow: "calls-b" }),
  "calls-b": around({ type: "subworkflow", workflow: "calls-a" }),
  "no-such-step": around({ type: "custom:nothing-of-the-kind", anything: 1 }),
  "watches-nothing": around(agent({ completion: { mode: "artifact-present" } })),
  "caps-without-the-driver": around(agent({ limits: { maxTurns: 1 } })),
  "forks-nothing": around(agent({ fork: { from: "nowhere" } })),
  "reviews-with-a-prompt": around(agent({ review: { target: "uncommitted-changes" } })),
  "runs-with-a-prompt": around(agent({ command: { run: ["ls"] } })),
  "answers-no-object": around(agent({ output: { schema: { type: "string" } } })),
  "secret-of-no-input": around(agent({ secretEnv: { TOKEN: "nothing" } })),
  "loops-for-ever": around(agent(), {
    edges: [
      { from: "start", to: "work" },
      { from: "work", to: "work" },
    ],
  }),
  "same-edge-twice": around(agent(), {
    edges: [
      { from: "start", to: "work" },
      { from: "work", to: "done" },
      { from: "work", to: "done" },
    ],
  }),
};

/** Mistakes that end the reading of their own file. */
const ALONE = {
  "is empty": "",
  "is a list": "- 1\n",
  "is not YAML": "id: [\n",
  "has a key twice": "id: twice\nid: twice\n",
  "is of two documents": "id: a\n---\nid: b\n",
  "has no id": { id: undefined, ...around(agent()) },
  "has a bad id": { id: "Not An Id", name: "Bad", ...around(agent()) },
  "has no name": { name: undefined, ...around(agent()) },
  "has a node of no kind": around({ type: "nothing" }),
  "has a node without a type": around({}),
  "has a node that is text": around("work"),
  "has a bad node name": { start: "a b", nodes: { "a b": start }, edges: [] },
  "has an edge without an end": around(agent(), { edges: [{ from: "start" }] }),
  "has a step for anybody": around(agent({ agent: {} })),
  "has a step with nobody to do it": around({ type: "agent", prompt: "Work." }),
  "has no options": around(decision({ options: [] })),
  "has an option of no use": around(decision({ options: [{ label: "A" }, 7] })),
  "has a source of no kind": around(decision({ source: { kind: "dice" } })),
  "has no attempts": around(agent({ maxAttempts: 0, completion: { maxFollowUps: -1 } })),
  "has caps of nothing": around(agent({ limits: {} })),
  "has an artifact without a path": around(agent({ produces: [{ kind: "note" }] })),
  "has a list for its variables": { ...around(agent()), vars: [1] },
  "has hooks that are text": { ...around(agent()), hooks: "none" },
  "has inputs of no type": typed({ a: { type: "date" }, b: { type: "string", nothing: 1 } }),
  "has bounds of another type": typed({
    a: { type: "string", minimum: 1, items: { type: "string" } },
    b: { type: "number", minLength: 1, properties: {} },
    c: { type: "array", enum: [1] },
  }),
  "has bounds the wrong way round": typed({
    a: { type: "string", minLength: 3, maxLength: 2, pattern: "(" },
    b: { type: "integer", minimum: 3, maximum: 2, enum: [1.5, "2"] },
    c: { type: "array", minItems: 3, maxItems: 2 },
  }),
  "has defaults that do not fit": typed({
    a: { type: "string", default: 1 },
    b: { type: "string", default: "long", maxLength: 2, sensitive: true },
    c: { type: "object", properties: { d: { type: "string", default: "x" }, e: { type: "secret" } } },
  }),
  "does with the unknown what it likes": typed({}, { unknown: "maybe" }),
  "names no end of quota": { ...around(agent()), usageLimits: { holdBelowPercentLeft: 0 } },
};

export async function session({ workspace, attempt }) {
  const here = ["--port", "0", "--cwd", workspace];
  const config = join(workspace, "orrery.config.yaml");
  const good = readFileSync(config, "utf8");
  const file = join(workspace, "broken.yaml");
  const withFiles = (pattern) =>
    writeFileSync(config, good.replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, pattern)}\n`));

  for (const [id, graph] of Object.entries(TOGETHER))
    writeFileSync(join(workspace, `together-${id}.yaml`), JSON.stringify({ id, name: id, ...graph }));
  withFiles("together-*.yaml");
  await attempt("serve with all the broken graphs", here);

  withFiles("broken.yaml");
  for (const [step, content] of Object.entries(ALONE)) {
    writeFileSync(
      file,
      typeof content === "string" ? content : JSON.stringify({ id: "broken", name: "B", ...content }),
    );
    await attempt(`serve where a workflow ${step}`, here);
  }
}
