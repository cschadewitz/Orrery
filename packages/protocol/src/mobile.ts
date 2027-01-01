/**
 * The mobile companion's read contract, v1 (#472; experimental flag `mobile-companion`).
 *
 * A paired phone reads the daemon through `mobile.*` methods that answer one packet each, and
 * hears `mobile.invalidated` when something it read went stale. This module is that contract:
 * the method names, the packet schemas, the limits, the errors a read may answer with, and the
 * strict decoder a consumer puts in front of them. The daemon's facade
 * (`packages/daemon/src/mobile-facade.ts`) answers the five read methods as of protocol 2.121,
 * only with the flag on and only to a device credential holding `mobile.read`. As of 2.122 it
 * also serves the `mobile.invalidated` feed (`mobile.watch`, over `/socket`), renews a device
 * credential against the device key (`mobile.renew`) and limits how often one enrollment may ask
 * (`MOBILE_RATE_LIMITED`).
 *
 * | Method | Answers |
 * | --- | --- |
 * | `mobile.session {}` | `session` |
 * | `mobile.runs { status?, cursor?, limit? }` | `runs`, newest first, each run's detail `omitted` |
 * | `mobile.run { runId }` | `runs`, one item, with its steps and artifact references |
 * | `mobile.attention { cursor?, limit? }` | `attention` |
 * | `mobile.artifact { runId, artifactId }` | `artifact` |
 * | `mobile.watch {}` | `{ instanceId }`, then `mobile.invalidated` notifications (not a packet) |
 * | `mobile.renew { proof? }` | a challenge, then the renewed credential (not a packet) |
 * | `mobile.catalog {}` | the kinds and pinned launches this enrollment may send (2.124) |
 * | `mobile.commandPrepare { kind, target, payload }` | a presentation and a nonce (2.124) |
 * | `mobile.commandSubmit { commandId, kind, target, presentationRevision, payload, signature }` | a receipt (2.124) |
 * | `mobile.commandGet { commandId }` | the receipt, or `absent` (2.124) |
 * | `mobile.fileStat`, `mobile.filePiece` | a run's pictures and files (2.198): see `mobile-files.ts` |
 *
 * The rules that are easy to get wrong, all enforced here:
 *
 * - **Bytes before meaning.** {@link decodeMobileJson} refuses an oversized body, invalid UTF-8,
 *   a byte order mark, duplicate keys, a lone surrogate escape, a number that does not fit a
 *   double (`1e400`) and nesting past {@link MOBILE_MAX_DEPTH} before any value is built.
 *   `JSON.parse` does none of that.
 * - **Integers are written as integers.** Every number this contract names is an integer, and an
 *   integer field takes only the integer lexical form: `1.0`, `1e2` and `1e-400` are refused
 *   there, whatever double they would round to. `-0` is read as `0`.
 * - **Additive fields decode and are dropped.** A schema here is an allowlist: a field it does
 *   not name never reaches a screen, a cache or a log. The daemon facade sends the parsed output
 *   of these schemas, not the value it validated, so that a field not named here cannot leave
 *   the daemon either.
 * - **Unknown enum values fail the packet**, with one exception: an attention item whose `source`
 *   this build does not know becomes a {@link MobileGenericAttentionItem}, a row that can only
 *   say "open on desktop". The other items and the count are untouched. That is the seam later
 *   sources (a coordinator question, a peer mention) arrive through.
 * - **`revision` is opaque**: compare for equality, never order. `asOf` is for presentation.
 * - **A refusal is a fixed reason** ({@link MobileRejectReason}) and at most a path. It never
 *   carries the text that was refused.
 * - **A failed read is a fixed code** ({@link MOBILE_ERROR_RETRYABLE}) and whether to try again.
 *   Its message is one fixed sentence per code and is never shown.
 *
 * The same fixtures hold every consumer to this: `packages/protocol/fixtures/mobile-v1/`, read by
 * this package's tests today and meant to be read, by relative path, by the native clients. Its
 * README lists the byte and string rules every consumer must match. The superseded draft that
 * this grew from is `docs/archive/preparation/swiftui-readonly-pilot/contract.md`.
 */
import { z } from "zod";
import { DISPLAY_STATUSES, DisplayStatusSchema } from "./status.js";

/** The workstream's experimental flag (packages/core/src/features.ts). */
export const MOBILE_COMPANION_FLAG = "mobile-companion";

/** The packet schema major this build reads and writes. A change of mandatory meaning bumps it. */
export const MOBILE_SCHEMA_MAJOR = 1;
/**
 * The packet schema minor this build writes. Minor 1 (protocol 2.124) adds the session's optional
 * `policy` and the `commands` capability; a minor 0 reader drops the one and ignores the other,
 * so it stays a correct read-only client of a daemon that serves commands.
 */
export const MOBILE_SCHEMA_MINOR = 1;
/** The daemon protocol major a session must report. */
export const MOBILE_PROTOCOL_MAJOR = 2;

/** Rows in a page when the caller names no `limit`. */
export const MOBILE_PAGE_SIZE = 50;
/** Rows in any one list: a page, a run's steps, a run's artifact references. */
export const MOBILE_MAX_PAGE_SIZE = 100;
/** UTF-8 bytes of artifact text in one packet. */
export const MOBILE_TEXT_BYTES = 16 * 1024;
/** Bytes of one decoded reply or frame, capped before parsing. */
export const MOBILE_PACKET_BYTES = 256 * 1024;
/** Nesting of one body: the outermost value is depth 0, and nothing may sit deeper than this. */
export const MOBILE_MAX_DEPTH = 16;
/** Unicode code points (not UTF-16 units, not graphemes) in an id or an opaque revision. */
export const MOBILE_ID_LENGTH = 512;
/** Unicode code points in a run title or an attention summary. */
export const MOBILE_SUMMARY_LENGTH = 500;
/** Unicode code points in an opaque page cursor. */
export const MOBILE_CURSOR_LENGTH = 2048;
/** Unicode code points in a capability, an attention source or an invalidation reason. */
export const MOBILE_NAME_LENGTH = 80;
/** Capabilities one session may list. */
export const MOBILE_MAX_CAPABILITIES = 32;

/** The notification a watching phone receives. It names what to reread and carries no content. */
export const MOBILE_INVALIDATED = "mobile.invalidated";

export const MOBILE_SESSION_METHOD = "mobile.session";
export const MOBILE_RUNS_METHOD = "mobile.runs";
export const MOBILE_RUN_METHOD = "mobile.run";
export const MOBILE_ATTENTION_METHOD = "mobile.attention";
export const MOBILE_ARTIFACT_METHOD = "mobile.artifact";
/** The read methods (protocol 2.121). Each needs a device credential holding `mobile.read`. */
export const MOBILE_READ_METHODS = [
  MOBILE_SESSION_METHOD,
  MOBILE_RUNS_METHOD,
  MOBILE_RUN_METHOD,
  MOBILE_ATTENTION_METHOD,
  MOBILE_ARTIFACT_METHOD,
] as const;
export type MobileReadMethod = (typeof MOBILE_READ_METHODS)[number];

