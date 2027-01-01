/**
 * Hooks (#1937, experimental flag `hooks`; docs/hooks.md): the hook journal, where every observe
 * delivery is recorded before anything acts on it. One delivery is one hook told of one lifecycle
 * event. It moves `pending` -> `running` -> `succeeded` | `failed` | `skipped`, or from `running`
 * back to `pending` for another attempt, at most `HOOK_DELIVERY_ATTEMPTS` of them. Each change is
 * one record; the journal folds them and refuses a change its fold does not allow, so a delivery
 * has exactly one final state and the journal always replays. A `failed` delivery with attempts left
 * may be reopened (`reopen`, #1944: `hooks.deliveries.retry`), back to `pending` under the same
 * delivery id; that starts a new round, whose own final state is its one final state.
 *
 * **Same shape as `DurableInbox`** (feedback triggers, #1874, not on this branch): a log per journal
 * id, records unique by a key derived from the change (`opened:<id>`, `started:<id>:<n>`,
 * `retried:<id>:<n>`, `settled:<id>`, and after a reopen `reopened:<id>:<r>` and `settled:<id>:<r>`
 * for round `r`), a caller's `guard` awaited under the lock before any byte
 * changes, and "committed" meaning newline-terminated for readers and writers alike. Proposing a
 * key the journal already holds returns that record (`fresh: false`), synced again, rather than a
 * second one; the same key with different content is `RETRY_CONFLICT`. An open replays whatever
 * state the delivery reached, so a restart that sees the same event again records nothing new.
 * There is no fence: one daemon owns a store. When `DurableInbox` lands this moves onto it.
 *
 * **A refusal writes nothing, on every path.** A write takes the journal's lock, then awaits its
 * guard, then folds the committed records and decides. Only then may it change bytes: cut off what
 * follows the last newline, append its line, flush the file (and the directories when the file is
 * new). A line without its newline was never acknowledged, so nothing acted on it; it is not a
 * record, whether or not it parses, and the next write that goes ahead cuts it off. That is the
 * fix for the shared JSONL tail-repair defect (a refused write completing another writer's
 * unterminated record): here nothing is repaired, completed or cut before the guard and the
 * decision pass.
 *
 * **What a record holds**: the delivery id, the hook's reference and id, the event's name, where
 * it sits in its log (`cursor`), the run and step ids, attempt numbers, fixed reason codes, and an
 * attempt's completion, exit code and duration. Never an envelope, stdout, stderr, a reason a hook
 * wrote or an error's message. A run, plan or memory event is read back from its own log by its
 * cursor; a daemon record has no log, so a daemon-level delivery keeps its lifecycle event, whose
 * payload is Orrery's own ids and codes only (`HOOK_JOURNAL_DAEMON_EVENTS`).
 *
 * Files on every durable backend, as the memory journal: `<store>/hook-journal/<journalId>.jsonl`,
 * also on a store whose metadata is in SQLite, so it adds no table, migration or format epoch.
 * Readers take no lock and never write. Nothing opens it unless the flag is on.
 */
import { createHash } from "node:crypto";
import { mkdir, open, readdir, readFile, type FileHandle } from "node:fs/promises";
import { isUtf8 } from "node:buffer";
import { dirname, join } from "node:path";
import { z } from "zod";
import {
  type HookHttpFailure,
  type HookToolFailure,
  canonicalHookJson,
  HookAssuranceSchema,
  HookEventNameSchema,
  isHookGateEvent,
  LifecycleEventSchema,
  OrreryError,
  splitJsonlLines,
  systemClock,
  type Clock,
  type HookEventName,
  type HookObserveEvent,
  type LifecycleEvent,
} from "@orrery/core";
import { syncDirectory } from "./durable-file.js";
import { withFileLock } from "./file-lock.js";

/** The directory under a store root that holds hook journals. */
export const HOOK_JOURNAL_DIR = "hook-journal";
/** The most attempts one delivery gets. */
export const HOOK_DELIVERY_ATTEMPTS = 5;

/** A journal id: one portable file name, the memory journal's rule. Never a path. */
const JOURNAL_ID = /^[a-z0-9][a-z0-9_-]{0,127}$/;
const WINDOWS_DEVICE = /^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])$/;
/** A delivery id: `hd_` and 26 Crockford base32 digits. */
export const HOOK_DELIVERY_ID = /^hd_[0-9A-HJKMNP-TV-Z]{26}$/;

/** The daemon's own events, the only ones a journal keeps whole (they cannot be read back). */
export const HOOK_JOURNAL_DAEMON_EVENTS = [
  "daemon.started",
  "daemon.stopping",
  "config.applied",
  "remote.changed",
] as const satisfies readonly HookObserveEvent[];

export const HookDeliveryStateSchema = z.enum(["pending", "running", "succeeded", "failed", "skipped"]);
export type HookDeliveryState = z.infer<typeof HookDeliveryStateSchema>;
export type HookDeliveryFinalState = Extract<HookDeliveryState, "succeeded" | "failed" | "skipped">;

