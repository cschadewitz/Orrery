/**
 * The component registry: a spec's `kind` to the one React component that draws it.
 *
 * This is the whole of what a view can put on screen. The type holds it to the catalog in
 * `@orrery/protocol`: one entry for every kind in `UI_COMPONENTS`, each a component over
 * that kind's own node type, and no entry for anything else. A test holds the two key sets
 * equal at run time too.
 *
 * The lookup is by own key (`kindComponent`), so no string a spec carries (`constructor`,
 * `__proto__`, `toString`) reaches anything but a component or nothing. A kind that is not
 * here is not drawn: the validator hands the renderer a `$placeholder` node for a kind from
 * a newer spec minor, and the walk draws the placeholder for it and for anything else it
 * does not find.
 */
import type { ComponentType } from "react";
import type { UiComponentKind, UiNode } from "@orrery/protocol";
import { BarListKind } from "./components/bar-list.js";
import { DependencyGraphKind } from "./components/dependency-graph.js";
import { GridKind } from "./components/grid.js";
import { KeyValueKind } from "./components/key-value.js";
import { ListKind } from "./components/list.js";
import { NoteKind } from "./components/note.js";
import { SectionKind } from "./components/section.js";
import { StackKind } from "./components/stack.js";
import { StatKind } from "./components/stat.js";
import { StatusCountsKind } from "./components/status-counts.js";
import { TableKind } from "./components/table.js";
import { TimelineKind } from "./components/timeline.js";
import { WorkflowGraphKind } from "./components/workflow-graph.js";
import type { KindProps } from "./kind.js";

/** One component per catalog kind, each over its own node type. */
export type ViewKinds = {
  readonly [K in UiComponentKind]: ComponentType<KindProps<Extract<UiNode, { kind: K }>>>;
};

export const VIEW_KINDS: ViewKinds = {
  stack: StackKind,
  grid: GridKind,
  section: SectionKind,
  note: NoteKind,
  stat: StatKind,
  "status-counts": StatusCountsKind,
  "bar-list": BarListKind,
  table: TableKind,
  list: ListKind,
  "key-value": KeyValueKind,
  timeline: TimelineKind,
  "workflow-graph": WorkflowGraphKind,
  "dependency-graph": DependencyGraphKind,
};

/** The component for a kind, or `undefined` for one this app does not draw. Own keys only. */
export function kindComponent(kind: string): ComponentType<KindProps> | undefined {
  return Object.hasOwn(VIEW_KINDS, kind)
    ? (VIEW_KINDS[kind as UiComponentKind] as ComponentType<KindProps>)
    : undefined;
}