/**
 * Start this connection's `mobile.invalidated` feed (protocol 2.122). Only over `/socket`: the
 * feed's lifetime is the connection's.
 */
export const MOBILE_WATCH_METHOD = "mobile.watch";
/** Renew the device credential against a signature by the enrolled device key (protocol 2.122). */
export const MOBILE_RENEW_METHOD = "mobile.renew";
/**
 * Every `mobile.*` method a device holding `mobile.read` may call: the reads, the feed, renewal
 * and, as of protocol 2.124, the command methods ({@link MOBILE_COMMAND_METHODS}), which further
 * need the enrollment's `commands` policy.
 */
export const MOBILE_METHODS = [
  ...MOBILE_READ_METHODS,
  MOBILE_WATCH_METHOD,
  MOBILE_RENEW_METHOD,
  "mobile.catalog",
  "mobile.commandPrepare",
  "mobile.commandSubmit",
  "mobile.commandGet",
] as const;
export type MobileMethod = (typeof MOBILE_METHODS)[number];

/**
 * What one enrollment may ask of the daemon (protocol 2.122). Each is a token bucket of that
 * size that refills evenly over a minute, kept in memory, so a restart forgets them. Past one,
 * a call answers `MOBILE_RATE_LIMITED`. An artifact read is also a read and spends one of each.
 * `mobile.watch` is a read; `mobile.renew` has its own, smaller allowance.
 */
export const MOBILE_READS_PER_MINUTE = 120;
export const MOBILE_ARTIFACT_READS_PER_MINUTE = 20;
export const MOBILE_RENEWALS_PER_MINUTE = 6;
/** At most one `mobile.invalidated` for one collection and run in this many milliseconds. */
export const MOBILE_INVALIDATION_INTERVAL_MS = 1000;
/** How long a renewal challenge can be answered. One answer each. */
export const MOBILE_RENEW_NONCE_TTL_SECONDS = 60;

/**
 * Why the daemon closed a device's socket, as the WebSocket close code. `4401` is the one every
 * credential gets when it is revoked or expires (pair again, or use the renewed credential);
 * `4403` says this device may no longer read; `4409` says a newer socket of the same enrollment
 * replaced this one, which holds one socket at a time.
 */
export const MOBILE_CLOSE_CODES = { authInvalid: 4401, forbidden: 4403, superseded: 4409 } as const;

/**
 * The capabilities this build knows, and the methods (or, for `watch`, the
 * notification) each one enables. A session that does not list a capability gets none of its
 * methods called. `mobile.session` needs none. A capability not named here enables nothing.
 */
export const MOBILE_CAPABILITIES = {
  runs: [MOBILE_RUNS_METHOD, MOBILE_RUN_METHOD],
  attention: [MOBILE_ATTENTION_METHOD],
  artifact: [MOBILE_ARTIFACT_METHOD],
  watch: [MOBILE_INVALIDATED],
} as const satisfies Record<string, readonly string[]>;
export type MobileCapability = keyof typeof MOBILE_CAPABILITIES;

/**
 * Every error code a `mobile.*` read answers with, and whether trying the same read again can
 * help. A read never answers with another code, and never with text taken from a run, a step,
 * an agent or the host: the message is one fixed sentence per code, and `details` is exactly
 * `{ retryable }` (absent on the three `AUTH_*` codes, which the transport and the guard also
 * send, and which are never retryable).
 *
 * A client holds these as its own local states (`fixtures/mobile-v1/local.json`):
 * `AUTH_REQUIRED` and `AUTH_INVALID` are `REVOKED` (the credential is gone or expired: discard
 * protected content and pair again), `AUTH_FORBIDDEN` is `DENIED` (this credential may not read
 * that: discard it, and do not say whether it exists), and `MOBILE_UNAVAILABLE` and
 * `MOBILE_RATE_LIMITED` are `UNAVAILABLE` (the second after a pause).
 * `RUN_NOT_FOUND` and `ARTIFACT_MISSING` say the same thing for a run or an artifact that does
 * not exist and for one outside the device's scope.
 */
export const MOBILE_ERROR_RETRYABLE = {
  AUTH_REQUIRED: false,
  AUTH_INVALID: false,
  AUTH_FORBIDDEN: false,
  PROTOCOL_MESSAGE: false,
  RUN_NOT_FOUND: false,
  ARTIFACT_MISSING: false,
  MOBILE_UNAVAILABLE: true,
  /** This enrollment asked too often (protocol 2.122). Wait, then ask again. */
  MOBILE_RATE_LIMITED: true,
} as const;
export type MobileErrorCode = keyof typeof MOBILE_ERROR_RETRYABLE;
/** The one message each code carries. Fixed words: safe to log, and never shown as content. */
export const MOBILE_ERROR_MESSAGES: Readonly<Record<MobileErrorCode, string>> = {
  AUTH_REQUIRED: "authentication required",
  AUTH_INVALID: "invalid credentials",
  AUTH_FORBIDDEN: "not permitted",
  PROTOCOL_MESSAGE: "invalid request",
  RUN_NOT_FOUND: "run not found",
  ARTIFACT_MISSING: "artifact not found",
  MOBILE_UNAVAILABLE: "the mobile read is unavailable; try again",
  MOBILE_RATE_LIMITED: "too many requests; try again later",
};

const id = z.string().min(1).max(MOBILE_ID_LENGTH);
const name = z.string().min(1).max(MOBILE_NAME_LENGTH);
/**
 * A version component or a sequence: a nonnegative integer every consumer language holds exactly.
 * {@link decodeMobileJson} reads a number written with a fraction or an exponent as a
 * {@link MobileJsonDecimal}, which this refuses, so only the integer lexical form gets here.
 */
const count = z.number().int().min(0).max(Number.MAX_SAFE_INTEGER);
/**
 * UTC only, so two consumers never disagree about an offset, with whole seconds or exactly three
 * fraction digits (what `Date.prototype.toISOString` writes). Any other precision is refused.
 */
const instant = z.iso.datetime().regex(/T\d{2}:\d{2}:\d{2}(?:\.\d{3})?Z$/);
const cursor = z.string().min(1).max(MOBILE_CURSOR_LENGTH);

/** Who a packet was produced for. The phone compares it with its enrollment before rendering. */
export const MobileContextSchema = z.object({
  workspaceId: z.uuid(),
  /** The daemon boot. A change resets cursors and live asks. */
  instanceId: z.uuid(),
  principalId: id,
  enrollmentId: id,
  policyRevision: id,
});
export type MobileContext = z.infer<typeof MobileContextSchema>;

/** How much of a bounded collection a packet holds. Never inferred from a row count. */
export const MOBILE_COMPLETENESS = ["complete", "truncated", "omitted"] as const;
export const MobileCompletenessSchema = z.enum(MOBILE_COMPLETENESS);
export type MobileCompleteness = z.infer<typeof MobileCompletenessSchema>;

