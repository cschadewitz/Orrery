/**
 * `Stat` — one count with its noun, as a tile of a view: "3 inputs", "2 of 8 sessions".
 *
 * The figure is the one thing a view sets large. Its noun follows on the same line and is
 * joined to it the way `counted` joins them (rule 15): the noun agrees with the number it
 * counts ("1 input"), and a no-break space holds the two together, so the tile reads as one
 * fact however narrow its column. With `of`, the noun agrees with the total, as
 * `countedOf` does: "2 of 8 sessions".
 *
 * `noun` is optional because a view's spec may give none: then the figure stands alone
 * ("3", "2 of 8") under its label, which is what says what it counts.
 *
 * **What it cannot be handed is a number Orrery does not have** (rule 12). `value` is a
 * whole count or `null`; there is no string, no formatted value, no unit and no tone, so
 * there is no way to write "87%", "~3" or "$4.20" into a tile, and a caller with no number
 * passes `null` rather than inventing one. `null` draws a dash where the figure would be and
 * says "no value" to a screen reader. A number that is not a whole count (a fraction, a
 * negative, `NaN`) is drawn the same way: it is not a count, so it is not shown as one.
 *
 * Ink, never a status colour and never accent: a count is not a state (rules 5 and 6).
 */
import { useId, type JSX } from "react";
import { NBSP } from "./count.js";
import { textClass } from "./text.js";

export interface StatProps {
  /** The count, from the daemon. `null` when it gave none. */
  value: number | null;
  /** What is counted, singular: "input". The plural is `many`, or the noun and an s. */
  noun?: string;
  many?: string;
  /** The total the count is out of: "2 of 8 sessions". `null` when the daemon gave none. */
  of?: number | null;
  /** What the tile is, above the figure: "Waiting on you". Cut at its end, whole in `title`. */
  label?: string;
  className?: string;
}

/** A whole, non-negative count: the only number a tile draws. */
const isCount = (value: number | null | undefined): value is number =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0;

export function Stat({ value, noun, many, of, label, className }: StatProps): JSX.Element {
  const labelId = useId();
  const known = isCount(value);
  const total = isCount(of) ? of : undefined;
  /* The noun agrees with the number nearest it: the total when there is one. */
  const word = noun === undefined ? "" : `${NBSP}${(total ?? (known ? value : 0)) === 1 ? noun : (many ?? `${noun}s`)}`;
  const tail = total === undefined ? word : `${NBSP}of${NBSP}${total}${word}`;

  return (
    <div
      className={["orrery-stat", known ? "" : "orrery-stat--unknown", className].filter(Boolean).join(" ")}
      role="group"
      {...(label === undefined ? {} : { "aria-labelledby": labelId })}
    >
      {label !== undefined && (
        <span id={labelId} className={`orrery-stat__label orrery-truncate ${textClass("caption")}`} title={label}>
          {label}
        </span>
      )}
      <span className="orrery-stat__value">
        {known ? (
          <span className={`orrery-stat__figure ${textClass("title")}`}>{value}</span>
        ) : (
          <>
            <span className={`orrery-stat__figure ${textClass("title")}`} aria-hidden="true">
              –
            </span>
            <span className="orrery-visually-hidden">no value</span>
          </>
        )}
        {tail !== "" && <span className={`orrery-stat__noun ${textClass("label")}`}>{tail}</span>}
      </span>
    </div>
  );
}
