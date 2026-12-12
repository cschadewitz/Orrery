/**
 * `dependency-graph` (spec 1.1): one plan's dependency graph, read-only, from two `rows`
 * bindings of the same plan: its work items (`plan.items`) and its dependencies
 * (`plan.dependencies`).
 *
 * The drawing is the Plan graph's (`GraphFigure` over `DependencyNode`): an edge points
 * downstream, from what is waited for to the item that waits; its kind is its stroke and its
 * state its colour. Nothing is edited.
 *
 * What is drawn is what the rows say and no more (rule 12):
 *
 * - A node is a work item: a row of the items, or the far end of a dependency whose item the
 *   rows did not include, drawn so the edge still has its reason.
 * - A node's state is folded from the dependencies it waits on that are among the rows, as the
 *   Plan graph folds it. An item with none among them has no state and says so: the binding
 *   may have asked for the open ones only, and "satisfied" is something nobody evaluated.
 * - A dependency on a decision or on something outside the plan has no item at its far end.
 *   It counts toward its item's state and is a line of the table, and the drawing says how
 *   many such there are rather than inventing a box for each.
 *
 * Each node opens its work item: the id is the typed one the daemon returned, and the address
 * comes from the route table (`links.ts`, through `cells.ts`).
 */
import type { JSX } from "react";
import type { DependencyState } from "@orrery/design";
import type { UiDependencyGraphNode, UiRowsData } from "@orrery/protocol";
import {
  DEPENDENCY_TONE,
  DataCellView,
  DependencyNode,
  GraphFigure,
  counted,
  textClass,
  type DataCell,
  type DataTableColumn,
  type DataTableRow,
  type GraphFigureEdge,
  type GraphFigureEdgeKind,
  type GraphFigureNode,
} from "../../ui/index.js";
import { BoundAll, EmptyBlock, Shown } from "../bound.js";
import { VIEW_BUDGET, drawnCap } from "../budget.js";
import { idOf, machineOf, openerOf, type CellContext } from "../cells.js";
import type { KindProps } from "../kind.js";

/** The daemon's live evaluation of a dependency, as its `state` field spells it. */
type Evaluation = "satisfied" | "waiting" | "failed" | "waived";
const EVALUATIONS: readonly Evaluation[] = ["satisfied", "waiting", "failed", "waived"];
const KINDS: readonly GraphFigureEdgeKind[] = ["blocks", "soft", "informs"];
const ITEM = "workItem";

const oneOf = <T extends string>(set: readonly T[], value: string | undefined): T | undefined =>
  set.find((one) => one === value);

/** One dependency, read: who waits, on what, of which kind and in what state. */
interface Dependency {
  from: string;
  /** The item waited on, when the target is one. */
  to: string | undefined;
  /** The target's name as the daemon sent it beside the id. */
  toName: string | undefined;
  fromName: string | undefined;
  /** What is waited on when it is not an item: "decision", "external". */
  targetKind: string | undefined;
  kind: GraphFigureEdgeKind | undefined;
  evaluation: Evaluation | undefined;
}

interface ItemNode extends GraphFigureNode {
  /** The slug, or whatever name the rows give the item. */
  name: string | undefined;
  title: string | undefined;
  state: DependencyState | undefined;
}

function dependenciesOf(rows: UiRowsData, most: number): Dependency[] {
  const read: Dependency[] = [];
  for (const row of rows.items.slice(0, most)) {
    const from = idOf(rows.fields["from"], row["from"]);
    if (from === undefined || from.idKind !== ITEM) continue;
    const to = idOf(rows.fields["to"], row["to"]);
    const item = to !== undefined && to.idKind === ITEM ? to : undefined;
    read.push({
      from: from.id,
      fromName: from.name,
      to: item?.id,
      toName: item?.name,
      targetKind: machineOf(rows.fields["targetKind"], row["targetKind"]),
      kind: oneOf(KINDS, machineOf(rows.fields["type"], row["type"])),
      evaluation: oneOf(EVALUATIONS, machineOf(rows.fields["state"], row["state"])),
    });
  }
  return read;
}

/** The one state a node is drawn in, from the evaluations of what it waits on: the Plan graph's fold. */
function fold(evaluations: readonly Evaluation[]): DependencyState | undefined {
  if (evaluations.length === 0) return undefined;
  if (evaluations.includes("failed")) return "failed";
  if (evaluations.includes("waiting")) return "open";
  if (evaluations.every((one) => one === "waived")) return "waived";
  return "satisfied";
}

const edgeState = (evaluation: Evaluation | undefined): DependencyState | undefined =>
  evaluation === "waiting" ? "open" : evaluation;

/**
 * The graph as drawn, inside one budget: `most` is what the render budget counted for the
 * whole node, items and dependencies together (`drawnCap`). The item rows come first. Each
 * dependency then costs one, plus one for each end of it the item rows did not already draw
 * (the far end of a dependency is still an item); one that does not fit is not drawn, nor is
 * any after it. So what is drawn, nodes and dependencies together, is never more than `most`.
 */
