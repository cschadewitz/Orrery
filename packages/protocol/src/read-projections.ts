/**
 * Bounded read projections: the limits, primitives, row shapes and strict decoding that every
 * read facade shares (#2004, tracking #2002; shared with the mobile contract of #472).
 *
 * A daemon is read from other devices through thin wire families: `dashboard.*` (dashboard.ts)
 * for a credential or a browser session, `mobile.*` for an enrolled phone. Each family owns its
 * methods, its packet kinds and its context. What they must not each own is the row a run or a
 * waiting item is projected to, how much of a bounded list a packet holds, how long an id may be,
 * or what a consumer refuses before it reads a value. Two copies of those drift, so they are
 * defined here once and a family adds fields beside them.
 *
 * This module registers no method and no packet kind, so nothing in it is reachable over the wire
 * by itself. It imports nothing from Node and nothing from `@orrery/core` at run time, so a web
 * bundle can include it.
 *
 * The rules, all enforced here:
 *
 * - **Bytes before meaning.** {@link decodeProjectionJson} refuses an oversized body, invalid
 *   UTF-8, duplicate keys, a number that does not fit a double (`1e400`) and nesting past
 *   {@link PROJECTION_MAX_DEPTH} before any value is built. `JSON.parse` does none of that.
 * - **A schema is an allowlist.** A field a schema does not name is dropped when a packet is
 *   decoded, and a producer validates what it sends with the same schema, so such a field never
 *   reaches a screen, a cache or a log, and cannot leave the daemon either.
 * - **Unknown enum values fail the packet**, with one exception: an attention item whose `source`
 *   a build does not know becomes a {@link ProjectionGenericAttentionItem}, a row that can only
 *   say something is waiting elsewhere. That is the seam later sources arrive through.
 * - **`revision` is opaque**: compare for equality, never order. `asOf` is for presentation.
 * - **A refusal is a fixed reason** ({@link ProjectionRejectReason}) and at most a path. It never
 *   carries the text that was refused.
 * - **Completeness is stated, never inferred** from a row count ({@link PROJECTION_COMPLETENESS}).
 */
import { z } from "zod";
import { DisplayStatusSchema } from "./status.js";

/** Rows in a page when the caller names no `limit`. */
export const PROJECTION_PAGE_SIZE = 50;
/** Rows in any one list: a page, a run's steps, a run's artifact references. */
export const PROJECTION_MAX_PAGE_SIZE = 100;
/** UTF-8 bytes of text in one packet. */
export const PROJECTION_TEXT_BYTES = 16 * 1024;
/** Bytes of one decoded reply or frame, capped before parsing. */
export const PROJECTION_PACKET_BYTES = 256 * 1024;
/** Nesting of one body: the outermost value is depth 0, and nothing may sit deeper than this. */
export const PROJECTION_MAX_DEPTH = 16;
/** Characters in an id or an opaque revision. */
export const PROJECTION_ID_LENGTH = 512;
/** Characters in a run title or an attention summary. */
export const PROJECTION_SUMMARY_LENGTH = 500;
/** Characters in an opaque page cursor. */
export const PROJECTION_CURSOR_LENGTH = 2048;
/** Characters in a capability, an attention source or another short machine word. */
export const PROJECTION_NAME_LENGTH = 80;

/** An id, or an opaque revision. */
export const ProjectionIdSchema = z.string().min(1).max(PROJECTION_ID_LENGTH);
/** A short machine word. */
export const ProjectionNameSchema = z.string().min(1).max(PROJECTION_NAME_LENGTH);
/** A count, a version component or a sequence: a nonnegative integer every consumer holds exactly. */
export const ProjectionCountSchema = z.number().int().min(0).max(Number.MAX_SAFE_INTEGER);
/** UTC only, so two consumers never disagree about an offset. */
export const ProjectionInstantSchema = z.iso.datetime();
/** An opaque page cursor: handed back as received, never read. */
export const ProjectionCursorSchema = z.string().min(1).max(PROJECTION_CURSOR_LENGTH);

