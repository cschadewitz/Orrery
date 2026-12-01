/** Graph helpers shared by validation, the engine and the CLI. */
import type { Edge, NodeDef, WorkflowGraph } from "../model/workflow.js";
import { mermaidIds, mermaidString, mermaidTitle } from "../util/mermaid-text.js";

export function outgoing(graph: WorkflowGraph, nodeId: string): Edge[] {
  return graph.edges.filter((e) => e.from === nodeId);
}

/** Nodes reachable from `start` following edges regardless of conditions. */
export function reachable(graph: WorkflowGraph): Set<string> {
  const seen = new Set<string>();
  const stack = [graph.start];
  while (stack.length) {
    const id = stack.pop()!;
    if (seen.has(id)) continue;
    seen.add(id);
    for (const e of outgoing(graph, id)) stack.push(e.to);
  }
  return seen;
}

/** A node's shape around its name, which is user-authored text (#1315). */
function shape(n: NodeDef, id: string, nodeId: string): string {
  const text = (s: string) => mermaidString(s);
  const name = n.name ?? id;
  switch (n.type) {
    case "start":
      return `${nodeId}((${text("start")}))`;
    case "end":
      return `${nodeId}(((${text(name)})))`;
    case "decision":
    case "gate":
      return `${nodeId}{${text(name)}}`;
    case "loop":
      return `${nodeId}[[${text(`loop: ${name}`)}]]`;
    case "parallel":
      return `${nodeId}[[${text(`parallel: ${name}`)}]]`;
    case "subworkflow":
      return `${nodeId}[[${text(`sub: ${name}`)}]]`;
    default:
      return `${nodeId}[${text(name)}]`;
  }
}

/**
 * Render a graph as Mermaid (flowchart TD) for docs, PR descriptions and UIs. Node names, edge labels and
 * conditions are text: each is written as a quoted Mermaid string (`mermaid-text.ts`), so punctuation, quotes and
 * line breaks in them show as typed and never change the diagram's nodes or edges.
 */
export function toMermaid(graph: WorkflowGraph, title?: string): string {
  const lines: string[] = [];
  if (title) lines.push("---", `title: ${mermaidTitle(title)}`, "---");
  lines.push("flowchart TD");
  const idFor = mermaidIds(Object.keys(graph.nodes));
  for (const [id, n] of Object.entries(graph.nodes)) lines.push(`  ${shape(n, id, idFor(id))}`);
  for (const e of graph.edges) {
    const text = e.label ?? e.when;
    const from = idFor(e.from);
    const to = idFor(e.to);
    lines.push(text ? `  ${from} -->|${mermaidString(text)}| ${to}` : `  ${from} --> ${to}`);
  }
  return lines.join("\n");
}