/** Why a delivery was skipped: nothing was run for it. */
export const HookSkipReasonSchema = z.enum([
  /** `enabled: false`. */
  "disabled",
  /** `queuePerHook` deliveries of this hook were already pending. */
  "backlog",
  /** The trust store's answers (`HookUntrustedReason`). */
  "untrusted",
  "definition-changed",
  "program-moved",
  "program-changed",
  "program-unreadable",
  "pinned-copy-damaged",
  /** The program's or interpreter's real path is inside a directory agents can write now. */
  "program-in-writable-root",
  /** The hook is no longer among those that apply (a daemon hook removed from the configuration). */
  "hook-removed",
  /**
   * No handler of its kind runs here: an `http` hook in a dispatcher given no effect outbox
   * (#1942), or a kind this release does not run.
   */
  "handler-unavailable",
]);
export type HookSkipReason = z.infer<typeof HookSkipReasonSchema>;

/** The command runner's failure codes (`HookCommandFailure`, #1935). */
export const HOOK_RUNNER_FAILURES = [
  "refused",
  "secret",
  "spawn",
  "timeout",
  "cancelled",
  "left-running",
  "stdout-over-bound",
  "stdout-invalid",
  "decision-invalid",
  "exit-code",
  "signal",
] as const;

/**
 * The `http` runner's failure codes (`HOOK_HTTP_FAILURES`, #1942) that the command runner does not
 * share; `refused`, `secret`, `timeout`, `cancelled` and `decision-invalid` are both runners'.
 */
export const HOOK_HTTP_RUNNER_FAILURES = [
  "url-not-allowed",
  "intent-unrecorded",
  "untrusted",
  "connect",
  "tls",
  "connection-lost",
  "redirect",
  "http-status",
  "response-over-bound",
  "response-invalid",
] as const satisfies readonly HookHttpFailure[];

/**
 * The tool handlers' failure codes (`HOOK_TOOL_FAILURES`, #1943: `mcp` and `orrery`) that neither
 * the command nor the `http` runner already has.
 */
export const HOOK_TOOL_RUNNER_FAILURES = [
  "template-field-missing",
  "server-not-granted",
  "tool-not-allowed",
  "run-not-allowed",
  "forbidden",
  "tool-error",
] as const satisfies readonly HookToolFailure[];

/** Why an attempt failed. Fixed codes only: never an error's message. */
export const HookFailureReasonSchema = z.enum([
  /**
   * The runner's completion was not one that counts (`requireAcceptedCompletion`), so its answer cannot
   * be taken, whatever it was. Every command hook result until #2073.
   */
  "completion-unverified",
  /** The envelope did not fit its bound with everything omissible left out. */
  "envelope-too-large",
  /** The run, step or redaction the envelope needs could not be found. */
  "context-unavailable",
  /** The event could not be read back from its log by its cursor. */
  "event-unavailable",
  /** The trust check itself failed (not an answer: an error). */
  "trust-check-failed",
  /** The handler threw where it should have answered. */
  "handler-error",
  /** The daemon stopped between starting the attempt and recording its end. */
  "interrupted",
  ...HOOK_RUNNER_FAILURES,
  /** The `http` runner's failure codes (`HookHttpFailure`, #1942) not already above. */
  ...HOOK_HTTP_RUNNER_FAILURES,
  /** The tool handlers' failure codes (`HookToolFailure`, #1943) not already above. */
  ...HOOK_TOOL_RUNNER_FAILURES,
]);
export type HookFailureReason = z.infer<typeof HookFailureReasonSchema>;

const Iso = z.string().datetime({ offset: true });
const Id = z.string().min(1).max(512);

/** Where a delivery's event sits in its log: a lifecycle cursor (`LifecycleCursor`, #1932). */
export const HookJournalCursorSchema = z.strictObject({
  source: z.enum(["run", "plan", "memory", "daemon"]),
  /** For `daemon`, the daemon process's boot id: daemon records are numbered per process. */
  key: Id,
  seq: z.number().int().nonnegative(),
  index: z.number().int().nonnegative(),
});
export type HookJournalCursor = z.infer<typeof HookJournalCursorSchema>;

/** What an attempt left that Orrery may keep: its own values, never the hook's output. */
export const HookAttemptOutcomeSchema = z.strictObject({
  completion: z.enum(["verified", "observed", "unknown", "not-started"]).optional(),
  /** What an `observed` end still assures: `job`, a Windows Job Object shown empty (#2073). */
  assurance: HookAssuranceSchema.optional(),
  exitCode: z.number().int().nullable().optional(),
  durationMs: z.number().int().nonnegative().optional(),
  /** An `http` hook's answer status, when a whole answer came (#1942). */
  httpStatus: z.number().int().min(100).max(599).optional(),
});
export type HookAttemptOutcome = z.infer<typeof HookAttemptOutcomeSchema>;

const ObserveEventSchema = HookEventNameSchema.refine((name) => !isHookGateEvent(name), {
  error: "the hook journal records observe deliveries only",
});

