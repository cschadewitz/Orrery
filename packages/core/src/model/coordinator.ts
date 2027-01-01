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
 * The action records (`action.*`) are the action gate's (#1885, protocol 2.85): a change the agent
 * asks for is proposed, decided by a person (or a mandate) and executed as that person. Each one is
 * written with the store's durable append, keyed by the action id and flushed before anything that
 * depends on it happens (ADR 0014, acceptance requirement 6): the approval before the call is
 * started, `action.started` (the call's idempotency key, derived from the action id) before the call
 * is made, and `action.executed` once it answered. A restart that finds `action.started` with no
 * `action.executed` records the outcome `unknown` under that key and never makes the call again.
 *
 * Everything here is data (zod schemas), read by coordinator/* in core, the store and the daemon's
 * coordinator service.
 */
import { z } from "zod";
import { RUN_ONE_OFF_WORKFLOW_TOOL } from "./one-off.js";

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

/**
 * A journal time as epoch milliseconds, or `NaN` for anything that is not an instant with an offset.
 * The one comparator every deadline check uses (the reducer, the service's expiry sweep and its
 * execution check), so a deadline means the same instant everywhere and never compares as text.
 */
export function coordinatorInstant(value: string): number {
  return CoordinatorTimeSchema.safeParse(value).success ? Date.parse(value) : Number.NaN;
}

/**
 * Whether `now` is at or after `deadline` (both journal times). A time that does not parse counts
 * as past: a deadline nobody can read never keeps an action open (fail closed).
 */
export function coordinatorDeadlinePassed(deadline: string, now: string): boolean {
  const d = coordinatorInstant(deadline);
  const n = coordinatorInstant(now);
  return Number.isNaN(d) || Number.isNaN(n) || n >= d;
}

/** `sha256:` and 64 lower-case hex digits: what a tool call's arguments or result hashed to. */
export const CoordinatorDigestSchema = z.string().regex(/^sha256:[0-9a-f]{64}$/, "not a sha256 digest");

/** The most characters one message keeps, as the operator bounds a command (64 KiB). */
export const COORDINATOR_MESSAGE_MAX = 65_536;
/**
 * The most characters one thread summary keeps (`thread.summarized`): small enough to prime a fresh
 * session with room to spare, large enough to carry the earlier turns' facts.
 */
export const COORDINATOR_SUMMARY_MAX = 16_384;
/** The most identifiers one tool call or result names (a page of rows). */
export const COORDINATOR_REFS_MAX = 100;

/** The most entries one brief record names. A brief is bounded by tokens, far below this. */
export const COORDINATOR_BRIEF_ENTRIES_MAX = 500;

/** Why a recorded brief was left out of the prompt it was composed for (`memory.withheld`). */
export const COORDINATOR_BRIEF_WITHHELD_REASONS = ["authority", "scope", "turn-ended"] as const;
export type CoordinatorBriefWithheldReason = (typeof COORDINATOR_BRIEF_WITHHELD_REASONS)[number];

/**
 * The tools a mandate never covers (ADR 0014; the registry's `ask-always` tools, #1892): an answer
 * is always the person's own choice, and publishing a workflow changes stored configuration for
 * every later run, so each is decided by a person, every time. The reducer refuses a mandate's
 * approval of any of them, whatever the daemon's mandate code says.
 */
export const COORDINATOR_ASK_ALWAYS_TOOLS: readonly string[] = Object.freeze([
  "respond_to_approval",
  "revise_input",
  "continue_run",
  "publish_workflow_draft",
]);

/** The most bytes of arguments one action keeps, as the gateway bounds a call (64 KiB). */
export const COORDINATOR_ACTION_ARGS_MAX = 64 * 1024;

/**
 * An action's arguments as the agent gave them (the daemon fills in the target and the idempotency
 * key at execution): what the person approves, so they are kept, bounded, until a purge.
 */
export const CoordinatorActionArgsSchema = z
  .record(z.string(), z.unknown())
  .refine(
    (args) => new TextEncoder().encode(JSON.stringify(args)).length <= COORDINATOR_ACTION_ARGS_MAX,
    "arguments over 64 KiB",
  );

/**
 * The route a call took when the daemon made it for a coordinator action (#1885): the thread and the
 * action. Carried, optionally, on the verified actor of the events, views and audit records the call
 * produced, beside the approver who is the actor.
 */
export const CoordinatorViaSchema = z.object({
  coordinator: CoordinatorThreadIdSchema,
  action: z.string().min(1).max(256),
  /**
   * Protocol 2.88 (#1894): the mandate that decided the action, when a mandate did rather than a
   * person's card. The approver is still the actor: a mandate is that person's earlier approval.
   */
  mandate: z.string().min(1).max(256).optional(),
});
export type CoordinatorVia = z.infer<typeof CoordinatorViaSchema>;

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

/** Why a turn started: a person's message, or a watch that fired (#1895). */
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
/**
 * `unknown`: the call was made and its outcome is unconfirmed (its answer was lost to a restart, or
 * did not fit the tool's contract); it is reconciled by its receipt, never repeated.
 */
export const CoordinatorActionOutcomeSchema = z.enum(["ok", "failed", "unknown"]);

// ------------------------------------------------------------------------------------- mandates

/**
 * Mandates (#1894, protocol 2.88): one approved card that covers a bounded, named series of
 * actions. A mandate lists the tools it covers and the targets they may name (workflows by id, runs
 * by id, and the runs its own covered calls started), a maximum number of actions and an expiry, all
 * within `coordinator.mandates`. It is the approving person's standing approval for exactly that and
 * nothing else; it is never a permission grant and never answers anything.
 *
 * Only these tools can ever be covered, and only for targets the mandate names. Everything else, and
 * in particular publishing a workflow, answering or revising an input (every answer is the person's
 * own choice; a permission ask is never answered by the coordinator at all), a workflow draft (which
 * has its own one approval), another mandate request, a linked daemon, and every `ask-always` tool,
 * is never covered: such a call is always an ordinary card.
 */
export const COORDINATOR_MANDATE_WORKFLOW_TOOLS = ["start_workflow", "submit_request"] as const;
export const COORDINATOR_MANDATE_RUN_TOOLS = [
  "cancel_run",
  "resume_run",
  "message_agent",
  "set_session_control",
] as const;
/**
 * Every tool a mandate can cover. `propose_ui_view` (#1974) is left out on purpose: a view is
 * designed only when a person asked, and its first proposal is always that person's card (later
 * revisions of the same view are covered by that card's approval in its thread, never by a mandate).
 */
export const COORDINATOR_MANDATE_TOOLS = [
  ...COORDINATOR_MANDATE_WORKFLOW_TOOLS,
  ...COORDINATOR_MANDATE_RUN_TOOLS,
] as const;
export type CoordinatorMandateTool = (typeof COORDINATOR_MANDATE_TOOLS)[number];

/** The coordinator-only tool that asks a person for a mandate. Always a card. */
export const COORDINATOR_REQUEST_MANDATE_TOOL = "request_mandate";

/**
 * The one list of tools a mandate never covers (#1892, #1894): every `ask-always` tool
 * (`COORDINATOR_ASK_ALWAYS_TOOLS`, pinned to the registry), the mandate request itself and the start
 * of a one-off workflow (#2445), whose graph only its own card shows. Both
 * `coordinatorMandateCovers` and the reducer's refusal of a mandate's approval read this list; the
 * coverable allowlist above never names any of it.
 */
export const COORDINATOR_MANDATE_NEVER_COVERS: readonly string[] = Object.freeze([
  ...COORDINATOR_ASK_ALWAYS_TOOLS,
  COORDINATOR_REQUEST_MANDATE_TOOL,
  RUN_ONE_OFF_WORKFLOW_TOOL,
]);

/** The most actions one mandate may ever cover, whatever `coordinator.mandates.maxActions` says. */
export const COORDINATOR_MANDATE_ACTIONS_MAX = 200;
/** The longest a mandate may ever run, whatever `coordinator.mandates.maxHours` says: 7 days. */
export const COORDINATOR_MANDATE_MINUTES_MAX = 7 * 24 * 60;
/** The most mandates one thread may hold active at once: what the thread header shows. */
export const COORDINATOR_MANDATES_ACTIVE_MAX = 8;
/** The most workflows and runs one mandate names. */
export const COORDINATOR_MANDATE_WORKFLOWS_MAX = 20;
export const COORDINATOR_MANDATE_RUNS_MAX = 50;

/** A workflow or run id a mandate names: exact, one line. A name is never a pattern. */
const MandateTarget = z
  .string()
  .min(1)
  .max(256)
  .regex(/^[^\s*?]+$/, "a mandate names exact ids, never a pattern");

const distinct = (list: readonly string[]) => new Set(list).size === list.length;

const SCOPE_FIELDS = {
  tools: z
    .array(z.enum(COORDINATOR_MANDATE_TOOLS))
    .min(1)
    .max(COORDINATOR_MANDATE_TOOLS.length)
    .refine(distinct, "a tool is named once"),
  /** Workflow ids `start_workflow` and `submit_request` may admit (the command's `workflowId`). */
  workflows: z
    .array(MandateTarget)
    .max(COORDINATOR_MANDATE_WORKFLOWS_MAX)
    .refine(distinct, "a workflow is named once")
    .default([]),
  /** Run ids the run tools may act on, besides the runs the mandate's own calls started. */
  runs: z.array(MandateTarget).max(COORDINATOR_MANDATE_RUNS_MAX).refine(distinct, "a run is named once").default([]),
};

/** Whether a scope's targets fit its tools: each tool has something to act on, and nothing is named for no tool. */
function checkScope(
  scope: { tools: readonly string[]; workflows: readonly string[]; runs: readonly string[] },
  ctx: z.RefinementCtx,
): void {
  const workflowTools = scope.tools.some((t) => (COORDINATOR_MANDATE_WORKFLOW_TOOLS as readonly string[]).includes(t));
  const runTools = scope.tools.some((t) => (COORDINATOR_MANDATE_RUN_TOOLS as readonly string[]).includes(t));
  if (workflowTools && scope.workflows.length === 0)
    ctx.addIssue({ code: "custom", path: ["workflows"], message: "a workflow tool needs the workflows it may admit" });
  // A run tool may act on the runs the mandate's own admissions start, so naming none is allowed then.
  if (runTools && scope.runs.length === 0 && !workflowTools)
    ctx.addIssue({ code: "custom", path: ["runs"], message: "a run tool needs the runs it may act on" });
  if (!workflowTools && scope.workflows.length > 0)
    ctx.addIssue({ code: "custom", path: ["workflows"], message: "workflows are named only for a workflow tool" });
  if (!runTools && scope.runs.length > 0)
    ctx.addIssue({ code: "custom", path: ["runs"], message: "runs are named only for a run tool" });
}

/** The tools and targets a mandate covers. */
export const CoordinatorMandateScopeSchema = z.object(SCOPE_FIELDS).strict().superRefine(checkScope);
export type CoordinatorMandateScope = z.infer<typeof CoordinatorMandateScopeSchema>;

/**
 * `request_mandate`'s arguments, as the agent gives them: what the person reads on the card and what
 * a grant may narrow but never widen. `expiresInMinutes` counts from the grant.
 */
export const CoordinatorMandateRequestSchema = z
  .object({
    /** One or two sentences: the series the mandate is for. Agent text: shown inert. */
    summary: z.string().trim().min(1).max(500),
    ...SCOPE_FIELDS,
    maxActions: z.number().int().min(1).max(COORDINATOR_MANDATE_ACTIONS_MAX),
    expiresInMinutes: z.number().int().min(1).max(COORDINATOR_MANDATE_MINUTES_MAX),
  })
  .strict()
  .superRefine(checkScope);
export type CoordinatorMandateRequest = z.infer<typeof CoordinatorMandateRequestSchema>;

/** Why a mandate ended before it would have by itself. */
export const CoordinatorMandateEndReasonSchema = z.enum([
  /** The person revoked it (`coordinator.mandates.revoke`). */
  "revoked",
  /** `coordinator.stop`: the person stopped their coordinator work. */
  "stopped",
  /** Its expiry passed (written by the daemon's sweep; coverage never waits for this record). */
  "expired",
  /** Its last action was used (written after that use; coverage never waits for this record). */
  "exhausted",
]);
export type CoordinatorMandateEndReason = z.infer<typeof CoordinatorMandateEndReasonSchema>;

// -------------------------------------------------------------------------------------- watches

/**
 * Watches (#1895, C3.5): the coordinator asks the daemon to wake it when a run it can read finishes,
 * needs attention or changes step, and tells its owner with `notify_user`. A watch is a daemon-side
 * subscription on the run's log, never model polling. It belongs to the thread's owner and the
 * credential that owner's turn ran under: each time it fires, that credential is checked as it
 * stands then (in force, still the owner's, holding `coordinator.use` and able to read the run),
 * and a watch whose check fails ends (`authority`, `unreadable`) instead of firing. It is bounded:
 * at most `COORDINATOR_WATCHES_ACTIVE_MAX` per thread, `COORDINATOR_WATCH_FIRES_MAX` fires and
 * `COORDINATOR_WATCH_MINUTES_MAX` minutes each, and it ends with its run, with `coordinator.stop`
 * and with the thread.
 *
 * A turn a watch starts (`turn.started` with `cause: "watch"`) is started by the daemon from the
 * fires it answers, never by anything a run, a peer or a tool wrote. What a fire carries is the
 * daemon's own classification of a run-log event (its condition, its event type, a step id and an
 * outcome or input kind word), never text from the log. Such a turn may only read and call
 * `notify_user` (and turn a watch off), unless a mandate the owner granted earlier covers the call:
 * a person never approves a card that a watch turn opened (the reducer refuses it), and a call no
 * mandate covers is withdrawn rather than left as a card (`action.withdrawn`).
 */
export const COORDINATOR_WATCH_TOOL = "watch_run";
/** The coordinator-only tool that notifies the thread's owner (#1895). Never a card, never an approval. */
export const COORDINATOR_NOTIFY_TOOL = "notify_user";

export const COORDINATOR_WATCH_CONDITIONS = ["finished", "needs-attention", "step-change"] as const;
export const CoordinatorWatchConditionSchema = z.enum(COORDINATOR_WATCH_CONDITIONS);
export type CoordinatorWatchCondition = z.infer<typeof CoordinatorWatchConditionSchema>;

/** The most watches one thread holds active at once. */
export const COORDINATOR_WATCHES_ACTIVE_MAX = 8;
/** The longest a watch lasts, and how long it lasts when the agent names no time: 24 hours. */
export const COORDINATOR_WATCH_MINUTES_MAX = 24 * 60;
/** The most times one watch fires before it ends (`exhausted`). */
export const COORDINATOR_WATCH_FIRES_MAX = 50;
/** The window the rate limits below count in. */
export const COORDINATOR_RATE_WINDOW_MS = 60 * 60_000;
/** The most turns watches may start in one thread in any `COORDINATOR_RATE_WINDOW_MS`. */
export const COORDINATOR_WAKEUPS_PER_HOUR = 12;
/**
 * The most turns that may fail or be interrupted under one fire (#2676). Until then the fire waits for
 * another turn; after that it is given up, so an agent that cannot run is not started for it forever.
 */
export const COORDINATOR_WATCH_TELLS_MAX = 3;
/** The code of a turn `cancelled` because the daemon was closing: its fires wait for the next start. */
export const COORDINATOR_DAEMON_CLOSING = "daemon-closing";
/** The most `notify_user` notifications one thread may send in any `COORDINATOR_RATE_WINDOW_MS`. */
export const COORDINATOR_NOTIFICATIONS_PER_HOUR = 10;
export const COORDINATOR_NOTIFY_TITLE_MAX = 120;
export const COORDINATOR_NOTIFY_BODY_MAX = 2_000;

/** A run, step or workflow id a watch or a notification names: exact, one line. */
const WatchTarget = z
  .string()
  .min(1)
  .max(256)
  .regex(/^[^\s*?]+$/, "names an exact id, never a pattern");

/** `watch_run`'s arguments, as the agent gives them: set a watch on a run, or turn it off. */
export const CoordinatorWatchRunArgsSchema = z
  .object({
    runId: WatchTarget,
    /** What wakes the coordinator: the run finished, it needs a person, or a step started or ended. */
    until: z
      .array(CoordinatorWatchConditionSchema)
      .min(1)
      .max(COORDINATOR_WATCH_CONDITIONS.length)
      .refine(distinct, "a condition is named once")
      .optional(),
    /** Turn this thread's watch on the run off. */
    off: z.literal(true).optional(),
    /** How long the watch lasts; `COORDINATOR_WATCH_MINUTES_MAX` when absent. */
    expiresInMinutes: z.number().int().min(1).max(COORDINATOR_WATCH_MINUTES_MAX).optional(),
  })
  .strict()
  .superRefine((args, ctx) => {
    if ((args.off === true) === (args.until !== undefined))
      ctx.addIssue({ code: "custom", path: ["until"], message: "name the conditions to watch, or off, not both" });
    if (args.off === true && args.expiresInMinutes !== undefined)
      ctx.addIssue({ code: "custom", path: ["expiresInMinutes"], message: "turning a watch off takes no time" });
  });
export type CoordinatorWatchRunArgs = z.infer<typeof CoordinatorWatchRunArgsSchema>;

/** Where a notification points: a run, a step of a run, or a workflow. Identifiers only. */
export const CoordinatorNotifyLinkSchema = z
  .object({
    kind: z.enum(["run", "step", "workflow"]),
    id: WatchTarget,
    /** The run a step belongs to; required for a step and named for nothing else. */
    runId: WatchTarget.optional(),
  })
  .strict()
  .superRefine((link, ctx) => {
    if ((link.kind === "step") !== (link.runId !== undefined))
      ctx.addIssue({ code: "custom", path: ["runId"], message: "a step link names its run; no other link does" });
  });
export type CoordinatorNotifyLink = z.infer<typeof CoordinatorNotifyLinkSchema>;

/**
 * `notify_user`'s arguments: a one-line title, an optional body and an optional link. Agent text,
 * shown inert. It carries no action, no choice and no answer: a notification is never an approval.
 */
export const CoordinatorNotifyUserArgsSchema = z
  .object({
    title: z
      .string()
      .trim()
      .min(1)
      .max(COORDINATOR_NOTIFY_TITLE_MAX)
      .regex(/^[^\r\n]*$/, "a title is one line"),
    body: z.string().trim().min(1).max(COORDINATOR_NOTIFY_BODY_MAX).optional(),
    link: CoordinatorNotifyLinkSchema.optional(),
  })
  .strict();
export type CoordinatorNotifyUserArgs = z.infer<typeof CoordinatorNotifyUserArgsSchema>;

/** Why a watch ended. `thread-closed` is the reducer's, written by no event. */
export const CoordinatorWatchEndReasonSchema = z.enum([
  /** The agent turned it off (`watch_run` with `off`). */
  "off",
  /** Its run finished: nothing more can happen to it. */
  "run-finished",
  /** Its time passed. */
  "expired",
  /** It fired its most times. */
  "exhausted",
  /** The owner's credential no longer held (revoked, rotated, no `coordinator.use`). */
  "authority",
  /** The owner's credential could no longer read the run. */
  "unreadable",
  /** `coordinator.stop`. */
  "stopped",
  /**
   * A watch on a linked daemon (#1900): the daemon could not be reached for
   * `COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES` after the watch recorded it unreachable
   * (`watch.link`). Never that the run finished: nothing is known of the run since it was last heard.
   */
  "unreachable",
  /**
   * A watch on a linked daemon (#1900): the link it was set through no longer holds as it was: unlinked,
   * enrolled again, its route, credential or workspace changed, the store there is another, or the
   * thread's approval to use it is gone. Fail closed: it is never polled under another binding.
   */
  "link-changed",
  /** A watch through an app relay (#1900, #1903): the relay ended (the app closed, or switched it off). */
  "relay-ended",
  /** The thread's owner cancelled it from the thread view (`coordinator.watches.cancel`, 2.91). */
  "cancelled",
]);
export type CoordinatorWatchEndReason = z.infer<typeof CoordinatorWatchEndReasonSchema>;

/**
 * Why a fire was kept out of every prompt (#1895): the owner's credential no longer held, or its
 * grant changed after the run was last read (`authority`), or the run was no longer theirs to read
 * (`unreadable`), or, for a watch on a linked daemon (#1900), the link it fired through no longer
 * holds as it did (`link-changed`). Checked when a turn is to start for the fire, and again at dispatch.
 */
export const CoordinatorFireWithheldReasonSchema = z.enum(["authority", "unreadable", "link-changed"]);
export type CoordinatorFireWithheldReason = z.infer<typeof CoordinatorFireWithheldReasonSchema>;

/**
 * The end reasons after which a watch's fires still wake the coordinator: it ended on its own, after
 * its last fire. Every other end (turned off, expired, its authority gone, stopped, the thread
 * closed) drops the fires that have not woken it yet: fail closed.
 */
export const COORDINATOR_WATCH_WAKING_ENDS: readonly string[] = Object.freeze(["run-finished", "exhausted"]);

/** The store a watch on a linked daemon (#1900) was set against: ids only. */
export const CoordinatorWatchTargetSchema = z.object({ workspaceId: z.uuid(), instanceId: z.uuid() }).strict();
export type CoordinatorWatchTarget = z.infer<typeof CoordinatorWatchTargetSchema>;

/**
 * How long a watch on a linked daemon (#1900) stays set while the daemon cannot be reached, from when
 * it was recorded unreachable; then it ends `unreachable`. Its own expiry still applies.
 */
export const COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES = 6 * 60;

/** One-word detail of a fire: the run's outcome, or the kind of input it asks. Never free text. */
const FireDetail = z.string().regex(/^[a-z][a-z-]{0,31}$/, "a detail is one lower-case word");
/** A run-log event type a fire names (`run.completed`, `step.started`, …). Never free text. */
const FireEvent = z.string().regex(/^[a-z]+(\.[a-z]+)+$/, "an event type");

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
  base(
    "turn.started",
    z.object({
      turnId: RefId,
      cause: CoordinatorTurnCauseSchema,
      sessionId: RefId,
      /**
       * A watch's turn alone (#1895): the fires (`watch.fired`) it answers, which none answered
       * before. The daemon starts such a turn from its own journal; nothing else can.
       */
      fires: z
        .array(RefId)
        .min(1)
        .max(COORDINATOR_WATCHES_ACTIVE_MAX * COORDINATOR_WATCH_FIRES_MAX)
        .optional(),
    }),
  ),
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
      /**
       * The executed action whose approval covered this call (#1891: a workflow draft's one
       * approval), when the call was made as the person without an action of its own.
       */
      coveredBy: RefId.optional(),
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
  /** A change a tool call asked for, waiting on a person (#1885). */
  base(
    "action.proposed",
    z.object({
      actionId: RefId,
      callId: RefId,
      tool: RefId,
      effect: CoordinatorActionEffectSchema,
      argsDigest: CoordinatorDigestSchema,
      /**
       * When the daemon stored more than the agent's call (an answer carries the input it answers
       * under `pending`, #1889): the digest of the call as the agent made it, which is the call's
       * `argsDigest`. `argsDigest` then hashes the whole of `args`. Absent: they are the same.
       */
      callArgsDigest: CoordinatorDigestSchema.optional(),
      /**
       * The arguments `argsDigest` hashes, as the agent gave them: what the person sees and approves,
       * and what the daemon calls with. Absent only in a journal written before the gate executed
       * anything; such an action can be denied or expire, never run.
       */
      args: CoordinatorActionArgsSchema.optional(),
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
   * A person's decision, a mandate's, or expiry (never into a yes). An approval carries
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
      /**
       * Approvals only: the argument digest the person approved, which must be the action's. An
       * approval binds the exact call; a changed call is a new action.
       */
      argsDigest: CoordinatorDigestSchema.optional(),
    }),
  ),
  /**
   * The daemon is about to make an approved call (#1885): written durably before the call, so a
   * restart that finds it with no `action.executed` knows the call may have been made, and records
   * `unknown` under `idempotencyKey` rather than making it again. At most one per action.
   */
  base(
    "action.started",
    z.object({
      actionId: RefId,
      /** The key the call is made under, derived from the action id: the receipt to reconcile by. */
      idempotencyKey: RefId,
    }),
  ),
  /** The approved call, made as its approver, started (`action.started`) before its `executeBy`. */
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
      /**
       * Whether the call reached the method. `false`: the daemon refused it before dispatch (the
       * approval lapsed at `executeBy`, the approver's authority no longer held, the arguments no
       * longer fit), so no effect was attempted; only with `failed`. Absent when nothing can tell,
       * as after a restart.
       */
      attempted: z.boolean().optional(),
      /**
       * `message_agent` (#1888): the step did not take the words in its running turn; they wait for
       * its next prompt. Only with `ok`. An `action.delivery` later says how they came out, and the
       * agent is told at the start of a turn after that.
       */
      held: z.literal("next-prompt").optional(),
    }),
  ),
  /**
   * How the words of a `message_agent` action that waited for the step's next prompt came out
   * (#1888), as the daemon read the run's log (`agent.session.controlled` `guidance`): `sent` (that
   * prompt carrying them was answered), `dropped` (no prompt sent them before the step ended;
   * nothing carries into another step), or `unconfirmed` (anything ambiguous: an interrupted prompt,
   * no outcome record, a route that holds them itself, a linked daemon). At most one per action, and
   * it never changes. It is the outcome, not the telling: `action.notified` records that.
   */
  base(
    "action.delivery",
    z.object({
      actionId: RefId,
      outcome: z.enum(["sent", "dropped", "unconfirmed"]),
      /** The run-log event it was read from, when there is one. */
      eventSeq: z.number().int().nonnegative().optional(),
    }),
  ),
  /**
   * The agent was told a held message's outcome (`action.delivery`, #1888): the prompt of `turnId`
   * that carried the notice was answered. Until this is written, each turn's prompt tells it again.
   */
  base("action.notified", z.object({ actionId: RefId, turnId: RefId })),
  /**
   * A mandate granted (#1894): the daemon carrying out the owner's approval of a `request_mandate`
   * action, after its `action.started` and before its `action.executed`. The scope, count and expiry
   * are at most what the request asked for (the person may narrow them; nothing widens them).
   * `approver` is the principal who approved the request, which must be the thread's owner, and
   * `credentialId` the credential they approved it with: every use is checked against that
   * credential as it stands at the use, so a revoked, rotated or narrowed credential covers nothing.
   */
  base(
    "mandate.granted",
    z.object({
      mandateId: RefId,
      /** The `request_mandate` action this carries out. */
      actionId: RefId,
      approver: z.string().min(1),
      credentialId: RefId,
      summary: z.string().min(1).max(500),
      scope: CoordinatorMandateScopeSchema,
      maxActions: z.number().int().min(1).max(COORDINATOR_MANDATE_ACTIONS_MAX),
      /** Nothing is covered at or after this time. */
      expiresAt: CoordinatorTimeSchema,
    }),
  ),
  /**
   * What one covered action came to, for the mandate (#1894): written by the daemon after the
   * action's `action.executed`. The use itself is counted by the `action.decided` that names the
   * mandate, so a use is never lost to a restart; this records the runs the call started, which the
   * mandate's run tools may act on afterwards. At most one per action.
   */
  base(
    "mandate.used",
    z.object({
      mandateId: RefId,
      actionId: RefId,
      /** The runs the covered call admitted (`start_workflow`, `submit_request`). */
      runs: z.array(RefId).max(10).default([]),
    }),
  ),
  /**
   * A mandate ended (#1894): revoked or stopped by its owner, or recorded by the daemon once it
   * expired or its last action was used. Coverage never waits for this record: an expired or used-up
   * mandate covers nothing whether or not it was written. Nothing follows it for the mandate. A
   * thread's close ends every mandate still active without one.
   */
  base("mandate.ended", z.object({ mandateId: RefId, reason: CoordinatorMandateEndReasonSchema })),
  /**
   * A watch set (#1895): the daemon carrying out a `watch_run` call of the running turn, which a
   * person's message started (a watch's turn sets none). It belongs to the thread's owner and the
   * credential that turn ran under (`credentialId`), checked again as it stands at every fire. It
   * fires for events of `runId`'s log after `after` (the log's last sequence number when it was set,
   * or -1), at most `maxFires` times, until `expiresAt`.
   */
  base(
    "watch.set",
    z.object({
      watchId: RefId,
      callId: RefId,
      turnId: RefId,
      runId: WatchTarget,
      until: z.array(CoordinatorWatchConditionSchema).min(1).max(COORDINATOR_WATCH_CONDITIONS.length),
      credentialId: RefId,
      after: z.number().int().min(-1),
      maxFires: z.number().int().min(1).max(COORDINATOR_WATCH_FIRES_MAX),
      expiresAt: CoordinatorTimeSchema,
      /**
       * A watch on a linked daemon (#1900): its id in this thread (approved in it, `daemon` on a
       * first-use action) and the store that daemon's discovery named when the watch was set, on the
       * connection that read the run. Absent: a run of this daemon. Both or neither.
       */
      daemon: RefId.optional(),
      target: CoordinatorWatchTargetSchema.optional(),
    }),
  ),
  /**
   * A watch fired (#1895): the daemon found an event in the run's log, after the last one the watch
   * fired for, that meets one of its conditions, and checked the owner's credential first. Only the
   * daemon's classification of the event is kept, never its text. A later watch turn answers it.
   */
  base(
    "watch.fired",
    z.object({
      watchId: RefId,
      fireId: RefId,
      /** The run-log event's sequence number. */
      eventSeq: z.number().int().nonnegative(),
      condition: CoordinatorWatchConditionSchema,
      event: FireEvent,
      stepRunId: RefId.optional(),
      detail: FireDetail.optional(),
    }),
  ),
  /**
   * Whether a watch on a linked daemon (#1900) can reach it: recorded once when a poll finds it
   * unreachable (with when it was last heard, if ever), and once when it answers again. One record per
   * change, never one per poll. Unreachable is never a run's end: nothing fires for it.
   */
  base(
    "watch.link",
    z.object({
      watchId: RefId,
      state: z.enum(["unreachable", "reachable"]),
      lastHeardAt: CoordinatorTimeSchema.optional(),
    }),
  ),
  /** A watch ended (#1895). Nothing follows it for the watch. A thread's close ends its watches. */
  base("watch.ended", z.object({ watchId: RefId, reason: CoordinatorWatchEndReasonSchema })),
  /**
   * A fire kept out of every prompt (#1895): before a turn told the agent of it, the owner's
   * credential, as it stands then, no longer held or could no longer read the watched run. Written
   * by the daemon when a turn is to start for the fire (no `turnId`; no turn answers it then), or at
   * dispatch, with the watch's turn already started for it and still running (`turnId`: that turn,
   * which then sends nothing of it). No turn answers a withheld fire.
   */
  base(
    "watch.withheld",
    z.object({
      watchId: RefId,
      fireId: RefId,
      reason: CoordinatorFireWithheldReasonSchema,
      turnId: RefId.optional(),
    }),
  ),
  /**
   * A change a watch's turn asked for that no mandate covered (#1895): taken back by the daemon
   * instead of waiting as a card, since only a person's own message opens a card. Its call is
   * answered `denied`.
   */
  base("action.withdrawn", z.object({ actionId: RefId, reason: z.literal("watch-turn") })),
  /**
   * A `notify_user` call of the running turn (#1895), as the agent wrote it: for the thread's owner
   * alone. The text is the agent's, kept inert like a message; it carries no action or choice.
   */
  base(
    "user.notified",
    z.object({
      callId: RefId,
      turnId: RefId,
      title: z.string().min(1).max(COORDINATOR_NOTIFY_TITLE_MAX),
      body: z.string().min(1).max(COORDINATOR_NOTIFY_BODY_MAX).optional(),
      link: CoordinatorNotifyLinkSchema.optional(),
    }),
  ),
  /**
   * A summary of the thread through `throughSeq`, written by the coordinator's model at the daemon's
   * request (#1906) and journaled by the daemon. `writtenBy: "model"` is the label every reader
   * carries forward: it is the model's account of the conversation, not a record of it, and may be
   * incomplete or wrong. A fresh session is primed from the latest summary and the messages after
   * `throughSeq`, so a long thread does not have to fit the model's window. The messages it covers
   * stay in the journal: a summary replaces nothing, and the journal stays the source of truth.
   */
  base(
    "thread.summarized",
    z.object({
      /** The last journal event the summary covers: before this event, never before an earlier summary's. */
      throughSeq: z.number().int().nonnegative(),
      writtenBy: z.literal("model"),
      /** The configured agent whose model wrote it (`coordinator.agent`). */
      agentId: z.string().min(1).max(256).optional(),
      /** The turn whose session wrote it. */
      turnId: RefId.optional(),
      text: z.string().min(1).max(COORDINATOR_SUMMARY_MAX),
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
          "action.started",
          "action.executed",
          "action.delivery",
          "action.notified",
          "mandate.granted",
          "mandate.used",
          "mandate.ended",
          "watch.set",
          "watch.fired",
          "watch.ended",
          "watch.withheld",
          "watch.link",
          "action.withdrawn",
          "user.notified",
          "thread.summarized",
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
  /** A watch's turn (#1895): the fires it answers. */
  readonly fires?: readonly string[];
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
    /** The executed action whose approval covered the call (#1891). */
    readonly coveredBy?: string;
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
  /** The arguments the digest hashes (`action.proposed`); journal-only, never on a thread view. */
  readonly args?: Readonly<Record<string, unknown>>;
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
  /** When the approved call was started (`action.started`); set while it runs, and after. */
  readonly startedAt?: string;
  /** The key the call was made under (`action.started`). */
  readonly idempotencyKey?: string;
  /** The principal who decided it; absent for an expiry or a withdrawal. */
  readonly decidedBy?: string;
  readonly mandateId?: string;
  readonly note?: string;
  readonly executedAt?: string;
  readonly outcome?: z.infer<typeof CoordinatorActionOutcomeSchema>;
  readonly receipt?: string;
  readonly code?: string;
  /** `false`: the call was refused before dispatch and no effect was attempted (`action.executed`). */
  readonly attempted?: boolean;
  /** `message_agent` (#1888): its words waited for the step's next prompt (`action.executed`). */
  readonly held?: "next-prompt";
  /** How those words came out (`action.delivery`), once the daemon read it. */
  readonly delivery?: "sent" | "dropped" | "unconfirmed";
  /** The agent was told `delivery` (`action.notified`): the prompt that carried it was answered. */
  readonly notified?: true;
}

/** A mandate as the journal folds it (#1894). */
export interface CoordinatorMandate {
  readonly id: string;
  /** The `request_mandate` action it carries out. */
  readonly actionId: string;
  /** The principal whose approval it is: the thread's owner. */
  readonly approver: string;
  /** The credential the approval was given with; journal-only, never on a view. */
  readonly credentialId: string;
  readonly summary: string;
  readonly scope: CoordinatorMandateScope;
  readonly maxActions: number;
  readonly grantedAt: string;
  readonly expiresAt: string;
  /** `ended` once a `mandate.ended` (or the thread's close) ended it. */
  readonly status: "active" | "ended";
  readonly endedAt?: string;
  /** Why it ended; `thread-closed` when the thread's close did. */
  readonly endReason?: CoordinatorMandateEndReason | "thread-closed";
  /** The actions it decided, in order: their count is the uses. */
  readonly actions: readonly string[];
  /** The runs its covered admissions started (`mandate.used`), which its run tools may act on. */
  readonly startedRuns: readonly string[];
  /** The actions whose use was recorded (`mandate.used`). */
  readonly recorded?: readonly string[];
}

/** One fire of a watch (#1895): the daemon's classification of one run-log event, never its text. */
export interface CoordinatorWatchFire {
  readonly id: string;
  /** The journal sequence number of the `watch.fired` event. */
  readonly seq: number;
  readonly at: string;
  readonly eventSeq: number;
  readonly condition: CoordinatorWatchCondition;
  readonly event: string;
  readonly stepRunId?: string;
  readonly detail?: string;
  /** The watch turn that answers or answered it. Absent again once that turn failed under it (#2676). */
  readonly turnId?: string;
  /** Why it was kept out of every prompt (`watch.withheld`), if it was. */
  readonly withheld?: CoordinatorFireWithheldReason;
  /** `turnId` failed as the turns before it had, and no other starts for it (#2676). */
  readonly untold?: true;
}

/** A watch as the journal folds it (#1895). */
export interface CoordinatorWatch {
  readonly id: string;
  /** The `watch_run` call and turn that set it. */
  readonly callId: string;
  readonly turnId: string;
  readonly runId: string;
  readonly until: readonly CoordinatorWatchCondition[];
  /** The principal it belongs to: the thread's owner. */
  readonly owner: string;
  /** The credential it was set under; checked as it stands at every fire. Journal-only. */
  readonly credentialId: string;
  /** Run-log events at or before this sequence number never fire it. */
  readonly after: number;
  readonly maxFires: number;
  readonly setAt: string;
  readonly expiresAt: string;
  readonly status: "active" | "ended";
  readonly endedAt?: string;
  readonly endReason?: CoordinatorWatchEndReason | "thread-closed";
  readonly fires: readonly CoordinatorWatchFire[];
  /** The run-log sequence number it last fired for, or `after`: it fires only for later events. */
  readonly cursor: number;
  /**
   * The linked daemon its run is on (#1900), as the thread names it; absent for a run of this daemon.
   * A thread view may label the watch with it.
   */
  readonly daemon?: string;
  /** The store that daemon named when the watch was set (#1900). Journal-only. */
  readonly target?: CoordinatorWatchTarget;
  /**
   * A watch on a linked daemon (#1900): whether its polls reach the daemon, since `since`, and, while
   * unreachable, when the daemon was last heard (absent: not since this daemon started or the link
   * changed). Absent until a poll first finds it unreachable.
   */
  readonly link?: {
    readonly state: "reachable" | "unreachable";
    readonly since: string;
    readonly lastHeardAt?: string;
  };
}

/** A `notify_user` notification (#1895), for the thread's owner alone. Agent text, shown inert. */
export interface CoordinatorNotification {
  readonly seq: number;
  readonly at: string;
  readonly callId: string;
  readonly turnId: string;
  readonly title: string;
  readonly body?: string;
  readonly link?: CoordinatorNotifyLink;
}

/**
 * Whether `watch` is one whose fires may still wake the coordinator: active, or ended on its own
 * after its last fire (`COORDINATOR_WATCH_WAKING_ENDS`).
 */
export function coordinatorWatchWakes(watch: CoordinatorWatch): boolean {
  return (
    watch.status === "active" ||
    (watch.endReason !== undefined && COORDINATOR_WATCH_WAKING_ENDS.includes(watch.endReason))
  );
}

/** The fires of `thread` no turn has answered yet, none withheld, whose watch may still wake it, oldest first. */
export function coordinatorPendingFires(
  thread: Pick<CoordinatorThread, "watches">,
): { watch: CoordinatorWatch; fire: CoordinatorWatchFire }[] {
  return Object.values(thread.watches)
    .filter(coordinatorWatchWakes)
    .flatMap((watch) =>
      watch.fires.filter((f) => f.turnId === undefined && f.withheld === undefined).map((fire) => ({ watch, fire })),
    )
    .sort((a, b) => a.fire.seq - b.fire.seq);
}

/** How a turn ended that may not have told the agent its fires, and is counted against them (#2676). */
export function coordinatorTellFailed(turn: Pick<CoordinatorTurn, "status">): boolean {
  return turn.status === "failed" || turn.status === "interrupted";
}

/** Why a mandate does not cover an action; `undefined` from `coordinatorMandateCovers` when it does. */
export type CoordinatorMandateMiss = "ended" | "expired" | "exhausted" | "tool" | "daemon" | "target" | "unreadable";

/**
 * Whether `mandate` covers `action` at `now` (journal times): the one rule the reducer, the daemon's
 * decision and its execution all apply, so they cannot disagree. Covered only when the mandate is
 * active, `now` is before its expiry, it has a use left, the tool is one a mandate can cover and one
 * this mandate lists, the action runs on this daemon (a mandate names no linked daemon), and the
 * target the arguments name is one the mandate names (a workflow for `start_workflow` and
 * `submit_request`, a run, or a run its own admissions started, for the run tools). Anything that
 * cannot be read is not covered.
 */
export function coordinatorMandateCovers(
  mandate: CoordinatorMandate,
  action: { readonly tool: string; readonly args?: Readonly<Record<string, unknown>>; readonly daemon?: string },
  now: string,
): CoordinatorMandateMiss | undefined {
  if (mandate.status !== "active") return "ended";
  if (coordinatorDeadlinePassed(mandate.expiresAt, now)) return "expired";
  if (mandate.actions.length >= mandate.maxActions) return "exhausted";
  if (action.daemon !== undefined) return "daemon";
  const tool = action.tool;
  if (
    !(COORDINATOR_MANDATE_TOOLS as readonly string[]).includes(tool) ||
    COORDINATOR_MANDATE_NEVER_COVERS.includes(tool) ||
    !(mandate.scope.tools as readonly string[]).includes(tool)
  )
    return "tool";
  const args = action.args;
  if (!args) return "unreadable";
  if ((COORDINATOR_MANDATE_WORKFLOW_TOOLS as readonly string[]).includes(tool)) {
    const command = args.command;
    const workflowId =
      command && typeof command === "object" && !Array.isArray(command)
        ? (command as { workflowId?: unknown }).workflowId
        : undefined;
    if (typeof workflowId !== "string") return "unreadable";
    return mandate.scope.workflows.includes(workflowId) ? undefined : "target";
  }
  const runId = args.runId;
  if (typeof runId !== "string") return "unreadable";
  return mandate.scope.runs.includes(runId) || mandate.startedRuns.includes(runId) ? undefined : "target";
}

/** The latest summary of a thread (`thread.summarized`): model-written, never a record. */
export interface CoordinatorThreadSummary {
  /** The journal sequence number of the `thread.summarized` event. */
  readonly seq: number;
  readonly at: string;
  /** The last event it covers. */
  readonly throughSeq: number;
  readonly writtenBy: "model";
  readonly agentId?: string;
  readonly turnId?: string;
  readonly text: string;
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
  /** Mandates by id (#1894), active and ended. */
  readonly mandates: Readonly<Record<string, CoordinatorMandate>>;
  /** Watches by id (#1895), active and ended. The thread view carries them from 2.91. */
  readonly watches: Readonly<Record<string, CoordinatorWatch>>;
  /** `notify_user` notifications (#1895), in journal order. The thread view carries them from 2.91. */
  readonly notifications: readonly CoordinatorNotification[];
  /** The latest model-written summary, if one was made. Never part of a purged thread. */
  readonly summary?: CoordinatorThreadSummary;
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
