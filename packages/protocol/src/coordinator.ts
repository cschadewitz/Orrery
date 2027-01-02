/**
 * The coordinator over the daemon (#1880, protocol 2.83; incubating flag `coordinator`, ADR 0014).
 *
 * A person opens a thread with the daemon's coordinator agent, talks in it and reads it back. One
 * permission, `coordinator.use`, covers all of it; the daemon decides whose thread it is from the
 * exact credential that authenticated the call, never from the params. A thread has one owner: the
 * principal that opened it. Another principal's thread answers exactly as a thread that does not
 * exist does (`COORDINATOR_INVALID`, `details.reason: "not-found"`).
 *
 * - `coordinator.threads.list`, `coordinator.threads.get`: the caller's threads, most recently
 *   updated first and paged by `cursor`, and one of them with its messages, turns, tool calls and
 *   actions as the journal folds them. A get is a bounded page (see "Paging a thread" below):
 *   never every collection whole.
 * - `coordinator.threads.open`, `coordinator.threads.close`: write a thread's first and last
 *   journal event. Opening starts no process.
 * - `coordinator.send`: the person's message. The service starts or resumes the agent's turn and
 *   says which (`turnId`); a daemon with no host session yet records the message and starts none.
 * - `coordinator.cancelTurn`: end the turn the caller names, only if it is still the running one.
 *   A turn that ended, or another turn that started since, is never cancelled; the answer says so.
 * - `coordinator.stop`: stop the caller's own coordinator work: close the live agent sessions of the
 *   caller's threads, cancel their running turns and end the mandates the caller granted. Another
 *   principal's sessions, turns and mandates are untouched, and the counts cover only the caller's.
 *   Threads stay readable. (A daemon-wide stop would need a maintenance-class grant; this is not it.)
 * - `coordinator.tools.list`: what the gateway offers the thread's owner. `coordinator.tools.call`:
 *   the door of the agent's stdio tool server, answered only for a coordinator session's own tool
 *   credential and only for that session's thread (#1881, with the shared session tokens of #1855);
 *   a person's credential never makes a call on the agent's behalf, and that session credential
 *   reaches nothing but the gateway. The stub offers no tool and refuses every call. A tool that
 *   changes anything waits on the action gate (#1885): the call answers `waiting` with an `actionId`.
 * - `coordinator.actions.list` and `coordinator.actions.decide` (2.85, #1885): the action gate. A
 *   change the agent asks for is an action, proposed and waiting on the thread's owner, who reads it
 *   with its exact arguments and approves or denies it. Deciding needs `coordinator.use` and the
 *   permission the underlying method needs, both held by the deciding credential at the time of the
 *   decision and again when the daemon makes the call; an approval names the argument digest it
 *   approves, so a changed call can never ride it. The daemon makes an approved call as the approver
 *   (the run it starts is the approver's; its events, views and audit record carry
 *   `via: { coordinator, action }`), under an idempotency key derived from the action id, and only
 *   after the approval and the call's start are durably journaled. A denial or an expiry (24 hours
 *   by default, `coordinator.actionExpiryMinutes`) is returned to the agent as the call's result,
 *   with the person's note; an expiry is never a yes. A call whose answer a restart lost is recorded
 *   `unknown` under its key, never made again. The coordinator never answers a permission ask.
 * - `coordinator.mandates.list` and `coordinator.mandates.revoke` (2.88, #1894): mandates. The agent
 *   asks for one with the coordinator-only tool `request_mandate` (always an ordinary action card,
 *   `kind: "mandate"`): a bounded, named series of actions (the tools, the workflows and runs they may
 *   act on, a most-actions count and an expiry, within `coordinator.mandates`). The owner approves it,
 *   possibly narrowed (`narrow`), and it is granted as theirs. A later call it covers is decided by
 *   it (`mandateId`, decided by its approver) and made at once as the approver, without a card: every
 *   check of an approved action is made again at the call, against the approver's credential as it
 *   stands then and the mandate as it stands then, and anything uncovered, expired, used up, revoked
 *   or no longer authorised is an ordinary card. A mandate never covers publishing, an answer, a
 *   revision, a continuation, a draft, another mandate request or a linked daemon, and is never a
 *   permission grant. Revoking (or `coordinator.stop`, or closing the thread) takes effect at the next
 *   call. Active mandates, with what is left of each, are on the thread summary (`mandates`).
 * - Watches and notifications on the thread view (2.91, #1895): a thread read carries the thread's
 *   watches (`watches`: the run, the conditions, where each stands and when, and its latest fires as
 *   the daemon classified them) and the coordinator's `notify_user` notifications (`notifications`),
 *   whole and bounded, beside every page; the summary says how many watches are armed and when the
 *   last notification came (`watching`, `lastNotification`). `coordinator.watches.cancel` is the
 *   owner's cancel of one of their thread's watches: a person's call under `coordinator.use`, never a
 *   tool the agent has, absent on `--read-only`. A watch's or a fire's id is on the wire only so a
 *   client can name it back; a screen never draws it.
 *
 * The methods are in `hello.methods` only while the flag is on: with it off they answer as an
 * unknown method does, so an older client (2.77 or earlier) and a newer daemon with the flag off see nothing new, and a
 * client offers the coordinator only to a daemon whose `hello.methods` lists them. A `--read-only`
 * daemon lists the reads only.
 *
 * Paging a thread. Every turn, tool call and action carries `changedSeq`, the journal sequence
 * number of the last event that changed it (a message's is its `seq`). `coordinator.threads.get`
 * (and the thread that open and close answer with) returns the items changed after its cursor, in
 * (`changedSeq`, kind, id) order, at most `limit` items and at most `COORDINATOR_THREAD_PAGE_BYTES`
 * of them as JSON, always at least one when any is left. `nextCursor` is the position after the
 * last item returned; `complete` says whether the page reached the journal's `lastSeq`. A client
 * reads on with `cursor: nextCursor` until `complete`, and upserts turns, calls and actions by id:
 * one that changes again later comes again with its new state. A client is current through
 * `lastSeq` only on a complete page; it never skips to `lastSeq` from an incomplete one. A cursor
 * names only a position: it is checked against the caller's own thread like any read, and gives
 * nothing of another principal's.
 *
 * Notifications (store-wide subscriptions only, to a subscriber holding `coordinator.use`, for
 * the subscriber's own threads only): `coordinator.changed` says a thread's journal moved, and
 * `coordinator.update` streams a running turn's output, coalesced like `agent.update`.
 */
