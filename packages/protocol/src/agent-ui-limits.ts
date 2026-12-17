/**
 * Agent-designed UI: the limits and text rules of view spec v1 (#1965, protocol 2.140;
 * incubating flag `agent-ui`, ADR 0016).
 *
 * A view spec is untrusted input, whoever wrote it. Everything here is a bound the validator
 * (`validateUiSpec`, agent-ui-spec.ts) enforces before a spec is stored and again before it is
 * drawn: how large a spec may be, how many of each thing it may hold, and which characters a
 * string in it may contain. Node-free: the renderer bundles this module.
 */
import { z } from "zod";

/**
 * The spec version this build reads and writes. A reader refuses any other `major`. Minor 1
 * (#1976) added the time buckets and the two embedded graphs; `UI_SPEC_MINORS` says what each
 * minor added.
 */
export const UI_SPEC_VERSION = { major: 1, minor: 1 } as const;

export const UI_LIMITS = {
  /** A spec as canonical JSON (sorted keys, no whitespace), in UTF-8 bytes. */
  specBytes: 64 * 1024,
  /** Components in a view, the root included. */
  nodes: 200,
  /** Levels of nesting, the root being level 1. */
  depth: 8,
  /** Data bindings a view may declare. */
  bindings: 16,
  /** Columns of a `table`. */
  columns: 8,
  /** Rows one binding answers, and the most a `limit` may ask for. */
  rows: 100,
  /** Rows a binding answers when it names no `limit`. */
  rowsDefault: 50,
  /**
   * The render budget (#1975): rows a whole view may draw, summed over every component that
   * draws data. A `table` or `list` counts its binding's `limit` (or the source's default), a
   * `bar-list` or `status-counts` the most groups its source answers, a `key-value` its pairs
   * and a `stat` one; of spec 1.1, a `timeline` its buckets and a graph its nodes and its edges. Many components on one binding each count: the binding is read once and
   * drawn once a component.
   */
  drawnRows: 1000,
  /** Groups a `groups` binding answers, and rows a `bar-list` draws. */
  groups: 20,
  /** Pairs of a `key-value`. */
  pairs: 12,
  /** Columns of a `grid`. */
  gridColumns: 4,
  /** Grids on one path from the root: a grid may hold a grid, and no deeper. */
  gridNesting: 2,
  /** `note` components in a view. */
  notes: 6,
  /** Spec 1.1: `workflow-graph` and `dependency-graph` components in a view. */
  graphs: 4,
  /** Spec 1.1: buckets a `runs.countByTime` binding answers, and bars a `timeline` draws. */
  timeBuckets: 30,
  noteChars: 600,
  /** Lines of one note. */
  noteLines: 8,
  titleChars: 80,
  summaryChars: 200,
  /** A label, a section title, a column heading. */
  labelChars: 80,
  /** The line a data component shows when its binding answers nothing. */
  emptyChars: 120,
  /** The noun a count agrees with. */
  nounChars: 40,
  /** A node id or binding id. */
  idChars: 64,
  /** An id a binding's params name (a run, a plan, a workflow). */
  refChars: 200,
  /** Values of one enumerated filter. */
  filterValues: 16,
  /** Issues one validation answers; the rest are counted, not listed. */
  issues: 50,
} as const;
export type UiLimit = keyof typeof UI_LIMITS;

/** What a binding's answer is bounded by (`ui.data.query`, #1968). */
export const UI_DATA_LIMITS = {
  /** One binding's answer as JSON, in bytes. */
  bindingBytes: 64 * 1024,
  /** A whole `ui.data.query` result, in bytes. */
  resultBytes: 256 * 1024,
  /** A text or machine cell, in UTF-16 units; longer values are cut by the daemon. */
  cellChars: 200,
  /** Calls a principal may make in a minute. */
  callsPerMinute: 60,
} as const;

/**
 * Characters no string in a spec may hold: controls (a tab and a line break included), format
 * characters (bidi overrides and isolates, zero-width spaces and joiners, the soft hyphen, tag
 * characters), private-use code points (a bundled symbol face could give one a glyph), lone
 * surrogates, the line and paragraph separators, and every other default-ignorable code point
 * (variation selectors, Hangul fillers), which draw nothing and can carry hidden text.
 */
