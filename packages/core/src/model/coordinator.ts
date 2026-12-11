/**
 * Coordinator threads (incubating flag `coordinator`; ADR 0014): the journal of one conversation
 * between a person and the daemon's coordinator agent.
 *
 * One append-only journal per thread is the source of truth; `reduceCoordinatorThread`
 * (coordinator/reduce.ts) folds it into the thread a reader sees, and the agent's own transcript is
 * only a cache of it. What a person and the agent said is kept as text. What a tool was asked and
 * answered is kept as a digest and the identifiers it named, never the body: the body is already in
 * the run log or record it was read from, under that record's own redaction.
 *
 * The action records (`action.*`) are reserved here for the action gate: a change the agent asks for
 * is proposed, decided by a person (or a mandate) and executed as that person. Nothing proposes one
 * yet. Durable, idempotent journaling of an action (a flushed append keyed by the action id before
 * the call, an idempotency key derived from it, reconciliation after a restart, ADR 0014) is a
 * prerequisite for any live effect; the plain append this journal has today does not provide it.
 *
 * Everything here is data (zod schemas). Nothing outside coordinator/* and the store reads it yet.
 */
import { z } from "zod";

/** `thr_` and a ULID: also the journal's file name, so upper-case Crockford base32 only. */
export const CoordinatorThreadIdSchema = z.string().regex(/^thr_[0-9A-HJKMNP-TV-Z]{26}$/, "not a thread id");

/** An id the journal holds for a turn, a tool call or an action: opaque, bounded, one line. */
const RefId = z
  .string()
  .min(1)
  .max(256)
  .regex(/^[^\s]+$/, "an id has no whitespace");

/**
 * A time in the journal: an ISO 8601 instant with an offset (`Z` or `±hh:mm`), so the reducer's
 * deadline checks compare instants, never free text.
 */
export const CoordinatorTimeSchema = z.string().datetime({ offset: true });

/** `sha256:` and 64 lower-case hex digits: what a tool call's arguments or result hashed to. */
export const CoordinatorDigestSchema = z.string().regex(/^sha256:[0-9a-f]{64}$/, "not a sha256 digest");

/** The most characters one message keeps, as the operator bounds a command (64 KiB). */
export const COORDINATOR_MESSAGE_MAX = 65_536;
/** The most identifiers one tool call or result names (a page of rows). */
export const COORDINATOR_REFS_MAX = 100;

/** The most entries one brief record names. A brief is bounded by tokens, far below this. */
export const COORDINATOR_BRIEF_ENTRIES_MAX = 500;

/** Why a recorded brief was left out of the prompt it was composed for (`memory.withheld`). */
export const COORDINATOR_BRIEF_WITHHELD_REASONS = ["authority", "scope", "turn-ended"] as const;
export type CoordinatorBriefWithheldReason = (typeof COORDINATOR_BRIEF_WITHHELD_REASONS)[number];

/** The identifiers a tool call named or a result returned (run, step, workflow ids), never bodies. */
const Refs = z.array(RefId).max(COORDINATOR_REFS_MAX).default([]);

/**
 * Who wrote an event: a `person` (by principal), the coordinator's `agent` session, or the
 * `daemon` itself (the service, its gateway, recovery after a restart, a purge). An agent's
 * `sessionId` is the session its turn was started for (`turn.started`); the reducer refuses an
 * agent event from any other.
 */
export const CoordinatorOriginSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("person"), principal: z.string().min(1) }),
  z.object({
    kind: z.literal("agent"),
    /** The configured agent (`coordinator.agent`). */
    agentId: z.string().min(1).optional(),
    sessionId: RefId.optional(),
  }),
  z.object({ kind: z.literal("daemon") }),
]);
export type CoordinatorOrigin = z.infer<typeof CoordinatorOriginSchema>;

/** Why a turn started: a person's message, or (later) a watch that fired. */
export const CoordinatorTurnCauseSchema = z.enum(["message", "watch"]);
/**
 * How a turn ended. `waiting`: a tool call is waiting on a person for longer than the turn can hold.
 * `interrupted` is written by recovery, not by the turn itself (`turn.interrupted`).
 */
export const CoordinatorTurnEndSchema = z.enum(["completed", "cancelled", "waiting", "failed"]);
export const CoordinatorTurnStatusSchema = z.enum(["running", ...CoordinatorTurnEndSchema.options, "interrupted"]);
export type CoordinatorTurnStatus = z.infer<typeof CoordinatorTurnStatusSchema>;

/** What a tool call came to: an answer, an error, a refusal, or "waiting for approval" (an action). */
export const CoordinatorToolOutcomeSchema = z.enum(["ok", "error", "denied", "waiting"]);

