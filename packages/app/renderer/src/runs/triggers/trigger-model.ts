/**
 * What the Runs surface's Triggers view (#1852, experimental flag `feedback-triggers`) says about a
 * binding, a lane, a batch and an effect, in a plain module with a plain test.
 *
 * Every sentence is built from what `triggers.list` and `triggers.get` sent: states, reason codes,
 * counts and times. Nothing is estimated (rule 12): a source with no complete scan says so, an
 * effect with no outcome is "not decided yet", never done, and a run is named only when the
 * dispatch receipt has its id.
 */
import type {
  TriggerBatchView,
  TriggerDetailView,
  TriggerEffectView,
  TriggerLaneView,
  TriggerSummaryView,
  TriggersSetEnabledResult,
  TriggersSettleEffectResult,
} from "@orrery/protocol";
import {
  INTAKE_READ_METHODS,
  TRIGGERS_GET_METHOD,
  TRIGGERS_LIST_METHOD,
  TRIGGERS_SET_ENABLED_METHOD,
  TRIGGERS_SETTLE_EFFECT_METHOD,
  triggerAttention,
} from "@orrery/protocol";
import { counted } from "../../ui/index.js";

/** What the daemon offers: the reads, pause, resume and cancel, the feedback it saw, and stopping an open effect. */
export function triggersSupport(methods: readonly string[]): {
  read: boolean;
  manage: boolean;
  inspect: boolean;
  settle: boolean;
} {
  const read = methods.includes(TRIGGERS_LIST_METHOD) && methods.includes(TRIGGERS_GET_METHOD);
  return {
    read,
    manage: read && methods.includes(TRIGGERS_SET_ENABLED_METHOD),
    inspect: read && INTAKE_READ_METHODS.every((method) => methods.includes(method)),
    settle: read && methods.includes(TRIGGERS_SETTLE_EFFECT_METHOD),
  };
}

/** Reason codes as words. A code this build does not know is shown as the daemon sent it. */
const REASON_WORDS: Readonly<Record<string, string>> = {
  "binding-disabled": "paused",
  "binding-suspended": "suspended",
  "scan-saturated": "over a scan bound",
  "repository-run-limit": "repository run limit reached",
  "daily-batch-limit": "daily batch limit reached",
  "round-limit": "round limit reached",
  "profile-changed": "execution profile changed",
  "profile-unsupported": "execution profile not accepted",
  "repository-mismatch": "repository no longer matches the fetch remote",
  "source-secret-unavailable": "source token unavailable",
  "publisher-secret-unavailable": "publish token unavailable",
  "principal-revoked": "trigger credential revoked",
  "baseline-incomplete": "baseline not complete",
  "head-moved": "pull request head moved",
  "admission-refused": "admission refused",
  "admission-uncertain": "admission outcome unknown",
  "retry-conflict": "admission conflict",
  "run-interrupted": "run interrupted",
  "no-candidate": "no commit to publish",
  "verify-failed": "verification failed",
  "candidate-mismatch": "commit is not the one verified",
  "protected-path": "touches a protected path",
  "protected-ref": "targets a protected branch",
  "diff-too-large": "change over the size bound",
  "secret-in-diff": "change holds a secret value",
  "binding-not-current": "binding changed since the run",
  "effect-uncertain": "publication outcome unknown",
  "provider-refused": "GitHub refused it",
  "settled-by-person": "stopped by a person, not confirmed",
};

/** A reason code as words, with the code itself kept for a person who searches for it. */
export function reasonText(reason: string): string {
  const words = REASON_WORDS[reason];
  return words ? `${words} (${reason})` : reason;
}

const BINDING_WORDS: Readonly<Record<TriggerSummaryView["state"], string>> = {
  enrolling: "Enrolling",
  enabled: "On",
  disabled: "Paused",
  suspended: "Suspended",
};

export function bindingStateText(view: Pick<TriggerSummaryView, "state" | "reason">): string {
  const word = BINDING_WORDS[view.state];
  return view.reason ? `${word}: ${reasonText(view.reason)}` : word;
}

const SOURCE_WORDS: Readonly<Record<TriggerSummaryView["source"]["state"], string>> = {
  unknown: "Not polled yet",
  healthy: "Polling",
  backoff: "Backing off",
  saturated: "Saturated",
  failing: "Failing",
};

export function sourceText(source: TriggerSummaryView["source"]): string {
  const word = SOURCE_WORDS[source.state];
  return source.reason ? `${word}: ${reasonText(source.reason)}` : word;
}

/** The intake counts as one line of counts. */
export function eventCountsText(events: TriggerSummaryView["events"]): string {
  return [
    counted(events.accepted, "accepted event"),
    `${events.suppressed} suppressed`,
    `${events.baseline} baseline`,
  ].join(" · ");
}

