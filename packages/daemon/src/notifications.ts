/**
 * Log event in, notification out. The one place that knows which `OrreryEvent` becomes which
 * of the six push methods in `@orrery/protocol`, and it is a pure function of the event, so it
 * can be tested without a socket, a store or a clock.
 *
 * Purity is the point, not a convenience. A notification derived from the event alone costs
 * nothing per event and can never disagree with the log; a notification that read the store
 * to enrich itself would turn one append into a projection, which is exactly the cost the
 * push channel exists to avoid. What that rules out is `stale` - a lapsed lease is the
 * absence of events, so no event stream can announce it, and a client that cares re-reads
 * `runs.list`. `@orrery/protocol`'s `subscriptions.ts` says the same thing from the wire side.
 *
 * `agent.update` events are *not* mapped here: they are coalesced over a 100 ms window by
 * `Subscription` (subscriptions.ts) and sent as one notification carrying many updates.
 * `event.appended` skips them for the same reason - the raw firehose would otherwise ship
 * every agent line twice.
 */
import type { OrreryEvent } from "@orrery/core";
import {
  EVENT_APPENDED,
  INPUT_ANSWERED,
  INPUT_OPENED,
  RUN_CHANGED,
  STEP_CHANGED,
  displayStatusForRun,
  displayStatusForStep,
  type DaemonNotification,
  type NotificationMethod,
  type PlanChangeKind,
} from "@orrery/protocol";

/** The engine run status each `run.*` event puts the run into. */
const RUN_STATUS = {
  "run.created": "created",
  "run.started": "running",
  "run.resumed": "running",
  "run.paused": "paused",
  "run.completed": "completed",
  "run.failed": "failed",
  "run.cancelled": "cancelled",
} as const;

/** The engine step status each `step.*` event puts the step into. */
const STEP_STATUS = {
  "step.scheduled": "scheduled",
  "step.started": "running",
  "step.waiting": "waiting",
  "step.completed": "completed",
  "step.failed": "failed",
  "step.cancelled": "cancelled",
  "step.skipped": "skipped",
} as const;

/** What every notification carries: where it came from and where in the log it sits. */
function base(event: OrreryEvent, subscriptionId: string) {
  return { subscriptionId, runId: event.runId, seq: event.seq, at: event.at };
}

/**
 * The folded notifications one event produces, in the order they should be sent. Most events
 * produce one (`event.appended`); a `run.*`, `step.*` or `human.*` event produces two, the
 * folded one first so a client that only listens for `step.changed` is never behind a client
 * that also tails the raw log.
 *
 * `agent.update` produces none - see the file header.
 */
