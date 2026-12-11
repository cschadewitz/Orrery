/** What every component in the registry is handed. */
import type { ReactNode } from "react";
import type { UiNode } from "@orrery/protocol";
import type { CellContext } from "./cells.js";
import type { ViewData } from "./view-data.js";

/** What a view is drawn with, the same for every node of it. */
export interface ViewContext extends CellContext {
  /** Each binding's state, by binding id. */
  readonly data: ViewData;
  /** Who designed the revision shown, as the daemon recorded it: "the coordinator". */
  readonly author: string;
  /**
   * The most rows a node may draw by the spec's own bindings: the number the render budget
   * counted for it when the spec was saved (`uiNodeDrawnRows`). `RenderView` always gives it;
   * without it a node draws to its kind's limit.
   */
  readonly drawn?: ((node: UiNode) => number) | undefined;
}

/**
 * The most rows `node` draws: its kind's `limit`, and never more than the spec asked for.
 *
 * The daemon is asked for a binding's `limit` and the spec's rows are budgeted by it, but the
 * app does not take the daemon's word that the answer is that long. An answer with more rows
 * than were asked for is cut here, so a view cannot draw past the budget it was saved under.
 */
export function drawnCap(view: ViewContext, node: UiNode, limit: number): number {
  const asked = view.drawn?.(node);
  return asked === undefined || !Number.isFinite(asked) ? limit : Math.max(0, Math.min(limit, asked));
}

export interface KindProps<N extends UiNode = UiNode> {
  /** The node, as the validator read it: its props are its kind's and nothing else. */
  readonly node: N;
  readonly view: ViewContext;
  /** The node's children, already drawn, for a kind that holds children. */
  readonly children?: ReactNode;
}
