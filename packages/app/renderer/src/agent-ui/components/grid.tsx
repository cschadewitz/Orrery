/** `grid`: children in one to four columns that collapse by the grid's own width. */
import type { JSX } from "react";
import type { UiGridNode } from "@orrery/protocol";
import { ViewGrid, type ViewGridColumns } from "../../ui/index.js";
import type { KindProps } from "../kind.js";

const COLUMNS: readonly ViewGridColumns[] = [1, 2, 3, 4];

export function GridKind({ node, children }: KindProps<UiGridNode>): JSX.Element {
  /* The validator holds the hint to one to four; anything else is one column, never a width. */
  const columns = COLUMNS.find((count) => count === node.columns) ?? 1;
  return <ViewGrid columns={columns}>{children}</ViewGrid>;
}
