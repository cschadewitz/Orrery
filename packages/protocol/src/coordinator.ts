/**
 * The coordinator over the daemon (#1880, protocol 2.83; incubating flag `coordinator`, ADR 0013).
 *
 * A person opens a thread with the daemon's coordinator agent, talks in it and reads it back. One
 * permission, `coordinator.use`, covers all of it; the daemon decides whose thread it is from the
 * exact credential that authenticated the call, never from the params. A thread has one owner: the
 * principal that opened it. Another principal's thread answers exactly as a thread that does not
 * exist does (`COORDINATOR_INVALID`, `details.reason: "not-found"`).
 *
 * - `coordinator.threads.list`, `coordinator.threads.get`: the caller's threads, and one of them
 *   with its messages, turns, tool calls and actions as the journal folds them.
 * - `coordinator.threads.open`, `coordinator.threads.close`: write a thread's first and last
 *   journal event. Opening starts no process.
 * - `coordinator.send`: the person's message. The service starts or resumes the agent's turn and
 *   says which (`turnId`); a daemon with no host session yet records the message and starts none.
 * - `coordinator.cancelTurn`: end the running turn, if there is one.
 * - `coordinator.stop`: close every live coordinator session on the daemon and end every mandate.
 *   Threads stay readable.
 * - `coordinator.tools.list`, `coordinator.tools.call`: the tool gateway the agent's tool server
 *   reaches. Only the gateway answers a call; nothing here bypasses the action gate.
 *
 * The methods are in `hello.methods` only while the flag is on: with it off they answer as an
 * unknown method does, so a 2.82 client and a newer daemon with the flag off see nothing new, and a
 * client offers the coordinator only to a daemon whose `hello.methods` lists them. A `--read-only`
 * daemon lists the reads only.
 *
 * Notifications (store-wide subscriptions only, to a subscriber holding `coordinator.use`, for
 * the subscriber's own threads only): `coordinator.changed` says a thread's journal moved, and
 * `coordinator.update` streams a running turn's output, coalesced like `agent.update`.
 */
import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import {
  COORDINATOR_MESSAGE_MAX,
  CoordinatorActionEffectSchema,
  CoordinatorActionOutcomeSchema,
  CoordinatorActionStatusSchema,
  CoordinatorThreadIdSchema,
  CoordinatorToolOutcomeSchema,
  CoordinatorTurnCauseSchema,
  CoordinatorTurnStatusSchema,
} from "@orrery/core/schemas";

export const COORDINATOR_THREADS_LIST_METHOD = "coordinator.threads.list";
export const COORDINATOR_THREADS_GET_METHOD = "coordinator.threads.get";
export const COORDINATOR_THREADS_OPEN_METHOD = "coordinator.threads.open";
export const COORDINATOR_THREADS_CLOSE_METHOD = "coordinator.threads.close";
export const COORDINATOR_SEND_METHOD = "coordinator.send";
export const COORDINATOR_CANCEL_TURN_METHOD = "coordinator.cancelTurn";
export const COORDINATOR_STOP_METHOD = "coordinator.stop";
export const COORDINATOR_TOOLS_LIST_METHOD = "coordinator.tools.list";
export const COORDINATOR_TOOLS_CALL_METHOD = "coordinator.tools.call";

/** What a read-only daemon still answers. */
export const COORDINATOR_READ_METHODS = [
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_TOOLS_LIST_METHOD,
] as const;
/** What writes a journal or acts: never on a `--read-only` daemon. */
export const COORDINATOR_WRITE_METHODS = [
  COORDINATOR_THREADS_OPEN_METHOD,
  COORDINATOR_THREADS_CLOSE_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_CANCEL_TURN_METHOD,
  COORDINATOR_STOP_METHOD,
  COORDINATOR_TOOLS_CALL_METHOD,
] as const;
export const COORDINATOR_METHODS = [...COORDINATOR_READ_METHODS, ...COORDINATOR_WRITE_METHODS] as const;

export const COORDINATOR_CHANGED = "coordinator.changed";
export const COORDINATOR_UPDATE = "coordinator.update";

/** `details.reason` of the refusal for a thread the caller cannot see, or that does not exist. */
export const COORDINATOR_THREAD_NOT_FOUND = "not-found";