import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import {
  COORDINATOR_MANDATE_ACTIONS_MAX,
  COORDINATOR_MANDATE_MINUTES_MAX,
  COORDINATOR_MESSAGE_MAX,
  CoordinatorActionEffectSchema,
  CoordinatorMandateScopeSchema,
  CoordinatorActionOutcomeSchema,
  CoordinatorActionStatusSchema,
  CoordinatorThreadIdSchema,
  CoordinatorToolOutcomeSchema,
  CoordinatorTurnCauseSchema,
  CoordinatorTurnStatusSchema,
  CoordinatorFireWithheldReasonSchema,
  CoordinatorNotifyLinkSchema,
  CoordinatorWatchConditionSchema,
  CoordinatorWatchEndReasonSchema,
} from "@orrery/core/schemas";
import { AUTH_ERROR_CODES } from "./errors.js";

/**
 * A mandate request's schema and limits (2.88, #1894), re-exported so a renderer's mandate card
 * checks the arguments against the same rule the daemon enforces before it offers Approve, and
 * draws every part of the scope it would grant.
 */
export {
  COORDINATOR_MANDATE_ACTIONS_MAX,
  COORDINATOR_MANDATE_MINUTES_MAX,
  COORDINATOR_MANDATE_RUNS_MAX,
  COORDINATOR_MANDATE_RUN_TOOLS,
  COORDINATOR_MANDATE_TOOLS,
  COORDINATOR_MANDATE_WORKFLOWS_MAX,
  COORDINATOR_MANDATE_WORKFLOW_TOOLS,
  CoordinatorMandateRequestSchema,
} from "@orrery/core/schemas";
export type { CoordinatorMandateRequest } from "@orrery/core/schemas";

export const COORDINATOR_THREADS_LIST_METHOD = "coordinator.threads.list";
export const COORDINATOR_THREADS_GET_METHOD = "coordinator.threads.get";
export const COORDINATOR_THREADS_OPEN_METHOD = "coordinator.threads.open";
export const COORDINATOR_THREADS_CLOSE_METHOD = "coordinator.threads.close";
export const COORDINATOR_SEND_METHOD = "coordinator.send";
export const COORDINATOR_CANCEL_TURN_METHOD = "coordinator.cancelTurn";
export const COORDINATOR_STOP_METHOD = "coordinator.stop";
export const COORDINATOR_TOOLS_LIST_METHOD = "coordinator.tools.list";
export const COORDINATOR_TOOLS_CALL_METHOD = "coordinator.tools.call";
export const COORDINATOR_ACTIONS_LIST_METHOD = "coordinator.actions.list";
export const COORDINATOR_ACTIONS_DECIDE_METHOD = "coordinator.actions.decide";
export const COORDINATOR_MANDATES_LIST_METHOD = "coordinator.mandates.list";
export const COORDINATOR_MANDATES_REVOKE_METHOD = "coordinator.mandates.revoke";
export const COORDINATOR_WATCHES_CANCEL_METHOD = "coordinator.watches.cancel";

/** What a read-only daemon still answers. */
export const COORDINATOR_READ_METHODS = [
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_TOOLS_LIST_METHOD,
  COORDINATOR_ACTIONS_LIST_METHOD,
  COORDINATOR_MANDATES_LIST_METHOD,
] as const;
/** What writes a journal or acts: never on a `--read-only` daemon. */
export const COORDINATOR_WRITE_METHODS = [
  COORDINATOR_THREADS_OPEN_METHOD,
  COORDINATOR_THREADS_CLOSE_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_CANCEL_TURN_METHOD,
  COORDINATOR_STOP_METHOD,
  COORDINATOR_TOOLS_CALL_METHOD,
  COORDINATOR_ACTIONS_DECIDE_METHOD,
  COORDINATOR_MANDATES_REVOKE_METHOD,
  COORDINATOR_WATCHES_CANCEL_METHOD,
] as const;
export const COORDINATOR_METHODS = [...COORDINATOR_READ_METHODS, ...COORDINATOR_WRITE_METHODS] as const;

export const COORDINATOR_CHANGED = "coordinator.changed";
export const COORDINATOR_UPDATE = "coordinator.update";

/** `details.reason` of the refusal for a thread the caller cannot see, or that does not exist. */
export const COORDINATOR_THREAD_NOT_FOUND = "not-found";

/**
 * `details.reason` of a decision `coordinator.actions.decide` refused before recording anything, and
 * `binding-changed`, the app's own refusal before it asks a daemon.
 */
