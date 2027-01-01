// `workflows.validateInputs`: what a preflight answers for a workflow and the vars a client would start it
// with, which definition it asked for, and what it says when there is none. A sensitive value is a canary.
import { parseWorkflow } from "@orrery/core";
import { WorkflowInputsModel } from "../../../packages/daemon/src/workflow-inputs.js";

/** packages/daemon/test/workflow-inputs.test.ts */
const TYPED = `
id: typed
name: typed
version: "3"
inputs: { count: How many }
vars: { apiKey: sk-workflow-secret, mode: fast }
inputSchema:
  fields:
    count: { type: integer, required: true, minimum: 1 }
    apiKey: { type: string, sensitive: true, default: sk-default-secret, enum: [sk-default-secret, sk-workflow-secret] }
    mode: { type: string, enum: [fast, slow] }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges:
  - { from: s, to: e }
`;

const CANARY = "canary-value";

const small = (more = {}) => ({ id: "w", name: "W", start: "s", nodes: { s: { type: "start" } }, ...more });
const declares = (fields, more = {}) => small({ ...more, inputSchema: { fields, ...more.inputSchema } });

const WORKFLOWS = {
  typed: TYPED,
  open: small({ vars: { a: 1 }, inputs: { a: "documented only" } }),
  empty: small({ version: "", inputSchema: { fields: {} } }),
  strict: declares({ a: { type: "string" } }, { vars: { own: 1 }, inputSchema: { unknown: "reject" } }),
  warning: declares({ a: { type: "string", required: true } }, { version: "é", inputSchema: { unknown: "warn" } }),
  known: declares(
    Object.fromEntries(
      ["constructor", "toString", "hasOwnProperty", "valueOf", "10", "2"].map((name) => [
        name,
        { type: "string", required: true },
      ]),
    ),
    { inputSchema: { unknown: "reject" } },
  ),
  nested: declares({
    repo: {
      type: "object",
      required: true,
      additionalProperties: false,
      properties: {
        branches: {
          type: "array",
          minItems: 1,
          maxItems: 2,
          items: { type: "string", pattern: "^[a-z]+$", maxLength: 5 },
        },
        depth: { type: "integer", minimum: 0.5, maximum: 1e21 },
        clean: { type: "boolean", required: true },
      },
    },
    credential: { type: "secret" },
    ratio: { type: "number", nullable: true, enum: [0.1, 2, 1e21] },
  }),
  sensitive: declares(
    {
      token: {
        type: "string",
        sensitive: true,
        required: true,
        minLength: 3,
        pattern: `^${CANARY}`,
        enum: [CANARY, `${CANARY}-2`],
      },
      login: {
        type: "object",
        sensitive: true,
        additionalProperties: false,
        properties: {
          name: { type: "string", enum: [CANARY] },
          codes: { type: "array", items: { type: "integer", enum: [31337] } },
        },
      },
    },
    { vars: { token: 5 }, inputSchema: { unknown: "warn" } },
  ),
};

const vars = {
  typed: [
    { count: "2", mode: "x" },
    undefined,
    { count: 1, apiKey: "sk-caller-secret" },
    { count: 0 },
    { count: 2 },
    { count: 2, apiKey: "sk-default-secret", mode: "slow", more: "allowed" },
    { count: 1.5, mode: null },
    { count: null, apiKey: null },
  ],
  open: [{}, { a: 2, b: [1] }, { constructor: 1, 5: 5 }],
  empty: [{}, { x: 1 }],
  strict: [{}, { a: "x", own: 2 }, { a: 1, b: 1, 2: 2, 1: 1, toString: "x" }],
  warning: [{}, { a: "", "": 1, "x y": 1, é: 1 }, { b: 1 }],
  known: [
    {},
    { constructor: "x", toString: 1, valueOf: null, 2: "x" },
    { hasOwnProperty: "x", isPrototypeOf: "x", 3: 1 },
  ],
  nested: [
    {},
    { repo: {} },
    { repo: { clean: true, branches: [], extra: 1, depth: 1e22 }, credential: "not an id", ratio: 3 },
    { repo: { clean: "yes", branches: ["a", "B", "toolong", 4], depth: 0 }, credential: 5, ratio: null },
    { repo: { clean: false, branches: ["a", "b"], depth: 1 }, credential: "db.password_1-a", ratio: 1e21 },
    { repo: [], credential: "", ratio: "0.1" },
    { repo: null, credential: null, ratio: {} },
    { repo: { clean: true, constructor: 1, branches: { 0: "a" } } },
  ],
  sensitive: [
    {},
    { token: CANARY },
    { token: "x", undeclared: CANARY },
    { token: `${CANARY}-3`, login: { [CANARY]: CANARY, name: `${CANARY}-9`, codes: [1, CANARY] } },
    { token: [CANARY], login: CANARY },
    { token: { a: CANARY }, login: [CANARY] },
  ],
};

const read = (workflow) =>
  typeof workflow === "string" ? parseWorkflow(workflow) : parseWorkflow(JSON.stringify(workflow), "w.json");

export default {
  workflows: {
    run: (name) => WORKFLOWS[name],
    cases: Object.keys(WORKFLOWS).map((name) => ({ name, input: name })),
  },
  validate: {
    run: async ({ workflow, params, refused }) => {
      const asked = [];
      const model = new WorkflowInputsModel({
        resolve: async (...selected) => {
          asked.push(selected.filter((each) => each !== undefined));
          if (refused) throw Object.assign(new Error(refused.message), { code: refused.code });
          return read(WORKFLOWS[workflow]);
        },
      });
      try {
        return { asked, result: await model.validateInputs(params) };
      } catch (error) {
        // Params that are not params never reach the resolver.
        if (error.issues)
          return { asked, issues: error.issues.map(({ path, message }) => ({ path: path.join("."), message })) };
        return { asked, error: { code: error.code, message: error.message } };
      }
    },
    cases: [
      ...Object.entries(vars).flatMap(([workflow, supplied]) =>
        supplied.map((given) => ({
          input: { workflow, params: { workflowId: workflow, ...(given && { vars: given }) } },
        })),
      ),
      ...[
        { workflowId: "typed", version: "3", vars: { count: "2", mode: "x" } },
        { workflowId: "other", version: "é", more: "dropped" },
        { workflowId: "" },
        { workflowId: "typed", version: "" },
        { workflowId: "typed", version: null },
        { workflowId: "typed", vars: null },
        { workflowId: "typed", vars: [] },
        { workflowId: "typed", vars: CANARY },
        { workflowId: 5, version: 5, vars: 5 },
        {},
        [],
        null,
        "typed",
      ].map((params) => ({ input: { workflow: "typed", params } })),
      {
        name: "no such workflow",
        input: {
          workflow: "typed",
          params: { workflowId: "missing" },
          refused: { code: "WORKFLOW_NOT_FOUND", message: "nope" },
        },
      },
      {
        name: "no such version",
        input: {
          workflow: "typed",
          params: { workflowId: "typed", version: "9", vars: { count: 0 } },
          refused: { code: "WORKFLOW_VERSION_NOT_FOUND", message: "nine" },
        },
      },
    ],
  },
};