export const MobileSessionDataSchema = z.object({
  protocol: z.object({ major: z.literal(MOBILE_PROTOCOL_MAJOR), minor: count }),
  /**
   * The only value of schema major 1, and what every v1 reader may rely on: this packet contract
   * reads. It stays `read-only` when the enrollment may send commands; that is said by `policy`
   * and the `commands` capability (schema minor 1), which a minor 0 reader never sees.
   */
  mode: z.literal("read-only"),
  /**
   * The enrollment's policy as the owner set it (schema minor 1, protocol 2.124). `mode` is an
   * open name: `read-only` or `commands` today, and one this build does not know enables nothing.
   * Commands are callable only when the session also lists the `commands` capability.
   */
  policy: z.object({ mode: name }).optional(),
  visibility: z.object({
    runs: z.enum(["owned", "all"]),
    workflows: z.union([z.literal("*"), z.array(id).max(MOBILE_MAX_PAGE_SIZE)]),
  }),
  /** Open names. One this build does not know enables nothing. */
  capabilities: z.array(name).max(MOBILE_MAX_CAPABILITIES),
  credentialExpiresAt: instant,
  limits: z.object({
    pageSize: z.literal(MOBILE_PAGE_SIZE),
    maxPageSize: z.literal(MOBILE_MAX_PAGE_SIZE),
    textBytes: z.literal(MOBILE_TEXT_BYTES),
    packetBytes: z.literal(MOBILE_PACKET_BYTES),
  }),
});
export type MobileSessionData = z.infer<typeof MobileSessionDataSchema>;

const omittedIsEmpty = (completeness: MobileCompleteness, rows: readonly unknown[]): boolean =>
  completeness !== "omitted" || rows.length === 0;

/**
 * What a phone names a file by (protocol 2.198): these two kinds of `FileRef` and no other. Listed
 * here on purpose, not taken from `FileRefSchema`, so that a kind added there does not reach phones.
 */
export const MobileFileRefSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("artifact"), artifactId: id }),
  z.object({ kind: z.literal("media"), runId: id, mediaId: id }),
]);
export type MobileFileRef = z.infer<typeof MobileFileRefSchema>;

/** One file in a list: a name, never bytes. */
export const MobileFileItemSchema = z.object({
  ref: MobileFileRefSchema,
  /** The step that made it. */
  stepRunId: id,
  /** A file name without folders, protected values replaced. Untrusted text. */
  name: z.string().min(1).max(255),
  /** What the producer said. `mobile.fileStat` answers the one the daemon checked. */
  mediaType: z.string().min(1).max(255),
  size: count,
});
export type MobileFileItem = z.infer<typeof MobileFileItemSchema>;

/**
 * The files that belong to a run or to an attention item (protocol 2.198). Absent when the daemon
 * does not list files there.
 */
export const MobileFilesSchema = z
  .object({ completeness: MobileCompletenessSchema, items: z.array(MobileFileItemSchema).max(MOBILE_MAX_PAGE_SIZE) })
  .refine((files) => omittedIsEmpty(files.completeness, files.items), {
    path: ["items"],
    message: "omitted files must be empty",
  });
export type MobileFiles = z.infer<typeof MobileFilesSchema>;

export const MobileRunSchema = z
  .object({
    runId: id,
    workflowId: id,
    status: DisplayStatusSchema,
    /** The public projection of the run's title, never a launch variable or a prompt. */
    title: z.string().max(MOBILE_SUMMARY_LENGTH),
    updatedAt: instant,
    /** This run's own event position. Never compared with another run's. */
    observedSeq: count,
    steps: z
      .array(z.object({ stepRunId: id, nodeId: id, status: DisplayStatusSchema, updatedAt: instant }))
      .max(MOBILE_MAX_PAGE_SIZE),
    artifacts: z
      .array(z.object({ artifactId: id, stepRunId: id, mediaType: z.string().min(1).max(255), revision: id }))
      .max(MOBILE_MAX_PAGE_SIZE),
    detailCompleteness: z.object({ steps: MobileCompletenessSchema, artifacts: MobileCompletenessSchema }),
    /** In `mobile.run`: what its steps made, oldest first. */
    files: MobileFilesSchema.optional(),
  })
  .refine((run) => omittedIsEmpty(run.detailCompleteness.steps, run.steps), {
    path: ["steps"],
    message: "omitted steps must be empty",
  })
  .refine((run) => omittedIsEmpty(run.detailCompleteness.artifacts, run.artifacts), {
    path: ["artifacts"],
    message: "omitted artifacts must be empty",
  });
export type MobileRun = z.infer<typeof MobileRunSchema>;

export const MobileRunsDataSchema = z.object({
  items: z.array(MobileRunSchema).max(MOBILE_MAX_PAGE_SIZE),
  nextCursor: cursor.nullable(),
  /** About the page of runs only; each run says how complete its own detail is. */
  truncated: z.boolean(),
  /** The page no longer continues the one before it: drop the cursors and read page one. */
  restartRequired: z.boolean(),
});
export type MobileRunsData = z.infer<typeof MobileRunsDataSchema>;

/** The attention sources this build renders in full. Any other value renders generically. */
export const MOBILE_ATTENTION_SOURCES = ["gate", "permission", "failure"] as const;
export type MobileAttentionSource = (typeof MOBILE_ATTENTION_SOURCES)[number];
const knownSource = (source: string): source is MobileAttentionSource =>
  (MOBILE_ATTENTION_SOURCES as readonly string[]).includes(source);
const attentionLifetime = z.enum(["durable", "live"]);
const attentionState = z.enum(["pending", "answered", "expired"]);

/**
 * Phone gates (protocol 2.172, #476): the shapes a phone may answer. Open: a `shape` this build
 * does not know decodes, and the phone treats the gate as answered on the desktop.
 */
export const MOBILE_PHONE_GATE_SHAPES = ["continue-or-stop"] as const;
export type MobilePhoneGateShape = (typeof MOBILE_PHONE_GATE_SHAPES)[number];
/** Unicode code points in a phone gate's step name: its gate node's id, as its author wrote it. */
export const MOBILE_PHONE_GATE_STEP_NAME_LENGTH = 80;
/**
 * The words a phone shows for a `continue-or-stop` gate, and nothing else: Orrery's, never the
 * workflow author's. `{workflowId}` and `{stepName}` are filled from {@link MobilePhoneGate}; how
 * long it has waited comes from the item's `openedAt`.
 */
export const MOBILE_PHONE_GATE_WORDS = {
  question: "Let {workflowId} continue past {stepName}?",
  continue: "Continue",
  stop: "Stop the run",
} as const;

