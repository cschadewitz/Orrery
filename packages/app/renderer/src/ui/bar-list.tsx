/**
 * `BarList` — labelled rows with one quiet bar each and the value printed: runs per
 * workflow, items per classification.
 *
 * **The value is always printed.** The bar measures the row against the longest row and is
 * decoration, hidden from a screen reader; the count beside it, written with `counted` so it
 * agrees with its noun and stays with it (rule 15), is the text. So the list is a list: an
 * `<ol>` in the order it was given, each item its label and its count, and nothing in it is
 * an image or needs colour to be read.
 *
 * The bar is `data-bar`, a neutral: a count is not a state, so a bar never takes a status
 * colour and never accent (rule 5). There are no axes, no legend and no colour to choose.
 *
 * A row is `--row-h` and one line (rule 9). A label that does not fit is cut at its end with
 * the whole of it in `title`; `machine` sets it in mono, for a label that is Orrery's own
 * string (a workflow id) rather than a name (rule 8). A value that is not a whole count is
 * drawn as zero length and printed as a dash, never rounded into one.
 */
import type { CSSProperties, JSX } from "react";
import { counted } from "./count.js";
import { textClass } from "./text.js";

export interface BarListRow {
  /** Stable within the list. */
  key: string;
  label: string;
  /** The label is a machine string: mono, never re-cased. */
  machine?: boolean;
  /** A whole count, from the daemon. */
  value: number;
}

export interface BarListProps {
  rows: readonly BarListRow[];
  /**
   * What a value counts, singular: "run". The plural is `many`, or the noun and an s.
   * Without one the bare number is printed.
   */
  noun?: string;
  many?: string;
  /** The list's accessible name: what the rows are. */
  label?: string;
  /** The line drawn when there are no rows. */
  empty?: string;
  className?: string;
}

const isCount = (value: number): boolean => Number.isSafeInteger(value) && value >= 0;

export function BarList({
  rows,
  noun,
  many,
  label,
  empty = "Nothing to count.",
  className,
}: BarListProps): JSX.Element {
  if (rows.length === 0) {
    return (
      <p className={["orrery-barlist__none", textClass("caption"), className].filter(Boolean).join(" ")}>{empty}</p>
    );
  }
  const longest = Math.max(0, ...rows.map((row) => (isCount(row.value) ? row.value : 0)));

  return (
    <ol
      className={["orrery-barlist", className].filter(Boolean).join(" ")}
      {...(label === undefined ? {} : { "aria-label": label })}
    >
      {rows.map((row) => {
        const known = isCount(row.value);
        const share = known && longest > 0 ? (row.value / longest) * 100 : 0;
        return (
          <li key={row.key} className="orrery-barlist__row">
            <span
              className={[
                "orrery-barlist__label",
                row.machine === true ? "orrery-barlist__label--machine" : "",
                textClass(row.machine === true ? "mono-body" : "label"),
              ]
                .filter(Boolean)
                .join(" ")}
              title={row.label}
            >
              {row.label}
            </span>
            <span className="orrery-barlist__track" aria-hidden="true">
              <span className="orrery-barlist__fill" style={{ "--share": `${share}%` } as CSSProperties} />
            </span>
            <span className={`orrery-barlist__value ${textClass("caption")}`}>
              {!known ? "–" : noun === undefined ? row.value : counted(row.value, noun, many)}
            </span>
          </li>
        );
      })}
    </ol>
  );
}