/**
 * Whether the daemon handed a call's answer back (`tool.delivered`): `delivered`, the last check
 * passed and the body was returned to the session's tool adapter; `withheld`, the last check found
 * the turn, the session or the owner's credential ended and it was not; `unknown`, recovery found no
 * record (the daemon went away in between). `delivered` is not proof that the provider or the model
 * received or read the body: it records the daemon's side of the hand-off only.
 */
export const CoordinatorToolDeliverySchema = z.enum(["delivered", "withheld", "unknown"]);

/** The side-effect class of a gated tool (the shared operator tool registry's `effect`, minus `read`). */
export const CoordinatorActionEffectSchema = z.enum(["message", "mutate", "run"]);
export const CoordinatorActionDecisionSchema = z.enum(["approved", "denied", "expired"]);
export const CoordinatorActionStatusSchema = z.enum([
  "proposed",
  ...CoordinatorActionDecisionSchema.options,
  /** The thread closed while it waited: never a yes. */
  "withdrawn",
  "executed",
]);
export type CoordinatorActionStatus = z.infer<typeof CoordinatorActionStatusSchema>;
/** `unknown`: the call was made and its answer lost; recovery reconciles it by its receipt, never repeats it. */
export const CoordinatorActionOutcomeSchema = z.enum(["ok", "failed", "unknown"]);

const base = <T extends string, P extends z.ZodTypeAny>(type: T, payload: P) =>
  z.object({
    /** `cev_…`. */
    id: z.string().min(1),
    /** Per-thread sequence number, gap-free from 0, assigned by the journal. */
    seq: z.number().int().nonnegative(),
    at: CoordinatorTimeSchema,
    type: z.literal(type),
    origin: CoordinatorOriginSchema,
    payload,
  });

const Title = z.string().min(1).max(200);
const Code = z.string().min(1).max(64);
const Note = z.string().max(4_096);

