/**
 * `triggers.setEnabled` (#1852, protocol 2.81; incubating flag `feedback-triggers`): a person pauses
 * or resumes an enrolled repository from the app, as `orrery triggers disable` and `enable` do.
 *
 * The change is the binding store's (`setFeedbackBindingEnabled`, engine), so the rules are the
 * CLI's: disabling stops intake and new admissions and leaves running work alone; enabling needs a
 * complete baseline, and a binding suspended over its profile needs `orrery triggers enroll
 * --update` instead. The store writes durably under its revision check before this answers.
 *
 * `cancel` (with `enabled: false` only) also stops the runs the binding's lanes hold now, through
 * `cancelRuns`, which cancels as the binding's trigger principal. The binding is disabled first,
 * so no new run can be admitted while the cancel runs; a cancel that fails leaves it disabled and
 * the error is answered, and asking again is safe (disable is then a no-op). A daemon given no
 * `cancelRuns` refuses `cancel` before it writes anything, rather than pausing without it.
 */
import { OrreryError, type FeedbackBinding } from "@orrery/core";
import { setFeedbackBindingEnabled } from "@orrery/engine";
import type { FeedbackBindingStore } from "@orrery/store";
import type { TriggersSetEnabledParams, TriggersSetEnabledResult } from "@orrery/protocol";

/** The outcome of cancelling a binding's running work. */
export interface TriggerCancelOutcome {
  cancelled: string[];
  notCancelled: { runId: string; reason: string }[];
}

export interface TriggersControlSource {
  /** The binding store; only `get` and `update` are used, through the engine's rules. */
  bindings: FeedbackBindingStore;
  /** Cancel the runs the binding's lanes hold now, as its trigger principal. Absent: `cancel` is refused. */
  cancelRuns?: (binding: FeedbackBinding) => Promise<TriggerCancelOutcome>;
}

export interface TriggersControl {
  setEnabled(params: TriggersSetEnabledParams): Promise<TriggersSetEnabledResult>;
}

export function triggersControl(source: TriggersControlSource): TriggersControl {
  return {
    async setEnabled(params) {
      if (params.cancel && !source.cancelRuns)
        throw new OrreryError("NOT_SUPPORTED", "this daemon cannot cancel a trigger's runs; pause without cancel", {
          bindingId: params.bindingId,
        });
      if (!(await source.bindings.get(params.bindingId)))
        throw new OrreryError("TRIGGER_NOT_FOUND", `no feedback trigger '${params.bindingId}' in this workspace`, {
          bindingId: params.bindingId,
        });
      const binding = await setFeedbackBindingEnabled(source.bindings, params.bindingId, params.enabled);
      const outcome: TriggerCancelOutcome =
        params.cancel && source.cancelRuns ? await source.cancelRuns(binding) : { cancelled: [], notCancelled: [] };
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
