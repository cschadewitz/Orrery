/**
 * `subscribe` / `unsubscribe` and the thirteen notifications a subscription produces: six derived from
 * a run log; ephemeral `input.invalidated`, about an owner-local callback; `agent.changed`, `workflows.changed` and `config.changed`, which are pushes about
 * the process and about the workspace's files rather than about a run; and `plan.changed`,
 * which is about the plan that outlives every run in it. `memory.changed`, `peers.changed` (a
 * scoped invalidation of one root run's peer collaboration, peers.ts) and `hooks.changed` (a
 * scoped invalidation of the daemon's hooks, hooks.ts) are behind incubating flags.
 *
 * Everything else in this package is request/response. This is the other direction: the
 * daemon pushes, so a client renders a transition when it happens instead of asking five
 * lists every second whether anything moved. The envelope already had the `notification`
 * kind (envelope.ts); these are the methods that travel in one.
 *
 * Three shaping decisions worth knowing before reading the schemas:
 *
 * - **Every log-derived run notification carries `seq`, and `seq` is the cursor.** It is the sequence
 *   number, within `runId`, of the event that caused the notification. A client that keeps
 *   the highest `seq` it has seen can `subscribe({ runId, since: seq })` after a dropped
 *   connection and be sent `seq + 1` onwards, so a blip costs latency and not data. Sequence
 *   numbers are per-run and gap-free (`EventStore`), which is what makes that work.
 *   `input.invalidated` carries a `runId` but no `seq`: it never advances a cursor
 *   or fabricates an event after the interpreter loses its lease.
 *   `agent.changed` and `plan.changed` are the two that carry no `runId`: one is about the
 *   process and one about a plan, and neither is about a run. `agent.changed` has no cursor
 *   at all; `plan.changed` has a `seq`, but it is the *plan journal's* and not a run's, so it
 *   is not something `subscribe({ since })` takes. A client that folds the run cursor
 *   therefore tests for a `runId` and a `seq` instead of assuming both - see the block at the
 *   bottom of this file, which is where that decision was made, unmade and written down.
 * - **The folded shapes are derived from the transition alone.** `run.changed` and
 *   `step.changed` carry a `DisplayStatus`, folded the same way `runs.list` folds it, but
 *   from the event and nothing else - no store read per notification, and no lease check, so
 *   these two never say `stale`. A client that cares about staleness re-reads `runs.list`;
 *   staleness is the absence of events, which no event stream can announce.
 * - **`agent.update` is batched and `event.appended` excludes it.** An agent turn produces
 *   hundreds of updates a second; sending each one as its own frame, and again inside the
 *   raw stream, would make the socket the bottleneck. So the daemon coalesces agent updates
 *   into at most one `agent.update` per 100 ms per step, and `event.appended` - the raw
 *   firehose a timeline tails - skips `agent.update` events because the coalesced
 *   notification already carries them.
 */
import { ConfigGenerationStatusSchema } from "./config.js";

import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import { AgentUpdateSummarySchema, GateOptionSchema, OrreryEventSchema, RunOutcomeSchema } from "@orrery/core/schemas";
import { AgentViewSchema } from "./agents.js";
import {
  COORDINATOR_CHANGED,
  COORDINATOR_UPDATE,
  CoordinatorChangedParamsSchema,
  CoordinatorUpdateParamsSchema,
  type CoordinatorChangedParams,
  type CoordinatorUpdateParams,
} from "./coordinator.js";
import {
  COORDINATOR_RELAY_CALL,
  CoordinatorRelayCallParamsSchema,
  type CoordinatorRelayCallParams,
} from "./coordinator-relay.js";
import { ConfigDocumentSchema } from "./config.js";
import {
  DASHBOARD_INVALIDATED,
  DashboardInvalidatedParamsSchema,
  type DashboardInvalidatedParams,
} from "./dashboard.js";
import {
  DASHBOARD_SIGNIN_CHANGED,
  DashboardSignInChangedParamsSchema,
  type DashboardSignInChangedParams,
} from "./dashboard-signin.js";
import { ProtocolVersionSchema } from "./version.js";
import { InputAgentSchema, InputKindSchema } from "./inputs.js";
import { LiveDecisionTargetSchema } from "./live-input.js";
import { DisplayStatusSchema } from "./status.js";
import { withoutTrailingSlashes } from "./url-text.js";
import { ViewErrorSchema } from "./views.js";
import { PEERS_CHANGED, PeersChangedParamsSchema, type PeersChangedParams } from "./peers.js";
import { HOOKS_CHANGED, HooksChangedParamsSchema, type HooksChangedParams } from "./hooks.js";