export const CoordinatorEventSchema = z.discriminatedUnion("type", [
  /** The first event of every thread: its id and the principal it belongs to, by that person. */
  base(
    "thread.opened",
    z.object({ threadId: CoordinatorThreadIdSchema, owner: z.string().min(1), title: Title.optional() }),
  ),
  base("thread.renamed", z.object({ title: Title })),
  /** Final: nothing is appended after it. Actions still waiting are withdrawn. */
  base("thread.closed", z.object({ reason: Code.optional() })),
  /** What the person typed. */
  base("message.user", z.object({ text: z.string().min(1).max(COORDINATOR_MESSAGE_MAX) })),
  /** What the agent answered, in the turn it answered in. */
  base("message.agent", z.object({ turnId: RefId, text: z.string().min(1).max(COORDINATOR_MESSAGE_MAX) })),
  /** The daemon started a turn for one agent session; only that session writes into the turn. */
  base("turn.started", z.object({ turnId: RefId, cause: CoordinatorTurnCauseSchema, sessionId: RefId })),
  base("turn.finished", z.object({ turnId: RefId, outcome: CoordinatorTurnEndSchema, code: Code.optional() })),
  /** Recovery: a turn that was running when the daemon or the session went away. */
  base("turn.interrupted", z.object({ turnId: RefId, reason: Code })),
  /** A tool the agent called: which, and a digest of its arguments. */
  base(
    "tool.called",
    z.object({ turnId: RefId, callId: RefId, tool: RefId, argsDigest: CoordinatorDigestSchema, refs: Refs }),
  ),
  /** What the gateway answered a call, possibly in a later turn (an action decided after the turn ended). */
  base(
    "tool.result",
    z.object({
      callId: RefId,
      outcome: CoordinatorToolOutcomeSchema,
      resultDigest: CoordinatorDigestSchema.optional(),
      refs: Refs,
      code: Code.optional(),
    }),
  ),
  /**
   * Whether the answer `tool.result` recorded was handed back to the session's tool adapter (not
   * proof that the provider or the model received it). `tool.result` is what the
   * gateway produced, written before the daemon checks the turn, the session and the owner's
   * credential a last time; this is what that check came to. A result the daemon wrote with nothing
   * produced (an error such as `turn-ended`, `session-ended` or `interrupted`) has none, since there
   * was no body to deliver. At most one per call, after its result.
   */
  base("tool.delivered", z.object({ callId: RefId, delivery: CoordinatorToolDeliverySchema, code: Code.optional() })),
  /**
   * The project memory brief a fresh session of the running turn was primed with (#1905;
   * also needs the `project-memory` flag): what it was given, as the brief's digest, the entries
   * and revisions it held and its size in UTF-8 bytes, never its text. Written by the daemon before
   * the prompt that carries the brief is sent; at most one per turn.
   */
  base(
    "memory.briefed",
    z.object({
      turnId: RefId,
      sessionId: RefId,
      hash: CoordinatorDigestSchema,
      entries: z
        .array(z.object({ id: RefId, revision: RefId }).strict())
        .max(COORDINATOR_BRIEF_ENTRIES_MAX)
        .default([]),
      bytes: z.number().int().nonnegative(),
    }),
  ),
  /**
   * A recorded brief was not sent after all (#1905): between its `memory.briefed` and the prompt,
   * the owner's credential stopped holding `memory.read` or project memory was turned off
   * (`authority`), the brief's scope changed (`scope`: its place, the private-entries rule, its
   * budget or the person it was composed for), or the turn ended (`turn-ended`). The session was
   * prompted without it. At most one per brief, in the turn it records.
   */
  base(
    "memory.withheld",
    z.object({
      turnId: RefId,
      sessionId: RefId,
      hash: CoordinatorDigestSchema,
      reason: z.enum(COORDINATOR_BRIEF_WITHHELD_REASONS),
    }),
  ),
  /** Reserved for the action gate: a change a tool call asked for, waiting on a person. */
  base(
    "action.proposed",
    z.object({
      actionId: RefId,
      callId: RefId,
      tool: RefId,
      effect: CoordinatorActionEffectSchema,
      argsDigest: CoordinatorDigestSchema,
      /** The daemon it would run on, when not this one (a linked daemon's id). */
      daemon: RefId.optional(),
      /**
       * The decision deadline: an approval must be decided (by event time) strictly before it, and
       * the daemon expires the action at or after it. Must be after the proposal.
       */
      expiresAt: CoordinatorTimeSchema,
    }),
  ),
  /**
   * Reserved: a person's decision, a mandate's, or expiry (never into a yes). An approval carries
   * `executeBy`, the execution deadline. `expired` is written by the daemon at or after the
   * deadline that applies: `expiresAt` for a proposed action, `executeBy` for an approved one that
   * was never executed (it lapses, keeping who approved it).
   */
  base(
    "action.decided",
    z.object({
      actionId: RefId,
      decision: CoordinatorActionDecisionSchema,
      /** The mandate that decided it, for a call one covered. */
      mandateId: RefId.optional(),
      note: Note.optional(),
      /** Approvals only, and required there: the call must be started strictly before this time. */
      executeBy: CoordinatorTimeSchema.optional(),
    }),
  ),
  /** Reserved: the approved call, made as its approver, started before its `executeBy`. */
  base(
    "action.executed",
    z.object({
      actionId: RefId,
      /** When the daemon made the call: at or after the approval, strictly before `executeBy`, not after this event. */
      startedAt: CoordinatorTimeSchema,
      outcome: CoordinatorActionOutcomeSchema,
      /** The receipt or idempotency key the call was made under, to reconcile an `unknown`. */
      receipt: RefId.optional(),
      code: Code.optional(),
    }),
  ),
  /**
   * An event a purge emptied, in the place of the event it was: same `id`, `seq`, `at`, so the
   * journal stays gap-free. The opening keeps the thread's id and owner (and the owner as its
   * writer); every other redacted event keeps only its id, sequence number, time and the type it
   * was, written by the daemon. So the number of events, their types and their times remain, and no
   * content, principal or session does. Only a purge of a closed thread writes one; an append never
   * does.
   */
  base(
    "thread.redacted",
    z.discriminatedUnion("was", [
      z.object({
        was: z.literal("thread.opened"),
        threadId: CoordinatorThreadIdSchema,
        owner: z.string().min(1),
        purgedAt: CoordinatorTimeSchema,
      }),
      z.object({
        was: z.enum([
          "thread.renamed",
          "thread.closed",
          "message.user",
          "message.agent",
          "turn.started",
          "turn.finished",
          "turn.interrupted",
          "tool.called",
          "tool.result",
          "tool.delivered",
          "memory.briefed",
          "memory.withheld",
          "action.proposed",
          "action.decided",
          "action.executed",
        ]),
        purgedAt: CoordinatorTimeSchema,
      }),
    ]),
  ),
]);

export type CoordinatorEvent = z.infer<typeof CoordinatorEventSchema>;
export type CoordinatorEventType = CoordinatorEvent["type"];
export type CoordinatorEventOf<T extends CoordinatorEventType> = Extract<CoordinatorEvent, { type: T }>;