const ThreadId = CoordinatorThreadIdSchema;
const Title = z.string().trim().min(1).max(200);
const Code = z.string().min(1).max(64);
/** A turn, call or action id: opaque, one line. */
const RefId = z
  .string()
  .min(1)
  .max(256)
  .regex(/^[^\s]+$/, "an id has no whitespace");

// ----------------------------------------------------------------------------------------- views

/** A thread as a list shows it: no messages, only counts. */
export const CoordinatorThreadSummaryViewSchema = z.object({
  id: ThreadId,
  /** The principal that opened it; always the caller. */
  owner: z.string(),
  title: z.string().optional(),
  status: z.enum(["open", "closed"]),
  openedAt: z.string(),
  updatedAt: z.string(),
  closedAt: z.string().optional(),
  /** Set once a purge removed the thread's content: only its id, owner and times are left. */
  purgedAt: z.string().optional(),
  messageCount: z.number().int().nonnegative(),
  /** The turn running now, if any: a thread runs one at a time. */
  runningTurn: z.string().optional(),
  /** Actions proposed and waiting on a person. */
  pendingActions: z.number().int().nonnegative(),
  /** The journal's last sequence number: what `coordinator.changed` and `afterSeq` count in. */
  lastSeq: z.number().int().nonnegative(),
});
export type CoordinatorThreadSummaryView = z.infer<typeof CoordinatorThreadSummaryViewSchema>;

export const CoordinatorMessageViewSchema = z.object({
  seq: z.number().int().nonnegative(),
  at: z.string(),
  role: z.enum(["user", "agent"]),
  /** As written. Agent text is data, never markup or instructions: a client renders it inert. */
  text: z.string(),
  turnId: z.string().optional(),
});
export type CoordinatorMessageView = z.infer<typeof CoordinatorMessageViewSchema>;

export const CoordinatorTurnViewSchema = z.object({
  id: z.string(),
  cause: CoordinatorTurnCauseSchema,
  status: CoordinatorTurnStatusSchema,
  startedAt: z.string(),
  endedAt: z.string().optional(),
  code: z.string().optional(),
});
export type CoordinatorTurnView = z.infer<typeof CoordinatorTurnViewSchema>;

/** A tool call as the journal keeps it: a digest and the identifiers it named, never the body. */
export const CoordinatorToolCallViewSchema = z.object({
  id: z.string(),
  turnId: z.string(),
  tool: z.string(),
  argsDigest: z.string(),
  refs: z.array(z.string()),
  calledAt: z.string(),
  result: z
    .object({
      outcome: CoordinatorToolOutcomeSchema,
      resultDigest: z.string().optional(),
      refs: z.array(z.string()),
      code: z.string().optional(),
      at: z.string(),
    })
    .optional(),
});
export type CoordinatorToolCallView = z.infer<typeof CoordinatorToolCallViewSchema>;

export const CoordinatorActionViewSchema = z.object({
  id: z.string(),
  callId: z.string(),
  tool: z.string(),
  effect: CoordinatorActionEffectSchema,
  argsDigest: z.string(),
  daemon: z.string().optional(),
  expiresAt: z.string(),
  status: CoordinatorActionStatusSchema,
  proposedAt: z.string(),
  decidedAt: z.string().optional(),
  decidedBy: z.string().optional(),
  mandateId: z.string().optional(),
  note: z.string().optional(),
  executedAt: z.string().optional(),
  outcome: CoordinatorActionOutcomeSchema.optional(),
  receipt: z.string().optional(),
  code: z.string().optional(),
});
export type CoordinatorActionView = z.infer<typeof CoordinatorActionViewSchema>;

/** A whole thread: the summary, and the conversation, turns, tool calls and actions in order. */
export const CoordinatorThreadViewSchema = CoordinatorThreadSummaryViewSchema.extend({
  /** In journal order; only those after `afterSeq` when the read named one. */
  messages: z.array(CoordinatorMessageViewSchema),
  turns: z.array(CoordinatorTurnViewSchema),
  toolCalls: z.array(CoordinatorToolCallViewSchema),
  actions: z.array(CoordinatorActionViewSchema),
});
export type CoordinatorThreadView = z.infer<typeof CoordinatorThreadViewSchema>;

// --------------------------------------------------------------------------------------- methods