const DECISION_REFUSED_REASONS: readonly unknown[] = [
  COORDINATOR_THREAD_NOT_FOUND,
  "not-pending",
  "expired",
  "args-changed",
  "not-executable",
  "not-narrower",
  "binding-changed",
];

/**
 * Whether a failed `coordinator.actions.decide` certainly recorded nothing. False for every other
 * failure (a lost or unreadable answer, an error after the decision was journaled): the decision may
 * stand and its call may have started, so a client never calls that one "not decided" (#2445).
 */
export function coordinatorDecisionRefused(error: {
  code: string;
  details?: Readonly<Record<string, unknown>> | undefined;
}): boolean {
  return (
    (AUTH_ERROR_CODES as readonly string[]).includes(error.code) ||
    error.code === "PROTOCOL_METHOD" ||
    (error.code === "COORDINATOR_INVALID" && DECISION_REFUSED_REASONS.includes(error.details?.["reason"]))
  );
}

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

/**
 * Where a mandate stands (2.88, #1894): `active` covers calls; `expired` and `exhausted` cover none
 * (whether or not the daemon has recorded it yet); `revoked`, `stopped` and `thread-closed` were ended
 * by the owner or the thread's close.
 */
export const CoordinatorMandateStateSchema = z.enum([
  "active",
  "expired",
  "exhausted",
  "revoked",
  "stopped",
  "thread-closed",
]);
export type CoordinatorMandateState = z.infer<typeof CoordinatorMandateStateSchema>;

/** A mandate as its owner reads it: what it covers, and what is left of it. */
export const CoordinatorMandateViewSchema = z.object({
  id: z.string(),
  /** The `request_mandate` action it was granted on. */
  actionId: z.string(),
  /** The principal whose approval it is: the thread's owner. */
  approver: z.string(),
  /** The agent's words for the series. Agent text: shown inert. */
  summary: z.string(),
  scope: CoordinatorMandateScopeSchema,
  /** The runs its covered admissions started, which its run tools may also act on. */
  startedRuns: z.array(z.string()),
  maxActions: z.number().int().positive(),
  /** Actions it decided so far. */
  used: z.number().int().nonnegative(),
  /** Actions it may still decide: 0 once it is not `active`. */
  remaining: z.number().int().nonnegative(),
  grantedAt: z.string(),
  expiresAt: z.string(),
  state: CoordinatorMandateStateSchema,
  endedAt: z.string().optional(),
  /** The actions it decided, in order. */
  actions: z.array(z.string()),
});
export type CoordinatorMandateView = z.infer<typeof CoordinatorMandateViewSchema>;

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
  /**
   * The thread's mandates that still cover calls, with what is left of each (2.88, #1894): what the
   * thread header shows. At most `COORDINATOR_MANDATES_ACTIVE_MAX`. Every mandate, ended ones too, is
   * read through `coordinator.mandates.list`. Absent from a daemon before 2.88.
   */
  mandates: z.array(CoordinatorMandateViewSchema).optional(),
  /**
   * How many of the thread's watches are armed now (2.91, #1895). Absent when none is, and from a
   * daemon before 2.91.
   */
  watching: z.number().int().positive().optional(),
  /**
   * The thread's latest `notify_user` notification (2.91, #1895): its journal sequence number and
   * when it came, so a client can tell a new one without reading every thread. The notification
   * itself is on the thread view. Absent when there is none, and from a daemon before 2.91.
   */
  lastNotification: z.object({ seq: z.number().int().nonnegative(), at: z.string() }).optional(),
  /** The journal's last sequence number: what `coordinator.changed` and `afterSeq` count in. */
  lastSeq: z.number().int().nonnegative(),
});
export type CoordinatorThreadSummaryView = z.infer<typeof CoordinatorThreadSummaryViewSchema>;

/** The longest agent id or model name a daemon reports in a `CoordinatorHostView`. */
export const COORDINATOR_HOST_NAME_MAX = 200;

/**
 * The agent that answers in a thread, and its model (2.189, #2255). No `agentId`: the daemon has no
 * `coordinator.agent`, so nothing answers. No `model`: no session of the thread has reported one
 * since the daemon started. The agent is the one the configuration names now; the model is what the
 * thread's session last reported, never the configured one repeated.
 */
export const CoordinatorHostViewSchema = z.object({
  agentId: z.string().min(1).max(COORDINATOR_HOST_NAME_MAX).optional(),
  model: z.string().min(1).max(COORDINATOR_HOST_NAME_MAX).optional(),
});
export type CoordinatorHostView = z.infer<typeof CoordinatorHostViewSchema>;

export const CoordinatorMessageViewSchema = z.object({
  seq: z.number().int().nonnegative(),
  at: z.string(),
  role: z.enum(["user", "agent"]),
  /** As written. Agent text is data, never markup or instructions: a client renders it inert. */
  text: z.string(),
  turnId: z.string().optional(),
});
export type CoordinatorMessageView = z.infer<typeof CoordinatorMessageViewSchema>;

/** The journal sequence number of the last event that changed an item: its place in a page. */
const ChangedSeq = z.number().int().nonnegative();