/** How much of a bounded collection a packet holds. Never inferred from a row count. */
export const PROJECTION_COMPLETENESS = ["complete", "truncated", "omitted"] as const;
export const ProjectionCompletenessSchema = z.enum(PROJECTION_COMPLETENESS);
export type ProjectionCompleteness = z.infer<typeof ProjectionCompletenessSchema>;

/** The limits a session states, so a consumer can hold a reply to them. */
export const ProjectionLimitsSchema = z.object({
  pageSize: z.literal(PROJECTION_PAGE_SIZE),
  maxPageSize: z.literal(PROJECTION_MAX_PAGE_SIZE),
  textBytes: z.literal(PROJECTION_TEXT_BYTES),
  packetBytes: z.literal(PROJECTION_PACKET_BYTES),
});
export type ProjectionLimits = z.infer<typeof ProjectionLimitsSchema>;
/** {@link ProjectionLimitsSchema}'s one value. */
export const PROJECTION_LIMITS: ProjectionLimits = {
  pageSize: PROJECTION_PAGE_SIZE,
  maxPageSize: PROJECTION_MAX_PAGE_SIZE,
  textBytes: PROJECTION_TEXT_BYTES,
  packetBytes: PROJECTION_PACKET_BYTES,
};

const omittedIsEmpty = (completeness: ProjectionCompleteness, rows: readonly unknown[]): boolean =>
  completeness !== "omitted" || rows.length === 0;

/**
 * Why a run, a step or an agent's handshake failed: the recorded code when it is a machine word,
 * never the error's text. A code that is not one is sent as `UNKNOWN`.
 *
 * It carries no `retryable`: the log records what failed, not whether the executor would have
 * tried again, and a reader is not told something the daemon does not know. A later attempt at
 * the same node is a step row of its own.
 */
export const ProjectionFailureSchema = z.object({ code: z.string().regex(/^[A-Z][A-Z0-9_]{0,79}$/) });
export type ProjectionFailure = z.infer<typeof ProjectionFailureSchema>;

/** One step attempt of a run, as a run's detail lists it. A family adds fields beside these. */
export const ProjectionRunStepSchema = z.object({
  stepRunId: ProjectionIdSchema,
  nodeId: ProjectionIdSchema,
  status: DisplayStatusSchema,
  updatedAt: ProjectionInstantSchema,
});
export type ProjectionRunStep = z.infer<typeof ProjectionRunStepSchema>;

/** One run as a list or a detail shows it. A family adds fields beside these; it redefines none. */
export const ProjectionRunSchema = z
  .object({
    runId: ProjectionIdSchema,
    workflowId: ProjectionIdSchema,
    status: DisplayStatusSchema,
    /** The public projection of the run's title, never a launch variable or a prompt. */
    title: z.string().max(PROJECTION_SUMMARY_LENGTH),
    updatedAt: ProjectionInstantSchema,
    /** This run's own event position. Never compared with another run's. */
    observedSeq: ProjectionCountSchema,
    steps: z.array(ProjectionRunStepSchema).max(PROJECTION_MAX_PAGE_SIZE),
    artifacts: z
      .array(
        z.object({
          artifactId: ProjectionIdSchema,
          stepRunId: ProjectionIdSchema,
          mediaType: z.string().min(1).max(255),
          revision: ProjectionIdSchema,
        }),
      )
      .max(PROJECTION_MAX_PAGE_SIZE),
    detailCompleteness: z.object({ steps: ProjectionCompletenessSchema, artifacts: ProjectionCompletenessSchema }),
  })
  .refine((run) => omittedIsEmpty(run.detailCompleteness.steps, run.steps), {
    path: ["steps"],
    message: "omitted steps must be empty",
  })
  .refine((run) => omittedIsEmpty(run.detailCompleteness.artifacts, run.artifacts), {
    path: ["artifacts"],
    message: "omitted artifacts must be empty",
  });
export type ProjectionRun = z.infer<typeof ProjectionRunSchema>;

