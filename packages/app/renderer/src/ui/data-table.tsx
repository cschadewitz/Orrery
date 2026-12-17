/**
 * `DataTable` and `DataCellView` — rows and typed columns, and the one way a typed value is
 * drawn in a view.
 *
 * **A cell says what its value is, and the kind decides how it looks.** There is no cell
 * that takes markup, a class or a colour. A status is a `StatusChip`, `aligned`, so a column
 * of them is one column (rule 3). An id is an `ObjectId`: the name, then the kind's glyph and
 * the last six characters (rule 8). A time is a `Time` and a span is a `Duration`. A count is
 * `counted`, so it agrees with its noun and stays with it (rule 15). Machine text is mono and
 * names are sans, by the cell's kind and not by the caller's taste. Text is cut at its end,
 * never in the middle, with the whole in `title`.
 *
 * **A value that is not there is a dash, and a value that is not what it claims is not
 * drawn.** `none`, a date that is not a date, a duration or a count that is not a whole
 * non-negative number: each draws the same quiet dash and says "none" to a screen reader.
 * Nothing is rounded, guessed or defaulted into a number (rule 12).
 *
 * **It is a real table.** `<table>`, a header cell per column with `scope="col"`, a caption a
 * screen reader hears. Rows are `--row-h` and one line (rule 9); the table is as wide as its
 * columns need, and the region around it scrolls both ways, so a hundred rows scroll under a
 * header that stays, inside the block, and the view around it keeps its place. The region
 * takes focus so the keyboard can scroll it. This is not a `VirtualList`: a view's table is
 * bounded at a hundred rows by the catalog, and it has no selection and no keys of its own.
 *
 * An object cell with `onOpen` is a button that opens the object, in accent because it is a
 * control (rule 5). Where the link goes is the caller's: this draws no `href`.
 */
import type { JSX } from "react";
import {
  AGENT_HEALTH_PRESENTATION,
  type AgentHealth,
  type ObjectKind,
  type RunStatus,
  type ScheduleClass,
} from "@orrery/design";
import { counted } from "./count.js";
import { ObjectId } from "./object-id.js";
import { ScheduleBadge } from "./schedule-badge.js";
import { StatusChip } from "./status-chip.js";
import { textClass } from "./text.js";
import { Duration, Time } from "./time.js";

/** One typed value. The kind is the only thing that decides how it is drawn. */
export type DataCell =
  /** A name: sans. */
  | { as: "text"; text: string }
  /** A string Orrery produced: mono, never re-cased. */
  | { as: "machine"; text: string }
  /** An object, by its id. `name` leads when there is one; `onOpen` makes it a control. */
  | { as: "object"; id: string; name?: string; kind?: ObjectKind; onOpen?: () => void }
  | { as: "status"; status: RunStatus }
  | { as: "health"; health: AgentHealth }
  | { as: "schedule"; classification: ScheduleClass }
  /** `show` defaults to both halves; pass `absolute` when the connection is not live. */
  | { as: "time"; at: Date; show?: "absolute" | "relative" | "both" }
  | { as: "duration"; ms: number }
  | { as: "count"; value: number; noun: string; many?: string }
  /** The row has no value here. */
  | { as: "none" };

export interface DataCellViewProps {
  cell: DataCell | undefined;
  /** In a column: a status or a schedule class takes its aligned width. */
  aligned?: boolean;
}

const isCount = (value: number): boolean => Number.isSafeInteger(value) && value >= 0;

function NoValue(): JSX.Element {
  return (
    <span className="orrery-datacell__none">
      <span aria-hidden="true">–</span>
      <span className="orrery-visually-hidden">none</span>
    </span>
  );
}

export function DataCellView({ cell, aligned = false }: DataCellViewProps): JSX.Element {
  if (cell === undefined) return <NoValue />;
  switch (cell.as) {
    case "text":
      return (
        <span className="orrery-datacell__clip" title={cell.text}>
          {cell.text}
        </span>
      );
    case "machine":
      return (
        <span className={`orrery-datacell__clip orrery-datacell__machine ${textClass("mono-body")}`} title={cell.text}>
          {cell.text}
        </span>
      );
    case "object": {
      const token = (
        <ObjectId
          id={cell.id}
          {...(cell.name === undefined ? {} : { name: cell.name })}
          {...(cell.kind === undefined ? {} : { kind: cell.kind })}
        />
      );
      if (cell.onOpen === undefined) return token;
      return (
        <button type="button" className="orrery-bare orrery-datacell__open" onClick={cell.onOpen}>
          {token}
        </button>
      );
    }
    case "status":
      return <StatusChip status={cell.status} aligned={aligned} />;
    case "health": {
      const { word, glyph } = AGENT_HEALTH_PRESENTATION[cell.health];
      return (
        <span className={`orrery-agent__health orrery-agent__health--${cell.health} ${textClass("caption")}`}>
          <span aria-hidden="true">{glyph}</span>
          <span>{word}</span>
        </span>
      );
    }
    case "schedule":
      return <ScheduleBadge classification={cell.classification} aligned={aligned} />;
    case "time":
      if (Number.isNaN(cell.at.getTime())) return <NoValue />;
      return <Time at={cell.at} {...(cell.show === undefined ? {} : { show: cell.show })} />;
    case "duration":
      if (!Number.isFinite(cell.ms) || cell.ms < 0) return <NoValue />;
      return <Duration ms={cell.ms} />;
    case "count":
      if (!isCount(cell.value)) return <NoValue />;
      return <span>{counted(cell.value, cell.noun, cell.many)}</span>;
    case "none":
      return <NoValue />;
  }
}

export interface DataTableColumn {
  /** Stable within the table; names the cell in each row. */
  key: string;
  /** The header cell's text. */
  label: string;
  /** A column of numbers: set to the right, in tabular figures. */
  numeric?: boolean;
}

export interface DataTableRow {
  /** Stable within the table. */
  key: string;
  /** By column key. A column with no cell draws the dash. */
  cells: Readonly<Record<string, DataCell | undefined>>;
}

export interface DataTableProps {
  /** What the table lists: its caption and the scrolling region's name. */
  label: string;
  columns: readonly DataTableColumn[];
  rows: readonly DataTableRow[];
  /** The line drawn under the header when there are no rows. */
  empty?: string;
  className?: string;
}

export function DataTable({ label, columns, rows, empty = "No rows.", className }: DataTableProps): JSX.Element {
  return (
    <div
      className={["orrery-datatable", className].filter(Boolean).join(" ")}
      role="region"
      aria-label={label}
      tabIndex={0}
    >
      <table className="orrery-datatable__table">
        <caption className="orrery-visually-hidden">{label}</caption>
        <thead>
          <tr>
            {columns.map((column) => (
              <th
                key={column.key}
                scope="col"
                className={[
                  "orrery-datatable__head",
                  column.numeric === true ? "orrery-datatable__head--numeric" : "",
                  textClass("caption"),
                ]
                  .filter(Boolean)
                  .join(" ")}
              >
                {column.label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={row.key} className="orrery-datatable__row">
              {columns.map((column) => (
                <td
                  key={column.key}
                  className={[
                    "orrery-datatable__cell",
                    column.numeric === true ? "orrery-datatable__cell--numeric" : "",
                    textClass("label"),
                  ]
                    .filter(Boolean)
                    .join(" ")}
                >
                  <DataCellView cell={row.cells[column.key]} aligned />
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      {rows.length === 0 && <p className={`orrery-datatable__empty ${textClass("caption")}`}>{empty}</p>}
    </div>
  );
}