const record = { v: z.literal(1), seq: z.number().int().nonnegative(), at: Iso };
const deliveryId = z.string().regex(HOOK_DELIVERY_ID);
const attempt = z.number().int().min(1).max(HOOK_DELIVERY_ATTEMPTS);

const OpenedSchema = z.strictObject({
  type: z.literal("hook.delivery.opened"),
  ...record,
  deliveryId,
  hook: z.strictObject({ ref: Id, id: Id }),
  event: ObserveEventSchema,
  cursor: HookJournalCursorSchema,
  runId: Id.optional(),
  stepRunId: Id.optional(),
  /** A daemon-level event, kept whole because it has no log to be read back from. */
  lifecycle: LifecycleEventSchema.optional(),
  /** Opened already final: skipped for this reason. */
  skipped: HookSkipReasonSchema.optional(),
});
const StartedSchema = z.strictObject({
  type: z.literal("hook.delivery.started"),
  ...record,
  deliveryId,
  attempt,
  /** Whether the hook may have seen this delivery before: every attempt after the first. */
  redelivery: z.boolean(),
});
const RetriedSchema = z.strictObject({
  type: z.literal("hook.delivery.retried"),
  ...record,
  deliveryId,
  attempt,
  reason: HookFailureReasonSchema,
  /** Not to be attempted again before this time. */
  notBefore: Iso.optional(),
  outcome: HookAttemptOutcomeSchema.optional(),
});
const SettledSchema = z.strictObject({
  type: z.literal("hook.delivery.settled"),
  ...record,
  deliveryId,
  /** The attempt it ended on; 0 when none was started. */
  attempt: z.number().int().min(0).max(HOOK_DELIVERY_ATTEMPTS),
  state: z.enum(["succeeded", "failed", "skipped"]),
  reason: z.union([HookFailureReasonSchema, HookSkipReasonSchema]).optional(),
  outcome: HookAttemptOutcomeSchema.optional(),
  /** The round it ends after a reopen (#1944); absent for the first. Filled in by the journal. */
  round: z.number().int().positive().optional(),
});
/**
 * `failed` -> `pending` again, by an explicit retry (#1944): round `round` of the same delivery,
 * which goes on from the attempt it failed on. Only a delivery with an attempt left.
 */
const ReopenedSchema = z.strictObject({
  type: z.literal("hook.delivery.reopened"),
  ...record,
  deliveryId,
  round: z.number().int().positive(),
  /** The attempts it had when it was reopened: its next attempt is the one after. */
  attempt: z
    .number()
    .int()
    .min(0)
    .max(HOOK_DELIVERY_ATTEMPTS - 1),
});

export const HookJournalRecordSchema = z.discriminatedUnion("type", [
  OpenedSchema,
  StartedSchema,
  RetriedSchema,
  SettledSchema,
  ReopenedSchema,
]);
export type HookJournalRecord = z.infer<typeof HookJournalRecordSchema>;
type Body<T> = T extends unknown ? Omit<T, "v" | "seq" | "at"> : never;
type HookJournalBody = Body<HookJournalRecord>;

/** What opens a delivery. */
export interface HookDeliveryOpen {
  readonly deliveryId: string;
  readonly hook: { readonly ref: string; readonly id: string };
  readonly event: HookObserveEvent;
  readonly cursor: HookJournalCursor;
  readonly runId?: string | undefined;
  readonly stepRunId?: string | undefined;
  /** Daemon-level deliveries only (`HOOK_JOURNAL_DAEMON_EVENTS`): the event itself. */
  readonly lifecycle?: LifecycleEvent | undefined;
  /** Open it already skipped. */
  readonly skipped?: HookSkipReason | undefined;
}

/** How a delivery ends. */
export type HookDeliverySettle =
  | { readonly state: "succeeded"; readonly outcome?: HookAttemptOutcome | undefined }
  | { readonly state: "failed"; readonly reason: HookFailureReason; readonly outcome?: HookAttemptOutcome | undefined }
  | { readonly state: "skipped"; readonly reason: HookSkipReason };

/** One delivery, folded from its records. */
export interface HookDelivery {
  readonly journalId: string;
  readonly deliveryId: string;
  readonly hook: { readonly ref: string; readonly id: string };
  readonly event: HookObserveEvent;
  readonly cursor: HookJournalCursor;
  readonly runId?: string | undefined;
  readonly stepRunId?: string | undefined;
  readonly lifecycle?: LifecycleEvent | undefined;
  readonly state: HookDeliveryState;
  /** Attempts started so far. */
  readonly attempts: number;
  /** Why the last attempt failed or why it was skipped. */
  readonly reason?: HookFailureReason | HookSkipReason | undefined;
  readonly notBefore?: string | undefined;
  readonly outcome?: HookAttemptOutcome | undefined;
  readonly openedAt: string;
  readonly updatedAt: string;
  /** How many times it was started from `pending` again after a crash (`interrupted`). */
  readonly redeliveries: number;
  /** How many times it was reopened after failing (`reopen`, #1944); absent when never. */
  readonly reopened?: number | undefined;
}