/**
 * A gate a phone may answer (protocol 2.172): its workflow marked it `phone: continue-or-stop`,
 * the daemon verified from the graph the run pinned that `continueOptionId` routes past the gate
 * and `stopOptionId` to an `end` that stops the run, and this device may answer it (its policy is
 * `commands`, it holds the command grant and a confirmation key, and the run is in its scope).
 * Absent on every other gate, and on every gate for any other device: the phone then says to
 * answer on the desktop. No question, label or prompt text is ever in it. A phone detects the
 * feature by this member alone, never by the protocol minor.
 */
export const MobilePhoneGateSchema = z
  .object({
    /** An open name: one this build does not know ({@link MOBILE_PHONE_GATE_SHAPES}) enables nothing. */
    shape: name,
    /** The run's root workflow id. */
    workflowId: id,
    stepName: z
      .string()
      .min(1)
      .refine((value) => [...value].length <= MOBILE_PHONE_GATE_STEP_NAME_LENGTH, "at most 80 code points"),
    continueOptionId: id,
    stopOptionId: id,
  })
  .refine((gate) => gate.continueOptionId !== gate.stopOptionId, {
    path: ["stopOptionId"],
    message: "continue and stop are two options",
  });
export type MobilePhoneGate = z.infer<typeof MobilePhoneGateSchema>;

/** The question a phone shows for `gate`: {@link MOBILE_PHONE_GATE_WORDS}, filled. */
export function mobilePhoneGateQuestion(gate: Pick<MobilePhoneGate, "workflowId" | "stepName">): string {
  return MOBILE_PHONE_GATE_WORDS.question
    .replace("{workflowId}", () => gate.workflowId)
    .replace("{stepName}", () => gate.stepName);
}

export const MobileAttentionItemSchema = z
  .object({
    source: z.enum(MOBILE_ATTENTION_SOURCES),
    runId: id,
    stepRunId: id.optional(),
    /** A human-input id, not a Request id. */
    requestId: id.optional(),
    lifetime: attentionLifetime,
    state: attentionState,
    summary: z.string().max(MOBILE_SUMMARY_LENGTH),
    openedAt: instant,
    owner: z.enum(["available", "unavailable", "unknown"]),
    evidence: z.object({ completeness: MobileCompletenessSchema, artifactIds: z.array(id).max(MOBILE_MAX_PAGE_SIZE) }),
    /** For a gate, its evidence as files. For a live permission ask, what the asking step made. */
    files: MobileFilesSchema.optional(),
    /** A `gate` this device may answer from the phone (protocol 2.172). Absent: answer on the desktop. */
    phoneGate: MobilePhoneGateSchema.optional(),
  })
  .refine((item) => item.phoneGate === undefined || (item.source === "gate" && item.lifetime === "durable"), {
    path: ["phoneGate"],
    message: "only a durable gate is a phone gate",
  })
  .refine((item) => omittedIsEmpty(item.evidence.completeness, item.evidence.artifactIds), {
    path: ["evidence", "artifactIds"],
    message: "omitted evidence must list no artifacts",
  });
export type MobileAttentionItem = z.infer<typeof MobileAttentionItemSchema>;

/**
 * What is kept of an item whose `source` this build does not know: enough to place a row that
 * says whether something is waiting on the desktop (or was answered, or expired), and nothing
 * whose meaning that source defines. `state` and `lifetime` are common to every source.
 */
export const MobileGenericAttentionItemSchema = z.object({
  source: name.refine((source) => !knownSource(source), "a known source is held to its full shape"),
  runId: id,
  lifetime: attentionLifetime,
  state: attentionState,
  openedAt: instant,
});
export type MobileGenericAttentionItem = z.infer<typeof MobileGenericAttentionItemSchema>;

export type MobileAttentionRow = MobileAttentionItem | MobileGenericAttentionItem;

/** Whether a decoded row came from a source this build knows, so it holds the full item. */
export function isKnownMobileAttentionItem(row: MobileAttentionRow): row is MobileAttentionItem {
  return knownSource(row.source);
}

export const MobileAttentionDataSchema = z.object({
  items: z.array(z.union([MobileAttentionItemSchema, MobileGenericAttentionItemSchema])).max(MOBILE_MAX_PAGE_SIZE),
  /** The daemon's one count of what waits on a person. Never tallied from `items`. */
  waiting: count,
  nextCursor: cursor.nullable(),
  truncated: z.boolean(),
});
export type MobileAttentionData = z.infer<typeof MobileAttentionDataSchema>;

export const MobileArtifactDataSchema = z
  .object({
    runId: id,
    stepRunId: id,
    artifactId: id,
    revision: id,
    mediaType: z.string().min(1).max(255),
    state: z.enum(["available", "redacted", "missing", "binary", "tooLarge"]),
    /** Inert text. Markup and links in it are shown as written, never rendered or followed. */
    text: z.string().max(MOBILE_TEXT_BYTES).optional(),
    truncated: z.boolean(),
  })
  .refine((artifact) => (artifact.state === "available") === (artifact.text !== undefined), {
    path: ["text"],
    message: "text is present exactly when the artifact is available",
  });
export type MobileArtifactData = z.infer<typeof MobileArtifactDataSchema>;

const packet = <K extends string, D extends z.ZodType>(kind: K, data: D) =>
  z.object({
    schema: z.object({ major: z.literal(MOBILE_SCHEMA_MAJOR), minor: count }),
    kind: z.literal(kind),
    context: MobileContextSchema,
    asOf: instant,
    revision: id,
    data,
  });

export const MobileSessionPacketSchema = packet("session", MobileSessionDataSchema);
export const MobileRunsPacketSchema = packet("runs", MobileRunsDataSchema);
export const MobileAttentionPacketSchema = packet("attention", MobileAttentionDataSchema);
export const MobileArtifactPacketSchema = packet("artifact", MobileArtifactDataSchema);
export type MobileSessionPacket = z.infer<typeof MobileSessionPacketSchema>;
export type MobileRunsPacket = z.infer<typeof MobileRunsPacketSchema>;
export type MobileAttentionPacket = z.infer<typeof MobileAttentionPacketSchema>;
export type MobileArtifactPacket = z.infer<typeof MobileArtifactPacketSchema>;

const PACKET_SCHEMAS = {
  session: MobileSessionPacketSchema,
  runs: MobileRunsPacketSchema,
  attention: MobileAttentionPacketSchema,
  artifact: MobileArtifactPacketSchema,
} as const;
export type MobilePacketKind = keyof typeof PACKET_SCHEMAS;
export const MOBILE_PACKET_KINDS = Object.keys(PACKET_SCHEMAS) as MobilePacketKind[];
export type MobilePacketOf<K extends MobilePacketKind> = z.infer<(typeof PACKET_SCHEMAS)[K]>;
export type MobilePacket = MobilePacketOf<MobilePacketKind>;

