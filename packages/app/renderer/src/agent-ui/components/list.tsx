/**
 * `list`: compact rows, from a `rows` binding. Each row is a primary field, an optional
 * status and an optional meta, on the run tree's row: one line at `--row-h`, the primary cut
 * at its end, the status in an aligned column, the meta at the far edge. At most a hundred
 * rows. Not a `VirtualList`: it is bounded, and it has no selection and no keys.
 */
import type { JSX } from "react";
import type { UiListNode } from "@orrery/protocol";
import { DataCellView, textClass } from "../../ui/index.js";
import { Bound, EmptyBlock, Shown } from "../bound.js";
import { VIEW_BUDGET, drawnCap } from "../budget.js";
import { toCell } from "../cells.js";
import type { KindProps } from "../kind.js";

export function ListKind({ node, view }: KindProps<UiListNode>): JSX.Element {
  const { primary, status, meta } = node;
  return (
    <Bound binding={view.data[node.data]} timeShow={view.timeShow}>
      {(binding) => {
        const data = binding.result.rows;
        if (data === undefined || data.items.length === 0) return <EmptyBlock line={node.empty} />;
        const rows = data.items.slice(0, drawnCap(node, view.bindings, VIEW_BUDGET.rows));
        return (
          <>
            <ul className="orrery-agentui__list orrery-tree">
              {rows.map((row, index) => (
                <li key={index} className="orrery-tree-row">
                  <span className={`orrery-agentui__list-primary ${textClass("label")}`}>
                    <DataCellView cell={toCell(data.fields[primary.field], row[primary.field], view)} />
                  </span>
                  {status !== undefined && (
                    <DataCellView cell={toCell(data.fields[status.field], row[status.field], view)} aligned />
                  )}
                  {meta !== undefined && (
                    <span className={`orrery-tree-row__meta ${textClass("caption")}`}>
                      <DataCellView cell={toCell(data.fields[meta.field], row[meta.field], view)} />
                    </span>
                  )}
                </li>
              ))}
            </ul>
            <Shown
              shown={rows.length}
              total={data.total}
              truncated={data.truncated || data.items.length > rows.length}
            />
          </>
        );
      }}
    </Bound>
  );
}
