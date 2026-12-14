/**
 * `StatusCounts` — runs per status: each status present as its glyph, its word and its
 * count, under a bar that shows the same counts as proportions.
 *
 * **The list is the content and the bar is decoration.** Every status is drawn by
 * `StatusChip` (rules 3 and 4), in `RUN_STATUSES` order, with its count beside it, so the
 * block reads the same in greyscale and with the bar removed. The bar is hidden from a
 * screen reader, which gets the list in order and, as the group's name, one sentence that
 * lists every status with its count: "Runs started in the last 7 days: 12 running,
 * 3 waiting, 1 failed". Nothing here is an image.
 *
 * The statuses are the design system's eight and there is no local list: a key that is not
 * one of them is not drawn, and a count that is not a whole positive number is left out
 * rather than guessed at. A status with no runs is not listed. With nothing to list, the
 * block says so in one line (`empty`) over an empty track.
 *
 * The bar's segments take the status's own colour token and nothing else here has a
 * saturated colour. It is `mark-bar` thick, so a succeeded segment stays a mark (rule 6).
 */
import type { JSX } from "react";
import { RUN_STATUSES, STATUS_PRESENTATION, type RunStatus } from "@orrery/design";
import { StatusChip } from "./status-chip.js";
import { textClass } from "./text.js";

export interface StatusCountsProps {
  /** Runs per status. A status that is absent, zero or not a whole count is not drawn. */
  counts: Readonly<Partial<Record<RunStatus, number>>>;
  /** What is counted, above the bar and leading the accessible name. */
  label?: string;
  /** The line drawn when no status has a run. */
  empty?: string;
  className?: string;
}

export function StatusCounts({
  counts,
  label,
  empty = "No runs to count.",
  className,
}: StatusCountsProps): JSX.Element {
  const present = RUN_STATUSES.flatMap((status) => {
    const count = counts[status];
    return typeof count === "number" && Number.isSafeInteger(count) && count > 0 ? [{ status, count }] : [];
  });
  const summary =
    present.length === 0
      ? empty
      : present.map(({ status, count }) => `${count} ${STATUS_PRESENTATION[status].word}`).join(", ");

  return (
    <div
      className={["orrery-statuscounts", className].filter(Boolean).join(" ")}
      role="group"
      aria-label={label === undefined ? summary : `${label}: ${summary}`}
    >
      {label !== undefined && (
        <span className={`orrery-statuscounts__label orrery-truncate ${textClass("caption")}`} title={label}>
          {label}
        </span>
      )}
      <div
        className={["orrery-statuscounts__bar", present.length === 0 ? "orrery-statuscounts__bar--empty" : ""]
          .filter(Boolean)
          .join(" ")}
        aria-hidden="true"
      >
        {present.map(({ status, count }) => (
          <span
            key={status}
            className="orrery-statuscounts__segment"
            style={{ flexGrow: count, background: STATUS_PRESENTATION[status].fg }}
          />
        ))}
      </div>
      {present.length === 0 ? (
        <p className={`orrery-statuscounts__none ${textClass("caption")}`}>{empty}</p>
      ) : (
        <ul className="orrery-statuscounts__list">
          {present.map(({ status, count }) => (
            <li key={status} className="orrery-statuscounts__item">
              <StatusChip status={status} />
              <span className={`orrery-statuscounts__count ${textClass("mono-id")}`}>{count}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