/** The parameters of the read methods. Strict: a member the method does not name is refused. */
export const MobileSessionParamsSchema = z.strictObject({});
export const MobileRunsParamsSchema = z.strictObject({
  status: DisplayStatusSchema.optional(),
  cursor: cursor.optional(),
  limit: z.number().int().min(1).max(MOBILE_MAX_PAGE_SIZE).optional(),
});
export const MobileRunParamsSchema = z.strictObject({ runId: id });
export const MobileAttentionParamsSchema = z.strictObject({
  cursor: cursor.optional(),
  limit: z.number().int().min(1).max(MOBILE_MAX_PAGE_SIZE).optional(),
});
export const MobileArtifactParamsSchema = z.strictObject({ runId: id, artifactId: id });

/**
 * `mobile.invalidated`: reread `collection`, or one run of it. `seq` is that run's source event
 * position, not a projection revision and not a cursor across runs, so it comes only with a
 * `runId`. A `runId` narrows `runs` or `attention` only; `session` is reread whole. An absent
 * member is left out; `null` is refused.
 */
export const MobileInvalidatedParamsSchema = z
  .object({
    collection: z.enum(["runs", "attention", "session"]),
    runId: id.optional(),
    seq: count.optional(),
    /**
     * A sanitized word for logs and tests (`changed`, `live-expired`, `policy`). Never shown. A
     * 2.122 daemon sends no `overflow`: what overflows its intake was never checked for the
     * device, so it is dropped without a frame.
     */
    reason: name,
  })
  .refine((params) => params.seq === undefined || params.runId !== undefined, {
    path: ["seq"],
    message: "seq is a run's position and needs that run",
  })
  .refine((params) => params.runId === undefined || params.collection !== "session", {
    path: ["runId"],
    message: "only runs and attention narrow to one run",
  });
export type MobileInvalidatedParams = z.infer<typeof MobileInvalidatedParamsSchema>;

export const MobileWatchParamsSchema = z.strictObject({});
/**
 * `mobile.watch` answers once the feed is attached: a change made after this answer is followed
 * by a `mobile.invalidated`, so a client watches first and reads its snapshot second. `instanceId`
 * is this boot of the daemon, the same one every packet's `context` names. A second call on the
 * same connection answers the same and starts nothing.
 */
export const MobileWatchResultSchema = z.object({ instanceId: id });
export type MobileWatchResult = z.infer<typeof MobileWatchResultSchema>;

/** Base64 of a DER ECDSA signature, as `devices.pairStatus` takes its delivery proof. */
const signature = z
  .string()
  .min(1)
  .max(512)
  .regex(/^[A-Za-z0-9+/]+={0,2}$/);
/** Without `proof`: ask for a challenge. With it: answer the challenge last given. */
export const MobileRenewParamsSchema = z.strictObject({ proof: signature.optional() });
export type MobileRenewParams = z.infer<typeof MobileRenewParamsSchema>;

/**
 * The exact text a device signs to renew its credential, with the key it enrolled. The first
 * line differs from both pairing messages, so neither of their signatures renews anything. The
 * nonce is the daemon's, fresh for each challenge and good for one answer; the credential id is
 * the one being replaced, so a proof made for one credential does not renew its successor.
 */
export function mobileRenewProofMessage(renewal: {
  enrollmentId: string;
  workspaceId: string;
  credentialId: string;
  nonce: string;
}): string {
  return [
    "orrery-mobile-renew-v1",
    renewal.enrollmentId,
    renewal.workspaceId,
    renewal.credentialId,
    renewal.nonce,
  ].join("\n");
}

/**
 * `mobile.renew`. First a challenge, then, against the device key's signature over
 * {@link mobileRenewProofMessage}, a new credential good for another
 * `DEVICE_CREDENTIAL_TTL_DAYS` days. The credential that asked is revoked by the same step, and
 * its sockets close: the device reconnects with the new token. The bearer token alone, without
 * the key, renews nothing.
 */
export const MobileRenewResultSchema = z.discriminatedUnion("state", [
  z.object({
    state: z.literal("challenge"),
    enrollmentId: id,
    credentialId: id,
    challenge: z.object({ nonce: z.string().min(1).max(MOBILE_ID_LENGTH), expiresAt: instant }),
  }),
  z.object({
    state: z.literal("renewed"),
    credential: z.object({
      token: z.string().min(1),
      credentialId: id,
      enrollmentId: id,
      workspaceId: id,
      principalId: id,
      policyRevision: id,
      expiresAt: instant,
    }),
  }),
]);
export type MobileRenewResult = z.infer<typeof MobileRenewResultSchema>;

// ------------------------------------------------------------------ commands (protocol 2.124)

/**
 * The capability a session lists when its enrollment may send commands (schema minor 1, protocol
 * 2.124): the owner set the `commands` policy and this daemon serves the command methods. It is
 * kept apart from {@link MOBILE_CAPABILITIES}, the read capabilities, because a read-only session
 * never lists it.
 */
export const MOBILE_COMMANDS_CAPABILITY = "commands";
export const MOBILE_CATALOG_METHOD = "mobile.catalog";
export const MOBILE_COMMAND_PREPARE_METHOD = "mobile.commandPrepare";
export const MOBILE_COMMAND_SUBMIT_METHOD = "mobile.commandSubmit";
export const MOBILE_COMMAND_GET_METHOD = "mobile.commandGet";
/** What the `commands` capability enables. Each needs a device whose policy is `commands`. */
export const MOBILE_COMMAND_METHODS = [
  MOBILE_CATALOG_METHOD,
  MOBILE_COMMAND_PREPARE_METHOD,
  MOBILE_COMMAND_SUBMIT_METHOD,
  MOBILE_COMMAND_GET_METHOD,
] as const;
export type MobileCommandMethod = (typeof MOBILE_COMMAND_METHODS)[number];

/**
 * The command kinds this build knows. `answer` answers a durable workflow gate (never a live ask,
 * which an agent's turn holds open); `cancel` cancels a run. `launch` (start a workflow the
 * owner pinned) keeps its name and shape, but no daemon serves it: it is never in a catalog, and
 * a preparation or submission of it is refused `not-available`, until a launch has an explicit
 * least-privilege runtime authority bound to its enrollment and workflow. A device credential
 * holds none, and a run must not execute under a credential borrowed from its person. A catalog
 * names kinds as open names, and a client ignores one it does not know.
 */
export const MOBILE_COMMAND_KINDS = ["answer", "cancel", "launch"] as const;
export type MobileCommandKind = (typeof MOBILE_COMMAND_KINDS)[number];
/**
 * Kinds named for later and refused now. `coordinator.ask` is free text from a phone to a
 * coordinator agent: a new input channel that needs its own review before anything serves it.
 */
export const MOBILE_RESERVED_COMMAND_KINDS = ["coordinator.ask"] as const;

/** One enrollment's allowance per minute: preparations, and submissions (protocol 2.124). */
export const MOBILE_COMMAND_PREPARES_PER_MINUTE = 30;
export const MOBILE_COMMANDS_PER_MINUTE = 10;
/** How long a prepared presentation's nonce can be signed and submitted. One submission each. */
export const MOBILE_COMMAND_NONCE_TTL_SECONDS = 120;

