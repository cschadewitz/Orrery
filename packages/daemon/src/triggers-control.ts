/**
 * `triggers.setEnabled` (#1852, protocol 2.81; experimental flag `feedback-triggers`): a person pauses
 * or resumes an enrolled repository from the app, as `orrery triggers disable` and `enable` do.
 *
 * - **At the revision the caller read.** The change is one compare-and-swap in the binding store at
 *   `params.revision`, under the CLI's rules (`setFeedbackBindingEnabled`): disabling stops intake
 *   and new admissions and leaves running work alone, an enrolling binding is refused, and so is
 *   any change to a suspended one (below). A binding that moved since the caller read it is
 *   refused with `REVISION_STALE` and nothing is written or cancelled, so a retry of an old request
 *   can never act on what a later revision admitted. Asking for the state the binding is already
 *   in, at its current revision, writes nothing.
 * - **A suspension is not a preference (#1994).** A suspended binding is waiting on its remediation
 *   (`orrery triggers enroll --update` re-verifies a changed profile). Pausing it would replace the
 *   suspension and its reason with `disabled`, and a later resume would skip the re-verification,
 *   so both directions are refused and the binding is left exactly as it was. It admits nothing
 *   while suspended in any case.
 * - **Cancel binds to the pause and the runs it held.** `cancel` (with `enabled: false` only) is
 *   refused before anything is written unless the daemon can both list and cancel a binding's runs.
 *   After the pause is durable at revision R, the runs the binding's lanes hold are read once: only
 *   runs a dispatch intent of this binding recorded, for a batch sealed at or before the revision the
 *   caller read. Then the binding is read again (the fence): unless it is still paused at R, nothing
 *   is cancelled and `REVISION_STALE` says so, because a resume may have admitted work the snapshot
 *   cannot tell apart. Otherwise exactly that snapshot is cancelled, as the binding's trigger
 *   principal, and never anything read later: a resume that lands while the cancel is in flight
 *   cannot have its new runs cancelled. A cancel that fails leaves the pause in place.
 *
 * `triggers.settleEffect` (#454, protocol 2.180) stops one push or comment left open for a person, for
 * the reason they were shown. The source runs it as the lanes' only writer: it reads that effect from
 * the provider once more first, never sending it, and an effect that read decides keeps that outcome.
 * It may wait for a cycle in progress, so the caller's `triggers.manage` is asked again, on the
 * credential as it stands then, when its turn comes, after the read and as the stop is written (`authorize`). What the read proved
 * stays recorded even if the caller is then refused. Works
 * on a paused or suspended binding too.
 *
 * Experimental, not a certified guard: an admission in flight when the pause lands (a lane still
 * `dispatched`) holds no run yet, so it is not in the snapshot; its run is admitted only if the
 * dispatcher re-checks the binding, which is the dispatch workstream's rule, not this method's.
 */
import { OrreryError, type FeedbackBinding, type FeedbackEffectOutcome } from "@orrery/core";
import type { FeedbackBindingStore } from "@orrery/store";
import type {
  TriggersSetEnabledParams,
  TriggersSetEnabledResult,
  TriggersSettleEffectParams,
  TriggersSettleEffectResult,
} from "@orrery/protocol";

/** The outcome of cancelling a binding's running work. */
export interface TriggerCancelOutcome {
  cancelled: string[];
  notCancelled: { runId: string; reason: string }[];
}

/** A run a lane of the binding holds, as the batch's dispatch intent recorded it. */
export interface TriggerHeldRun {
  runId: string;
  bindingId: string;
  batchId: string;
  /** The binding revision the batch was sealed under (`FeedbackBatch.bindingRevision`). */
  bindingRevision: number;
}

export interface TriggersControlSource {
  /** The binding store. */
  bindings: Pick<FeedbackBindingStore, "get" | "update">;
  /**
   * The runs the binding's lanes hold now: each lane's active batch whose dispatch intent recorded
   * an admitted run. Reads only. Absent: `cancel` is refused.
   */
  heldRuns?: (binding: FeedbackBinding) => Promise<readonly TriggerHeldRun[]>;
  /**
   * Cancel exactly `runIds`, as the binding's trigger principal, and no other run. Absent: `cancel`
   * is refused.
   */
  cancelRuns?: (binding: FeedbackBinding, runIds: readonly string[]) => Promise<TriggerCancelOutcome>;
  /**
   * Stop the open effect `effectId` of the binding, or say what a last read decided. Refuses with
   * `REVISION_STALE` when it is not open for `reason` any more, and with what `authorize` throws when
   * the caller may not do this any more, by the time the stop is written. Absent: the method is not
   * offered.
   */
  settleEffect?: (
    binding: FeedbackBinding,
    request: { effectId: string; reason: string; authorize: () => void },
  ) => Promise<{ by: "person" | "read"; outcome: FeedbackEffectOutcome }>;
}

export interface TriggersControl {
  setEnabled(params: TriggersSetEnabledParams): Promise<TriggersSetEnabledResult>;
  /** Present when the source can settle an effect. */
  settleEffect?: (params: TriggersSettleEffectParams, authorize: () => void) => Promise<TriggersSettleEffectResult>;
}