export interface HookJournalWriteOptions {
  /**
   * Awaited under the journal's lock before any byte changes and before a replay is acknowledged.
   * Throw (or reject) to refuse; the journal is left exactly as it was.
   */
  readonly guard?: (() => void | Promise<void>) | undefined;
}

export interface HookJournalWrite {
  readonly delivery: HookDelivery;
  /** False when the journal already held this change: nothing new was written. */
  readonly fresh: boolean;
}

export interface HookJournal {
  /** Record a delivery, `pending` or already `skipped`. Once per delivery id. */
  open(journalId: string, input: HookDeliveryOpen, options?: HookJournalWriteOptions): Promise<HookJournalWrite>;
  /** `pending` -> `running`, attempt `attempt` (the next one). Recorded before the hook runs. */
  start(
    journalId: string,
    deliveryId: string,
    attempt: number,
    options?: HookJournalWriteOptions,
  ): Promise<HookJournalWrite>;
  /** `running` -> `pending`: attempt `attempt` failed, or was interrupted, and another may follow. */
  retry(
    journalId: string,
    deliveryId: string,
    attempt: number,
    retry: {
      readonly reason: HookFailureReason;
      readonly notBefore?: string | undefined;
      readonly outcome?: HookAttemptOutcome | undefined;
    },
    options?: HookJournalWriteOptions,
  ): Promise<HookJournalWrite>;
  /** `pending` or `running` -> its one final state. `succeeded` only from `running`. */
  settle(
    journalId: string,
    deliveryId: string,
    attempt: number,
    settle: HookDeliverySettle,
    options?: HookJournalWriteOptions,
  ): Promise<HookJournalWrite>;
  /**
   * `failed` -> `pending` again (#1944, `hooks.deliveries.retry`): round `expected.round`, from the
   * `expected.attempts` it failed with, under the same delivery id. Refused (`REVISION_STALE`)
   * unless the delivery is `failed`, is in the round before, has those attempts and has one left.
   */
  reopen(
    journalId: string,
    deliveryId: string,
    expected: { readonly round: number; readonly attempts: number },
    options?: HookJournalWriteOptions,
  ): Promise<HookJournalWrite>;
  /** Every committed record, oldest first; `[]` for a journal never written. */
  read(journalId: string): Promise<HookJournalRecord[]>;
  /** Every delivery of `journalId`, in the order they were opened. */
  deliveries(journalId: string): Promise<HookDelivery[]>;
  /** The ids of the journals in this store. */
  list(): Promise<string[]>;
}

/** The journal a lifecycle log's deliveries go to: `daemon`, or the source and a digest of its key. */
export function hookJournalId(source: HookJournalCursor["source"], key: string): string {
  if (source === "daemon") return "daemon";
  return `${source}-${createHash("sha256").update(key, "utf8").digest("hex").slice(0, 40)}`;
}

function checkJournalId(journalId: string): string {
  if (!JOURNAL_ID.test(journalId) || WINDOWS_DEVICE.test(journalId))
    throw new OrreryError("INTERNAL", `"${journalId}" is not a hook journal id`);
  return journalId;
}

function damaged(journalId: string, message: string): OrreryError {
  return new OrreryError("STORE_FORMAT", `hook journal ${journalId} is damaged: ${message}`, { journalId });
}

/** The key that makes a change unique. */
function keyOf(body: { type: string; deliveryId: string; attempt?: number; round?: number | undefined }): string {
  switch (body.type) {
    case "hook.delivery.opened":
      return `opened:${body.deliveryId}`;
    case "hook.delivery.started":
      return `started:${body.deliveryId}:${body.attempt}`;
    case "hook.delivery.retried":
      return `retried:${body.deliveryId}:${body.attempt}`;
    case "hook.delivery.reopened":
      return `reopened:${body.deliveryId}:${body.round}`;
    default:
      return body.round === undefined ? `settled:${body.deliveryId}` : `settled:${body.deliveryId}:${body.round}`;
  }
}

/**
 * What makes two records with one key the same change. An open is the same delivery whatever
 * state it was opened in (a restart may see the same event under another trust answer); any
 * other change is the same only when it says the same.
 */
function identity(body: HookJournalBody): string {
  const { v: _v, seq: _seq, at: _at, ...rest } = body as HookJournalBody & { v?: unknown; seq?: unknown; at?: unknown };
  if (rest.type === "hook.delivery.opened")
    return canonicalHookJson({
      deliveryId: rest.deliveryId,
      hook: rest.hook,
      event: rest.event,
      cursor: rest.cursor,
      runId: rest.runId ?? null,
      stepRunId: rest.stepRunId ?? null,
    });
  return canonicalHookJson(rest);
}

interface Fold {
  readonly deliveries: Map<string, HookDelivery>;
  readonly keys: Map<string, HookJournalRecord>;
}

