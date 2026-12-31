// Workflow files: what the schema makes of one, what the checks find in it, its revision, and the
// definitions inside it. A case is a file and what to change in it, so that it stays short.
import { readFileSync } from "node:fs";
import {
  OrreryError,
  parseWorkflow,
  retryBudget,
  parseWorkflowDocument,
  toMermaid,
  validateWorkflow,
  validateWorkflowInputs,
  WorkflowDefinitionSchema,
} from "@orrery/core";
import { inlineWorkflowDefinition, workflowRevision } from "../../../packages/engine/src/orchestrator.js";
import { mermaidIds, mermaidText, mermaidTitle } from "../../../packages/core/src/util/mermaid-text.js";
import { edited, paths } from "./edits.mjs";

const root = new URL("../../../", import.meta.url);
const EVERY = "rust/vectors/core/workflow-every.yaml";
const SHIPPED = ["address-feedback", "ai-sdlc", "memory-consolidate", "plan-resume", "program"].map(
  (id) => `workflows/${id}.yaml`,
);
const documents = new Map(
  [EVERY, ...SHIPPED].map((file) => [file, parseWorkflowDocument(readFileSync(new URL(file, root), "utf8"), file)]),
);

const definition = ({ file, edits }) => {
  const parsed = WorkflowDefinitionSchema.safeParse(edited(documents.get(file), edits));
  if (parsed.success) return parsed.data;
  throw new OrreryError("WORKFLOW_INVALID", "refused", {
    issues: parsed.error.issues.map((i) => ({ path: i.path.join("."), message: i.message })),
  });
};

/**
 * Whether the schema itself breaks on a value (`Cannot use 'in' operator …`, an invalid pattern that is then used):
 * Rust refuses such a value in words instead.
 */
const breaks = (parse) => {
  try {
    parse();
  } catch (e) {
    return !(e instanceof OrreryError) && (e instanceof TypeError || e instanceof SyntaxError);
  }
  return false;
};

const context = (known) =>
  known && {
    hasWorkflow: (id) => known.workflows.includes(id),
    hasTemplate: (id) => known.templates.includes(id),
    hasAgent: (agent) => known.agents.includes(typeof agent === "string" ? agent : (agent.id ?? agent.role)),
  };

/** A workflow that is only its launch inputs. */
const declared = ({ vars, schema }) => {
  const parsed = WorkflowDefinitionSchema.safeParse({
    id: "a",
    name: "a",
    start: "s",
    nodes: { s: { type: "start" } },
    vars,
    inputSchema: schema,
  });
  if (!parsed.success) throw new Error(parsed.error.message);
  return parsed.data;
};

const nodes = (...path) => ["nodes", ...path];