/** The source's drops and saturation, or nothing when there is neither. */
export function sourceCountsText(source: TriggerSummaryView["source"]): string | undefined {
  const parts = [
    ...(source.dropped ? [`${counted(source.dropped, "review")} from accounts not enrolled`] : []),
    ...(source.saturatedPrs ? [`${counted(source.saturatedPrs, "pull request")} over a scan bound`] : []),
  ];
  return parts.length ? parts.join(" · ") : undefined;
}

const LANE_ORDER: readonly TriggerLaneView["state"][] = [
  "uncertain",
  "held",
  "running",
  "publishing",
  "dispatched",
  "sealed",
  "accumulating",
  "idle",
];

export const LANE_WORDS: Readonly<Record<TriggerLaneView["state"], string>> = {
  idle: "Idle",
  accumulating: "Collecting feedback",
  sealed: "Batch sealed",
  dispatched: "Admitting",
  running: "Running",
  publishing: "Publishing",
  held: "Held",
  uncertain: "Uncertain",
};

/** The lanes by state as one line of counts, the ones that ask for a person first. */
export function laneCountsText(lanes: TriggerSummaryView["lanes"]): string {
  const parts = LANE_ORDER.filter((state) => lanes[state]).map(
    (state) => `${lanes[state]} ${LANE_WORDS[state].toLowerCase()}`,
  );
  return parts.length ? parts.join(" · ") : "No pull requests yet";
}

/** What asks for a person in a binding, or nothing. */
export function attentionText(view: Pick<TriggerSummaryView, "state" | "lanes">): string | undefined {
  const { suspended, held, uncertain } = triggerAttention(view);
  const parts = [
    ...(suspended ? ["suspended until you act"] : []),
    ...(held ? [`${counted(held, "lane")} held`] : []),
    ...(uncertain ? [`${counted(uncertain, "lane")} uncertain`] : []),
  ];
  return parts.length ? parts.join(" · ") : undefined;
}

export function laneText(lane: TriggerLaneView): string {
  return lane.reason ? `${LANE_WORDS[lane.state]}: ${reasonText(lane.reason)}` : LANE_WORDS[lane.state];
}

/** Where a batch's admission stands, from its dispatch receipt alone. */
export function dispatchText(batch: TriggerBatchView): string {
  if (!batch.dispatch) return "Not dispatched";
  if (batch.dispatch.runId) return "Run admitted";
  return batch.dispatch.operationId ? "Admission sent, answer not recorded yet" : "Admission intent recorded";
}

/** An effect's outcome, never "done" before it has one. */
export function effectText(effect: TriggerEffectView): string {
  const what = effect.kind === "push" ? "Push" : "Comment";
  if (!effect.outcome) return `${what}: not decided yet`;
  const outcome = effect.outcome;
  const word = { success: "published", failed: "failed", uncertain: "outcome unknown", held: "held" }[outcome.outcome];
  return outcome.reason ? `${what}: ${word}, ${reasonText(outcome.reason)}` : `${what}: ${word}`;
}

/**
 * Why an effect is left open for a person, or nothing: the lane still publishes its batch, carries
 * a reason (#2152), and the effect has no settled outcome. Sent back with a stop, so the daemon
 * refuses one for an effect that has moved on.
 */
export function openEffectReason(
  lane: Pick<TriggerLaneView, "state" | "reason" | "activeBatchId">,
  batch: Pick<TriggerBatchView, "batchId">,
  effect: TriggerEffectView,
): string | undefined {
  if (lane.state !== "publishing" || lane.activeBatchId !== batch.batchId) return undefined;
  return !effect.outcome || effect.outcome.outcome === "uncertain" ? lane.reason : undefined;
}

/** Where a person deals with an effect left open, for a place that cannot do it (Attention). */
export const OPEN_EFFECT_HINT = "Check the pull request on GitHub, then open it in Runs, Triggers.";

/** What stopping an open effect says before it is confirmed. */
export function stopOffer(effect: Pick<TriggerEffectView, "kind">): { label: string; consequence: string } {
  const what = effect.kind === "push" ? "push" : "comment";
  // The batch's summary comment is another effect: stopping its push does not stop that.
  const summary = effect.kind === "push" ? " Orrery can still post its summary comment." : "";
  return {
    label: `Stop trying this ${what}`,
    consequence: `Orrery records this ${what} as not confirmed and never sends it again. Check the pull request on GitHub first: it may already be there. The pull request can then take new feedback.${summary}`,
  };
}