/** Apply `record` to `fold`, or say why it cannot follow. */
function transition(fold: Fold, journalId: string, record: HookJournalRecord): string | undefined {
  const current = fold.deliveries.get(record.deliveryId);
  const set = (delivery: HookDelivery) => fold.deliveries.set(record.deliveryId, delivery);
  switch (record.type) {
    case "hook.delivery.opened": {
      if (current) return "it is already open";
      const daemon = record.cursor.source === "daemon";
      if (daemon !== (record.lifecycle !== undefined))
        return "a daemon-level delivery, and only one, keeps its lifecycle event";
      if (record.lifecycle && record.lifecycle.name !== record.event) return "its lifecycle event is another event";
      if (record.lifecycle && !(HOOK_JOURNAL_DAEMON_EVENTS as readonly HookEventName[]).includes(record.event))
        return "only the daemon's own events are kept whole";
      set({
        journalId,
        deliveryId: record.deliveryId,
        hook: record.hook,
        event: record.event,
        cursor: record.cursor,
        ...(record.runId !== undefined ? { runId: record.runId } : {}),
        ...(record.stepRunId !== undefined ? { stepRunId: record.stepRunId } : {}),
        ...(record.lifecycle !== undefined ? { lifecycle: record.lifecycle } : {}),
        state: record.skipped ? "skipped" : "pending",
        attempts: 0,
        ...(record.skipped ? { reason: record.skipped } : {}),
        openedAt: record.at,
        updatedAt: record.at,
        redeliveries: 0,
      });
      return undefined;
    }
    case "hook.delivery.started": {
      if (!current) return "it was never opened";
      if (current.state !== "pending") return `it is ${current.state}`;
      if (record.attempt !== current.attempts + 1) return `its next attempt is ${current.attempts + 1}`;
      if (record.redelivery !== record.attempt > 1) return "only an attempt after the first is a redelivery";
      set({
        ...withoutPending(current),
        state: "running",
        attempts: record.attempt,
        updatedAt: record.at,
        redeliveries: current.redeliveries + (current.reason === "interrupted" ? 1 : 0),
      });
      return undefined;
    }
    case "hook.delivery.retried": {
      if (!current) return "it was never opened";
      if (current.state !== "running") return `it is ${current.state}`;
      if (record.attempt !== current.attempts) return `it is running attempt ${current.attempts}`;
      if (record.attempt >= HOOK_DELIVERY_ATTEMPTS && record.reason !== "interrupted") return "it has no attempt left";
      set({
        ...withoutPending(current),
        state: "pending",
        reason: record.reason,
        ...(record.notBefore !== undefined ? { notBefore: record.notBefore } : {}),
        ...(record.outcome !== undefined ? { outcome: record.outcome } : {}),
        updatedAt: record.at,
      });
      return undefined;
    }
    case "hook.delivery.settled": {
      if (!current) return "it was never opened";
      if (current.state !== "pending" && current.state !== "running") return `it is already ${current.state}`;
      if (record.attempt !== current.attempts) return `its last attempt is ${current.attempts}`;
      if (record.state === "succeeded" && current.state !== "running") return "only a running attempt succeeds";
      if (record.state === "succeeded" ? record.reason !== undefined : record.reason === undefined)
        return "a failure or a skip, and only those, has a reason";
      if (record.state === "skipped" && !HookSkipReasonSchema.safeParse(record.reason).success)
        return "a skip's reason is a skip reason";
      if (record.state === "failed" && !HookFailureReasonSchema.safeParse(record.reason).success)
        return "a failure's reason is a failure reason";
      if ((record.round ?? 0) !== (current.reopened ?? 0)) return `it is in round ${current.reopened ?? 0}`;
      set({
        ...withoutPending(current),
        state: record.state,
        ...(record.reason !== undefined ? { reason: record.reason } : {}),
        ...(record.outcome !== undefined ? { outcome: record.outcome } : {}),
        updatedAt: record.at,
      });
      return undefined;
    }
    case "hook.delivery.reopened": {
      if (!current) return "it was never opened";
      if (current.state !== "failed") return `it is ${current.state}`;
      if (record.round !== (current.reopened ?? 0) + 1) return `its next round is ${(current.reopened ?? 0) + 1}`;
      if (record.attempt !== current.attempts) return `it failed after attempt ${current.attempts}`;
      if (current.attempts >= HOOK_DELIVERY_ATTEMPTS) return "it has no attempt left";
      set({ ...withoutPending(current), state: "pending", reopened: record.round, updatedAt: record.at });
      return undefined;
    }
  }
}

function withoutPending(delivery: HookDelivery): HookDelivery {
  const { notBefore: _notBefore, reason: _reason, outcome: _outcome, ...rest } = delivery;
  return rest;
}