/**
 * Why a command was refused, as `details.reason` of `MOBILE_COMMAND_REFUSED` (whose `details` is
 * exactly `{ retryable: false, reason }`), or as a presentation's `blocked`. Fixed words: safe to
 * log and to show, and never the text that was refused.
 *
 * - `kind-unknown`: not a kind this daemon serves. `kind-reserved`: a kind named for later.
 * - `not-in-catalog`: the enrollment's catalog does not list it (reserved for a pinned launch).
 * - `not-available`: the target cannot take this command now (answered, ended, a live ask, an
 *   option the gate does not offer, a decision that needs the desktop), or the kind is known and
 *   not served by this daemon (`launch`).
 * - `evidence-incomplete`: what the decision rests on is omitted or truncated, so it cannot be
 *   confirmed from the phone.
 * - `stale`: the target changed since it was presented. Prepare again and confirm again.
 * - `nonce`: no live presentation for this revision: never prepared, expired or already used.
 * - `signature`: the confirmation key did not sign these exact command bytes.
 * - `conflict`: this `commandId` was used for a different command.
 */
export const MOBILE_COMMAND_REFUSALS = [
  "kind-unknown",
  "kind-reserved",
  "not-in-catalog",
  "not-available",
  "evidence-incomplete",
  "stale",
  "nonce",
  "signature",
  "conflict",
] as const;
export type MobileCommandRefusal = (typeof MOBILE_COMMAND_REFUSALS)[number];
/** The one message `MOBILE_COMMAND_REFUSED` carries. */
export const MOBILE_COMMAND_REFUSED_MESSAGE = "the command was refused";

/**
 * The fixed consequence sentences a presentation shows (protocol 2.124). Only `{runId}`,
 * `{workflowId}`, `{optionId}` and (2.172) `{stepName}` are filled in, each an id the command or
 * its phone gate names anyway: never a question, an option's label, a title or anything a run
 * wrote. A client may render the text itself from the key and the target, and must show nothing
 * else as the consequence.
 *
 * `ANSWER_CONTINUE` and `ANSWER_STOP` (2.172) are a phone gate's two answers. Like every phone
 * answer they record the answer and do not resume the run: a device holds no authority to run
 * work, so the run takes the gate's edge when it is resumed on the desktop.
 */
export const MOBILE_CONSEQUENCES = {
  ANSWER_RECORD_ONLY:
    "Record option {optionId} as the answer to the decision waiting in run {runId}. This records the answer only: the run continues when it is resumed on desktop.",
  ANSWER_CONTINUE:
    "Answer Continue for {stepName} in run {runId} of {workflowId}. When the run is resumed in Orrery on your desktop, it continues past {stepName}.",
  ANSWER_STOP:
    "Answer Stop the run for {stepName} in run {runId} of {workflowId}. When the run is resumed in Orrery on your desktop, it stops at {stepName} and does not finish.",
  CANCEL_RUN:
    "Cancel run {runId} and the runs it is waiting on. Work in progress stops. The result shows as requested until the run confirms it.",
  LAUNCH_WORKFLOW:
    "Start a new run of workflow {workflowId} at the revision your catalog pins, with no launch inputs. It runs as you on this host.",
} as const;
export type MobileConsequenceKey = keyof typeof MOBILE_CONSEQUENCES;

/** A consequence template with its placeholders filled from `values`. A missing value stays as written. */
export function mobileConsequenceText(key: MobileConsequenceKey, values: Readonly<Record<string, string>>): string {
  return MOBILE_CONSEQUENCES[key].replace(/\{([A-Za-z]+)\}/g, (whole, field: string) =>
    Object.hasOwn(values, field) ? values[field]! : whole,
  );
}

/** A member name in a command's `target` or `payload`: ASCII, so its order is the same everywhere. */
const commandField = z.string().regex(/^[A-Za-z][A-Za-z0-9]{0,63}$/);
/** A value in a command's `target` or `payload`: an id, with no control character (no newline). */
const commandValue = z
  .string()
  .min(1)
  .max(MOBILE_ID_LENGTH)
  // A control character is refused by a predicate, not a regular expression of control characters.
  .refine((value) => ![...value].some((char) => char.charCodeAt(0) < 0x20 || char.charCodeAt(0) === 0x7f), {
    message: "no control character",
  });
const commandFields = z
  .record(commandField, commandValue)
  .refine((fields) => Object.keys(fields).length <= 8, "at most eight members");
/** A client's id for one command: made once per intent, kept with it, and never reused for another. */
export const MobileCommandIdSchema = z.string().regex(/^[A-Za-z0-9_-]{16,43}$/);
/** Base64 of a DER ECDSA signature, as `mobile.renew` takes its proof. */
const commandSignature = z
  .string()
  .min(1)
  .max(512)
  .regex(/^[A-Za-z0-9+/]+={0,2}$/);

/** Each known kind's `target` and `payload`, exactly. A member not named here is refused. */
export const MOBILE_COMMAND_SHAPES = {
  answer: {
    target: z.strictObject({ runId: commandValue, stepRunId: commandValue, requestId: commandValue }),
    payload: z.strictObject({ optionId: commandValue }),
  },
  cancel: { target: z.strictObject({ runId: commandValue }), payload: z.strictObject({}) },
  launch: { target: z.strictObject({ workflowId: commandValue }), payload: z.strictObject({}) },
} as const satisfies Record<MobileCommandKind, { target: z.ZodType; payload: z.ZodType }>;

export const MobileCatalogParamsSchema = z.strictObject({});
/**
 * `mobile.catalog`: what this enrollment may send now. `commands` lists the kinds (open names);
 * `answer` covers durable gates only. `launch` is reserved for the owner's pinned workflow list
 * and is empty while no daemon serves the `launch` kind. Changes with `policyRevision`.
 */
export const MobileCatalogResultSchema = z.object({
  policyRevision: id,
  commands: z.array(z.object({ kind: name })).max(16),
  launch: z
    .array(z.object({ workflowId: id, workflowRevision: id, workflowVersion: id.optional() }))
    .max(MOBILE_MAX_PAGE_SIZE),
  asOf: instant,
});
export type MobileCatalogResult = z.infer<typeof MobileCatalogResultSchema>;

export const MobileCommandPrepareParamsSchema = z.strictObject({
  kind: name,
  target: commandFields,
  payload: commandFields,
});
export type MobileCommandPrepareParams = z.infer<typeof MobileCommandPrepareParamsSchema>;

/**
 * `mobile.commandPrepare`: what this command would do, as the daemon sees it now. Read-only: it
 * changes no run. `presentationRevision` names exactly this presentation; `nonce` is what the
 * confirmation key signs with it, once, before `expiresAt`. Both are present exactly when the
 * command is `actionable`; otherwise `blocked` says why and nothing can be submitted.
 */
