/** Render a plan's dependency graph as Mermaid, for the CLI, schedule artifacts and PR descriptions. */
import type { Decision, Dependency } from "../model/plan.js";
import type { WorkItem } from "../model/request.js";
import { mermaidKeyedIds, mermaidText, mermaidTitle } from "../util/mermaid-text.js";

export interface PlanGraphInput {
  items: readonly WorkItem[];
  dependencies: readonly Dependency[];
  decisions?: readonly Decision[];
  title?: string;
}

const STATUS_CLASS: Record<WorkItem["status"], string> = {
  pending: "pending",
  ready: "ready",
  "in-progress": "running",
  blocked: "blocked",
  done: "done",
  failed: "failed",
  cancelled: "failed",
};

/** User-authored text inside a quoted label (#1315). */
const q = mermaidText;

/**
 * One node id per plan item, decision and external key in the diagram (#1459): items keep their own id, then
 * decisions, then externals as `ext_<key>`, each when Mermaid reads it as a plain id and nothing listed earlier
 * has it; anything else gets a stand-in no other node uses, so two ids never share a node.
 */
function planNodeIds(input: PlanGraphInput, shown: readonly Dependency[]) {
  const entries: [string, string][] = input.items.map((i) => [`item:${i.id}`, i.id]);
  for (const d of shown)
    if (d.target.kind === "decision") entries.push([`decision:${d.target.decisionId}`, d.target.decisionId]);
  for (const d of shown)
    if (d.target.kind === "external") entries.push([`external:${d.target.key}`, `ext_${d.target.key}`]);
  const idFor = mermaidKeyedIds(entries);
  return {
    item: (id: string) => idFor(`item:${id}`, id),
    decision: (id: string) => idFor(`decision:${id}`, id),
    external: (key: string) => idFor(`external:${key}`, `ext_${key}`),
  };
}

export function planToMermaid(input: PlanGraphInput): string {
  const lines: string[] = [];
  if (input.title) lines.push("---", `title: ${mermaidTitle(input.title)}`, "---");
  lines.push("flowchart LR");
  const byId = new Map(input.items.map((i) => [i.id, i]));
  const shown = input.dependencies.filter(
    (d) =>
      d.status !== "waived" && byId.has(d.from) && (d.target.kind !== "work-item" || byId.has(d.target.workItemId)),
  );
  const nodeId = planNodeIds(input, shown);
  for (const i of input.items)
    lines.push(`  ${nodeId.item(i.id)}["${q(i.slug)}<br/><small>${i.status}</small>"]:::${STATUS_CLASS[i.status]}`);
  const decisions = new Map((input.decisions ?? []).map((d) => [d.id, d]));
  const drawn = new Set<string>();
  for (const d of shown) {
    const from = nodeId.item(d.from);
    let to: string;
    if (d.target.kind === "work-item") {
      to = nodeId.item(d.target.workItemId);
    } else if (d.target.kind === "decision") {
      const dec = decisions.get(d.target.decisionId);
      to = nodeId.decision(d.target.decisionId);
      if (dec && !drawn.has(to)) {
        drawn.add(to);
        lines.push(
          `  ${to}{"decision: ${q(dec.key)}<br/><small>${dec.status}${dec.chosen ? " = " + q(dec.chosen) : ""}</small>"}:::decision`,
        );
      }
    } else {
      to = nodeId.external(d.target.key);
      if (!drawn.has(to)) {
        drawn.add(to);
        lines.push(`  ${to}[["external: ${q(d.target.key)}"]]:::external`);
      }
    }
    const label = [
      d.target.kind === "work-item" && d.target.stage ? `@${d.target.stage}` : "",
      d.requiredBy !== "start" ? `#${d.requiredBy}` : "",
    ]
      .filter(Boolean)
      .join(" ");
    const arrow = d.type === "blocks" ? "-->" : d.type === "soft" ? "-.->" : "-. informs .->";
    lines.push(label && d.type !== "informs" ? `  ${from} ${arrow}|"${q(label)}"| ${to}` : `  ${from} ${arrow} ${to}`);
  }
  lines.push(
    "  classDef pending fill:#f4f4f5,stroke:#a1a1aa",
    "  classDef ready fill:#dbeafe,stroke:#3b82f6",
    "  classDef running fill:#fef3c7,stroke:#f59e0b",
    "  classDef blocked fill:#fee2e2,stroke:#ef4444",
    "  classDef done fill:#dcfce7,stroke:#22c55e",
    "  classDef failed fill:#fecaca,stroke:#b91c1c",
    "  classDef decision fill:#ede9fe,stroke:#8b5cf6",
    "  classDef external fill:#e5e7eb,stroke:#6b7280,stroke-dasharray: 4 2",
  );
  return lines.join("\n");
}