export const CoordinatorTurnViewSchema = z.object({
  id: z.string(),
  changedSeq: ChangedSeq,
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
  changedSeq: ChangedSeq,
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
  changedSeq: ChangedSeq,
  callId: z.string(),
  tool: z.string(),
  /**
   * 2.88 (#1894): `mandate` for a `request_mandate` action, whose card asks for a mandate (its
   * arguments are the series, the most actions and the expiry asked for); absent for any other call.
   */
  kind: z.literal("mandate").optional(),
  effect: CoordinatorActionEffectSchema,
  argsDigest: z.string(),
  daemon: z.string().optional(),
  /** The decision deadline. */
  expiresAt: z.string(),
  status: CoordinatorActionStatusSchema,
  proposedAt: z.string(),
  decidedAt: z.string().optional(),
  /** The execution deadline an approval set. */
  executeBy: z.string().optional(),
  /** When an approval nobody acted on lapsed at `executeBy`. */
  lapsedAt: z.string().optional(),
  /** When the approved call was started (journaled before it was made). */
  startedAt: z.string().optional(),
  /** The idempotency key the call was made under, derived from the action id (2.85). */
  idempotencyKey: z.string().optional(),
  /** Who decided it: for an action a mandate decided, that mandate's approver. */
  decidedBy: z.string().optional(),
  /** The mandate that decided it, without a card (2.88, #1894). */
  mandateId: z.string().optional(),
  note: z.string().optional(),
  executedAt: z.string().optional(),
  outcome: CoordinatorActionOutcomeSchema.optional(),
  receipt: z.string().optional(),
  code: z.string().optional(),
  /** `false`: the approved call was refused before dispatch, so no effect was attempted. */
  attempted: z.boolean().optional(),
});
export type CoordinatorActionView = z.infer<typeof CoordinatorActionViewSchema>;

/** The most watches a thread view carries: every armed one first, then the latest ended ones. */
export const COORDINATOR_THREAD_WATCHES_MAX = 24;
/** The most fires a watch view carries: its latest; `fireCount` says how many there were. */
export const COORDINATOR_WATCH_FIRES_SHOWN = 10;
/** The most notifications a thread view carries: the latest, oldest first. */
export const COORDINATOR_THREAD_NOTIFICATIONS_MAX = 50;

/**
 * Where a watch stands (2.91, #1895), in one word a screen can say: `armed` (it may still fire),
 * `fired` (it ended on its own after firing: its run finished, or it fired its most times),
 * `withheld` (it ended because its owner's credential no longer held or could no longer read the
 * run, or, on a linked daemon (#1900), the link it was set through no longer held or its app relay
 * ended, so what it found was kept from the agent), `expired` (its time passed, whether or not the
 * daemon has recorded that yet), `cancelled` (turned off by the agent, cancelled by its owner, ended
 * by `coordinator.stop` or the thread's close) or `ended` (its run finished without meeting its
 * conditions, or its linked daemon could not be reached for long enough: `unreachable`, never that
 * the run finished). `endReason` says exactly which.
 */
export const CoordinatorWatchStateSchema = z.enum(["armed", "fired", "withheld", "expired", "cancelled", "ended"]);
export type CoordinatorWatchState = z.infer<typeof CoordinatorWatchStateSchema>;

/**
 * Where a fire stands: `waiting` for a turn of the coordinator to be told of it, `told` (a turn
 * answered it), `withheld` (kept from every prompt: `withheld` says why) or `dropped` (its watch
 * ended in a way that wakes no turn before one was told: fail closed; or every turn started for it
 * failed, and it gets no other, #2676).
 */
export const CoordinatorFireStateSchema = z.enum(["waiting", "told", "withheld", "dropped"]);
export type CoordinatorFireState = z.infer<typeof CoordinatorFireStateSchema>;

/** One fire: the daemon's classification of one run-log event, never the log's text. */
export const CoordinatorWatchFireViewSchema = z.object({
  /** Never drawn: a client names fires by their run, condition and time. */
  id: z.string(),
  at: z.string(),
  condition: CoordinatorWatchConditionSchema,
  /** The run-log event type (`run.completed`, `step.started`, …). */
  event: z.string(),
  stepRunId: z.string().optional(),
  /** One word: the run's outcome, or the kind of input it asks. */
  detail: z.string().optional(),
  state: CoordinatorFireStateSchema,
  withheld: CoordinatorFireWithheldReasonSchema.optional(),
});
export type CoordinatorWatchFireView = z.infer<typeof CoordinatorWatchFireViewSchema>;

/**
 * A watch as its owner reads it (2.91, #1895): what run, until what, where it stands and when. The
 * credential it was set under and its run-log cursor stay in the journal.
 */
export const CoordinatorWatchViewSchema = z.object({
  /** Never drawn: what `coordinator.watches.cancel` names. A screen shows a watch by its run. */
  id: z.string(),
  runId: z.string(),
  until: z.array(CoordinatorWatchConditionSchema),
  setAt: z.string(),
  expiresAt: z.string(),
  state: CoordinatorWatchStateSchema,
  endedAt: z.string().optional(),
  /** Why it ended; `thread-closed` when the thread's close ended it. */
  endReason: z.union([CoordinatorWatchEndReasonSchema, z.literal("thread-closed")]).optional(),
  maxFires: z.number().int().positive(),
  /** Every fire it had, of which `fires` carries the latest. */
  fireCount: z.number().int().nonnegative(),
  /** At most `COORDINATOR_WATCH_FIRES_SHOWN`, oldest first. */
  fires: z.array(CoordinatorWatchFireViewSchema),
  /**
   * A watch on a linked daemon (#1900): that daemon's id as the thread names it (a row of
   * `coordinator.daemons.list`). Its `runId` is a run there, not on this daemon. Absent for a run of
   * this daemon, and from a daemon without linked watches.
   */
  daemon: z.string().optional(),
  /**
   * A watch on a linked daemon (#1900) whose polls last found it unreachable: since when, and when it
   * was last heard (absent: not since this daemon started or the link changed). Absent while it
   * answers. Never that the run finished: nothing is known of the run since it was last heard.
   */
  link: z.object({ state: z.literal("unreachable"), since: z.string(), lastHeardAt: z.string().optional() }).optional(),
});
export type CoordinatorWatchView = z.infer<typeof CoordinatorWatchViewSchema>;