export function notificationsFor(event: OrreryEvent, subscriptionId: string): DaemonNotification[] {
  const out: DaemonNotification[] = [];
  const at = base(event, subscriptionId);

  if (event.type in RUN_STATUS) {
    const status = RUN_STATUS[event.type as keyof typeof RUN_STATUS];
    const outcome = event.type === "run.completed" ? event.payload.outcome : undefined;
    const reason = event.type === "run.paused" || event.type === "run.cancelled" ? event.payload.reason : undefined;
    const error = event.type === "run.failed" ? event.payload.error : undefined;
    out.push({
      method: RUN_CHANGED,
      params: {
        ...at,
        status: displayStatusForRun({ status, ...(outcome ? { outcome } : {}) }),
        event: event.type,
        ...(outcome ? { outcome } : {}),
        ...(reason ? { reason } : {}),
        ...(error ? { error: { code: error.code, message: error.message } } : {}),
      },
    });
  } else if (event.type in STEP_STATUS) {
    const status = STEP_STATUS[event.type as keyof typeof STEP_STATUS];
    const waitingOn = event.type === "step.waiting" ? event.payload.on : undefined;
    const error = event.type === "step.failed" ? event.payload.error : undefined;
    // Only `step.scheduled` introduces the step; the rest name a step the client already has.
    const intro =
      event.type === "step.scheduled"
        ? {
            nodeId: event.payload.nodeId,
            nodeType: event.payload.nodeType,
            attempt: event.payload.attempt,
            ...(event.payload.iteration === undefined ? {} : { iteration: event.payload.iteration }),
          }
        : {};
    out.push({
      method: STEP_CHANGED,
      params: {
        ...at,
        stepRunId: (event.payload as { stepRunId: string }).stepRunId,
        status: displayStatusForStep({ status, ...(waitingOn ? { waitingOn } : {}) }),
        event: event.type,
        ...intro,
        ...(waitingOn ? { waitingOn } : {}),
        ...(event.type === "step.failed" ? { willRetry: event.payload.willRetry } : {}),
        ...(error ? { error: { code: error.code, message: error.message } } : {}),
      },
    });
  } else if ((event.type === "revision.recorded" || event.type === "continuation.recorded") && event.payload.decision) {
    out.push({
      method: INPUT_ANSWERED,
      params: {
        ...at,
        requestId: event.payload.decision.requestId,
        stepRunId: event.payload.decision.stepRunId,
        answer: event.payload.decision.answer,
      },
    });
  } else if (event.type === "human.requested") {
    out.push({
      method: INPUT_OPENED,
      params: {
        ...at,
        stepRunId: event.payload.stepRunId,
        requestId: event.payload.requestId,
        kind: event.payload.kind,
        question: event.payload.question,
        // The whole `GateOption` (protocol 1.4). `GateOptionSchema` has already read a
        // pre-#220 log's bare strings as `{ id: s, label: s }` by the time the event gets
        // here, so an old log pushes the same shape as a new one.
        options: event.payload.options,
        // Whose turn is held open (protocol 1.6, #248), straight off the event - which is
        // what keeps this function pure. `hostType` is deliberately not here: a host's
        // transport is configuration, so `inputs.list` resolves it from the registry rather
        // than a log freezing a stale copy. A workflow gate has no agent, and a permission
        // ask recorded before the field existed has none either; both send nothing.
        ...(event.payload.agent ? { agent: event.payload.agent } : {}),
      },
    });
  } else if (event.type === "human.answered") {
    out.push({
      method: INPUT_ANSWERED,
      params: {
        ...at,
        stepRunId: event.payload.stepRunId,
        requestId: event.payload.requestId,
        answer: event.payload.answer,
      },
    });
  } else if (event.type === "agent.update") {
    // Coalesced by the subscription, and deliberately absent from the raw stream too.
    return out;
  }

  out.push({ method: EVENT_APPENDED, params: { ...at, event } });
  return out;
}

/**
 * Which areas of the plan surface one journal entry made stale.
 *
 * A fold of the entry's `type` and nothing else - the same purity rule as `notificationsFor`,
 * and for a stronger reason here: the schedule is a projection of the whole plan, so a push
 * that computed one would make every plan write pay for every subscriber. A client is told
 * *what kind of thing* moved and re-reads the one list it is showing.
 *
 * It is deliberately coarse. Almost everything touches `schedule`, because almost everything
 * does: a work item's status, a dependency resolving, a risk being accepted and a decision
 * being made each change what may run now. `journal` is on every entry, since every entry is
 * one. An entry type this daemon does not know still yields `["journal"]` rather than nothing,
 * so a newer engine's event still wakes a timeline.
 */
export function planChangeKindsFor(type: string): PlanChangeKind[] {
  const kinds: PlanChangeKind[] = [];
  const add = (k: PlanChangeKind) => void (kinds.includes(k) || kinds.push(k));
  switch (type) {
    case "work-item.added":
    case "work-item.updated":
      add("items");
      add("schedule");
      break;
    case "dependency.added":
    case "dependency.resolved":
    case "dependency.bound":
      add("dependencies");
      add("schedule");
      break;
    case "risk.raised":
    case "risk.updated":
      add("risks");
      add("schedule");
      break;
    case "decision.opened":
    case "decision.updated":
    case "decision.resolved":
      add("decisions");
      add("schedule");
      break;
    case "schedule.computed":
      add("schedule");
      break;
    case "dispatch.started":
    case "dispatch.finished":
    case "dispatch.deferred":
      add("items");
      add("schedule");
      break;
    default:
      // `plan.created`, `plan.updated`, `request.linked`, `signals.rejected`, and anything a
      // newer engine writes: the journal moved and nothing else is claimed.
      break;
  }
  add("journal");
  return kinds;
}

/** Whether a subscription that asked for `methods` wants this one. Empty or absent: all of them. */
export function wants(methods: readonly NotificationMethod[] | undefined, method: NotificationMethod): boolean {
  return !methods?.length || methods.includes(method);
}