const notFound = (bindingId: string) =>
  new OrreryError("TRIGGER_NOT_FOUND", `no feedback trigger '${bindingId}' in this workspace`, { bindingId });

const refuse = (message: string, binding: FeedbackBinding) =>
  new OrreryError("CONFIG_INVALID", message, {
    bindingId: binding.bindingId,
    revision: binding.revision,
    state: binding.state,
  });

const stale = (message: string, binding: FeedbackBinding | undefined, bindingId: string) =>
  new OrreryError("REVISION_STALE", message, {
    bindingId,
    ...(binding ? { revision: binding.revision, state: binding.state } : {}),
  });

/**
 * The CLI's enable and disable rules (`setFeedbackBindingEnabled`), applied to the binding as the
 * store holds it at the caller's revision, inside the store's compare-and-swap. Throws to refuse.
 */
function transition(current: FeedbackBinding, enabled: boolean): FeedbackBinding {
  if (current.state === "enrolling")
    throw refuse(
      `${current.bindingId} is still enrolling (its baseline is not complete); ${enabled ? "it is enabled once the baseline is taken" : "unenroll it instead"}`,
      current,
    );
  if (current.state === "suspended")
    throw refuse(
      `${current.bindingId} is suspended (${current.reason ?? "unknown reason"}) and stays so until it is remediated; re-verify it with orrery triggers enroll --update ${current.bindingId}`,
      current,
    );
  const { reason: _reason, ...rest } = current;
  return { ...rest, state: enabled ? "enabled" : "disabled" };
}

export function triggersControl(source: TriggersControlSource): TriggersControl {
  const settle = source.settleEffect;
  return {
    ...(settle
      ? {
          async settleEffect({ bindingId, effectId, reason }, authorize) {
            const binding = await source.bindings.get(bindingId);
            if (!binding) throw notFound(bindingId);
            const { by, outcome } = await settle(binding, { effectId, reason, authorize });
            if (outcome.outcome === "uncertain")
              throw new OrreryError("REVISION_STALE", `effect ${effectId} is still open; read the trigger again`, {
                bindingId,
              });
            return {
              bindingId,
              effectId,
              settledBy: by,
              kind: outcome.kind,
              outcome: outcome.outcome,
              ...(outcome.reason !== undefined ? { reason: outcome.reason } : {}),
            };
          },
        }
      : {}),
    async setEnabled(params) {
      const { bindingId } = params;
      if (params.cancel && !(source.heldRuns && source.cancelRuns))
        throw new OrreryError("NOT_SUPPORTED", "this daemon cannot cancel a trigger's runs; pause without cancel", {
          bindingId,
        });
      const current = await source.bindings.get(bindingId);
      if (!current) throw notFound(bindingId);
      if (current.revision !== params.revision)
        throw stale(
          `${bindingId} is at revision ${current.revision}, not ${params.revision}; read it again`,
          current,
          bindingId,
        );
      const target = params.enabled ? "enabled" : "disabled";
      // The rules first, even for a no-op: a suspended binding answers as suspended, never as paused.
      if (current.state !== target) transition(current, params.enabled);
      const binding =
        current.state === target
          ? current
          : await source.bindings.update(bindingId, params.revision, (at) => transition(at, params.enabled));

      let outcome: TriggerCancelOutcome = { cancelled: [], notCancelled: [] };
      if (params.cancel && source.heldRuns && source.cancelRuns) {
        const held = await source.heldRuns(binding);
        const snapshot = [
          ...new Set(
            held
              .filter((run) => run.bindingId === bindingId && run.bindingRevision <= params.revision)
              .map((run) => run.runId),
          ),
        ];
        // The fence: the snapshot is the pause's only while the binding is still paused at its revision.
        const now = await source.bindings.get(bindingId);
        if (!now || now.revision !== binding.revision || now.state !== "disabled")
          throw stale(
            `${bindingId} changed while its runs were being read; it was paused at revision ${binding.revision} and nothing was cancelled; read it again`,
            now,
            bindingId,
          );
        if (snapshot.length) {
          const answered = await source.cancelRuns(binding, snapshot);
          // Only what was asked, and a run the canceller did not answer for is not cancelled.
          const cancelled = new Set(answered.cancelled.filter((runId) => snapshot.includes(runId)));
          const refused = new Map(
            answered.notCancelled
              .filter(({ runId }) => snapshot.includes(runId) && !cancelled.has(runId))
              .map(({ runId, reason }) => [runId, reason]),
          );
          outcome = {
            cancelled: snapshot.filter((runId) => cancelled.has(runId)),
            notCancelled: snapshot
              .filter((runId) => !cancelled.has(runId))
              .map((runId) => ({ runId, reason: refused.get(runId) ?? "not-answered" })),
          };
        }
      }
      return {
        bindingId: binding.bindingId,
        revision: binding.revision,
        state: binding.state,
        ...(binding.reason !== undefined ? { reason: binding.reason } : {}),
        cancelled: [...outcome.cancelled],
        notCancelled: outcome.notCancelled.map(({ runId, reason }) => ({ runId, reason })),
      };
    },
  };
}