/**
 * A `notify_user` notification (2.91, #1895), for the thread's owner alone. `title` and `body` are
 * the agent's words: data, shown inert, never markup or instructions, and never an approval or a
 * choice. `link` names a run, a step or a workflow by id only.
 */
export const CoordinatorNotificationViewSchema = z.object({
  /** The journal sequence number it was written at: a notification's identity in its thread. */
  seq: z.number().int().nonnegative(),
  at: z.string(),
  /** The turn whose `notify_user` call sent it. */
  turnId: z.string(),
  title: z.string(),
  body: z.string().optional(),
  link: CoordinatorNotifyLinkSchema.optional(),
});
export type CoordinatorNotificationView = z.infer<typeof CoordinatorNotificationViewSchema>;

/**
 * A thread: the summary, and one page of what changed after the read's cursor (see "Paging a
 * thread"), each collection in `changedSeq` order. Not the whole thread unless the page is
 * `complete` and the read started from the beginning.
 */
export const CoordinatorThreadViewSchema = CoordinatorThreadSummaryViewSchema.extend({
  messages: z.array(CoordinatorMessageViewSchema),
  turns: z.array(CoordinatorTurnViewSchema),
  toolCalls: z.array(CoordinatorToolCallViewSchema),
  actions: z.array(CoordinatorActionViewSchema),
  /**
   * The thread's watches (2.91, #1895), whole on every page, not paged: every armed one, then the
   * most recently ended, at most `COORDINATOR_THREAD_WATCHES_MAX`, armed first and then by when each
   * was set, newest first. Absent when the thread has none, and from a daemon before 2.91.
   */
  watches: z.array(CoordinatorWatchViewSchema).optional(),
  /**
   * The thread's latest `notify_user` notifications (2.91, #1895), whole on every page, oldest
   * first, at most `COORDINATOR_THREAD_NOTIFICATIONS_MAX`. Absent when there is none, and from a
   * daemon before 2.91.
   */
  notifications: z.array(CoordinatorNotificationViewSchema).optional(),
  /**
   * What answers in this thread now (2.189, #2255), whole on every page. Absent on a closed thread,
   * and from a daemon before 2.189, which says nothing about it.
   */
  host: CoordinatorHostViewSchema.optional(),
});
export type CoordinatorThreadView = z.infer<typeof CoordinatorThreadViewSchema>;

// --------------------------------------------------------------------------------------- methods

export const COORDINATOR_THREADS_LIST_MAX = 200;

/**
 * A list position: the `updatedAt` of the last thread a page returned, as an instant in UTC, and
 * its id. Threads are ordered by that instant, never by the text of `updatedAt` (which may carry
 * any offset), then by id, and a cursor continues in exactly that order. A thread updated while a
 * client pages moves to the front; `total` says how many matched.
 */
export const CoordinatorThreadsListCursorSchema = z
  .string()
  .max(120)
  .regex(/^[0-9][0-9T:.+\-Z]{9,60}~thr_[0-9A-HJKMNP-TV-Z]{26}$/, "not a coordinator thread list cursor");

export const CoordinatorThreadsListParamsSchema = z
  .object({
    /** Only threads in this state. Absent: both. */
    status: z.enum(["open", "closed"]).optional(),
    /** The most threads to return, most recently updated first. */
    limit: z.number().int().min(1).max(COORDINATOR_THREADS_LIST_MAX).default(50),
    /** Continue after a page's `nextCursor`. */
    cursor: CoordinatorThreadsListCursorSchema.optional(),
  })
  .strict();
export type CoordinatorThreadsListParams = z.infer<typeof CoordinatorThreadsListParamsSchema>;
export const CoordinatorThreadsListResultSchema = z.object({
  threads: z.array(CoordinatorThreadSummaryViewSchema),
  /** How many of the caller's threads matched, wherever the page started. */
  total: z.number().int().nonnegative(),
  /** Present when more matched after this page: pass it back as `cursor`. */
  nextCursor: CoordinatorThreadsListCursorSchema.optional(),
  /** The agent a new thread here would have (2.189, #2255), without a model. Absent before 2.189. */
  host: CoordinatorHostViewSchema.optional(),
  asOf: z.string(),
});
export type CoordinatorThreadsListResult = z.infer<typeof CoordinatorThreadsListResultSchema>;

/** The most items (messages, turns, tool calls and actions together) one page returns. */
export const COORDINATOR_THREAD_PAGE_MAX = 500;
export const COORDINATOR_THREAD_PAGE_DEFAULT = 200;
/**
 * The most bytes of items one page returns, as JSON. Larger than the largest single item (a
 * `COORDINATOR_MESSAGE_MAX` message, every character escaped), so a page always makes progress.
 */
export const COORDINATOR_THREAD_PAGE_BYTES = 512 * 1024;
/** A page position: opaque to a client, which passes back a `nextCursor` as it was given. */
export const CoordinatorThreadCursorSchema = z
  .string()
  .min(1)
  .max(300)
  .regex(/^(?:-1|0|[1-9][0-9]{0,15})(?:\.[0-3]\.[^\s]{1,256})?$/, "not a coordinator thread cursor");