export const SUBSCRIBE_METHOD = "subscribe";
export const UNSUBSCRIBE_METHOD = "unsubscribe";

/**
 * The path a daemon upgrades a WebSocket on. Part of the wire contract rather than the
 * daemon's own business: a client has to know where to connect, and `packages/app` may not
 * import `@orrery/daemon` (ADR 0008). `/rpc` and `/health` stay ordinary HTTP on the same port.
 */
export const SOCKET_PATH = "/socket";

/** The `http(s)://host:port` a client reads from turned into the socket URL beside it. */
export function socketUrlFor(httpUrl: string): string {
  return `${withoutTrailingSlashes(httpUrl.replace(/^http/, "ws"))}${SOCKET_PATH}`;
}

export const NOTIFICATION_METHODS = [
  "run.changed",
  "step.changed",
  "agent.update",
  "input.opened",
  "input.answered",
  "input.invalidated",
  "event.appended",
  "agent.changed",
  "workflows.changed",
  "config.changed",
  "plan.changed",
  "memory.changed",
  "peers.changed",
  "coordinator.changed",
  "coordinator.update",
  "triggers.changed",
  "hooks.changed",
  "dashboard.invalidated",
  "dashboard.signin.changed",
  "coordinator.relay.call",
  "ui.changed",
  "evals.changed",
] as const;
export const NotificationMethodSchema = z.enum(NOTIFICATION_METHODS);
export type NotificationMethod = z.infer<typeof NotificationMethodSchema>;

export const RUN_CHANGED = "run.changed";
export const STEP_CHANGED = "step.changed";
export const AGENT_UPDATE = "agent.update";
export const INPUT_OPENED = "input.opened";
export const INPUT_ANSWERED = "input.answered";
export const INPUT_INVALIDATED = "input.invalidated";
export const EVENT_APPENDED = "event.appended";
export const AGENT_CHANGED = "agent.changed";
export const WORKFLOWS_CHANGED = "workflows.changed";
export const CONFIG_CHANGED = "config.changed";
export const PLAN_CHANGED = "plan.changed";
export const MEMORY_CHANGED = "memory.changed";
// `PEERS_CHANGED` (#377, protocol 2.100) is declared in peers.ts with the rest of peer collaboration's wire.
// `COORDINATOR_CHANGED` and `COORDINATOR_UPDATE` are in coordinator.ts, with their schemas (#1880).
export const TRIGGERS_CHANGED = "triggers.changed";
// `HOOKS_CHANGED` (#1938, protocol 2.130) is declared in hooks.ts with the rest of the hooks wire.
export const UI_CHANGED = "ui.changed";
export const EVALS_CHANGED = "evals.changed";

/**
 * What every *run* notification carries: which subscription asked for it, which run it is
 * about, and where in that run's log it sits. `subscriptionId` is here because one
 * connection may hold several subscriptions - a run detail screen and a global attention
 * count, say - and a client must be able to route a frame without guessing from its
 * contents.
 *
 * `agent.changed` is about no run and has no cursor, so it is the one method in the union
 * that is not built from this - see it at the bottom of this file.
 */
const notification = <T extends z.ZodRawShape>(shape: T) =>
  z.object({
    subscriptionId: z.string(),
    runId: z.string(),
    /** The cursor: sequence number, within `runId`, of the event behind this notification. */
    seq: z.number().int().nonnegative(),
    /** The event's own timestamp, not the moment the frame was sent. */
    at: z.string(),
    ...shape,
  });

/**
 * `run.changed` - a run entered a new state. One per `run.*` event, so a list row can be
 * repainted without re-reading the run.
 */