/** One change at a time, each with something for the checks to say. */
const CHANGES = [
  [["start"], "missing"],
  [["start"], "plan"],
  [nodes("second"), { type: "start" }],
  [nodes("end")],
  [["edges", 0, "to"], "nowhere"],
  [["edges", 0, "from"], "nowhere"],
  [["edges", 0, "when"], "1 +"],
  [["edges", 0, "when"], ""],
  [["edges", 0, "to"], "start"],
  [["edges", 0], { from: "end", to: "plan" }],
  [["edges", 5, "when"]],
  [["edges", 1], { from: "start", to: "end" }],
  [["edges"]],
  [nodes("plan", "template"), "sdlc/plan"],
  [nodes("plan", "prompt")],
  [nodes("plan", "prompt"), "{{#if}}"],
  [nodes("plan", "prompt"), ""],
  [nodes("typed", "template"), "unknown/template"],
  [nodes("plan", "agent"), "stranger"],
  [nodes("plan", "agent"), { role: "stranger" }],
  [nodes("plan", "secretEnv"), { API_KEY: "title", OTHER: "none" }],
  [nodes("plan", "secretEnv"), { "not a name": "key" }],
  [nodes("plan", "inputs"), [{ fromNode: "nobody" }, {}]],
  [nodes("plan", "produces", 0, "path"), "{{"],
  [nodes("plan", "produces", 0, "required"), false],
  [nodes("plan", "limits"), {}],
  [nodes("plan", "limits"), { maxTurns: 0, more: 1 }],
  [nodes("plan", "collaboration"), { group: "team", can: ["send"] }],
  [nodes("typed", "fork", "from"), "nobody"],
  [nodes("typed", "fork", "from"), "typed"],
  [nodes("typed", "fork", "from"), "start"],
  [nodes("typed", "subagents", 1), { role: "tester", description: "Again", prompt: "Test" }],
  [nodes("typed", "subagents", 0, "role"), "-no"],
  [nodes("typed", "output"), { schema: { type: "array" } }],
  [nodes("check", "prompt"), "Look"],
  [nodes("check", "inputs"), [{ kind: "plan" }]],
  [nodes("check", "produces"), [{ kind: "plan", path: "p" }]],
  [nodes("check", "completion"), { mode: "artifact-present" }],
  [nodes("check", "command"), { run: ["ls"] }],
  [nodes("command", "template"), "sdlc/plan"],
  [nodes("command", "inputs"), [{ kind: "plan" }]],
  [nodes("command", "produces"), [{ kind: "plan", path: "p" }]],
  [nodes("command", "completion"), { mode: "artifact-present" }],
  [nodes("command", "command", "run"), [""]],
  [nodes("pick", "source", "expr"), "vars."],
  [nodes("pick", "defaultOption"), "maybe"],
  [nodes("pick", "options"), []],
  [nodes("asked", "source", "prompt")],
  [nodes("asked", "source", "agent"), "stranger"],
  [nodes("asked", "source", "template"), "sdlc/plan"],
  [nodes("gate", "autoOption"), "maybe"],
  [nodes("gate", "autoApproveWhen"), "=="],
  [nodes("gate", "options"), ["yes"]],
  [nodes("assign", "vars"), { bad: "=1 +", "=": "=", fine: "==" }],
  [nodes("loop", "condition")],
  [nodes("loop", "condition"), "("],
  [nodes("loop", "mode"), "forEach"],
  [nodes("loop", "body"), { workflow: "stranger" }],
  [nodes("loop", "body", "graph", "nodes", "work", "prompt")],
  [nodes("loop", "body", "graph", "nodes", "work", "hooks"), []],
  [nodes("every", "items")],
  [nodes("every", "items"), "a b"],
  [nodes("fan", "forEach"), { items: "vars.items" }],
  [nodes("fan", "branches")],
  [nodes("fan", "branches", "one", "workflow"), "stranger"],
  [nodes("items", "forEach", "key")],
  [nodes("items", "forEach", "workItemId"), "item."],
  [nodes("items", "forEach", "body")],
  [nodes("child", "workflow"), "stranger"],
  [nodes("child", "vars", "n"), "=1 +"],
  [nodes("plugin", "type"), "custom:"],
  [nodes("plugin", "maxAttempts"), "2"],
  [nodes("plan", "hooks"), []],
  [nodes("plan", "hooks"), {}],
  [["hooks"], []],
  [["hooks"], "none"],
  [["capabilities", "hooks"], true],
  [["capabilities", "hooks"], false],
  [["capabilities", "mcpServers", "available"], ["x"]],
  [["usageLimits", "holdBelowPercentLeft"], 0],
  [["inputSchema", "fields", "count", "default"], 9],
  [["inputSchema", "fields", "title", "pattern"], "("],
  [["id"], "Not An Id"],
  [["version"], 7],
  [nodes("a b"), { type: "end" }],
  [nodes("10"), { type: "end" }],
  [
    nodes("gate", "revision"),
    {
      actionId: "reject",
      destinationNodeId: "plan",
      payload: { kind: "text", maxBytes: 10 },
      composition: "replace-revision-slot",
    },
  ],
];

const KNOWN = {
  workflows: ["child", "ai-sdlc", "program"],
  templates: ["sdlc/plan"],
  agents: ["claude", "codex", "planner"],
};