export const CoordinatorThreadsGetParamsSchema = z
  .object({
    threadId: ThreadId,
    /** Start after this journal sequence number: what changed since a client last heard `seq`. */
    afterSeq: z.number().int().min(-1).optional(),
    /** Continue from a page's `nextCursor`. Not with `afterSeq`. Neither: from the beginning. */
    cursor: CoordinatorThreadCursorSchema.optional(),
    /** The most items the page returns, across all four collections. */
    limit: z.number().int().min(1).max(COORDINATOR_THREAD_PAGE_MAX).default(COORDINATOR_THREAD_PAGE_DEFAULT),
  })
  .strict();
export type CoordinatorThreadsGetParams = z.infer<typeof CoordinatorThreadsGetParamsSchema>;
export const CoordinatorThreadResultSchema = z.object({
  thread: CoordinatorThreadViewSchema,
  /** Pass back as `cursor` to read on. On a complete page, the place to follow the thread from. */
  nextCursor: CoordinatorThreadCursorSchema,
  /** True when this page reached `thread.lastSeq`: nothing changed after `nextCursor` as of `asOf`. */
  complete: z.boolean(),
  asOf: z.string(),
});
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

export const CoordinatorCancelTurnParamsSchema = z
  .object({
    threadId: ThreadId,
    /** The turn to cancel (a `coordinator.send` answer's `turnId`). No other turn is ever touched. */
    turnId: RefId,
  })
  .strict();
export type CoordinatorCancelTurnParams = z.infer<typeof CoordinatorCancelTurnParamsSchema>;
/**
 * Why a cancel cancelled nothing: the named turn already `ended` (another may be running now), or
 * the thread has no such turn (`unknown`).
 */
export const CoordinatorCancelRefusalSchema = z.enum(["ended", "unknown"]);
export const CoordinatorCancelTurnResultSchema = z.object({
  threadId: ThreadId,
  /** The turn the caller named. */
  turnId: z.string(),
  /** True only when that turn was running and is now ended as cancelled. */
  cancelled: z.boolean(),
  /** When `cancelled` is false: why. */
  reason: CoordinatorCancelRefusalSchema.optional(),
  /** The named turn's status after the call, when the thread has it. */
  turnStatus: CoordinatorTurnStatusSchema.optional(),
  asOf: z.string(),
});
export type CoordinatorCancelTurnResult = z.infer<typeof CoordinatorCancelTurnResultSchema>;

export const CoordinatorStopParamsSchema = z.object({}).strict();
export type CoordinatorStopParams = z.infer<typeof CoordinatorStopParamsSchema>;
/** Counts of the caller's own work only: another principal's is neither stopped nor counted. */
export const CoordinatorStopResultSchema = z.object({
  /** Live agent sessions of the caller's threads closed. */
  sessionsClosed: z.number().int().nonnegative(),
  /** The caller's running turns ended as cancelled. */
  turnsCancelled: z.number().int().nonnegative(),
  /** Mandates the caller granted, ended. */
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
  /** For `waiting`: the action a person decides; for a call a mandate covered, its action. */
  actionId: z.string().optional(),
  /** The mandate that decided the call and had it made at once (2.88, #1894). */
  mandateId: z.string().optional(),
  code: z.string().optional(),
  message: z.string().optional(),
  asOf: z.string(),
});
export type CoordinatorToolsCallResult = z.infer<typeof CoordinatorToolsCallResultSchema>;

// ------------------------------------------------------------------------------- the action gate

/** The most actions one `coordinator.actions.list` answers. */
export const COORDINATOR_ACTIONS_LIST_MAX = 200;

/**
 * An action as the person deciding it reads it (2.85, #1885): the thread view's action, the thread
 * it belongs to, and the exact arguments the agent asked for, which an approval binds by
 * `argsDigest`. Arguments are data written by the agent: a client shows them inert.
 */
export const CoordinatorActionDetailViewSchema = CoordinatorActionViewSchema.extend({
  threadId: ThreadId,
  /**
   * The arguments `argsDigest` hashes. Absent for an action proposed without them, which cannot run.
   * An answer's (`respond_to_approval`, `revise_input`) also hold, under `pending`, the input it
   * answers as the daemon read it: the question, options or form, live turn or revision boundary,
   * its Attention link (`orrery://gate/<inputId>`), the agent's answer as `suggested`, and a
   * fingerprint the call is checked against (#1889). Not part of the call the daemon makes.
   * A publish's (`publish_workflow_draft`) hold, under `reviewed`, the review the daemon made of
   * the draft when the action was proposed (`CoordinatorReviewedPublishSchema`, #1892): the diff
   * the card shows and the approval binds.
   */
  args: z.record(z.string(), z.unknown()).optional(),
});
export type CoordinatorActionDetailView = z.infer<typeof CoordinatorActionDetailViewSchema>;

/**
 * The most new templates one publish card shows (#1892): every argument row of a publish card is
 * drawn, so a starter bringing more is published in the workflow editor instead.
 */
export const COORDINATOR_PUBLISH_TEMPLATES_MAX = 16;

/** The key of a publish action's arguments that holds the daemon's review of the draft (#1892). */
export const COORDINATOR_REVIEWED_KEY = "reviewed";

/**
 * The review a `publish_workflow_draft` action stores beside the agent's arguments (#1892): the
 * daemon's own review of the person's draft at the revision and token the agent named, read as the
 * person when the action was proposed. The card draws the diff from `baseText` to `text` (exactly
 * the bytes publish writes); the approval binds all of it by `argsDigest`; the call is refused
 * unless publish, inside the draft's lock, finds this same draft (`draftCreatedAt`) with this same
 * review (`reviewToken`, which binds the revision, the workflow file, the written bytes, the
 * templates and the layout) and the same write set (`writes`). Data the daemon read, never the
 * agent's words.
 */