export const RunChangedParamsSchema = notification({
  /**
   * The eight-value status, folded from this transition. Never `stale`: that is a lapsed
   * lease, which is a thing that failed to happen and so has no event.
   */
  status: DisplayStatusSchema,
  outcome: RunOutcomeSchema.optional(),
  /** The event type behind the transition (`run.started`, `run.paused`, ...). */
  event: z.string(),
  /** The reason the engine recorded, on `run.paused` and `run.cancelled`. */
  reason: z.string().optional(),
  /** Present on `run.failed`. */
  error: ViewErrorSchema.optional(),
});
export type RunChangedParams = z.infer<typeof RunChangedParamsSchema>;

/**
 * `step.changed` - one step run entered a new state. `step.scheduled` is the first a client
 * hears of a step, so that one carries enough (`nodeId`, `nodeType`, `attempt`) to draw a
 * new row; the rest only carry what changed.
 */
export const StepChangedParamsSchema = notification({
  stepRunId: z.string(),
  status: DisplayStatusSchema,
  /** The event type behind the transition (`step.started`, `step.waiting`, ...). */
  event: z.string(),
  /** Present on `step.scheduled`, which introduces the step. */
  nodeId: z.string().optional(),
  nodeType: z.string().optional(),
  attempt: z.number().int().positive().optional(),
  iteration: z.number().int().nonnegative().optional(),
  /** What the step is parked on, on `step.waiting`. */
  waitingOn: z.string().optional(),
  /** `step.failed` says whether another attempt follows; a retry is not a red row. */
  willRetry: z.boolean().optional(),
  error: ViewErrorSchema.optional(),
});
export type StepChangedParams = z.infer<typeof StepChangedParamsSchema>;

/**
 * `agent.update` - the coalesced output of one step's agent. `seq` is the last event in the
 * batch and `fromSeq` the first, so a client that appends `updates` in order ends up with
 * exactly the log, and a client resuming from `seq` loses nothing.
 */
export const AgentUpdateParamsSchema = notification({
  stepRunId: z.string(),
  sessionId: z.string(),
  /** Sequence number of the first event in the batch; `seq` is the last. */
  fromSeq: z.number().int().nonnegative(),
  /** The updates this batch coalesced, oldest first. Never empty. */
  updates: z.array(AgentUpdateSummarySchema).min(1),
});
export type AgentUpdateParams = z.infer<typeof AgentUpdateParamsSchema>;

/** `input.opened` - a step is asking a person something; the attention surface's push. */
export const InputOpenedParamsSchema = notification({
  stepRunId: z.string(),
  requestId: z.string(),
  kind: InputKindSchema,
  question: z.string(),
  /**
   * The options offered, whole (protocol 1.4): `{ id, label, consequence?, destructive? }`.
   * Empty means free text. A card drawn from this frame alone has everything it needs to
   * render the gate, which is the point - the previous `string[]` of ids let a client answer
   * a question it could not show. Answer with an option's `id`; see `inputs.ts`.
   */
  options: z.array(GateOptionSchema),
  /**
   * Who is blocked, when it is an agent (protocol 1.6, #248) - the same field, with the same
   * meaning, as `OpenInputView.agent`, so a card built from this frame and a card built from
   * `inputs.list` are the same card. Absent on a workflow gate, which has no agent.
   *
   * It comes off the event, not out of a read: `human.requested` records the agent that
   * asked, which is what keeps `notificationsFor` a pure function of the event and this
   * notification free of a store lookup. What the log cannot hold is `hostType` - a host's
   * transport is configuration, and a stored copy would go stale - so it is present only on
   * a read, where the registry can be asked.
   */
  agent: InputAgentSchema.optional(),
});
export type InputOpenedParams = z.infer<typeof InputOpenedParamsSchema>;

/** `input.answered` - that ask was settled, by this client or another one. */
export const InputAnsweredParamsSchema = notification({
  stepRunId: z.string(),
  requestId: z.string(),
  answer: z.string(),
});
export type InputAnsweredParams = z.infer<typeof InputAnsweredParamsSchema>;