/** One page of runs. */
export const ProjectionRunsPageSchema = z.object({
  items: z.array(ProjectionRunSchema).max(PROJECTION_MAX_PAGE_SIZE),
  nextCursor: ProjectionCursorSchema.nullable(),
  /** About the page of runs only; each run says how complete its own detail is. */
  truncated: z.boolean(),
  /** The page no longer continues the one before it: drop the cursors and read page one. */
  restartRequired: z.boolean(),
});
export type ProjectionRunsPage = z.infer<typeof ProjectionRunsPageSchema>;

/** The attention sources a build renders in full. Any other value renders generically. */
export const PROJECTION_ATTENTION_SOURCES = ["gate", "permission", "failure"] as const;
export type ProjectionAttentionSource = (typeof PROJECTION_ATTENTION_SOURCES)[number];
const knownSource = (source: string): source is ProjectionAttentionSource =>
  (PROJECTION_ATTENTION_SOURCES as readonly string[]).includes(source);

/** One thing that waits on a person. */
export const ProjectionAttentionItemSchema = z
  .object({
    source: z.enum(PROJECTION_ATTENTION_SOURCES),
    runId: ProjectionIdSchema,
    stepRunId: ProjectionIdSchema.optional(),
    /** A human-input id, not a Request id. */
    requestId: ProjectionIdSchema.optional(),
    /** `durable`: recorded in the run's log. `live`: held open with an agent's turn, and gone with it. */
    lifetime: z.enum(["durable", "live"]),
    state: z.enum(["pending", "answered", "expired"]),
    /** Public text that places the item. Never an option, an answer value or a tool call's arguments. */
    summary: z.string().max(PROJECTION_SUMMARY_LENGTH),
    openedAt: ProjectionInstantSchema,
    /** Whether what would take an answer is there: a `live` item's agent turn can be gone. */
    owner: z.enum(["available", "unavailable", "unknown"]),
    evidence: z.object({
      completeness: ProjectionCompletenessSchema,
      artifactIds: z.array(ProjectionIdSchema).max(PROJECTION_MAX_PAGE_SIZE),
    }),
  })
  .refine((item) => omittedIsEmpty(item.evidence.completeness, item.evidence.artifactIds), {
    path: ["evidence", "artifactIds"],
    message: "omitted evidence must list no artifacts",
  });
export type ProjectionAttentionItem = z.infer<typeof ProjectionAttentionItemSchema>;

/**
 * What is kept of an item whose `source` a build does not know: enough to place a row that says
 * something is waiting, and nothing whose meaning that source defines.
 */
export const ProjectionGenericAttentionItemSchema = z.object({
  source: ProjectionNameSchema.refine((source) => !knownSource(source), "a known source is held to its full shape"),
  runId: ProjectionIdSchema,
  openedAt: ProjectionInstantSchema,
});
export type ProjectionGenericAttentionItem = z.infer<typeof ProjectionGenericAttentionItemSchema>;

export type ProjectionAttentionRow = ProjectionAttentionItem | ProjectionGenericAttentionItem;

/** Whether a decoded row came from a source this build knows, so it holds the full item. */
export function isKnownAttentionItem(row: ProjectionAttentionRow): row is ProjectionAttentionItem {
  return knownSource(row.source);
}

/** One page of what waits on a person. */
export const ProjectionAttentionPageSchema = z.object({
  items: z
    .array(z.union([ProjectionAttentionItemSchema, ProjectionGenericAttentionItemSchema]))
    .max(PROJECTION_MAX_PAGE_SIZE),
  /** The daemon's one count of what waits on a person. Never tallied from `items`. */
  waiting: ProjectionCountSchema,
  nextCursor: ProjectionCursorSchema.nullable(),
  truncated: z.boolean(),
});
export type ProjectionAttentionPage = z.infer<typeof ProjectionAttentionPageSchema>;

/**
 * The packet envelope every read family answers in: `{ schema, kind, context, asOf, revision,
 * data }`. `major` is the family's own schema major and `context` its own shape (who the packet
 * was produced for, compared by the consumer before anything is rendered).
 */