export const CoordinatorReviewedPublishSchema = z.strictObject({
  workflowId: z.string().min(1),
  revision: z.number().int().nonnegative(),
  /** Which draft it is: the person's draft made at this time (a discarded and re-made one differs). */
  draftCreatedAt: z.string().min(1),
  baseVersion: z.string(),
  nextVersion: z.string(),
  /** The published file now; empty for a workflow publish will create. */
  baseText: z.string(),
  /** Exactly the bytes publish will write. */
  text: z.string(),
  reviewToken: z.string().min(1).max(128),
  /**
   * Every other file publish writes, which the card shows too and the approval binds: where the
   * workflow file is, a starter's new templates with exactly their bytes, and the layout sidecar as
   * it is now (`null`: none) and as publish writes it. Publish is refused unless, at its effect
   * boundary, it would write exactly these. A draft with more new templates than a card draws is
   * published in the workflow editor instead.
   */
  writes: z.strictObject({
    path: z.string().min(1),
    templates: z
      .array(z.strictObject({ id: z.string().min(1), path: z.string().min(1), text: z.string() }))
      .max(COORDINATOR_PUBLISH_TEMPLATES_MAX),
    layout: z.strictObject({ path: z.string().min(1), before: z.string().nullable(), after: z.string() }),
  }),
});
export type CoordinatorReviewedPublish = z.infer<typeof CoordinatorReviewedPublishSchema>;

/** The key of a `propose_ui_view` action's arguments that holds the daemon's reading of the proposal (#1974, 2.164). */
export const COORDINATOR_PROPOSED_VIEW_KEY = "proposed";

/**
 * What a `propose_ui_view` action proposes, as the daemon read it from the agent's arguments when
 * the action was proposed (#1974, protocol 2.164; flags `coordinator` and `agent-ui`): the card a
 * person decides draws this, never the spec's raw rows. Stored beside the agent's arguments under
 * `COORDINATOR_PROPOSED_VIEW_KEY`, so the approval's `argsDigest` binds it with the spec it was
 * read from. Data the daemon derived, never the agent's words about the view.
 *
 * - `kind`: `new` (a draft view) or `revision` (a new revision of `viewId`, written only at
 *   `expectedRevision`).
 * - `title`: the spec's title, exactly; untrusted text the agent wrote.
 * - `sources`: every data source the spec binds, once each, in the order first bound, with the
 *   permission its read needs. The view reads them as the person looking at it, never as the agent.
 * - `notes`: how many `note` components carry the agent's own prose. `components`: every node.
 * - `addresses`: how many open comments the revision says it addresses.
 * - `specBytes`: the spec as canonical JSON, in UTF-8 bytes.
 */
export const CoordinatorProposedViewSchema = z
  .strictObject({
    kind: z.enum(["new", "revision"]),
    viewId: z
      .string()
      .regex(/^view_[0-9A-HJKMNP-TV-Z]{26}$/)
      .optional(),
    expectedRevision: z.number().int().positive().optional(),
    title: z.string().max(80),
    sources: z
      .array(z.strictObject({ source: z.string().min(1).max(64), permission: z.string().min(1).max(64) }))
      .max(16),
    notes: z.number().int().nonnegative(),
    components: z.number().int().positive(),
    addresses: z.number().int().nonnegative(),
    specBytes: z.number().int().nonnegative(),
  })
  .refine((p) => (p.kind === "revision") === (p.viewId !== undefined && p.expectedRevision !== undefined), {
    message: "a revision names its view and expected revision; a new view names neither",
  });
export type CoordinatorProposedView = z.infer<typeof CoordinatorProposedViewSchema>;

export const CoordinatorActionsListParamsSchema = z
  .object({
    /** One of the caller's threads. Absent: every thread the caller owns. */
    threadId: ThreadId.optional(),
    /** Only actions in these states. Absent: every state. */
    status: z.array(CoordinatorActionStatusSchema).min(1).optional(),
    limit: z.number().int().min(1).max(COORDINATOR_ACTIONS_LIST_MAX).default(50),
  })
  .strict();
export type CoordinatorActionsListParams = z.infer<typeof CoordinatorActionsListParamsSchema>;
export const CoordinatorActionsListResultSchema = z.object({
  /** Most recently proposed first. */
  actions: z.array(CoordinatorActionDetailViewSchema),
  /** How many matched, past `limit` too. */
  total: z.number().int().nonnegative(),
  asOf: z.string(),
});
export type CoordinatorActionsListResult = z.infer<typeof CoordinatorActionsListResultSchema>;

const Digest = z.string().regex(/^sha256:[0-9a-f]{64}$/, "not a sha256 digest");

export const CoordinatorActionsDecideParamsSchema = z.discriminatedUnion("decision", [
  z
    .object({
      threadId: ThreadId,
      actionId: RefId,
      decision: z.literal("approve"),
      /** The `argsDigest` the caller read and approves: refused unless it is the action's. */
      argsDigest: Digest,
      note: z.string().max(4_096).optional(),
      /**
       * A mandate request only (2.88, #1894): grant less than was asked. Each value must be at most
       * the request's (`not-narrower` otherwise); the series itself is approved as read.
       */
      narrow: z
        .object({
          maxActions: z.number().int().min(1).max(COORDINATOR_MANDATE_ACTIONS_MAX).optional(),
          expiresInMinutes: z.number().int().min(1).max(COORDINATOR_MANDATE_MINUTES_MAX).optional(),
        })
        .strict()
        .optional(),
    })
    .strict(),
  z
    .object({
      threadId: ThreadId,
      actionId: RefId,
      decision: z.literal("deny"),
      /** Returned to the agent with the denial. */
      note: z.string().max(4_096).optional(),
    })
    .strict(),
]);
export type CoordinatorActionsDecideParams = z.infer<typeof CoordinatorActionsDecideParamsSchema>;