/**
 * An owner-local permission callback expired without an answer. No log event, seq or
 * cursor: lease loss cannot authorize an append. Reconnect uses inputs.list. Only this
 * exact identity is invalidated; replacement turns and durable gates are unaffected.
 */
export const InputInvalidatedParamsSchema = z
  .object({
    subscriptionId: z.string(),
    runId: z.string(),
    target: LiveDecisionTargetSchema,
    at: z.string(),
  })
  .refine((params) => params.runId === params.target.runId, "invalidation run must match its exact target");
export type InputInvalidatedParams = z.infer<typeof InputInvalidatedParamsSchema>;

/**
 * `event.appended` - the raw log entry, for a timeline that renders events rather than
 * state. Every event type except `agent.update`, which arrives coalesced as its own
 * notification instead of once per line (see the file header).
 */
export const EventAppendedParamsSchema = notification({
  event: OrreryEventSchema,
});
export type EventAppendedParams = z.infer<typeof EventAppendedParamsSchema>;

/**
 * `agent.changed` - an agent's handshake health moved. It is a member of
 * `NOTIFICATION_METHODS` and of `DaemonNotification`, and it is the only one that carries
 * neither `runId` nor `seq`.
 *
 * **This reverses the decision recorded here in protocol 1.4 (#241).** That version kept
 * `agent.changed` out of the union on the argument that every member of it is a run event
 * with a resume cursor, and that admitting one without a cursor would mean either
 * fabricating a `seq` or teaching every cursor fold to special-case it. The reasoning was
 * sound and the conclusion was wrong, for three reasons that only showed up once a client
 * tried to receive one:
 *
 * - **The exclusion did not remove the special case, it hid it.** The app's fold guarded on
 *   `notification.params.runId === this.opts.params.runId`, which on a store-wide
 *   subscription compares `undefined` with `undefined` and is therefore already true. Had
 *   `agent.changed` reached it, `undefined` would have been folded into the cursor. The fold
 *   had to learn `typeof params.seq === "number"` either way; being in the union is what
 *   makes the type system say so at the one site that matters instead of leaving it to a
 *   client to notice.
 * - **A second parser is a second channel.** `parseAgentChanged` meant every consumer needed
 *   two entry points, two routes and two unsubscribes for one socket. The renderer's
 *   `createNotificationStream` routes by method over one subscription; a push outside the
 *   union could only be reached by a parallel path beside it, which is the duplication the
 *   stream exists to prevent.
 * - **"Not in the union" reads as "not a notification".** `parseNotification` dropped it, so
 *   in practice the frame reached no client at all: the daemon sent something nothing could
 *   receive. A method a client is expected to handle belongs where a client looks for methods.
 *
 * What the old rationale got right survives as a property of this schema rather than as an
 * exclusion: there is still no cursor, still nothing to replay, and still no run. A client
 * reconnecting re-reads `agents.list` - the current answer is one call away - and `since`
 * still refuses to travel without a `runId`.
 *
 * The daemon's half is unchanged: it sends this only to subscriptions that did **not** scope
 * themselves to a run, because an agent is a property of the process and a run screen would
 * only be woken by work it is not showing. It is pushed from a **listener** on the health
 * tracker rather than a poll, and it fires on the two things that change what a card says: a
 * handshake that succeeded and one that failed, whoever caused them. It does **not** fire on
 * `lastSeenAt` moving - that advances with every batch of agent output, and a frame per batch
 * is the firehose the `agent.update` coalescing exists to prevent.
 */
export const AgentChangedParamsSchema = z.object({
  subscriptionId: z.string(),
  /** When the health was recorded, by the daemon's clock. Not a cursor. */
  at: z.string(),
  /** The agent as `agents.list` would now report it. */
  agent: AgentViewSchema,
});
export type AgentChangedParams = z.infer<typeof AgentChangedParamsSchema>;

