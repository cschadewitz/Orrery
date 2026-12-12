/** What every component in the registry is handed. */
import type { ReactNode } from "react";
import type { UiNode, UiViewSpec } from "@orrery/protocol";
import type { CellContext } from "./cells.js";
import type { ViewData } from "./view-data.js";

/** What a view is drawn with, the same for every node of it. */
export interface ViewContext extends CellContext {
  /** Each binding's state, by binding id. */
  readonly data: ViewData;
  /**
   * The bindings of the spec being drawn, as the validator read them. What a node may draw is
   * counted from these (`drawnCap`), the same count the validator held the view's row budget
   * to, so a daemon that answers more rows than a binding asked for cannot spend more.
   */
  readonly bindings: UiViewSpec["data"];
  /** Who designed the revision shown, as the daemon recorded it: "the coordinator". */
  readonly author: string;
}

export interface KindProps<N extends UiNode = UiNode> {
  /** The node, as the validator read it: its props are its kind's and nothing else. */
  readonly node: N;
  readonly view: ViewContext;
  /** The node's children, already drawn, for a kind that holds children. */
  readonly children?: ReactNode;
}
