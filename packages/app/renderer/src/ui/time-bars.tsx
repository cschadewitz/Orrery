/**
 * `TimeBars` — runs over time (#1976): one bar per bucket the daemon counted, a segment per
 * status in each, and every count printed.
 *
 * **The numbers are the content and the bars are the comparison.** A bar's height measures its
 * bucket against the fullest bucket and says nothing else, so the plot is never the only place
 * a value lives:
 *
 * - **One bucket is always printed in full** under the plot (the readout): when it starts and
 *   ends, how many it holds, and each status present as a `StatusChip` with its count. It is
 *   the latest bucket to begin with, and the one under the pointer or the arrow keys after.
 * - **The table says all of them.** "Show as a table" draws every bucket as a row of a
 *   `DataTable` with the same times and counts: the plot's text equivalent, for a reader who
 *   wants the figures and for anyone the bars do not reach.
 * - **Never colour alone** (rule 4). A segment takes its status's colour token, and that is the
 *   one thing colour says here; the status's glyph and word are in the readout and the table
 *   beside the count, and in each bar's accessible name. In greyscale the plot is still the
 *   shape of the totals.
 *
 * **Only buckets the daemon counted.** The bars are the rows given, in the order given: no
 * bucket is added to fill a gap and none is drawn for a time the answer does not cover (rule
 * 12). A bucket the daemon counted as zero is drawn as an empty slot with its zero. A count
 * the statuses do not account for is a neutral segment (`data-bar`), never shared out between
 * them. The bucket still in progress when the answer was read (`asOf` before its end) says "so
 * far", because its count is not the count it will end with.
 *
 * **One tab stop.** The plot is a `listbox` of buckets with `aria-activedescendant`, as the
 * graph canvases are: `←` and `→` step, `Home` and `End` jump, and each option's name is the
 * whole of its bucket in words. Thirty tab stops would be thirty presses to cross one chart.
 * The keys are the plot's own and not the map's: a view may hold several timelines, and the
 * map takes one binding per key per scope.
 *
 * No axes to configure, no legend, no colour to choose: the times at the two ends of the plot
 * are the first bucket's start and the last one's end.
 */