/**
 * `workflows.changed` - a workflow definition on disk is not what it was. Like
 * `agent.changed` it is about the process rather than about a run, so it carries neither
 * `runId` nor `seq` and there is nothing to resume from: a client re-reads `workflows.get`.
 *
 * **Nothing emits this yet, and that is deliberate (#174).** Orrery loads workflows once, at
 * bootstrap, from the glob in `orrery.config.yaml`; there is no file watcher and no reload
 * path, so a daemon has no cheap moment at which it could honestly say a workflow changed.
 * Inventing a watcher to fill this in would be a runtime feature smuggled in behind a
 * notification, and polling every workflow file to find out would be the firehose the agent
 * batching exists to prevent.
 *
 * It is defined now so the viewer (#177) can subscribe to it from the version it ships in,
 * and so the editor (#181, v0.6.0) - which *does* have the moment, because publishing a
 * draft is a write the daemon performs - has the frame to send rather than a protocol bump
 * in the middle of a feature. A client that subscribes today simply never hears one, which
 * is indistinguishable from a workflow nobody edited.
 */
export const WorkflowsChangedParamsSchema = z.object({
  removed: z.boolean().optional(),
  subscriptionId: z.string(),
  /** The workflow id, or a nested graph's `parent::node`. */
  id: z.string(),
  /** The version the definition carries *after* the change. */
  version: z.string(),
  /** When the daemon saw the change, by its own clock. Not a cursor. */
  at: z.string(),
});
export type WorkflowsChangedParams = z.infer<typeof WorkflowsChangedParamsSchema>;

/**
 * `config.changed` - one of the two configuration documents was written. Another method
 * with neither `runId` nor `seq`, and it follows `agent.changed` above in every respect:
 * it is in `NOTIFICATION_METHODS` and in `DaemonNotification` so one parser and one
 * subscription reach it, there is nothing to replay, and a client reconnecting re-reads
 * `config.get` rather than resuming from a cursor.
 *
 * It fires on a successful `config.set` **and** when Orrery writes the sidecar itself - an
 * `inputs.answer` with `always` appends a standing grant (ADR 0009), and a config screen
 * that only heard about its own writes would show a stale policy the moment a run answered
 * a prompt. Both writers announce, which is what makes "the sidecar is machine-written" a
 * thing a person can watch happen rather than discover.
 *
 * It deliberately carries no `text`: a document can be large, the frame is pushed to every
 * store-wide subscriber, and `revision` is enough to know that what is held is stale. A
 * client that cares re-reads `config.get`; a client that finds `revision` equal to the one
 * it already has - its own write, echoed back - does nothing at all.
 */
export const ConfigChangedParamsSchema = z.object({
  kind: z.enum(["saved", "activated"]).optional(),
  generation: ConfigGenerationStatusSchema.optional(),
  subscriptionId: z.string(),
  /** Which document moved. */
  document: ConfigDocumentSchema,
  /** That document's new `revision`; `""` if it was deleted. Compare, then re-read. */
  revision: z.string(),
  /** Absolute path of the file that was written. */
  path: z.string(),
  /** When the daemon wrote it, by the daemon's clock. Not a cursor. */
  at: z.string(),
});
export type ConfigChangedParams = z.infer<typeof ConfigChangedParamsSchema>;

/**
 * What a `plan.changed` frame says has moved. Coarse on purpose: one kind per *area* of the
 * plan surface, so a schedule table repaints because the schedule changed and not because a
 * journal line was written.
 */
export const PLAN_CHANGE_KINDS = ["items", "dependencies", "risks", "decisions", "schedule", "journal"] as const;
export const PlanChangeKindSchema = z.enum(PLAN_CHANGE_KINDS);
export type PlanChangeKind = z.infer<typeof PlanChangeKindSchema>;

/**
 * `plan.changed` - something in a plan moved. Another notification with no `runId`, and
 * for the same reason as `agent.changed`: a plan outlives every run in it, so there is no
 * run to scope it to and no run cursor to resume from.
 *
 * It is folded from the **plan journal** (`PlanEventListener`, `packages/store/src/plan-store.ts`),
 * which every mutation in `PlanService` appends to, so a change made by a CLI beside the
 * daemon is *not* announced - a journal listener hears this process's writes. That is the
 * same boundary the run stream already has (#196), and it is why a client treats this as
 * "repaint what I hold" rather than as the only way it learns anything.
 *
 * Three properties it keeps deliberately:
 *
 * - **It never reads the store.** `kinds` is derived from the journal entry's `type` alone,
 *   the same way `notificationsFor` derives a run notification from an event. A push that
 *   had to project a schedule would make every plan write pay for every subscriber.
 * - **`seq` is the journal's, not a run's.** It is per plan, monotonic and gap-free, so a
 *   client can tell a frame it has already folded from a new one. `subscribe({ since })`
 *   still refuses to travel without a `runId`: there is no plan replay, and the current
 *   answer is one `schedule.get` away.
 * - **Several kinds may arrive at once.** One journal entry can be both a decision and the
 *   schedule that now differs because of it, and folding that into two frames would make a
 *   client repaint twice for one act.
 */
