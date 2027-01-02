/**
 * What `orrery serve` gives `triggers.setEnabled` and `triggers.settleEffect` (#454, #1852; experimental flag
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
 * - **The credential is checked again at the mutation.** Right before the engine aborts a run or
 *   writes its cancellation, and before each child of a parked run, the binding is read again and
 *   must still name the same credential, and that credential must still be good. Revoking or
 *   replacing it stops a cancel already under way.
 * - **`cancelled` is confirmed, not assumed.** Only a run whose own record says this principal
 *   cancelled it is answered so. One that ended without it, before or during the cancel, is
 *   `run-ended`; one asked to stop that has not within `confirmMs` is `cancel-requested`.
 *
 * - **Settling an effect** is the pipeline's (`FeedbackPipeline.settleEffect`), attached once it runs; until
 *   then, or with no pipeline in this process, it is refused.
 *
 * The lane is not written here: the recovery and publishing sweeps, which run for a paused binding
 * too, see the cancelled run and hold its lane.
 */
import { setTimeout as delay } from "node:timers/promises";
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
import type { FeedbackPipeline } from "./feedback-pipeline.js";
import type { FeedbackReads } from "./feedback-reads.js";

export interface FeedbackControlWiring {
  workspaceId: string;
  bindings: Pick<FeedbackBindingStore, "get" | "update">;
  credentials: Pick<CredentialStore, "current">;
  orchestrator: Orchestrator;
  /** The trigger reads over the same stores: the runs a binding holds, and who hears of a change. */
  reads: Pick<FeedbackReads, "heldRuns" | "changed">;
  now?: () => Date;
  /** How long one call waits for the runs it asked to stop to end. Default 5 seconds. */
  confirmMs?: number;
}

/** Thrown at the mutation boundary: the trigger's credential is no longer the one the cancel began with. */
class PrincipalRevoked extends Error {}

const CONFIRM_POLL_MS = 50;

/** The control source, with the seam the running pipeline fills in once it starts. */
export interface FeedbackControl extends TriggersControlSource {
  attachSettle: (settle: FeedbackPipeline["settleEffect"]) => void;
}

const ENDED: ReadonlySet<string> = new Set(["completed", "failed", "cancelled"]);

export function feedbackControl(wiring: FeedbackControlWiring): FeedbackControl {
  let settle: FeedbackPipeline["settleEffect"] | undefined;
  const { bindings, orchestrator, reads, workspaceId } = wiring;
  const now = wiring.now ?? (() => new Date());
  const resolver = orchestratorResolver(orchestrator);
  const ended = async (runId: string) => ENDED.has((await orchestrator.getSummary(runId)).status);

  /** Refuses unless the stored binding still names `principal` and its credential is still good. */
  const reauthorize = async ({ bindingId }: FeedbackBinding, principal: NonNullable<FeedbackBinding["principal"]>) => {
    const stored = await bindings.get(bindingId);
    // The credential last: nothing is awaited between reading it and the engine's own write.
    if (
      stored?.principal?.id !== principal.id ||
      stored.principal.credentialId !== principal.credentialId ||
      !resolveTriggerPrincipal(wiring.credentials, stored).ok
    )
      throw new PrincipalRevoked();
  };

  /** Ask one run to stop as `binding`'s principal; the reason when it was not asked. */
  const requestCancel = async (binding: FeedbackBinding, runId: string): Promise<string | undefined> => {
    const { principal } = binding;
    if (!principal || !resolveTriggerPrincipal(wiring.credentials, binding).ok) return "principal-revoked";
    try {
      if ((await resolver.run(runId))?.startedBy !== principal.id) return "run-not-owned";
      if (await ended(runId)) return "run-ended";
      await orchestrator.cancel(
        runId,
        "cancelled when its feedback trigger was paused",
        { principalId: principal.id, credentialId: principal.credentialId },
        { beforeCancel: () => reauthorize(binding, principal) },
      );
      return undefined;
    } catch (error) {
      if (error instanceof PrincipalRevoked) return "principal-revoked";
      return error instanceof OrreryError && error.code === "RUN_LEASED" ? "run-leased-elsewhere" : "cancel-failed";
    }
  };

  /** What became of a run asked to stop, from its own record; `undefined` once it is cancelled. */
  const confirmCancel = async (binding: FeedbackBinding, runId: string, deadline: number) => {
    try {
      while (!(await ended(runId))) {
        if (Date.now() >= deadline) return "cancel-requested";
        await delay(CONFIRM_POLL_MS);
      }
      const cancelledByUs = (await orchestrator.events(runId)).some(
        (event) => event.type === "run.cancelled" && event.payload.actor?.principalId === binding.principal?.id,
      );
      return cancelledByUs ? undefined : "run-ended";
    } catch {
      // Asked, and its record cannot be read: nothing more is known.
      return "cancel-requested";
    }
  };

  return {
    attachSettle: (attached) => void (settle = attached),
    settleEffect: async (binding, request) => {
      if (!settle)
        throw new OrreryError("NOT_SUPPORTED", "this daemon is not running its feedback triggers", {
          bindingId: binding.bindingId,
        });
      return settle(binding.repositoryId, request);
    },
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
      // Every run is asked before any is waited for, so one that is slow to stop delays no other.
      const refused = new Map<string, string>();
      for (const runId of runIds) {
        const reason = await requestCancel(binding, runId);
        if (reason !== undefined) refused.set(runId, reason);
      }
      const deadline = Date.now() + (wiring.confirmMs ?? 5_000);
      for (const runId of runIds) {
        const reason = refused.get(runId) ?? (await confirmCancel(binding, runId, deadline));
        if (reason === undefined) outcome.cancelled.push(runId);
        else outcome.notCancelled.push({ runId, reason });
      }
      return outcome;
    },
  };
}