/** The event a purge writes and an append never does. */
export type CoordinatorPurgeEventType = "thread.redacted";

type Appendable = Exclude<CoordinatorEventType, CoordinatorPurgeEventType>;

/**
 * A journal entry before the store assigns id, seq and at. A purge's redacted event is not one.
 * Payloads as the schema takes them, so `refs` may be left out.
 */
export type CoordinatorEventInput = {
  [T in Appendable]: {
    type: T;
    origin: CoordinatorOrigin;
    payload: Extract<z.input<typeof CoordinatorEventSchema>, { type: T }>["payload"];
  };
}[Appendable];

/** One message of a thread, in journal order. */
export interface CoordinatorMessage {
  readonly seq: number;
  readonly at: string;
  readonly role: "user" | "agent";
  readonly text: string;
  /** The turn an agent message was written in. */
  readonly turnId?: string;
}

export interface CoordinatorTurn {
  readonly id: string;
  readonly cause: z.infer<typeof CoordinatorTurnCauseSchema>;
  /** The agent session the turn was started for. */
  readonly sessionId: string;
  readonly status: CoordinatorTurnStatus;
  readonly startedAt: string;
  readonly endedAt?: string;
  /** The failure code, or why it was interrupted. */
  readonly code?: string;
}

export interface CoordinatorToolCall {
  readonly id: string;
  readonly turnId: string;
  readonly tool: string;
  readonly argsDigest: string;
  readonly refs: readonly string[];
  readonly calledAt: string;
  readonly result?: {
    readonly outcome: z.infer<typeof CoordinatorToolOutcomeSchema>;
    readonly resultDigest?: string;
    readonly refs: readonly string[];
    readonly code?: string;
    readonly at: string;
  };
  /** Whether that result reached the agent (`tool.delivered`); absent until it is recorded. */
  readonly delivery?: {
    readonly outcome: z.infer<typeof CoordinatorToolDeliverySchema>;
    readonly code?: string;
    readonly at: string;
  };
}

export interface CoordinatorAction {
  readonly id: string;
  readonly callId: string;
  readonly tool: string;
  readonly effect: z.infer<typeof CoordinatorActionEffectSchema>;
  readonly argsDigest: string;
  readonly daemon?: string;
  /** The decision deadline. */
  readonly expiresAt: string;
  readonly status: CoordinatorActionStatus;
  readonly proposedAt: string;
  readonly decidedAt?: string;
  /** The execution deadline an approval set. */
  readonly executeBy?: string;
  /** When an approved action that was never executed expired at its `executeBy`. */
  readonly lapsedAt?: string;
  /** When the approved call was made. */
  readonly startedAt?: string;
  /** The principal who decided it; absent for an expiry or a withdrawal. */
  readonly decidedBy?: string;
  readonly mandateId?: string;
  readonly note?: string;
  readonly executedAt?: string;
  readonly outcome?: z.infer<typeof CoordinatorActionOutcomeSchema>;
  readonly receipt?: string;
  readonly code?: string;
}

/** A thread as its journal folds: the conversation, its turns, tool calls and actions. */
export interface CoordinatorThread {
  readonly id: string;
  /** The principal who opened it. A thread has one owner. */
  readonly owner: string;
  readonly title?: string;
  readonly status: "open" | "closed";
  readonly openedAt: string;
  readonly updatedAt: string;
  readonly closedAt?: string;
  /** Set once a purge removed the thread's content: only its id, owner and times are left. */
  readonly purgedAt?: string;
  readonly messages: readonly CoordinatorMessage[];
  /** Turns by id, and the one running, if any (a thread runs one turn at a time). */
  readonly turns: Readonly<Record<string, CoordinatorTurn>>;
  readonly runningTurn?: string;
  readonly toolCalls: Readonly<Record<string, CoordinatorToolCall>>;
  readonly actions: Readonly<Record<string, CoordinatorAction>>;
  /**
   * The memory briefs fresh sessions were primed with (#1905), in journal order: digests and entry
   * revisions only. The journal's record, not part of the wire view.
   */
  readonly briefs?: readonly CoordinatorBrief[];
}

/** One `memory.briefed` record: which turn's session was given which brief, by digest. */
export interface CoordinatorBrief {
  readonly turnId: string;
  readonly sessionId: string;
  readonly hash: string;
  readonly entries: readonly { readonly id: string; readonly revision: string }[];
  readonly bytes: number;
  readonly at: string;
  /** Set by `memory.withheld`: the brief was recorded, then left out of the prompt. */
  readonly withheld?: { readonly reason: CoordinatorBriefWithheldReason; readonly at: string };
}