export const PlanChangedParamsSchema = z.object({
  subscriptionId: z.string(),
  planId: z.string(),
  /** Never empty. Which areas a client holding this plan should consider stale. */
  kinds: z.array(PlanChangeKindSchema).min(1),
  /** The plan journal's sequence number for the entry behind this frame. Not a run cursor. */
  seq: z.number().int().nonnegative(),
  /** The journal entry's own timestamp, not the moment the frame was sent. */
  at: z.string(),
});
export type PlanChangedParams = z.infer<typeof PlanChangedParamsSchema>;

/**
 * `memory.changed` - project memory changed (#1397, protocol 2.15; experimental flag
 * `project-memory`). Store-wide subscriptions only, sent only to a subscriber holding
 * `memory.read`, and only by a daemon with the flag on. It names no entry, and is sent only for
 * a change that can alter what that subscriber sees: one touching a shared entry or their own
 * person's. Another person's own entries are not even heard of. A client re-reads `memory.list`. Like `plan.changed` it hears
 * this process's writes. A 2.14 client drops it as a method it does not know.
 */
export const MemoryChangedParamsSchema = z.object({
  subscriptionId: z.string(),
  /** When the change was made, by the daemon's clock. Not a cursor. */
  at: z.string(),
});
export type MemoryChangedParams = z.infer<typeof MemoryChangedParamsSchema>;

/**
 * `triggers.changed` - a feedback trigger changed (#1852, protocol 2.79; experimental flag
 * `feedback-triggers`). Store-wide subscriptions only, sent only to a subscriber holding
 * `triggers.read`, and only by a daemon with the flag on and the trigger stores wired. `kind` says
 * what changed: the binding itself, its source's health, one pull request's lane, or one effect.
 * The frame carries ids only, never reviewer text; a client re-reads `triggers.get`. A coordinator
 * follows a batch to its published commit by `batchId` and `effectId`. Like `plan.changed` it hears
 * this process's writes. A 2.78 client drops it as a method it does not know.
 */
export const TriggersChangedParamsSchema = z.object({
  subscriptionId: z.string(),
  bindingId: z.string().min(1),
  kind: z.enum(["binding", "source", "lane", "effect"]),
  /** `lane` and `effect`: the pull request. */
  prNumber: z.number().int().positive().optional(),
  /** `lane` and `effect`: the batch, when the change concerns one. */
  batchId: z.string().optional(),
  /** `effect`: the effect. */
  effectId: z.string().optional(),
  /** When the change was made, by the daemon's clock. Not a cursor. */
  at: z.string(),
});
export type TriggersChangedParams = z.infer<typeof TriggersChangedParamsSchema>;

/**
 * `dashboard.invalidated` (#2007, protocol 2.94; experimental flag `daemon-dashboard`) is the one
 * method here no `subscribe` produces. A caller hears it after `dashboard.watch`, or a browser
 * session on the dashboard's event stream, and it carries no `subscriptionId`: dashboard.ts has
 * its params and its rules. Naming it in `subscribe.methods` is accepted and sends nothing.
 *
 * `coordinator.relay.call` (#1903, protocol 2.90; incubating flag `coordinator`) is likewise never a
 * subscription's: the coordinator's daemon sends it only on the connection that offered an app relay
 * (`coordinator.relay.offer`), and no store-wide or run subscription ever carries it (the guard
 * withholds it). coordinator-relay.ts has its params and its rules.
 *
 * `dashboard.signin.changed` (#2018, protocol 2.106; experimental flag `daemon-dashboard`) is an
 * ordinary store-wide push: the waiting approve-in-app sign-ins changed, so re-read
 * `dashboard.signin.pending`. Only to a subscriber holding `config.read`, only by a daemon that
 * answers that read, and never a code. dashboard-signin.ts has its params.
 */