export const MobileCommandPresentationSchema = z
  .object({
    kind: name,
    target: commandFields,
    payload: commandFields,
    consequence: z.object({ key: name, text: z.string().min(1).max(MOBILE_SUMMARY_LENGTH) }),
    evidence: z.object({ completeness: MobileCompletenessSchema, artifactIds: z.array(id).max(MOBILE_MAX_PAGE_SIZE) }),
    /** The option ids an `answer`'s gate offers. Ids only: an option's label stays on the desktop. */
    options: z.array(id).max(MOBILE_MAX_PAGE_SIZE).optional(),
    /**
     * The phone gate this `answer` confirms (protocol 2.172), with an actionable presentation
     * only. The confirmation repeats {@link mobilePhoneGateQuestion} for it.
     */
    phoneGate: MobilePhoneGateSchema.optional(),
    actionable: z.boolean(),
    blocked: z.enum(MOBILE_COMMAND_REFUSALS).optional(),
    presentationRevision: id,
    nonce: z.string().min(32).max(64).optional(),
    expiresAt: instant.optional(),
    policyRevision: id,
    asOf: instant,
  })
  .refine((p) => p.actionable === (p.nonce !== undefined) && p.actionable === (p.expiresAt !== undefined), {
    path: ["nonce"],
    message: "a nonce and its expiry come exactly with an actionable presentation",
  })
  .refine((p) => p.actionable === (p.blocked === undefined), {
    path: ["blocked"],
    message: "blocked says why a presentation is not actionable, and only then",
  })
  .refine((p) => omittedIsEmpty(p.evidence.completeness, p.evidence.artifactIds), {
    path: ["evidence", "artifactIds"],
    message: "omitted evidence must list no artifacts",
  })
  .refine(
    (p) =>
      p.phoneGate === undefined ||
      (p.kind === "answer" &&
        p.actionable &&
        (p.payload.optionId === p.phoneGate.continueOptionId || p.payload.optionId === p.phoneGate.stopOptionId)),
    { path: ["phoneGate"], message: "a phone gate comes only with an actionable answer of one of its two options" },
  );
export type MobileCommandPresentation = z.infer<typeof MobileCommandPresentationSchema>;

export const MobileCommandSubmitParamsSchema = z.strictObject({
  commandId: MobileCommandIdSchema,
  kind: name,
  target: commandFields,
  presentationRevision: id,
  payload: commandFields,
  /** The confirmation key's ECDSA P-256 SHA-256 signature (DER, base64) over {@link mobileCommandSigningMessage}. */
  signature: commandSignature,
});
export type MobileCommandSubmitParams = z.infer<typeof MobileCommandSubmitParamsSchema>;

export const MobileCommandGetParamsSchema = z.strictObject({ commandId: MobileCommandIdSchema });
export type MobileCommandGetParams = z.infer<typeof MobileCommandGetParamsSchema>;

/** Who a command was recorded for: the human principal, through which enrollment, from a phone. */
export const MobileCommandAttributionSchema = z.object({
  principalId: id,
  enrollmentId: id,
  via: z.literal("mobile"),
});
export type MobileCommandAttribution = z.infer<typeof MobileCommandAttributionSchema>;

/**
 * What a command came to. `recorded` (an answer), `cancelled` (the run's `run.cancelled` is this
 * command's), `requested` (a cancel the run has not confirmed yet), `ended` (it had ended by
 * itself) and `unknown` (a retried cancel whose interrupted first attempt the run's log cannot
 * account for: the run ended without this command's marker, and nothing was cancelled again) are
 * #474's. `admitted` and `not-admitted` are reserved for `launch`.
 */
export const MOBILE_COMMAND_OUTCOMES = [
  "recorded",
  "cancelled",
  "requested",
  "ended",
  "unknown",
  "admitted",
  "not-admitted",
] as const;

/**
 * A command's receipt: the answer to `mobile.commandSubmit` (never `absent`) and to
 * `mobile.commandGet`. `in-progress` is "outcome unknown": ask `mobile.commandGet` again, and
 * never send the intent again under another `commandId`. `absent` is a fact about now only: the
 * daemon has no command with that id from this enrollment.
 */
export const MobileCommandReceiptSchema = z.discriminatedUnion("state", [
  z.object({ state: z.literal("absent"), commandId: MobileCommandIdSchema, asOf: instant }),
  z.object({
    state: z.literal("in-progress"),
    commandId: MobileCommandIdSchema,
    kind: name,
    attribution: MobileCommandAttributionSchema,
    asOf: instant,
  }),
  z.object({
    state: z.literal("resolved"),
    commandId: MobileCommandIdSchema,
    kind: name,
    /** True when this answer repeats a receipt an earlier submission of the same command earned. */
    replayed: z.boolean(),
    outcome: z.enum(MOBILE_COMMAND_OUTCOMES),
    runId: id.optional(),
    status: name.optional(),
    attribution: MobileCommandAttributionSchema,
    asOf: instant,
  }),
]);
export type MobileCommandReceipt = z.infer<typeof MobileCommandReceiptSchema>;

/**
 * The exact bytes (UTF-8) the confirmation key signs for one command: fixed lines joined by `\n`,
 * no trailing newline. The first line is unlike every other message a device key signs, so no
 * pairing or renewal signature is ever a command's. Then the workspace, the enrollment, the
 * command id, the kind, the presentation revision and the daemon's nonce, then one line per
 * member of `target` and of `payload`, each `target.<name> <value>` or `payload.<name> <value>`,
 * ordered by name (names are ASCII, so every language sorts them alike). No value holds a control
 * character, so no line can be read as two.
 */
export function mobileCommandSigningMessage(command: {
  workspaceId: string;
  enrollmentId: string;
  commandId: string;
  kind: string;
  presentationRevision: string;
  nonce: string;
  target: Readonly<Record<string, string>>;
  payload: Readonly<Record<string, string>>;
}): string {
  const members = (prefix: string, fields: Readonly<Record<string, string>>) =>
    Object.keys(fields)
      .sort()
      .map((key) => `${prefix}.${key} ${fields[key]!}`);
  return [
    "orrery-mobile-command-v1",
    `workspace ${command.workspaceId}`,
    `enrollment ${command.enrollmentId}`,
    `command ${command.commandId}`,
    `kind ${command.kind}`,
    `revision ${command.presentationRevision}`,
    `nonce ${command.nonce}`,
    ...members("target", command.target),
    ...members("payload", command.payload),
  ].join("\n");
}