function graphOf(
  items: UiRowsData,
  links: UiRowsData | undefined,
  most: number,
): { nodes: ItemNode[]; dependencies: Dependency[]; cut: boolean } {
  const named = new Map<string, { name: string | undefined; title: string | undefined }>();
  let left = Math.max(0, most);
  let cut = false;
  for (const row of items.items) {
    const item = idOf(items.fields["item"], row["item"]);
    if (item === undefined || item.idKind !== ITEM || named.has(item.id)) continue;
    if (left === 0 || named.size >= VIEW_BUDGET.rows) {
      cut = true;
      break;
    }
    const slug = machineOf(items.fields["slug"], row["slug"]);
    named.set(item.id, { name: slug ?? item.name, title: slug === undefined ? undefined : item.name });
    left -= 1;
  }
  const read = links === undefined ? [] : dependenciesOf(links, VIEW_BUDGET.rows);
  if (links !== undefined && links.items.length > VIEW_BUDGET.rows) cut = true;
  const dependencies: Dependency[] = [];
  for (const one of read) {
    const ends = [one.from, ...(one.to === undefined ? [] : [one.to])].filter(
      (id, index, all) => !named.has(id) && all.indexOf(id) === index,
    );
    if (1 + ends.length > left || named.size + ends.length > VIEW_BUDGET.rows) {
      cut = true;
      break;
    }
    for (const id of ends) named.set(id, { name: id === one.from ? one.fromName : one.toName, title: undefined });
    dependencies.push(one);
    left -= 1 + ends.length;
  }
  const stateOf = (id: string): DependencyState | undefined =>
    fold(dependencies.flatMap((one) => (one.from === id && one.evaluation !== undefined ? [one.evaluation] : [])));
  const nodes = [...named].map(([id, { name, title }]): ItemNode => {
    const state = stateOf(id);
    return { id, name, title, state, ...(state === undefined ? {} : { tone: DEPENDENCY_TONE[state] }) };
  });
  return { nodes, dependencies, cut };
}

/** An edge points downstream: from what is waited for to the item that waits. */
function edgesOf(dependencies: readonly Dependency[]): GraphFigureEdge[] {
  return dependencies.flatMap((one) => {
    if (one.to === undefined) return [];
    const state = edgeState(one.evaluation);
    return [
      {
        from: one.to,
        to: one.from,
        ...(one.kind === undefined
          ? {}
          : { dependency: { kind: one.kind, ...(state === undefined ? {} : { state }) } }),
      },
    ];
  });
}

const NONE: DataCell = { as: "none" };

/** What a dependency waits on, in words: the item's name, or the kind of thing it is. */
function targetWords(one: Dependency, nodes: ReadonlyMap<string, ItemNode>): string {
  const target =
    one.to !== undefined
      ? (nodes.get(one.to)?.name ?? one.toName ?? "an item")
      : one.targetKind === "decision"
        ? "a decision"
        : "something outside the plan";
  const facts = [one.kind, one.evaluation].filter((fact) => fact !== undefined);
  return facts.length === 0 ? target : `${target} (${facts.join(", ")})`;
}

function itemCell(node: ItemNode, context: CellContext): DataCell {
  const open = openerOf(node.id, ITEM, context);
  const name = node.title ?? node.name;
  return {
    as: "object",
    id: node.id,
    kind: "workItem",
    ...(name === undefined ? {} : { name }),
    ...(open === undefined ? {} : { onOpen: open }),
  };
}

function tableOf(
  nodes: readonly ItemNode[],
  dependencies: readonly Dependency[],
  context: CellContext,
): { columns: DataTableColumn[]; rows: DataTableRow[] } {
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const columns: DataTableColumn[] = [
    { key: "item", label: "Item" },
    { key: "state", label: "State" },
    { key: "waits", label: "Depends on" },
  ];
  const rows: DataTableRow[] = nodes.map((node, index) => {
    const waits = dependencies.filter((one) => one.from === node.id).map((one) => targetWords(one, byId));
    return {
      key: String(index),
      cells: {
        item: itemCell(node, context),
        state: node.state === undefined ? NONE : { as: "machine", text: node.state },
        waits: waits.length === 0 ? NONE : { as: "text", text: waits.join("; ") },
      },
    };
  });
  return { columns, rows };
}

export function DependencyGraphKind({ node, view }: KindProps<UiDependencyGraphNode>): JSX.Element {
  return (
    <BoundAll bindings={[view.data[node.items], view.data[node.edges]]} timeShow={view.timeShow}>
      {([itemRows, edgeRows]) => {
        const items = itemRows?.result.rows;
        /* The graph's rows are its items and its dependencies together, as the render budget counted them. */
        const most = drawnCap(node, view.bindings, 2 * VIEW_BUDGET.rows);
        const links = edgeRows?.result.rows;
        if (items === undefined) return <EmptyBlock line={node.empty} />;
        const { nodes, dependencies, cut } = graphOf(items, links, most);
        if (nodes.length === 0) return <EmptyBlock line={node.empty} />;
        const elsewhere = dependencies.filter((one) => one.to === undefined).length;
        return (
          <>
            <GraphFigure
              label={node.label ?? "Dependency graph"}
              caption={node.label}
              nodes={nodes}
              edges={edgesOf(dependencies)}
              renderNode={(one, box) => (
                <DependencyNode
                  id={box.domId}
                  name={one.name ?? one.title ?? "unnamed"}
                  title={one.title}
                  target="item"
                  state={one.state}
                  selected={box.selected}
                  onOpen={box.select}
                />
              )}
              readout={(one) => (
                <>
                  <DataCellView cell={itemCell(one, view)} />
                  <span className={`orrery-viewgraph__fact ${textClass("caption")}`}>
                    {one.state ?? "no dependency shown"}
                  </span>
                </>
              )}
              onOpen={(one) => openerOf(one.id, ITEM, view)?.()}
              {...(elsewhere === 0
                ? {}
                : {
                    note: `${counted(elsewhere, "dependency", "dependencies")} on a decision or on something outside the plan: in the table, not in the drawing.`,
                  })}
              table={tableOf(nodes, dependencies, view)}
            />
            <Shown shown={nodes.length} total={items.total} truncated={items.truncated || cut} />
          </>
        );
      }}
    </BoundAll>
  );
}