/**
 * `ui.changed` - one of the subscriber's own agent-designed views changed (2.141, #1967; behind
 * the incubating `agent-ui` flag, so only a daemon with the flag on sends it).
 *
 * Store-wide subscriptions only, and only to a subscriber holding `ui.read`, for a view that
 * subscriber owns: a change to another principal's view is not told to them at all. It names the
 * view and the last sequence number of its journal (`seq` on the view's summary) and carries no
 * title, spec or note. There is nothing to replay: a client re-reads `ui.views.list`, where a
 * deleted view is simply absent. Like `plan.changed` it hears this process's writes. A 2.140
 * client drops it as a method it does not know.
 */
export const UiChangedParamsSchema = z.object({
  subscriptionId: z.string(),
  viewId: z.string(),
  /** The view journal's last sequence number after the change. Not a resume cursor. */
  seq: z.number().int().nonnegative(),
  /** When the change was made, by the daemon's clock. */
  at: z.string(),
});
export type UiChangedParams = z.infer<typeof UiChangedParamsSchema>;

/**
 * `evals.changed` - an experiment changed: a trial started, finished or was graded, or the
 * experiment started, ended, or was held or picked up again (2.176, #2474; behind the incubating
 * `evals` flag, so only a daemon with the flag on sends it).
 *
 * Store-wide subscriptions only, and only to a subscriber holding `runs.read` who may see the
 * experiment. It carries its id and nothing of what changed; a client re-reads
 * `evals.experiments.get`. Several changes close together come as one frame. It hears this daemon's
 * writes, not another process's. A 2.175 client drops it as a method it does not know.
 */
export const EvalsChangedParamsSchema = z.object({
  subscriptionId: z.string(),
  experimentId: z.string(),
  /** When the change was made, by the daemon's clock. Not a cursor. */
  at: z.string(),
});
export type EvalsChangedParams = z.infer<typeof EvalsChangedParamsSchema>;

/** Each notification method's params schema, so a client can validate one it routed by name. */
export const NOTIFICATION_PARAMS = {
  [RUN_CHANGED]: RunChangedParamsSchema,
  [STEP_CHANGED]: StepChangedParamsSchema,
  [AGENT_UPDATE]: AgentUpdateParamsSchema,
  [INPUT_OPENED]: InputOpenedParamsSchema,
  [INPUT_ANSWERED]: InputAnsweredParamsSchema,
  [INPUT_INVALIDATED]: InputInvalidatedParamsSchema,
  [EVENT_APPENDED]: EventAppendedParamsSchema,
  [AGENT_CHANGED]: AgentChangedParamsSchema,
  [WORKFLOWS_CHANGED]: WorkflowsChangedParamsSchema,
  [CONFIG_CHANGED]: ConfigChangedParamsSchema,
  [PLAN_CHANGED]: PlanChangedParamsSchema,
  [MEMORY_CHANGED]: MemoryChangedParamsSchema,
  [PEERS_CHANGED]: PeersChangedParamsSchema,
  [COORDINATOR_CHANGED]: CoordinatorChangedParamsSchema,
  [COORDINATOR_UPDATE]: CoordinatorUpdateParamsSchema,
  [TRIGGERS_CHANGED]: TriggersChangedParamsSchema,
  [HOOKS_CHANGED]: HooksChangedParamsSchema,
  [DASHBOARD_INVALIDATED]: DashboardInvalidatedParamsSchema,
  [DASHBOARD_SIGNIN_CHANGED]: DashboardSignInChangedParamsSchema,
  [COORDINATOR_RELAY_CALL]: CoordinatorRelayCallParamsSchema,
  [UI_CHANGED]: UiChangedParamsSchema,
  [EVALS_CHANGED]: EvalsChangedParamsSchema,
} as const satisfies Record<NotificationMethod, z.ZodType>;

