/**
 * `table`: rows and typed columns, from a `rows` binding. At most eight columns and a
 * hundred rows. Each cell is the value the daemon sent under the column's field, drawn by
 * that field's type (`cells.ts`).
 */
import type { JSX } from "react";
import type { UiTableNode } from "@orrery/protocol";
import { DataTable, type DataCell, type DataTableColumn, type DataTableRow } from "../../ui/index.js";
import { Bound, EmptyBlock, Shown } from "../bound.js";
import { VIEW_BUDGET, drawnCap } from "../budget.js";
import { isNumeric, toCell } from "../cells.js";
import type { KindProps } from "../kind.js";

export function TableKind({ node, view }: KindProps<UiTableNode>): JSX.Element {
  const columns = node.columns.slice(0, VIEW_BUDGET.columns);
  /* The table's name is its headings: a spec gives a table no title of its own. */
  const label = columns.map((column) => column.label).join(", ");

  return (
    <Bound binding={view.data[node.data]} timeShow={view.timeShow}>
      {(binding) => {
        const data = binding.result.rows;
        if (data === undefined || data.items.length === 0) return <EmptyBlock line={node.empty} />;
        /* A column's key is its position: two columns may show one field. */
        const heads: DataTableColumn[] = columns.map((column, index) => ({
          key: String(index),
          label: column.label,
          ...(isNumeric(data.fields[column.field]) ? { numeric: true } : {}),
        }));
        const rows: DataTableRow[] = data.items
          .slice(0, drawnCap(node, view.bindings, VIEW_BUDGET.rows))
          .map((row, index) => {
            const cells: Record<string, DataCell> = {};
            columns.forEach((column, at) => {
              cells[String(at)] = toCell(data.fields[column.field], row[column.field], view);
            });
            return { key: String(index), cells };
          });
        return (
          <>
            <DataTable label={label} columns={heads} rows={rows} />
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