import { useId, useState, type CSSProperties, type JSX, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { RUN_STATUSES, STATUS_PRESENTATION, type RunStatus } from "@orrery/design";
import { Button } from "./button.js";
import { counted } from "./count.js";
import { DataTable, type DataCell, type DataTableColumn, type DataTableRow } from "./data-table.js";
import { formatAbsolute } from "./format-time.js";
import { StatusChip } from "./status-chip.js";
import { textClass } from "./text.js";

export interface TimeBucket {
  /** Stable within the timeline. */
  key: string;
  /** The bucket is `[start, end)`. */
  start: Date;
  end: Date;
  /** Everything the bucket holds: a whole count, from the daemon. */
  total: number;
  /** The same runs by the status each has now. A status absent, zero or not a whole count is not drawn. */
  counts: Readonly<Partial<Record<RunStatus, number>>>;
}

export interface TimeBarsProps {
  /** The buckets, oldest first, as the daemon answered them. None is added or left out. */
  buckets: readonly TimeBucket[];
  /** What is counted, above the plot and leading the accessible name. */
  label?: string;
  /** What a count counts, singular: "run". Without one the bare number is printed. */
  noun?: string;
  many?: string;
  /** When the counts were read. A bucket that ends after it is still in progress. */
  asOf?: Date;
  /** The line drawn when there are no buckets. */
  empty?: string;
  className?: string;
}

/** Past this many buckets a slot is too narrow for its total, which the readout and the table still print. */
const DENSE_FROM = 13;

const isCount = (value: number | undefined): value is number =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0;

interface Reading {
  bucket: TimeBucket;
  /** The total as a count, or `undefined` when it is not one. */
  total: number | undefined;
  present: readonly { status: RunStatus; count: number }[];
  /** Runs the total holds that no status accounts for. */
  rest: number;
  open: boolean;
}

function read(bucket: TimeBucket, asOf: Date | undefined): Reading {
  const present = RUN_STATUSES.flatMap((status) => {
    const count = bucket.counts[status];
    return isCount(count) && count > 0 ? [{ status, count }] : [];
  });
  const total = isCount(bucket.total) ? bucket.total : undefined;
  const said = present.reduce((sum, one) => sum + one.count, 0);
  return {
    bucket,
    total,
    present,
    rest: total === undefined ? 0 : Math.max(0, total - said),
    open: asOf !== undefined && bucket.end.getTime() > asOf.getTime(),
  };
}

const sentenceCase = (word: string): string => word.charAt(0).toUpperCase() + word.slice(1);

export function TimeBars({
  buckets,
  label,
  noun,
  many,
  asOf,
  empty = "Nothing was counted.",
  className,
}: TimeBarsProps): JSX.Element {
  const base = useId();
  const [picked, setPicked] = useState<string | undefined>(undefined);
  const [tabled, setTabled] = useState(false);

  if (buckets.length === 0) {
    return (
      <p className={["orrery-timebars__none", textClass("caption"), className].filter(Boolean).join(" ")}>{empty}</p>
    );
  }

  const now = asOf ?? new Date();
  const readings = buckets.map((bucket) => read(bucket, asOf));
  const fullest = Math.max(0, ...readings.map((one) => one.total ?? 0));
  const found = readings.findIndex((one) => one.bucket.key === picked);
  const active = found === -1 ? readings.length - 1 : found;
  const shown = readings[active]!;

  const count = (value: number | undefined): string =>
    value === undefined ? "–" : noun === undefined ? String(value) : counted(value, noun, many);
  const span = (one: Reading): string =>
    `${formatAbsolute(one.bucket.start, now)} to ${formatAbsolute(one.bucket.end, now)}`;
  const inWords = (one: Reading): string =>
    [
      `${span(one)}: ${count(one.total)}${one.open ? " so far" : ""}`,
      ...one.present.map(({ status, count: runs }) => `${runs} ${STATUS_PRESENTATION[status].word}`),
    ].join(", ");
  const optionId = (index: number): string => `${base}-bucket-${index}`;

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>): void => {
    if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    const last = readings.length - 1;
    const to =
      event.key === "ArrowLeft"
        ? Math.max(0, active - 1)
        : event.key === "ArrowRight"
          ? Math.min(last, active + 1)
          : event.key === "Home"
            ? 0
            : event.key === "End"
              ? last
              : undefined;
    if (to === undefined) return;
    event.preventDefault();
    event.stopPropagation();
    setPicked(readings[to]!.bucket.key);
  };

  const statuses = RUN_STATUSES.filter((status) =>
    readings.some((one) => one.present.some((p) => p.status === status)),
  );
  const columns: DataTableColumn[] = [
    { key: "start", label: "From" },
    { key: "end", label: "To" },
    { key: "total", label: noun === undefined ? "Count" : sentenceCase(many ?? `${noun}s`), numeric: true },
    ...statuses.map((status) => ({
      key: status,
      label: sentenceCase(STATUS_PRESENTATION[status].word),
      numeric: true,
    })),
  ];
  const figure = (value: number | undefined): DataCell =>
    value === undefined ? { as: "none" } : { as: "machine", text: String(value) };
  const rows: DataTableRow[] = readings.map((one) => ({
    key: one.bucket.key,
    cells: {
      start: { as: "time", at: one.bucket.start, show: "absolute" },
      end: { as: "time", at: one.bucket.end, show: "absolute" },
      total: figure(one.total),
      ...Object.fromEntries(
        statuses.map((status) => [status, figure(one.present.find((p) => p.status === status)?.count ?? 0)]),
      ),
    },
  }));

  const name = label ?? "Runs over time";
  const classes = ["orrery-timebars", readings.length >= DENSE_FROM ? "orrery-timebars--dense" : "", className];

  return (
    <div className={classes.filter(Boolean).join(" ")} role="group" aria-label={name}>
      {label !== undefined && (
        <span className={`orrery-timebars__label orrery-truncate ${textClass("caption")}`} title={label}>
          {label}
        </span>
      )}
      <div
        className="orrery-timebars__plot"
        role="listbox"
        aria-label={`${name}, ${counted(readings.length, "bucket")}, oldest first`}
        aria-orientation="horizontal"
        aria-activedescendant={optionId(active)}
        tabIndex={0}
        onKeyDown={onKeyDown}
      >
        {readings.map((one, index) => {
          const share = one.total !== undefined && fullest > 0 ? one.total / fullest : 0;
          return (
            <div
              key={one.bucket.key}
              id={optionId(index)}
              role="option"
              aria-selected={index === active}
              aria-label={inWords(one)}
              className={["orrery-timebars__bucket", index === active ? "orrery-timebars__bucket--active" : ""]
                .filter(Boolean)
                .join(" ")}
              onPointerEnter={() => setPicked(one.bucket.key)}
              onClick={() => setPicked(one.bucket.key)}
            >
              <span className={`orrery-timebars__total ${textClass("mono-id")}`} aria-hidden="true">
                {one.total ?? "–"}
              </span>
              <span
                className={share > 0 ? "orrery-timebars__bar orrery-timebars__bar--some" : "orrery-timebars__bar"}
                aria-hidden="true"
                style={{ "--share": String(share) } as CSSProperties}
              >
                {one.present.map(({ status, count: runs }) => (
                  <span
                    key={status}
                    className="orrery-timebars__segment"
                    style={{ flexGrow: runs, background: STATUS_PRESENTATION[status].fg }}
                  />
                ))}
                {one.rest > 0 && (
                  <span
                    className="orrery-timebars__segment orrery-timebars__segment--rest"
                    style={{ flexGrow: one.rest }}
                  />
                )}
              </span>
            </div>
          );
        })}
      </div>
      <div className={`orrery-timebars__axis ${textClass("mono-id")}`} aria-hidden="true">
        <span>{formatAbsolute(readings[0]!.bucket.start, now)}</span>
        <span>{formatAbsolute(readings[readings.length - 1]!.bucket.end, now)}</span>
      </div>
      {/* Not a live region: the plot's own option says the same words to a screen reader, and
          a refresh that changes a count announces nothing (rule 11). */}
      <div className="orrery-timebars__readout">
        <span className={`orrery-timebars__span ${textClass("mono-id")}`}>{span(shown)}</span>
        <span className={`orrery-timebars__count ${textClass("label")}`}>
          {count(shown.total)}
          {shown.open ? " so far" : ""}
        </span>
        {shown.present.length > 0 && (
          <ul className="orrery-timebars__statuses">
            {shown.present.map(({ status, count: runs }) => (
              <li key={status} className="orrery-timebars__status">
                <StatusChip status={status} />
                <span className={`orrery-timebars__figure ${textClass("mono-id")}`}>{runs}</span>
              </li>
            ))}
          </ul>
        )}
      </div>
      <div className="orrery-timebars__more">
        <Button size="sm" tone="ghost" aria-expanded={tabled} onClick={() => setTabled((was) => !was)}>
          {tabled ? "Hide the table" : "Show as a table"}
        </Button>
      </div>
      {tabled && <DataTable label={`${name}, by bucket`} columns={columns} rows={rows} />}
    </div>
  );
}
