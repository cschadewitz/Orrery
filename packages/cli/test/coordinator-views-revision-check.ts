import { uiNodes, type UiViewSpec } from "@orrery/protocol";

/**
 * What the live #1974 case's comment asks of revision 2: a displayed table bound to `runs.list`
 * with a `durationMs` column, its binding limited to at most 10 rows. Text elsewhere (a title, a
 * label, another component) never counts. Returns what is missing; empty when both changes are made.
 */
export function revisionTwoMisses(spec: UiViewSpec): string[] {
  const data = spec.data ?? {};
  let table = false;
  for (const { node } of uiNodes(spec)) {
    if (node.kind !== "table") continue;
    const binding = data[node.data];
    if (binding?.source !== "runs.list") continue;
    table = true;
    const duration = node.columns.some((c) => c.field === "durationMs");
    const limited = binding.limit !== undefined && binding.limit <= 10;
    if (duration && limited) return [];
  }
  return table
    ? ["no runs.list table shows a durationMs column on a binding limited to 10 or fewer rows"]
    : ["no table is bound to runs.list"];
}