const FORBIDDEN_CHARACTER = /[\p{Cc}\p{Cf}\p{Co}\p{Cs}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/u;
const FORBIDDEN_CHARACTERS = new RegExp(FORBIDDEN_CHARACTER.source, "gu");

export type UiTextProblem = "forbidden-character" | "not-nfc" | "untrimmed" | "too-many-lines";

const TEXT_PROBLEM_MESSAGES: Record<UiTextProblem, string> = {
  "forbidden-character":
    "holds a control, bidi, zero-width, private-use or other invisible character; use plain visible text",
  "not-nfc": "is not in Unicode NFC; normalize it",
  untrimmed: "starts or ends with white space",
  "too-many-lines": `has more than ${UI_LIMITS.noteLines} lines`,
};

/**
 * What is wrong with a spec string, or `undefined`. `multiline` is a note: it may break lines
 * with `\n` (never `\r` or a tab), up to `UI_LIMITS.noteLines`.
 */
export function uiTextProblem(text: string, options: { multiline?: boolean } = {}): UiTextProblem | undefined {
  const lines = options.multiline ? text.split("\n") : [text];
  if (lines.some((line) => FORBIDDEN_CHARACTER.test(line))) return "forbidden-character";
  if (text.normalize("NFC") !== text) return "not-nfc";
  if (text.trim() !== text) return "untrimmed";
  if (lines.length > UI_LIMITS.noteLines) return "too-many-lines";
  return undefined;
}

/** A bounded spec string: one line unless `multiline`, NFC, trimmed, visible characters only. */
export function uiText(max: number, options: { multiline?: boolean } = {}) {
  return z
    .string()
    .min(1)
    .max(max)
    .superRefine((text, ctx) => {
      const problem = uiTextProblem(text, options);
      if (problem)
        ctx.addIssue({ code: "custom", message: TEXT_PROBLEM_MESSAGES[problem], params: { uiCode: problem } });
    });
}

/**
 * Text from outside a spec (a run's name, a gate's question) made safe to draw as one inert
 * line: NFC, invisible and control characters replaced by a space, white space collapsed, cut
 * to `max` UTF-16 units on a code point boundary with an ellipsis. A data resolver passes every
 * text and machine cell through it.
 */
export function uiInertText(text: string, max: number = UI_DATA_LIMITS.cellChars): string {
  const plain = text.normalize("NFC").replace(FORBIDDEN_CHARACTERS, " ").replace(/\s+/gu, " ").trim();
  if (plain.length <= max) return plain;
  let cut = "";
  for (const point of plain) {
    if (cut.length + point.length > max - 1) break;
    cut += point;
  }
  return `${cut.trimEnd()}…`;
}

/** A node id or a binding id: what feedback and compare anchor to. */
export const UiIdSchema = z
  .string()
  .regex(/^[A-Za-z][A-Za-z0-9_-]{0,63}$/, "an id: a letter, then letters, digits, _ or -");
export type UiId = z.infer<typeof UiIdSchema>;

/** A field of a data source, or `$count`: the number of rows a binding matches. */
export const UiFieldNameSchema = z
  .string()
  .regex(/^\$?[A-Za-z][A-Za-z0-9]{0,63}$/, "a field name from the binding's data source");

/** The field every `rows` binding has beside its source's own: how many rows match. */
export const UI_COUNT_FIELD = "$count";

/** An id a binding's params name: a run, a plan (or its key), a workflow, a request, a work item. */
export const UiRefIdSchema = z
  .string()
  .regex(/^[A-Za-z0-9][A-Za-z0-9._:-]{0,199}$/, "an id: letters, digits and . _ : -, at most 200 characters");

/**
 * The relative windows a binding may filter by. The daemon resolves one against its own clock
 * when the binding is queried; a spec never holds an instant.
 */
export const UI_WINDOWS = ["PT1H", "P1D", "P7D", "P30D"] as const;
export const UiWindowSchema = z.enum(UI_WINDOWS);
export type UiWindow = z.infer<typeof UiWindowSchema>;

/** A window's length in milliseconds. */
export const UI_WINDOW_MS: Readonly<Record<UiWindow, number>> = {
  PT1H: 3_600_000,
  P1D: 86_400_000,
  P7D: 7 * 86_400_000,
  P30D: 30 * 86_400_000,
};

/**
 * Spec 1.1 (#1976): the windows a count over time may cover, and the bucket each is cut into.
 * A day is counted by the hour, a week and thirty days by the day. The pairs are fixed here, so
 * a spec chooses a window and never a bucket width, an axis or an instant, and no window makes
 * more than `UI_LIMITS.timeBuckets` buckets.
 */
export const UI_TIME_WINDOWS = ["P1D", "P7D", "P30D"] as const satisfies readonly UiWindow[];
export const UiTimeWindowSchema = z.enum(UI_TIME_WINDOWS);
export type UiTimeWindow = z.infer<typeof UiTimeWindowSchema>;

export const UI_TIME_BUCKETS: Readonly<Record<UiTimeWindow, { bucketMs: number; buckets: number }>> = {
  P1D: { bucketMs: 3_600_000, buckets: 24 },
  P7D: { bucketMs: 86_400_000, buckets: 7 },
  P30D: { bucketMs: 86_400_000, buckets: 30 },
};

/** Spec 1.1: which instant of a run a count over time buckets it by. */
export const UI_TIME_FIELDS = ["created", "finished"] as const;
export const UiTimeFieldSchema = z.enum(UI_TIME_FIELDS);
export type UiTimeField = z.infer<typeof UiTimeFieldSchema>;

/**
 * `value` as canonical JSON: object keys sorted, no white space. What a spec's size is measured
 * on and what its digest is taken over, so two spellings of one spec are one spec. The value
 * must already be plain JSON (`validateUiSpec` checks that before it calls this).
 */
export function canonicalJson(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map((item) => canonicalJson(item)).join(",")}]`;
  if (value !== null && typeof value === "object") {
    const record = value as Record<string, unknown>;
    return `{${Object.keys(record)
      .sort()
      .map((key) => `${JSON.stringify(key)}:${canonicalJson(record[key])}`)
      .join(",")}}`;
  }
  return JSON.stringify(value) ?? "null";
}

/** UTF-8 bytes of `text`, by an API a browser has too. */
export function utf8Bytes(text: string): number {
  return new TextEncoder().encode(text).length;
}
