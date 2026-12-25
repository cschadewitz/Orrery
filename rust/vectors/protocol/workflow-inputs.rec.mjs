// The wire shapes of typed launch inputs: the declaration a client discovers on a workflow's view, and the
// preflight's params and result. packages/protocol/test/workflow-inputs.test.ts, and what is not one of them.
import { WorkflowInputSchemaSchema } from "@orrery/core/schemas";
import {
  ValidationResultSchema,
  WORKFLOWS_VALIDATE_INPUTS_METHOD,
  WorkflowInputDeclarationViewSchema,
  WorkflowInputSchemaViewSchema,
  WorkflowViewSchema,
  WorkflowsValidateInputsParamsSchema,
  WorkflowsValidateInputsResultSchema,
} from "@orrery/protocol";

const SCHEMAS = {
  params: WorkflowsValidateInputsParamsSchema,
  result: WorkflowsValidateInputsResultSchema,
  validation: ValidationResultSchema,
  declaration: WorkflowInputDeclarationViewSchema,
  inputs: WorkflowInputSchemaViewSchema,
  view: WorkflowViewSchema,
};

const DECLARED = {
  unknown: "warn",
  fields: {
    n: { type: "integer", required: true, minimum: 1, default: 2, enum: [1, 2] },
    repo: {
      type: "object",
      properties: { url: { type: "string", pattern: "^git" } },
      additionalProperties: false,
    },
    tags: { type: "array", items: { type: "string" }, maxItems: 3 },
  },
};
const RESULT = {
  workflowId: "w",
  version: "2",
  revision: "sha256:abc",
  validation: { ok: false, errors: [{ path: "vars.n", message: "is required" }], warnings: [] },
};
const VIEW = { id: "w", name: "w", version: "1", start: "s", nodes: [], edges: [] };
const NODE = { id: "n", type: "newer-type", fields: { b: 1, a: { 2: 2, 1: 1 } } };
const odd = [null, "", "x", 0, 1.5, true, [], {}];

const values = {
  params: [
    { workflowId: "w" },
    { workflowId: "w", version: "2", vars: { n: 1 } },
    { workflowId: "w", vars: { z: null, a: [{ b: 1, 1: 1 }], 10: 1e21, 9: "", constructor: 0.1 }, more: 1 },
    { workflowId: "\u{1f40b}", version: " ", vars: {} },
    ...odd,
    ...odd.map((workflowId) => ({ workflowId })),
    ...odd.map((version) => ({ workflowId: "w", version })),
    ...odd.map((vars) => ({ workflowId: "w", vars })),
  ],
  result: [
    RESULT,
    { ...RESULT, vars: { n: 1 } },
    { ...RESULT, validation: { ...RESULT.validation, vars: 1, errors: [{ path: "", message: "", value: "dropped" }] } },
    ...Object.keys(RESULT).flatMap((key) => odd.map((value) => ({ ...RESULT, [key]: value }))),
  ],
  validation: [
    { ok: true, errors: [], warnings: [{ path: "a", message: "b" }] },
    { ok: true, errors: [] },
    { ok: true, errors: [1], warnings: [{}] },
  ],
  declaration: [
    { type: "string" },
    { type: "date-time", format: "rfc3339", newer: { b: 1, a: 2 } },
    { type: "string", default: null },
    {
      type: "object",
      properties: { b: { type: "x" }, a: { type: "y", items: { type: "z", more: [1] } }, 1: { type: "" } },
    },
    {
      type: "integer",
      minimum: -0.5,
      maximum: 1e21,
      enum: [1, "1", true, 0.1],
      minLength: 1,
      maxLength: 2.5,
      minItems: 0,
      maxItems: 9,
    },
    { type: "array", items: { type: 5 } },
    { type: "object", properties: { a: { items: [] }, b: null } },
    { type: "string", enum: [null] },
    {
      type: "string",
      description: "",
      required: false,
      nullable: true,
      sensitive: true,
      pattern: "(",
      additionalProperties: true,
    },
    ...[
      "description",
      "required",
      "nullable",
      "sensitive",
      "enum",
      "minLength",
      "pattern",
      "items",
      "properties",
      "additionalProperties",
    ].flatMap((key) => [null, 5, "x"].map((value) => ({ type: "string", [key]: value }))),
    ...odd,
  ],
  inputs: [
    DECLARED,
    { unknown: "audit", fields: { at: { type: "date-time", format: "rfc3339" } } },
    { fields: {}, newer: true },
    { unknown: 5, fields: { a: {} } },
    {},
    ...odd,
  ],
  view: [
    VIEW,
    { ...VIEW, inputSchema: { fields: { n: { type: "integer" } } } },
    { ...VIEW, inputSchema: { fields: { n: {} } } },
    {
      ...VIEW,
      inputs: { b: "x", a: "" },
      vars: { b: 1, a: [null], 2: 2, 1: 1 },
      versions: [],
      pinned: false,
      description: "",
    },
    {
      ...VIEW,
      nodes: [NODE, { ...NODE, name: "", description: "", maxAttempts: 1, nested: [{ ...VIEW, nodes: [NODE] }] }],
    },
    { ...VIEW, nodes: [{ ...NODE, nested: [{ ...VIEW, start: 5 }] }] },
    { ...VIEW, edges: [{ from: "a", to: "b", when: "", label: "x", more: 1 }, { from: "a" }] },
    {
      ...VIEW,
      edges: [
        { from: "a", to: "b", when: "x" },
        { from: "", to: "" },
      ],
    },
    { ...VIEW, inputs: { a: 1 } },
    { ...VIEW, versions: [1], pinned: "no" },
    ...odd,
  ],
};

const read = ({ schema, value }) => {
  const parsed = SCHEMAS[schema].safeParse(value);
  if (parsed.success) return { value: parsed.data };
  return { issues: parsed.error.issues.map(({ path, message }) => ({ path: path.join("."), message })) };
};

export default {
  method: { run: () => WORKFLOWS_VALIDATE_INPUTS_METHOD, cases: [{ input: null }] },
  read: {
    run: read,
    cases: Object.entries(values).flatMap(([schema, all]) => all.map((value) => ({ input: { schema, value } }))),
  },
  /** What core accepts, a client reads as it is. */
  declared: {
    run: (written) => {
      const value = WorkflowInputSchemaSchema.parse(written);
      return { value, seen: read({ schema: "inputs", value }) };
    },
    cases: [
      { input: DECLARED },
      { input: { fields: {} } },
      {
        input: {
          unknown: "reject",
          fields: { s: { type: "secret" }, b: { type: "boolean", nullable: true, default: null } },
        },
      },
    ],
  },
};