/**
 * `details.reason` of a refused decision: the action is no longer `proposed` (`not-pending`), its
 * decision deadline passed (`expired`, now recorded so), the approval named another digest
 * (`args-changed`), or the action cannot run (`not-executable`: proposed without its arguments, or
 * an answer to a permission ask). `narrow` on anything but a mandate request, or wider than the
 * request or the configured limits, is `not-narrower` (2.88). A caller without the underlying
 * method's permission is refused `AUTH_FORBIDDEN` and nothing is recorded.
 */
export const CoordinatorDecideRefusalSchema = z.enum([
  "not-pending",
  "expired",
  "args-changed",
  "not-executable",
  "not-narrower",
]);

export const CoordinatorActionsDecideResultSchema = z.object({
  /** The action after the decision, and after its call when it was approved and made. */
  action: CoordinatorActionDetailViewSchema,
  asOf: z.string(),
});
export type CoordinatorActionsDecideResult = z.infer<typeof CoordinatorActionsDecideResultSchema>;

// ------------------------------------------------------------------------------------- mandates

/** The most mandates one `coordinator.mandates.list` answers. */
export const COORDINATOR_MANDATES_LIST_MAX = 200;

/** A mandate with the thread it belongs to. */
export const CoordinatorMandateDetailViewSchema = CoordinatorMandateViewSchema.extend({ threadId: ThreadId });
export type CoordinatorMandateDetailView = z.infer<typeof CoordinatorMandateDetailViewSchema>;

export const CoordinatorMandatesListParamsSchema = z
  .object({
    /** One of the caller's threads. Absent: every thread the caller owns. */
    threadId: ThreadId.optional(),
    /** Only mandates in these states. Absent: every state. */
    state: z.array(CoordinatorMandateStateSchema).min(1).optional(),
    limit: z.number().int().min(1).max(COORDINATOR_MANDATES_LIST_MAX).default(50),
  })
  .strict();
export type CoordinatorMandatesListParams = z.infer<typeof CoordinatorMandatesListParamsSchema>;
export const CoordinatorMandatesListResultSchema = z.object({
  /** Most recently granted first. */
  mandates: z.array(CoordinatorMandateDetailViewSchema),
  total: z.number().int().nonnegative(),
  asOf: z.string(),
});
export type CoordinatorMandatesListResult = z.infer<typeof CoordinatorMandatesListResultSchema>;

export const CoordinatorMandatesRevokeParamsSchema = z.object({ threadId: ThreadId, mandateId: RefId }).strict();
export type CoordinatorMandatesRevokeParams = z.infer<typeof CoordinatorMandatesRevokeParamsSchema>;
/**
 * The mandate after the call. `revoked` is true only when this call ended it; revoking one that
 * already ended (or stopped covering by itself) answers it as it is. An unknown mandate is
 * `COORDINATOR_INVALID` with `details.reason: "not-found"`, as another principal's thread is.
 */
export const CoordinatorMandatesRevokeResultSchema = z.object({
  mandate: CoordinatorMandateDetailViewSchema,
  revoked: z.boolean(),
  asOf: z.string(),
});
export type CoordinatorMandatesRevokeResult = z.infer<typeof CoordinatorMandatesRevokeResultSchema>;

// -------------------------------------------------------------------------------------- watches

/**
 * `coordinator.watches.cancel` (2.91, #1895): the thread's owner ends one of the thread's watches.
 * A person's call, under `coordinator.use`; the agent has no such tool (it turns its own watch off
 * with `watch_run`). Absent on `--read-only`.
 */
export const CoordinatorWatchesCancelParamsSchema = z.object({ threadId: ThreadId, watchId: RefId }).strict();
export type CoordinatorWatchesCancelParams = z.infer<typeof CoordinatorWatchesCancelParamsSchema>;
/**
 * The watch after the call. `cancelled` is true only when this call ended it (durably, before the
 * answer); cancelling one that already ended answers it as it is, so a cancel is idempotent. Fires
 * it found that no turn was told of are dropped with it. An unknown watch is `COORDINATOR_INVALID`
 * with `details.reason: "not-found"`, as another principal's thread is.
 */
export const CoordinatorWatchesCancelResultSchema = z.object({
  watch: CoordinatorWatchViewSchema,
  cancelled: z.boolean(),
  asOf: z.string(),
});
export type CoordinatorWatchesCancelResult = z.infer<typeof CoordinatorWatchesCancelResultSchema>;

// --------------------------------------------------------------------------------- notifications

/**
 * `coordinator.changed` - a thread's journal moved (#1880, protocol 2.83; incubating flag
 * `coordinator`). Store-wide subscriptions only, sent only to a subscriber holding
 * `coordinator.use`, and only about that subscriber's own threads. A client re-reads
 * `coordinator.threads.get` (with `afterSeq`) or the list. Like `memory.changed` it hears this
 * process's writes. An older client (2.77 or earlier) drops it as a method it does not know.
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