export default {
  check: {
    run: ({ known, ...from }) => {
      const def = definition(from);
      return { revision: workflowRevision(def), ...validateWorkflow(def, context(known) ?? {}) };
    },
    *cases({ random }) {
      for (const file of documents.keys()) {
        yield { input: { file } };
        yield { input: { file, known: KNOWN } };
      }
      for (const change of CHANGES) yield { input: { file: EVERY, edits: [change], known: KNOWN } };
      const all = paths(documents.get(EVERY));
      const pick = (list) => list[Math.floor(random() * list.length)];
      const values = [null, true, 0, -1, 1.5, "", "x", "=1 +", "child", "plan", [], ["x"], {}, { type: "end" }];
      const change = () => {
        const path = pick(all);
        if (random() < 0.35) return [path];
        return random() < 0.7
          ? [path, pick(values)]
          : [path, pick(all).reduce((node, key) => node[key], documents.get(EVERY))];
      };
      for (let i = 0; i < 500; i++) {
        const input = {
          file: EVERY,
          edits: Array.from({ length: random() < 0.7 ? 1 : 2 }, change),
          ...(random() < 0.5 ? { known: KNOWN } : {}),
        };
        if (!breaks(() => definition(input))) yield { input };
      }
    },
  },
  mermaid: {
    run: ({ title, ...from }) => toMermaid(definition(from), title),
    *cases() {
      for (const file of documents.keys()) yield { input: { file } };
      yield { input: { file: EVERY, title: "Every: node" } };
    },
  },
  inline: {
    run: ({ id, ...from }) => {
      const def = inlineWorkflowDefinition(definition(from), id);
      return { definition: def, revision: workflowRevision(def) };
    },
    *cases() {
      for (const id of [
        "every",
        "every::loop",
        "every::fan::two",
        "every::fan::one",
        "every::fan::nobody",
        "every::fan",
        "every::every",
        "every::items",
        "every::plan",
        "every::nobody",
        "every::loop::each",
      ])
        yield { input: { file: EVERY, id } };
    },
  },
  text: {
    run: ({ text, source }) => parseWorkflow(text, source).id,
    *cases() {
      yield { input: { text: "id: a\nname: a\nstart: s\nnodes: { s: { type: start }, e: { type: end } }" } };
      yield { input: { text: "id: [", source: "broken.yaml" } };
      yield { input: { text: "{", source: "broken.json" } };
      yield { input: { text: '{ "id": "a" }', source: "short.json" } };
      yield { input: { text: "", source: "empty.yaml" } };
      yield { input: { text: "- a\n- b", source: "list.yaml" } };
      yield { input: { text: "id: a\nid: b", source: "twice.yaml" } };
    },
  },
  // The digest of a file whose variables JSON has no form for.
  digest: {
    run: (vars) =>
      workflowRevision(parseWorkflow(`{ id: a, name: a, start: s, nodes: { s: { type: end } }, vars: { ${vars} } }`)),
    *cases() {
      const odd = [".nan", ".inf", "-.inf", "!!timestamp 2024-01-01", "!!set {a, b}", "!!omap [a: 1]", "!!set {}"];
      for (const value of ["{}", "null", "[]", ...odd]) yield { input: `d: ${value}` };
      for (const value of odd) yield { input: `d: [${value}, { e: ${value} }]` };
    },
  },
  // How often a node runs that keeps failing, up to 9 times: a custom node's own `maxAttempts` is not checked.
  attempts: {
    run: (fields) => {
      const text = `{ id: a, name: a, start: s, nodes: { s: { type: "custom:x", ${fields} } } }`;
      const node = parseWorkflow(text).nodes.s;
      let attempt = 1;
      while (attempt < 9 && attempt < retryBudget(node)) attempt++;
      return attempt;
    },
    *cases() {
      for (const value of [
        "3",
        "2.5",
        "'3'",
        "' 2.1 '",
        "'x'",
        "''",
        "0",
        "-1",
        "1e30",
        "true",
        "null",
        ".inf",
        ".nan",
        "{}",
      ])
        yield { input: `completion: { maxAttempts: ${value} }` };
      yield { input: "completion: { maxAttempts: 5 }, maxAttempts: 2" };
      yield { input: "completion: { maxAttempts: 5 }, maxAttempts: null" };
      for (const fields of ["completion: {}", "completion: null", "completion: 4", "other: 1"]) yield { input: fields };
    },
  },
  // Text that people wrote, in a diagram; also text with half of a surrogate pair.
  "mermaid-text": {
    run: (text) => ({ label: mermaidText(text), id: mermaidIds([text])(text), title: mermaidTitle(text) }),
    cases: [
      ...[
        "a",
        "",
        "end",
        "a b",
        "a-b",
        "a--b",
        'say "hi" #1;',
        "a\r\nb\rc\n\nd",
        "\u00e9t\u00e9 \u0663",
        "a\u0000\u007f",
      ],
      ...["\u{1f600}", "\u{1f600}b", "\ud83d", "\ude00", "a\ud83d b", "\ude00\ud83d", "\u{20000}", "x\ud83d\n\ude00"],
      ...["\u{10f7ff}", "\ue000", "\u088f \ua7ce"],
    ].map((input) => ({ name: JSON.stringify(input), input })),
  },
  inputs: {
    run: ({ supplied, ...from }) => validateWorkflowInputs(declared(from), supplied),
    *cases({ random }) {
      const pick = (list) => list[Math.floor(random() * list.length)];
      const maybe = (key, make, chance = 0.3) => (random() < chance ? { [key]: make() } : {});
      const values = [
        ...[null, true, false, 0, 1, 2, 2.5, -3, 1e21, "", "a", "A1", "\u{1f600}\u{1f600}", "secret"],
        ...[[], ["a"], ["a", 1], ["a", "a", "b"], {}, { a: 1 }, { a: "x", b: { a: 2 } }],
      ];
      const declaration = (depth) => {
        const type = pick(["string", "secret", "integer", "number", "boolean", "array", "object"]);
        const kind = {
          string: () => ({
            ...maybe("minLength", () => pick([0, 1, 3])),
            ...maybe("maxLength", () => pick([1, 2, 5])),
            ...maybe("pattern", () => pick(["^[A-Z]", "a", "(", "^\\p{L}+$"])),
            ...maybe("enum", () => pick([["a", "A1"], ["b"], [1], ["a", null]])),
          }),
          secret: () => ({}),
          integer: () => ({
            ...maybe("minimum", () => pick([0, 2, 1.5])),
            ...maybe("maximum", () => pick([1, 2, 10])),
            ...maybe("enum", () => pick([[1, 2], [1.5], [0]])),
          }),
          number: () => ({
            ...maybe("minimum", () => pick([-1, 2, 1.5])),
            ...maybe("maximum", () => pick([1, 2, 1e20])),
            ...maybe("enum", () => pick([[1, 2.5], ["1"], [0]])),
          }),
          boolean: () => maybe("enum", () => [true]),
          array: () => ({
            ...maybe("minItems", () => pick([0, 1, 2])),
            ...maybe("maxItems", () => pick([0, 1, 3])),
            ...(depth ? maybe("items", () => declaration(depth - 1), 0.7) : {}),
          }),
          object: () => ({
            ...(depth ? maybe("properties", () => fields(depth - 1), 0.8) : {}),
            ...maybe("additionalProperties", () => random() < 0.4, 0.5),
          }),
        }[type]();
        return {
          type,
          ...kind,
          ...maybe("required", () => random() < 0.7),
          ...maybe("nullable", () => random() < 0.7),
          ...maybe("sensitive", () => random() < 0.7, 0.2),
          ...maybe("description", () => "why", 0.1),
          ...maybe("default", () => pick(values), 0.15),
        };
      };
      const fields = (depth) =>
        Object.fromEntries(["a", "b", "2", "1"].filter(() => random() < 0.5).map((name) => [name, declaration(depth)]));
      const some = (names) =>
        Object.fromEntries(names.filter(() => random() < 0.5).map((name) => [name, pick(values)]));
      for (let i = 0; i < 400; i++) {
        const input = {
          vars: some(["a", "2", "own"]),
          schema: { ...maybe("unknown", () => pick(["allow", "warn", "reject"]), 0.6), fields: fields(2) },
          supplied: some(["a", "b", "2", "1", "extra"]),
        };
        if (!breaks(() => declared(input))) yield { input };
      }
    },
  },
};
