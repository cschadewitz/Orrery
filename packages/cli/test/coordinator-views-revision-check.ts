import { isDeepStrictEqual } from "node:util";
import { uiNodes, type UiTableNode, type UiViewSpec } from "@orrery/protocol";

/**
 * The live #1974 case's comment, made from the model's own first draft so it is always a change the
 * view can make (run 51160899460 asked for things the catalog cannot show, and a later fixed ask
 * named a column the draft already had). The comment targets the first table: drop one of its
 * columns and show fewer rows than it does now.
 */
export interface RevisionPlan {
  nodeId: string;
  source: string;
  /** The binding's filters, which must stay as they are: only the row cap is asked to change. */
  params: unknown;
  removeField: string;
  removeLabel: string;
  cap: number;
  text: string;
}

function tableOf(spec: UiViewSpec, nodeId: string): UiTableNode | undefined {
  for (const { node } of uiNodes(spec)) if (node.kind === "table" && node.id === nodeId) return node;
  return undefined;
}

/** Undefined when the draft has no table with two or more columns: then there is nothing to ask. */
export function planRevision(draft: UiViewSpec): RevisionPlan | undefined {
  const data = draft.data ?? {};
  for (const { node } of uiNodes(draft)) {
    if (node.kind !== "table" || node.columns.length < 2) continue;
    const binding = data[node.data];
    if (binding === undefined) continue;
    const rest = node.columns.slice(1);
    const column = rest.find((c) => c.field === "workflowId") ?? rest[rest.length - 1]!;
    const cap = binding.limit === undefined || binding.limit > 10 ? 10 : Math.max(1, Math.floor(binding.limit / 2));
    if (binding.limit !== undefined && cap >= binding.limit) continue;
    const label = column.label ?? column.field;
    return {
      nodeId: node.id,
      source: binding.source,
      params: binding.params,
      removeField: column.field,
      removeLabel: label,
      cap,
      text: `Remove the "${label}" column from this table, and show at most ${cap} rows in it.`,
    };
  }
  return undefined;
}

/** Filters as they act: a list of plain values is a set, so reordering one changes nothing. */
function filters(value: unknown): unknown {
  if (Array.isArray(value)) {
    const items = value.map(filters);
    return items.every((v) => typeof v !== "object" || v === null) ? [...items].map(String).sort() : items;
  }
  if (typeof value === "object" && value !== null) {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, filters(v)]));
  }
  return value;
}

/** What revision 2 still lacks on the commented table; empty when both asked changes are made there. */
export function revisionMisses(plan: RevisionPlan, revised: UiViewSpec): string[] {
  const table = tableOf(revised, plan.nodeId);
  if (table === undefined) return [`table "${plan.nodeId}" is gone`];
  const misses: string[] = [];
  if (table.columns.some((c) => c.field === plan.removeField)) {
    misses.push(`table "${plan.nodeId}" still shows "${plan.removeField}"`);
  }
  const binding = (revised.data ?? {})[table.data];
  if (binding?.source !== plan.source) {
    misses.push(`table "${plan.nodeId}" is no longer bound to ${plan.source}`);
  } else {
    if (!isDeepStrictEqual(filters(binding.params), filters(plan.params)))
      misses.push(`table "${plan.nodeId}" changed its filters`);
    if (binding.limit === undefined || binding.limit > plan.cap) {
      misses.push(`table "${plan.nodeId}" can show more than ${plan.cap} rows`);
    }
  }
  return misses;
}
