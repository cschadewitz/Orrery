/**
 * What "Insert variable" adds when the editor is opened from a step (#1380): that step's inputs
 * by alias, the variables its run reads, the outputs it is asked for, and the artifacts other
 * steps of its workflow produce. Read from the caller's draft of the workflow when there is one,
 * else from the published definition, so it follows what the step is being edited into.
 *
 * Only the top-level graph is read: a step in a nested graph is not found, and gets the
 * documented context alone. Secret launch inputs are left out; they reach an agent's
 * environment, never a prompt (#363).
 */
import type { TemplateVariable } from "./variables.js";

/** A workflow, from a draft document or a published view, as far as this list needs it. */
export interface StepWorkflow {
  vars: Readonly<Record<string, unknown>>;
  /** Documented launch inputs, name to description. */
  inputs: Readonly<Record<string, unknown>>;
  /** Typed launch inputs, name to declaration. */
  inputFields: Readonly<Record<string, unknown>>;
  /** Each top-level node's own fields, by id. */
  nodes: ReadonlyMap<string, { type: string; fields: Readonly<Record<string, unknown>> }>;
}

/** Bounds, since a workflow file is the user's text. */
const MAX_ENTRIES = 200;
const NAME = /^[A-Za-z_$][\w$]*$/;

const record = (value: unknown): Readonly<Record<string, unknown>> =>
  value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
const list = (value: unknown): readonly unknown[] => (Array.isArray(value) ? value : []);
const text = (value: unknown): string | undefined => (typeof value === "string" ? value : undefined);

/** A draft's document (`workflowDrafts.get`), whose nodes are keyed by id. */
export function fromDocument(document: unknown): StepWorkflow {
  const doc = record(document);
  const nodes = new Map<string, { type: string; fields: Record<string, unknown> }>();
  for (const [id, raw] of Object.entries(record(doc.nodes))) {
    const { type, ...fields } = record(raw);
    nodes.set(id, { type: text(type) ?? "", fields });
  }
  return {
    vars: record(doc.vars),
    inputs: record(doc.inputs),
    inputFields: record(record(doc.inputSchema).fields),
    nodes,
  };
}

/** A published workflow (`workflows.get`), whose nodes are a list with their fields beside. */
export function fromView(view: {
  vars?: Record<string, unknown> | undefined;
  inputs?: Record<string, string> | undefined;
  inputSchema?: { fields: Record<string, unknown> } | undefined;
  nodes: readonly { id: string; type: string; fields: Record<string, unknown> }[];
}): StepWorkflow {
  return {
    vars: view.vars ?? {},
    inputs: view.inputs ?? {},
    inputFields: view.inputSchema?.fields ?? {},
    nodes: new Map(view.nodes.map((node) => [node.id, { type: node.type, fields: node.fields }])),
  };
}

/** The alias an input is read by (`inputs.<as>`): `as`, else the artifact's name. */
function alias(ref: unknown): string | undefined {
  const entry = record(ref);
  return text(entry.as) ?? text(entry.name);
}

export function stepVariables(workflow: StepWorkflow, nodeId: string): TemplateVariable[] {
  const node = workflow.nodes.get(nodeId);
  if (!node) return [];
  const out: TemplateVariable[] = [];
  const seen = new Set<string>();
  const add = (entry: TemplateVariable) => {
    if (out.length >= MAX_ENTRIES || seen.has(entry.snippet)) return;
    seen.add(entry.snippet);
    out.push(entry);
  };

  for (const ref of list(node.fields.inputs)) {
    const name = alias(ref);
    if (name !== undefined && NAME.test(name))
      add({ snippet: `{{ inputs.${name}.content }}`, label: `The ${name} input of ${nodeId}`, group: "Step input" });
  }

  const secret = (name: string) => record(workflow.inputFields[name]).type === "secret";
  const names = [
    ...Object.keys(record(node.fields.vars)),
    ...Object.keys(workflow.vars),
    ...Object.keys(workflow.inputs),
    ...Object.keys(workflow.inputFields),
  ];
  for (const name of names) {
    if (NAME.test(name) && !secret(name))
      add({ snippet: `{{ vars.${name} }}`, label: `The ${name} variable`, group: "Step variable" });
  }

  const produces = list(node.fields.produces).map(record);
  if (produces.length > 0)
    add({
      snippet: "{{#each deliverables as deliverable}}\n- {{ deliverable.kind }} at {{ deliverable.path }}\n{{/each}}",
      label: `The outputs ${nodeId} is asked for, with their paths`,
      group: "Step output",
    });

  for (const [id, other] of workflow.nodes) {
    if (id === nodeId) continue;
    for (const spec of list(other.fields.produces).map(record)) {
      const name = text(spec.name);
      if (name !== undefined && NAME.test(name))
        add({
          snippet: `{{ artifacts.${name}.content }}`,
          label: `The ${name} artifact from ${id}`,
          group: "Artifact",
        });
    }
  }
  return out;
}
