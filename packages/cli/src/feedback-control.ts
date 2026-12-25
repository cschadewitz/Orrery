/**
 * What `orrery serve` gives `triggers.setEnabled` (#454, #1852; experimental flag
 * `feedback-triggers`), so a person can pause, resume, and pause and cancel a feedback trigger from
 * the app. The rules are the daemon's (`triggersControl`); this file supplies the stores and the
 * cancel.
 *
 * - **Bindings** are the workspace's own, in the store `orrery triggers` writes. One of another
 *   workspace is not found. Every change made here is announced (`triggers.changed`), so other
 *   windows read it again.
 * - **Cancel** acts as the binding's trigger principal: the credential the binding names must still
 *   be exactly the grant enrollment issued, and each run must have been started by that principal.
 *   Otherwise the run is left alone and the answer says why. Each run is cancelled as `runs.cancel`
 *   does, with the engine's own lease check, so a run another process drives is refused there.
 *   One run's refusal leaves the others to be cancelled.
 * - **A run that already ended** is not cancelled and says so (`run-ended`).
 *
 * The lane is not written here: the recovery and publishing sweeps, which run for a paused binding
 * too, see the cancelled run and hold its lane.
 */
import { OrreryError, type FeedbackBinding } from "@orrery/core";
import {
  orchestratorResolver,
  resolveTriggerPrincipal,
  type CredentialStore,
  type TriggerCancelOutcome,
  type TriggersControlSource,
} from "@orrery/daemon";
import type { Orchestrator } from "@orrery/engine";
import type { FeedbackBindingStore } from "@orrery/store";
import type { FeedbackReads } from "./feedback-reads.js";

export interface FeedbackControlWiring {
  workspaceId: string;
  bindings: Pick<FeedbackBindingStore, "get" | "update">;
  credentials: Pick<CredentialStore, "current">;
  orchestrator: Orchestrator;
  /** The trigger reads over the same stores: the runs a binding holds, and who hears of a change. */
  reads: Pick<FeedbackReads, "heldRuns" | "changed">;
  now?: () => Date;
}

const ENDED: ReadonlySet<string> = new Set(["completed", "failed", "cancelled"]);

export function feedbackControl(wiring: FeedbackControlWiring): TriggersControlSource {
  const { bindings, orchestrator, reads, workspaceId } = wiring;
  const now = wiring.now ?? (() => new Date());
  const resolver = orchestratorResolver(orchestrator);
  const ended = async (runId: string) => ENDED.has((await orchestrator.getSummary(runId)).status);

  /** Cancel one run as `binding`'s principal; the reason when it was not. */
  const cancelRun = async (binding: FeedbackBinding, runId: string): Promise<string | undefined> => {
    const { principal } = binding;
    if (!principal || !resolveTriggerPrincipal(wiring.credentials, binding).ok) return "principal-revoked";
    try {
      if ((await resolver.run(runId))?.startedBy !== principal.id) return "run-not-owned";
      if (await ended(runId)) return "run-ended";
      await orchestrator.cancel(runId, "cancelled when its feedback trigger was paused", {
        principalId: principal.id,
        credentialId: principal.credentialId,
      });
      return undefined;
    } catch (error) {
      return error instanceof OrreryError && error.code === "RUN_LEASED" ? "run-leased-elsewhere" : "cancel-failed";
    }
  };

  return {
    bindings: {
      get: async (bindingId) => {
        const binding = await bindings.get(bindingId);
        return binding?.workspaceId === workspaceId ? binding : undefined;
      },
      update: async (bindingId, expectedRevision, change) => {
        const updated = await bindings.update(bindingId, expectedRevision, (current) => {
          if (current.workspaceId !== workspaceId)
            throw new OrreryError("TRIGGER_NOT_FOUND", `no feedback trigger '${bindingId}' in this workspace`, {
              bindingId,
            });
          return change(current);
        });
        reads.changed({ bindingId, kind: "binding", at: now().toISOString() });
        return updated;
      },
    },
    heldRuns: async (binding) => {
      const running = [];
      for (const run of await reads.heldRuns(binding)) {
        // A lane keeps its batch while its ended run is published: there is nothing left to cancel.
        // One that cannot be read stays, so the answer names it.
        if (!(await ended(run.runId).catch(() => false))) running.push(run);
      }
      return running;
    },
    cancelRuns: async (binding, runIds) => {
      const outcome: TriggerCancelOutcome = { cancelled: [], notCancelled: [] };
      for (const runId of runIds) {
        const reason = await cancelRun(binding, runId);
        if (reason === undefined) outcome.cancelled.push(runId);
        else outcome.notCancelled.push({ runId, reason });
      }
      return outcome;
    },
  };
}