export const COORDINATOR_THREADS_LIST_MAX = 200;

export const CoordinatorThreadsListParamsSchema = z
  .object({
    /** Only threads in this state. Absent: both. */
    status: z.enum(["open", "closed"]).optional(),
    /** The most threads to return, most recently updated first. */
    limit: z.number().int().min(1).max(COORDINATOR_THREADS_LIST_MAX).default(50),
  })
  .strict();
export type CoordinatorThreadsListParams = z.infer<typeof CoordinatorThreadsListParamsSchema>;
export const CoordinatorThreadsListResultSchema = z.object({
  threads: z.array(CoordinatorThreadSummaryViewSchema),
  /** How many of the caller's threads matched, of which `threads` is the first `limit`. */
  total: z.number().int().nonnegative(),
  asOf: z.string(),
});
export type CoordinatorThreadsListResult = z.infer<typeof CoordinatorThreadsListResultSchema>;

export const CoordinatorThreadsGetParamsSchema = z
  .object({
    threadId: ThreadId,
    /** Only the messages after this journal sequence number: a client following a thread. */
    afterSeq: z.number().int().min(-1).optional(),
  })
  .strict();
export type CoordinatorThreadsGetParams = z.infer<typeof CoordinatorThreadsGetParamsSchema>;
export const CoordinatorThreadResultSchema = z.object({ thread: CoordinatorThreadViewSchema, asOf: z.string() });
export type CoordinatorThreadResult = z.infer<typeof CoordinatorThreadResultSchema>;
export type CoordinatorThreadsGetResult = CoordinatorThreadResult;

export const CoordinatorThreadsOpenParamsSchema = z.object({ title: Title.optional() }).strict();
export type CoordinatorThreadsOpenParams = z.infer<typeof CoordinatorThreadsOpenParamsSchema>;
export type CoordinatorThreadsOpenResult = CoordinatorThreadResult;

export const CoordinatorThreadsCloseParamsSchema = z.object({ threadId: ThreadId, reason: Code.optional() }).strict();
export type CoordinatorThreadsCloseParams = z.infer<typeof CoordinatorThreadsCloseParamsSchema>;
/** Closing a closed thread answers it as it is: a close is idempotent. */
export type CoordinatorThreadsCloseResult = CoordinatorThreadResult;

export const CoordinatorSendParamsSchema = z
  .object({ threadId: ThreadId, text: z.string().trim().min(1).max(COORDINATOR_MESSAGE_MAX) })
  .strict();
export type CoordinatorSendParams = z.infer<typeof CoordinatorSendParamsSchema>;
export const CoordinatorSendResultSchema = z.object({
  threadId: ThreadId,
  /** The journal sequence number the message was written at. */
  seq: z.number().int().nonnegative(),
  /**
   * The turn the message started. Absent when none started: the daemon has no coordinator agent to
   * answer yet, and the message is recorded for when it has.
   */
  turnId: z.string().optional(),
  asOf: z.string(),
});
export type CoordinatorSendResult = z.infer<typeof CoordinatorSendResultSchema>;

export const CoordinatorCancelTurnParamsSchema = z.object({ threadId: ThreadId }).strict();
export type CoordinatorCancelTurnParams = z.infer<typeof CoordinatorCancelTurnParamsSchema>;
export const CoordinatorCancelTurnResultSchema = z.object({
  threadId: ThreadId,
  /** False when no turn was running: nothing to cancel. */
  cancelled: z.boolean(),
  turnId: z.string().optional(),
  asOf: z.string(),
});
export type CoordinatorCancelTurnResult = z.infer<typeof CoordinatorCancelTurnResultSchema>;

export const CoordinatorStopParamsSchema = z.object({}).strict();
export type CoordinatorStopParams = z.infer<typeof CoordinatorStopParamsSchema>;
export const CoordinatorStopResultSchema = z.object({
  /** Live agent sessions closed. */
  sessionsClosed: z.number().int().nonnegative(),
  /** Running turns ended as cancelled. */
  turnsCancelled: z.number().int().nonnegative(),
  /** Mandates ended. */
  mandatesEnded: z.number().int().nonnegative(),
  asOf: z.string(),
});
export type CoordinatorStopResult = z.infer<typeof CoordinatorStopResultSchema>;