export const projectionPacket = <K extends string, C extends z.ZodType, D extends z.ZodType>(
  major: number,
  kind: K,
  context: C,
  data: D,
) =>
  z.object({
    schema: z.object({ major: z.literal(major), minor: ProjectionCountSchema }),
    kind: z.literal(kind),
    context,
    asOf: ProjectionInstantSchema,
    /** Opaque: compared for equality only. */
    revision: ProjectionIdSchema,
    data,
  });

/** A daemon sends at most one invalidation for one collection and one run in this long. */
export const PROJECTION_INVALIDATION_INTERVAL_MS = 1000;

/**
 * The params of a read family's invalidation: the notification that says a collection the
 * consumer read went stale, so it rereads. It names what to reread and carries nothing of it:
 * a collection, at most one run of it, that run's event position, and a fixed word for why.
 *
 * - `runId` narrows a collection named in `perRun` to one run. Any other collection is reread
 *   whole and takes none.
 * - `seq` is that run's own event position, the number a run row carries as `observedSeq`. It is
 *   not a revision and not a cursor across runs, so it comes only with a `runId`. A consumer that
 *   holds the run at that position or later has nothing to reread.
 * - `reason` is one of the family's fixed words, for logs and tests. It is never shown.
 *
 * An absent member is left out; `null` is refused. A consumer that cannot read an invalidation
 * does not ignore it: it rereads everything it holds.
 */
export const projectionInvalidation = <
  const C extends readonly [string, ...string[]],
  const R extends readonly [string, ...string[]],
>(
  collections: C,
  perRun: readonly C[number][],
  reasons: R,
) =>
  z
    .object({
      collection: z.enum(collections),
      runId: ProjectionIdSchema.optional(),
      seq: ProjectionCountSchema.optional(),
      reason: z.enum(reasons),
    })
    .refine((params) => params.seq === undefined || params.runId !== undefined, {
      path: ["seq"],
      message: "seq is a run's position and needs that run",
    })
    .refine((params) => params.runId === undefined || perRun.includes(params.collection), {
      path: ["runId"],
      message: "this collection is reread whole",
    });

/** Why a body or a packet was refused. Fixed words: safe to log and to show. */
export const PROJECTION_REJECT_REASONS = [
  "too-large",
  "invalid-utf8",
  "invalid-json",
  "duplicate-key",
  "nonfinite-number",
  "too-deep",
  "schema-major",
  "unknown-kind",
  "unexpected-kind",
  "protocol-major",
  "text-too-large",
  "invalid",
] as const;
export type ProjectionRejectReason = (typeof PROJECTION_REJECT_REASONS)[number];

export type ProjectionDecodeResult<T> =
  | { readonly ok: true; readonly value: T }
  | {
      readonly ok: false;
      readonly reason: ProjectionRejectReason;
      /** Where an `invalid` value sits, as dotted member names and indices. Never the value. */
      readonly path?: string;
    };

/** A refusal: the reason, and the path when there is one. */
export const projectionRefusal = (
  reason: ProjectionRejectReason,
  path?: string,
): { ok: false; reason: ProjectionRejectReason; path?: string } =>
  path === undefined ? { ok: false, reason } : { ok: false, reason, path };

/** A schema failure as a refusal: `invalid`, at the first issue's path. Never the value. */
export const projectionInvalid = (error: z.ZodError) => projectionRefusal("invalid", error.issues[0]?.path.join("."));

class Refusal extends Error {
  constructor(readonly reason: ProjectionRejectReason) {
    super(reason);
  }
}

const NUMBER = /-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/y;
const WHITESPACE = /[ \t\n\r]*/y;