/** Fold committed records, checking each follows the ones before it. */
function foldRecords(journalId: string, records: readonly HookJournalRecord[]): Fold {
  const fold: Fold = { deliveries: new Map(), keys: new Map() };
  records.forEach((record, seq) => {
    if (record.seq !== seq) throw damaged(journalId, `record ${record.seq} is at ${seq}`);
    const key = keyOf(record);
    if (fold.keys.has(key)) throw damaged(journalId, `${key} is recorded twice`);
    const problem = transition(fold, journalId, record);
    if (problem) throw damaged(journalId, `record ${seq} cannot follow: ${problem}`);
    fold.keys.set(key, record);
  });
  return fold;
}

/** What a write decided: the record it replays, or the body to append. */
type Decision = { readonly existing: HookJournalRecord } | { readonly append: HookJournalBody };

/** Decide `body` against the committed fold. Throws to refuse; nothing has been written. */
function decide(journalId: string, fold: Fold, proposed: HookJournalBody): Decision {
  // A settle names no round: it ends the round its delivery is in. The same settle of an earlier
  // round, sent again (a replay), is that round's record, never a new end of this one.
  const earlier = fold.keys.get(keyOf(proposed));
  if (earlier && identity(earlier) === identity(proposed)) return { existing: earlier };
  const reopened = fold.deliveries.get(proposed.deliveryId)?.reopened;
  const body: HookJournalBody =
    proposed.type === "hook.delivery.settled" && proposed.round === undefined && reopened !== undefined
      ? { ...proposed, round: reopened }
      : proposed;
  const existing = fold.keys.get(keyOf(body));
  if (existing) {
    if (identity(existing) !== identity(body))
      throw new OrreryError(
        "RETRY_CONFLICT",
        `hook journal ${journalId} already holds ${keyOf(body)} with other content; nothing was written`,
        { journalId, deliveryId: body.deliveryId },
      );
    return { existing };
  }
  const probe: Fold = { deliveries: new Map(fold.deliveries), keys: fold.keys };
  const problem = transition(probe, journalId, { ...body, v: 1, seq: 0, at: new Date(0).toISOString() } as never);
  if (problem)
    throw new OrreryError(
      "REVISION_STALE",
      `hook delivery ${body.deliveryId} cannot be ${body.type.slice("hook.delivery.".length)}: ${problem}; nothing was written`,
      { journalId, deliveryId: body.deliveryId, reason: "transition" },
    );
  return { append: body };
}

function parseLine(journalId: string, line: string, seq: number): HookJournalRecord {
  let raw: unknown;
  try {
    raw = JSON.parse(line);
  } catch {
    throw damaged(journalId, `record ${seq} is not JSON`);
  }
  const parsed = HookJournalRecordSchema.safeParse(raw);
  if (!parsed.success) throw damaged(journalId, `record ${seq} is not a hook journal record`);
  return parsed.data;
}

/** Validation, folding and the typed changes; storing a record at exactly its `seq` is the backend's. */
export abstract class BaseHookJournal implements HookJournal {
  constructor(protected readonly clock: Clock = systemClock) {}

  /**
   * Under the journal's lock: await `guard`, then read the committed records and pass them to
   * `decide`; append what it returns at the next `seq`, or sync the existing record it names.
   * Nothing may change before `decide` returns.
   */
  protected abstract commit(
    journalId: string,
    decide: (records: readonly HookJournalRecord[]) => Decision,
    guard: HookJournalWriteOptions["guard"],
  ): Promise<{ records: readonly HookJournalRecord[]; fresh: boolean }>;
  protected abstract readRecords(journalId: string): Promise<HookJournalRecord[]>;
  abstract list(): Promise<string[]>;

  async read(journalId: string): Promise<HookJournalRecord[]> {
    const records = await this.readRecords(checkJournalId(journalId));
    foldRecords(journalId, records);
    return records;
  }

  async deliveries(journalId: string): Promise<HookDelivery[]> {
    return [...foldRecords(journalId, await this.readRecords(checkJournalId(journalId))).deliveries.values()];
  }

  open(journalId: string, input: HookDeliveryOpen, options: HookJournalWriteOptions = {}): Promise<HookJournalWrite> {
    return this.write(
      journalId,
      input.deliveryId,
      {
        type: "hook.delivery.opened",
        deliveryId: input.deliveryId,
        hook: { ref: input.hook.ref, id: input.hook.id },
        event: input.event,
        cursor: { ...input.cursor },
        ...(input.runId !== undefined ? { runId: input.runId } : {}),
        ...(input.stepRunId !== undefined ? { stepRunId: input.stepRunId } : {}),
        ...(input.lifecycle !== undefined ? { lifecycle: input.lifecycle } : {}),
        ...(input.skipped !== undefined ? { skipped: input.skipped } : {}),
      },
      options,
    );
  }

  start(
    journalId: string,
    deliveryId: string,
    attempt: number,
    options: HookJournalWriteOptions = {},
  ): Promise<HookJournalWrite> {
    return this.write(
      journalId,
      deliveryId,
      { type: "hook.delivery.started", deliveryId, attempt, redelivery: attempt > 1 },
      options,
    );
  }