/** The side-effect class of a tool: `read` runs freely; the rest wait on the action gate. */
export const CoordinatorToolEffectSchema = z.enum(["read", ...CoordinatorActionEffectSchema.options]);
export const CoordinatorToolViewSchema = z.object({
  name: z.string().min(1).max(128),
  description: z.string().max(4_096),
  effect: CoordinatorToolEffectSchema,
  /** The tool's argument schema, as JSON Schema. */
  inputSchema: z.record(z.string(), z.unknown()),
});
export type CoordinatorToolView = z.infer<typeof CoordinatorToolViewSchema>;

export const CoordinatorToolsListParamsSchema = z.object({ threadId: ThreadId }).strict();
export type CoordinatorToolsListParams = z.infer<typeof CoordinatorToolsListParamsSchema>;
export const CoordinatorToolsListResultSchema = z.object({
  tools: z.array(CoordinatorToolViewSchema),
  asOf: z.string(),
});
export type CoordinatorToolsListResult = z.infer<typeof CoordinatorToolsListResultSchema>;

export const CoordinatorToolsCallParamsSchema = z
  .object({
    threadId: ThreadId,
    /** The running turn the call is made in. */
    turnId: RefId,
    /** The caller's id for this call: a call is answered once, and a repeat is refused. */
    callId: RefId,
    tool: z.string().min(1).max(128),
    arguments: z.record(z.string(), z.unknown()).default({}),
  })
  .strict();
export type CoordinatorToolsCallParams = z.infer<typeof CoordinatorToolsCallParamsSchema>;
export const CoordinatorToolsCallResultSchema = z.object({
  callId: z.string(),
  outcome: CoordinatorToolOutcomeSchema,
  /** The tool's answer, for `ok`. */
  result: z.unknown().optional(),
  /** For `waiting`: the action a person decides. */
  actionId: z.string().optional(),
  code: z.string().optional(),
  message: z.string().optional(),
  asOf: z.string(),
});
export type CoordinatorToolsCallResult = z.infer<typeof CoordinatorToolsCallResultSchema>;

// --------------------------------------------------------------------------------- notifications

/**
 * `coordinator.changed` - a thread's journal moved (#1880, protocol 2.83; incubating flag
 * `coordinator`). Store-wide subscriptions only, sent only to a subscriber holding
 * `coordinator.use`, and only about that subscriber's own threads. A client re-reads
 * `coordinator.threads.get` (with `afterSeq`) or the list. Like `memory.changed` it hears this
 * process's writes. A 2.82 client drops it as a method it does not know.
 */
export const CoordinatorChangedParamsSchema = z.object({
  subscriptionId: z.string(),
  threadId: ThreadId,
  /** The journal sequence number of the event behind this frame. Not a run cursor. */
  seq: z.number().int().nonnegative(),
  status: z.enum(["open", "closed"]),
  at: z.string(),
});
export type CoordinatorChangedParams = z.infer<typeof CoordinatorChangedParamsSchema>;

/** One piece of a running turn's output. */
export const CoordinatorUpdateItemSchema = z.discriminatedUnion("kind", [
  /** Agent text as it streams: data, rendered inert. The whole message lands in the journal. */
  z.object({ kind: z.literal("text"), text: z.string().max(COORDINATOR_MESSAGE_MAX) }),
  /** A tool call the agent made. */
  z.object({ kind: z.literal("tool"), callId: z.string(), tool: z.string() }),
]);
export type CoordinatorUpdateItem = z.infer<typeof CoordinatorUpdateItemSchema>;

/**
 * `coordinator.update` - a running turn's output (#1880, protocol 2.83; incubating flag
 * `coordinator`), coalesced like `agent.update`: one frame per turn per interval, many items
 * inside. To the thread's owner only, as `coordinator.changed`. Nothing is replayed: what a turn
 * said is in the journal (`coordinator.threads.get`) once it is said.
 */
export const CoordinatorUpdateParamsSchema = z.object({
  subscriptionId: z.string(),
  threadId: ThreadId,
  turnId: z.string(),
  /** Oldest first. Never empty. */
  updates: z.array(CoordinatorUpdateItemSchema).min(1),
  at: z.string(),
});
export type CoordinatorUpdateParams = z.infer<typeof CoordinatorUpdateParamsSchema>;