/** A JSON reader that refuses what `JSON.parse` lets through: see {@link decodeProjectionJson}. */
function readJson(text: string): unknown {
  let at = 0;
  const bad = (): never => {
    throw new Refusal("invalid-json");
  };
  const skip = () => {
    WHITESPACE.lastIndex = at;
    WHITESPACE.exec(text);
    at = WHITESPACE.lastIndex;
  };
  const string = (): string => {
    const from = at;
    at += 1;
    while (at < text.length && text[at] !== '"') at += text[at] === "\\" ? 2 : 1;
    if (at >= text.length) bad();
    at += 1;
    try {
      // One string token: JSON.parse applies the escape and control-character rules.
      return JSON.parse(text.slice(from, at)) as string;
    } catch {
      return bad();
    }
  };
  const value = (depth: number): unknown => {
    if (depth > PROJECTION_MAX_DEPTH) throw new Refusal("too-deep");
    skip();
    const char = text[at];
    if (char === "{") {
      const object: Record<string, unknown> = {};
      at += 1;
      skip();
      if (text[at] === "}") return ((at += 1), object);
      for (;;) {
        skip();
        if (text[at] !== '"') bad();
        const key = string();
        if (Object.hasOwn(object, key)) throw new Refusal("duplicate-key");
        skip();
        if (text[at] !== ":") bad();
        at += 1;
        // Defined, not assigned, so a member named `__proto__` is data like any other.
        Object.defineProperty(object, key, {
          value: value(depth + 1),
          enumerable: true,
          writable: true,
          configurable: true,
        });
        skip();
        if (text[at] === "}") return ((at += 1), object);
        if (text[at] !== ",") bad();
        at += 1;
      }
    }
    if (char === "[") {
      const array: unknown[] = [];
      at += 1;
      skip();
      if (text[at] === "]") return ((at += 1), array);
      for (;;) {
        array.push(value(depth + 1));
        skip();
        if (text[at] === "]") return ((at += 1), array);
        if (text[at] !== ",") bad();
        at += 1;
      }
    }
    if (char === '"') return string();
    for (const [word, literal] of [
      ["true", true],
      ["false", false],
      ["null", null],
    ] as const) {
      if (text.startsWith(word, at)) return ((at += word.length), literal);
    }
    NUMBER.lastIndex = at;
    const match = NUMBER.exec(text);
    if (!match) return bad();
    at = NUMBER.lastIndex;
    const number = Number(match[0]);
    // `1e400` is valid JSON and reads as Infinity. Refused wherever it sits, known field or not.
    if (!Number.isFinite(number)) throw new Refusal("nonfinite-number");
    return number;
  };
  const result = value(0);
  skip();
  if (at !== text.length) bad();
  return result;
}

/**
 * Decode one reply body or frame, strictly, before anything reads it. Refuses more than
 * {@link PROJECTION_PACKET_BYTES}, invalid UTF-8, anything that is not exactly one JSON value, a
 * repeated member name, a number outside a double's range and nesting past
 * {@link PROJECTION_MAX_DEPTH}. Takes bytes on purpose: the cap applies to what arrived (after
 * any decompression), not to a string someone already built from it.
 */
export function decodeProjectionJson(bytes: Uint8Array): ProjectionDecodeResult<unknown> {
  if (bytes.byteLength > PROJECTION_PACKET_BYTES) return projectionRefusal("too-large");
  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    return projectionRefusal("invalid-utf8");
  }
  try {
    return { ok: true, value: readJson(text) };
  } catch (error) {
    if (error instanceof Refusal) return projectionRefusal(error.reason);
    throw error;
  }
}

/** The depth and number rules again, for a value that did not come through {@link decodeProjectionJson}. */
export function projectionOutOfBounds(value: unknown, depth = 0): ProjectionRejectReason | undefined {
  if (depth > PROJECTION_MAX_DEPTH) return "too-deep";
  if (typeof value === "number") return Number.isFinite(value) ? undefined : "nonfinite-number";
  if (value === null || typeof value !== "object") return undefined;
  for (const item of Array.isArray(value) ? value : Object.values(value)) {
    const reason = projectionOutOfBounds(item, depth + 1);
    if (reason) return reason;
  }
  return undefined;
}

/** An own member of a plain object, or `undefined`: never a prototype's, never an array's. */
export const projectionMember = (value: unknown, key: string): unknown =>
  value !== null && typeof value === "object" && !Array.isArray(value) && Object.hasOwn(value, key)
    ? (value as Record<string, unknown>)[key]
    : undefined;

/** A well-formed major that is simply not `supported`: a version mismatch, not a malformed packet. */
export const projectionOtherMajor = (value: unknown, supported: number): boolean =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0 && value !== supported;