  retry(
    journalId: string,
    deliveryId: string,
    attempt: number,
    retry: { reason: HookFailureReason; notBefore?: string | undefined; outcome?: HookAttemptOutcome | undefined },
    options: HookJournalWriteOptions = {},
  ): Promise<HookJournalWrite> {
    return this.write(
      journalId,
      deliveryId,
      {
        type: "hook.delivery.retried",
        deliveryId,
        attempt,
        reason: retry.reason,
        ...(retry.notBefore !== undefined ? { notBefore: retry.notBefore } : {}),
        ...(retry.outcome !== undefined ? { outcome: retry.outcome } : {}),
      },
      options,
    );
  }

  reopen(
    journalId: string,
    deliveryId: string,
    expected: { readonly round: number; readonly attempts: number },
    options: HookJournalWriteOptions = {},
  ): Promise<HookJournalWrite> {
    return this.write(
      journalId,
      deliveryId,
      { type: "hook.delivery.reopened", deliveryId, round: expected.round, attempt: expected.attempts },
      options,
    );
  }

  settle(
    journalId: string,
    deliveryId: string,
    attempt: number,
    settle: HookDeliverySettle,
    options: HookJournalWriteOptions = {},
  ): Promise<HookJournalWrite> {
    return this.write(
      journalId,
      deliveryId,
      {
        type: "hook.delivery.settled",
        deliveryId,
        attempt,
        state: settle.state,
        ...("reason" in settle ? { reason: settle.reason } : {}),
        ...("outcome" in settle && settle.outcome !== undefined ? { outcome: settle.outcome } : {}),
      },
      options,
    );
  }

  private async write(
    journalId: string,
    deliveryId: string,
    proposed: HookJournalBody,
    options: HookJournalWriteOptions,
  ): Promise<HookJournalWrite> {
    checkJournalId(journalId);
    // Checked whole before the lock, so a malformed change is refused before any I/O.
    const parsed = HookJournalRecordSchema.safeParse({
      ...structuredClone(proposed),
      v: 1,
      seq: 0,
      at: this.clock.isoNow(),
    });
    // Orrery's own fault: name the fields, never their values.
    if (!parsed.success)
      throw new OrreryError(
        "INTERNAL",
        `not a hook journal change: ${[...new Set(parsed.error.issues.map((issue) => issue.path.join(".") || "(root)"))].join(", ")}`,
        { journalId, deliveryId },
      );
    const { v: _v, seq: _seq, at: _at, ...checked } = parsed.data;
    const { records, fresh } = await this.commit(
      journalId,
      (committed) => decide(journalId, foldRecords(journalId, committed), checked),
      options.guard,
    );
    const delivery = foldRecords(journalId, records).deliveries.get(deliveryId);
    if (!delivery) throw new OrreryError("INTERNAL", `hook delivery ${deliveryId} is not in its journal after a write`);
    return { delivery, fresh };
  }

  /** The record `decision` stands for, at `seq`, stamped now. */
  protected build(decision: { append: HookJournalBody }, seq: number): HookJournalRecord {
    return HookJournalRecordSchema.parse({ ...decision.append, v: 1, seq, at: this.clock.isoNow() });
  }
}

/** One process only; keeps its own copies, as the file backend does by serializing. */
export class InMemoryHookJournal extends BaseHookJournal {
  private readonly journals = new Map<string, HookJournalRecord[]>();
  private chain: Promise<unknown> = Promise.resolve();

  protected commit(
    journalId: string,
    decideWith: (records: readonly HookJournalRecord[]) => Decision,
    guard: HookJournalWriteOptions["guard"],
  ): Promise<{ records: readonly HookJournalRecord[]; fresh: boolean }> {
    const next = this.chain.then(async () => {
      await guard?.();
      const current = this.journals.get(journalId) ?? [];
      const decision = decideWith(structuredClone(current));
      if ("existing" in decision) return { records: structuredClone(current), fresh: false };
      const list = [...current, this.build(decision, current.length)];
      this.journals.set(journalId, list);
      return { records: structuredClone(list), fresh: true };
    });
    this.chain = next.catch(() => undefined);
    return next;
  }

  protected readRecords(journalId: string): Promise<HookJournalRecord[]> {
    return Promise.resolve(structuredClone(this.journals.get(journalId) ?? []));
  }

  list(): Promise<string[]> {
    return Promise.resolve([...this.journals.keys()].sort());
  }
}

const NEWLINE = 0x0a;

/** `<store>/hook-journal/<journalId>.jsonl`, one record per line. */
export class JsonlHookJournal extends BaseHookJournal {
  readonly dir: string;
  private readonly chains = new Map<string, Promise<unknown>>();

  constructor(storeDir: string, clock?: Clock) {
    super(clock);
    this.dir = join(storeDir, HOOK_JOURNAL_DIR);
  }

  file(journalId: string): string {
    return join(this.dir, `${journalId}.jsonl`);
  }