/** What a stop did, from the daemon's answer alone: a last read of GitHub may have decided it first. */
export function stopReport({ settledBy, kind, outcome, reason }: TriggersSettleEffectResult): string {
  const what = kind === "push" ? "push" : "comment";
  if (settledBy === "person") return `Stopped. Orrery will not send this ${what} again.`;
  if (outcome === "success") return `Orrery found this ${what} on GitHub, so it is recorded as published.`;
  return `Orrery settled this ${what} first: ${reason ? reasonText(reason) : outcome}.`;
}

/**
 * Whether a binding can be paused, resumed, or neither, as a person sees it. A suspended binding is
 * neither: it waits on its remediation, which a pause would erase and a resume would skip, so the
 * daemon refuses both (#1994). An enrolling one is neither until its baseline is taken.
 */
export function pauseAction(view: Pick<TriggerSummaryView, "state">): "pause" | "resume" | undefined {
  if (view.state === "enabled") return "pause";
  if (view.state === "disabled") return "resume";
  return undefined;
}

/** Asking to cancel a binding's runs: the control, what confirming says, and what it does. */
export interface CancelOffer {
  label: string;
  confirm: string;
  consequence: string;
}

/**
 * The cancel a binding offers, only while a pull request's run is running. A binding that is on is
 * paused by it as well, because its next review would otherwise start another run; a paused one
 * still has the runs the pause left alone. A binding that can be neither paused nor resumed takes
 * no cancel either.
 */
export function cancelOffer(
  view: Pick<TriggerSummaryView, "state" | "lanes" | "repositoryName">,
): CancelOffer | undefined {
  const running = view.lanes.running ?? 0;
  const action = pauseAction(view);
  if (!running || !action) return undefined;
  const runs = counted(running, "run");
  const after = "A cancelled run cannot be continued, and its pull request is held until its next accepted review.";
  return action === "pause"
    ? {
        label: "Pause and cancel runs",
        confirm: "Confirm pause and cancel",
        consequence: `Pauses ${view.repositoryName} and cancels ${runs}. ${after}`,
      }
    : { label: "Cancel runs", confirm: "Confirm cancel", consequence: `Cancels ${runs}. ${after}` };
}

/** Why a run was not cancelled, as words. */
const NOT_CANCELLED_WORDS: Readonly<Record<string, string>> = {
  "principal-revoked": "the trigger's credential was revoked",
  "run-not-owned": "the trigger did not start it",
  "run-ended": "it had already ended",
  "run-leased-elsewhere": "another process is driving it",
  "cancel-requested": "it was asked to stop and has not finished stopping",
  "cancel-failed": "the daemon could not cancel it",
  "not-answered": "the daemon did not say whether it was cancelled",
};

/** What a pause with cancel did, from the daemon's answer alone. */
export function cancelReport({
  cancelled,
  notCancelled,
}: Pick<TriggersSetEnabledResult, "cancelled" | "notCancelled">): {
  message: string;
  failed: boolean;
} {
  const done = cancelled.length ? `Cancelled ${counted(cancelled.length, "run")}.` : "No run was cancelled.";
  if (!notCancelled.length) return { message: `Paused. ${done}`, failed: false };
  const why = [...new Set(notCancelled.map(({ reason }) => NOT_CANCELLED_WORDS[reason] ?? reason))].join("; ");
  return {
    message: `Paused. ${done} ${counted(notCancelled.length, "run")} not cancelled: ${why}.`,
    failed: notCancelled.some(({ reason }) => reason !== "run-ended" && reason !== "cancel-requested"),
  };
}

/**
 * The lanes of a binding that ask for a person, as `triggers.get` sent them: held or uncertain, or
 * publishing with an effect left open (the lane then carries a reason).
 */
export function attentionLanes(view: TriggerDetailView): TriggerLaneView[] {
  return view.laneViews.filter(
    (lane) =>
      lane.state === "held" ||
      lane.state === "uncertain" ||
      // An effect left open that will not settle on its own: the daemon names why (#2152).
      (lane.state === "publishing" && lane.reason !== undefined),
  );
}

/** The run of the batch a lane is working on, only when its dispatch receipt names one. */
export function activeRunId(lane: TriggerLaneView): string | undefined {
  if (lane.activeBatchId === undefined) return undefined;
  return lane.batches.find((batch) => batch.batchId === lane.activeBatchId)?.dispatch?.runId;
}

/**
 * What a person can do about a suspended binding. Never resume or pause from the app: the daemon
 * refuses both while it is suspended, so the cause is fixed on the daemon's machine.
 */
export function suspendedHint(view: Pick<TriggerSummaryView, "state" | "reason">): string {
  return view.reason === "profile-changed" || view.reason === "profile-unsupported"
    ? "Re-verify it on the daemon's machine with orrery triggers enroll --update."
    : "Fix the cause on the daemon's machine; it cannot be resumed from the app while suspended.";
}