/** Why a body, a packet or a notification was refused. Fixed words: safe to log and to show. */
export const MOBILE_REJECT_REASONS = [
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
export type MobileRejectReason = (typeof MOBILE_REJECT_REASONS)[number];

export type MobileDecodeResult<T> =
  | { readonly ok: true; readonly value: T }
  | {
      readonly ok: false;
      readonly reason: MobileRejectReason;
      /** Where an `invalid` value sits, as dotted member names and indices. Never the value. */
      readonly path?: string;
    };

const refuse = (reason: MobileRejectReason, path?: string): { ok: false; reason: MobileRejectReason; path?: string } =>
  path === undefined ? { ok: false, reason } : { ok: false, reason, path };

class Refusal extends Error {
  constructor(readonly reason: MobileRejectReason) {
    super(reason);
  }
}

const NUMBER = /-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/y;
const WHITESPACE = /[ \t\n\r]*/y;
/** An unpaired UTF-16 surrogate: only an escape such as `\ud800` can produce one from valid UTF-8. */
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

/**
 * A number written with a fraction or an exponent (`1.5`, `1.0`, `1e2`, `1e-400`), as
 * {@link decodeMobileJson} reads it. No field of this contract takes one: every number it names
 * is an integer, written as one. Kept as its own type, not a double, so an integer field refuses
 * it whatever the double rounds to, while a field this build does not know may still carry one.
 */
export class MobileJsonDecimal {
  constructor(
    /** The number exactly as written. */
    readonly text: string,
  ) {}
}

/** A JSON reader that refuses what `JSON.parse` lets through: see {@link decodeMobileJson}. */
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
    let result: string;
    try {
      // One string token: JSON.parse applies the escape and control-character rules.
      result = JSON.parse(text.slice(from, at)) as string;
    } catch {
      return bad();
    }
    // Not a Unicode string, and Swift's decoder refuses it: every consumer refuses it alike.
    if (LONE_SURROGATE.test(result)) bad();
    return result;
  };
  const value = (depth: number): unknown => {
    if (depth > MOBILE_MAX_DEPTH) throw new Refusal("too-deep");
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
    const literal = match[0];
    const number = Number(literal);
    // `1e400` is valid JSON and reads as Infinity. Refused wherever it sits, known field or not.
    if (!Number.isFinite(number)) throw new Refusal("nonfinite-number");
    if (/[.eE]/.test(literal)) return new MobileJsonDecimal(literal);
    // `-0` is an integer written as one; it reads as 0, as it does in Swift and Kotlin.
    return number === 0 ? 0 : number;
  };
  const result = value(0);
  skip();
  if (at !== text.length) bad();
  return result;
}

/**
 * Decode one reply body or frame, strictly, before anything reads it. Refuses more than
 * `maxBytes` (every reply but a file piece, `mobile-files.ts`: {@link MOBILE_PACKET_BYTES}), invalid UTF-8, a leading byte order mark, anything that is not
 * exactly one JSON value, a repeated member name, a lone surrogate escape, a number outside a
 * double's range and nesting past {@link MOBILE_MAX_DEPTH}. A number with a fraction or an
 * exponent comes back as a {@link MobileJsonDecimal}. Takes bytes on purpose: the cap applies to
 * what arrived (after any decompression), not to a string someone already built from it.
 */
export function decodeMobileJson(bytes: Uint8Array, maxBytes = MOBILE_PACKET_BYTES): MobileDecodeResult<unknown> {
  if (bytes.byteLength > maxBytes) return refuse("too-large");
  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    return refuse("invalid-utf8");
  }
  try {
    return { ok: true, value: readJson(text) };
  } catch (error) {
    if (error instanceof Refusal) return refuse(error.reason);
    throw error;
  }
}

/** The depth and number rules again, for a value that did not come through {@link decodeMobileJson}. */
function outOfBounds(value: unknown, depth = 0): MobileRejectReason | undefined {
  if (depth > MOBILE_MAX_DEPTH) return "too-deep";
  if (typeof value === "number") return Number.isFinite(value) ? undefined : "nonfinite-number";
  if (value === null || typeof value !== "object" || value instanceof MobileJsonDecimal) return undefined;
  for (const item of Array.isArray(value) ? value : Object.values(value)) {
    const reason = outOfBounds(item, depth + 1);
    if (reason) return reason;
  }
  return undefined;
}

const member = (value: unknown, key: string): unknown =>
  value !== null && typeof value === "object" && !Array.isArray(value) && Object.hasOwn(value, key)
    ? (value as Record<string, unknown>)[key]
    : undefined;

/** A well-formed major that is simply not `supported`: a version mismatch, not a malformed packet. */
const otherMajor = (value: unknown, supported: number): boolean =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0 && value !== supported;

const invalid = (error: z.ZodError) => refuse("invalid", error.issues[0]?.path.join("."));

/**
 * Validate one decoded packet. With `expected`, a well-formed packet of another kind is refused
 * as `unexpected-kind`: the answer to `mobile.runs` is `runs` and nothing else. The value
 * returned holds only the fields this contract names.
 *
 * Passing says the packet is well formed. It does not say it may be shown: the caller still
 * compares `context` with its enrollment and the ids in `data` with what it asked for.
 */
export function parseMobilePacket<K extends MobilePacketKind = MobilePacketKind>(
  value: unknown,
  expected?: K,
): MobileDecodeResult<MobilePacketOf<K>> {
  const bounds = outOfBounds(value);
  if (bounds) return refuse(bounds);
  if (otherMajor(member(member(value, "schema"), "major"), MOBILE_SCHEMA_MAJOR)) return refuse("schema-major");
  const kind = member(value, "kind");
  if (typeof kind !== "string") return refuse("invalid", "kind");
  if (!Object.hasOwn(PACKET_SCHEMAS, kind)) return refuse("unknown-kind");
  if (expected !== undefined && kind !== expected) return refuse("unexpected-kind");
  const data = member(value, "data");
  if (kind === "session" && otherMajor(member(member(data, "protocol"), "major"), MOBILE_PROTOCOL_MAJOR))
    return refuse("protocol-major");
  const text = kind === "artifact" ? member(data, "text") : undefined;
  if (typeof text === "string" && new TextEncoder().encode(text).byteLength > MOBILE_TEXT_BYTES)
    return refuse("text-too-large");
  const parsed = PACKET_SCHEMAS[kind as MobilePacketKind].safeParse(value);
  return parsed.success ? { ok: true, value: parsed.data as MobilePacketOf<K> } : invalid(parsed.error);
}

/** {@link decodeMobileJson}, then {@link parseMobilePacket}: one reply body to one packet. */
export function decodeMobilePacket<K extends MobilePacketKind = MobilePacketKind>(
  bytes: Uint8Array,
  expected?: K,
): MobileDecodeResult<MobilePacketOf<K>> {
  const decoded = decodeMobileJson(bytes);
  return decoded.ok ? parseMobilePacket(decoded.value, expected) : decoded;
}

/**
 * Validate the `params` of a `mobile.invalidated` notification. A refusal is not a reason to
 * ignore the notification: a phone that cannot read one rereads everything.
 */
export function parseMobileInvalidated(value: unknown): MobileDecodeResult<MobileInvalidatedParams> {
  const bounds = outOfBounds(value);
  if (bounds) return refuse(bounds);
  const parsed = MobileInvalidatedParamsSchema.safeParse(value);
  return parsed.success ? { ok: true, value: parsed.data } : invalid(parsed.error);
}

/** The statuses a run or step in a packet may carry: the eight in `status.ts`, never a ninth. */
export const MOBILE_RUN_STATUSES = DISPLAY_STATUSES;