  protected commit(
    journalId: string,
    decideWith: (records: readonly HookJournalRecord[]) => Decision,
    guard: HookJournalWriteOptions["guard"],
  ): Promise<{ records: readonly HookJournalRecord[]; fresh: boolean }> {
    const prev = this.chains.get(journalId) ?? Promise.resolve();
    const next = prev.then(async () => {
      await mkdir(this.dir, { recursive: true });
      const file = this.file(journalId);
      return withFileLock(`${file}.lock`, async (stillHeld) => {
        // Authorize first: before reading for a decision, and before any byte can change.
        await guard?.();
        const bytes = await readIfPresent(file);
        const end = bytes ? bytes.lastIndexOf(NEWLINE) + 1 : 0;
        const records = committedRecords(journalId, bytes, end);
        const decision = decideWith(records);
        if ("existing" in decision) {
          // A change written once and not acknowledged: make sure it is durable before saying so.
          if (bytes) await this.sync(file);
          await this.ensureDirectoryDurable();
          return { records, fresh: false };
        }
        const built = this.build(decision, records.length);
        const line = Buffer.from(JSON.stringify(built) + "\n", "utf8");
        await stillHeld();
        // From here on bytes change. What follows the last newline was never acknowledged.
        const handle = await open(file, bytes ? "r+" : "wx");
        try {
          if (bytes && end !== bytes.length) await handle.truncate(end);
          // A short write must never be acknowledged: replay reads only newline-ended lines.
          await this.writeFully(handle, line, end);
          await handle.sync();
        } finally {
          await handle.close();
        }
        if (!bytes) await this.syncDir(this.dir);
        await this.ensureDirectoryDurable();
        return { records: [...records, built], fresh: true };
      });
    });
    this.chains.set(
      journalId,
      next.catch(() => undefined),
    );
    return next;
  }

  /** Writes every byte of `line` at `position`, or throws; never returns after a partial line. */
  private async writeFully(handle: FileHandle, line: Buffer, position: number): Promise<void> {
    let done = 0;
    while (done < line.length) {
      const bytesWritten = await this.writeAt(handle, line, done, line.length - done, position + done);
      if (!Number.isInteger(bytesWritten) || bytesWritten <= 0 || bytesWritten > line.length - done) {
        throw new OrreryError(
          "INTERNAL",
          `hook journal write stopped after ${done} of ${line.length} bytes; the record was not acknowledged`,
        );
      }
      done += bytesWritten;
    }
  }

  /** One positioned write. A seam for tests that need a short write; production uses the handle as is. */
  protected async writeAt(
    handle: FileHandle,
    buffer: Buffer,
    offset: number,
    length: number,
    position: number,
  ): Promise<number> {
    const { bytesWritten } = await handle.write(buffer, offset, length, position);
    return bytesWritten;
  }

  private async sync(file: string): Promise<void> {
    const handle = await open(file, process.platform === "win32" ? "r+" : "r");
    try {
      await handle.sync();
    } finally {
      await handle.close();
    }
    await this.syncDir(this.dir);
  }

  /**
   * The journal directory's own entry in the store directory. An earlier call, here or in another
   * process, may have created it and then been refused or interrupted before syncing, so every
   * acknowledgement makes sure of it once per journal instance, not only the call that created it.
   */
  private dirDurable = false;
  private async ensureDirectoryDurable(): Promise<void> {
    if (this.dirDurable) return;
    await this.syncDir(this.dir);
    await this.syncDir(dirname(this.dir));
    this.dirDurable = true;
  }

  /** One directory sync. A seam for fault-injection tests; production syncs as is. */
  protected async syncDir(path: string): Promise<void> {
    await syncDirectory(path);
  }

  protected async readRecords(journalId: string): Promise<HookJournalRecord[]> {
    const bytes = await readIfPresent(this.file(journalId));
    if (!bytes) return [];
    return committedRecords(journalId, bytes, bytes.lastIndexOf(NEWLINE) + 1);
  }

  async list(): Promise<string[]> {
    let names: string[];
    try {
      names = await readdir(this.dir);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    return names
      .filter((name) => name.endsWith(".jsonl"))
      .map((name) => name.slice(0, -".jsonl".length))
      .filter((id) => JOURNAL_ID.test(id) && !WINDOWS_DEVICE.test(id))
      .sort();
  }
}

async function readIfPresent(file: string): Promise<Buffer | undefined> {
  try {
    return await readFile(file);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

/** The newline-terminated records of `bytes`, strictly: a line that is not one is a damaged journal. */
function committedRecords(journalId: string, bytes: Buffer | undefined, end: number): HookJournalRecord[] {
  if (!bytes || end === 0) return [];
  if (!isUtf8(bytes.subarray(0, end))) throw damaged(journalId, "a record is not UTF-8");
  return splitJsonlLines(bytes.toString("utf8", 0, end)).map((line, seq) => parseLine(journalId, line, seq));
}

/** The hook journal of the store at `storeDir`. Opened only with the `hooks` flag on. */
export function openHookJournal(storeDir: string, clock?: Clock): JsonlHookJournal {
  return new JsonlHookJournal(storeDir, clock);
}