/** Method name to params type, for a client that switches on the method. */
export interface NotificationParamsByMethod {
  "run.changed": RunChangedParams;
  "step.changed": StepChangedParams;
  "agent.update": AgentUpdateParams;
  "input.opened": InputOpenedParams;
  "input.answered": InputAnsweredParams;
  "input.invalidated": InputInvalidatedParams;
  "event.appended": EventAppendedParams;
  "agent.changed": AgentChangedParams;
  "workflows.changed": WorkflowsChangedParams;
  "config.changed": ConfigChangedParams;
  "plan.changed": PlanChangedParams;
  "memory.changed": MemoryChangedParams;
  "peers.changed": PeersChangedParams;
  "coordinator.changed": CoordinatorChangedParams;
  "coordinator.update": CoordinatorUpdateParams;
  "triggers.changed": TriggersChangedParams;
  "hooks.changed": HooksChangedParams;
  "dashboard.invalidated": DashboardInvalidatedParams;
  "dashboard.signin.changed": DashboardSignInChangedParams;
  "coordinator.relay.call": CoordinatorRelayCallParams;
  "ui.changed": UiChangedParams;
  "evals.changed": EvalsChangedParams;
}

/** A parsed notification: a discriminated union, so `switch (n.method)` narrows `n.params`. */
export type DaemonNotification = {
  [M in NotificationMethod]: { method: M; params: NotificationParamsByMethod[M] };
}[NotificationMethod];

/**
 * Validate one notification envelope into the union above, or `undefined` when it is not a
 * notification this version knows. Unknown is not an error: a newer daemon may push a method
 * this client has never heard of, and dropping it is the compatible thing to do.
 */
export function parseNotification(message: { method: string; params?: unknown }): DaemonNotification | undefined {
  const method = NotificationMethodSchema.safeParse(message.method);
  if (!method.success) return undefined;
  const params = NOTIFICATION_PARAMS[method.data].safeParse(message.params);
  if (!params.success) return undefined;
  // The table maps each method to exactly its own schema (`satisfies` above pins that), but
  // an indexed lookup keyed by a union widens the result back to the union of all of them.
  return { method: method.data, params: params.data } as DaemonNotification;
}

/**
 * `subscribe` - start a push stream on this connection. HTTP has nowhere to push to, so this
 * method only exists over the WebSocket endpoint; the daemon refuses it on `/rpc`.
 */
export const SubscribeParamsSchema = z
  .object({
    /** Only this run. Absent: every run in the store, children included. */
    runId: z.string().min(1).optional(),
    /** Only these notification methods. Absent or empty: all of them. */
    methods: z.array(NotificationMethodSchema).optional(),
    /**
     * Resume: replay from `since + 1` before the live stream takes over. A sequence number is
     * per-run, so this needs a `runId` - a store-wide subscription has no single cursor.
     */
    since: z.number().int().nonnegative().optional(),
    /**
     * Protocol 2.5: the protocol this client reads events in. `event.appended` frames for
     * event types added after it are not sent (`EVENT_TYPES_SINCE`); absent means 2.0.
     */
    protocol: ProtocolVersionSchema.optional(),
  })
  .refine((p) => p.since === undefined || p.runId !== undefined, {
    message: "'since' needs a 'runId': a cursor is a sequence number within one run",
  });
export type SubscribeParams = z.infer<typeof SubscribeParamsSchema>;

export const SubscribeResultSchema = z.object({
  /** Pass to `unsubscribe`; every notification of this stream carries it. */
  subscriptionId: z.string(),
  /** How many notifications the replay sent before the live stream took over. */
  replayed: z.number().int().nonnegative(),
});
export type SubscribeResult = z.infer<typeof SubscribeResultSchema>;

export const UnsubscribeParamsSchema = z.object({ subscriptionId: z.string().min(1) });
export type UnsubscribeParams = z.infer<typeof UnsubscribeParamsSchema>;

export const UnsubscribeResultSchema = z.object({
  /** False when the id was not a live subscription - unsubscribing twice is not an error. */
  stopped: z.boolean(),
});
export type UnsubscribeResult = z.infer<typeof UnsubscribeResultSchema>;
