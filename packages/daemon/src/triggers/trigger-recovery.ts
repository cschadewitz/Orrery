/**
 * The daemon side of the feedback recovery sweep (#452, #454; experimental flag
 * `feedback-triggers`, #1852): receipt inspection, key fencing and run state, each in process and
 * as the binding's trigger principal (`triggerAuthority`), never as the daemon or an operator.
 *
 * - `inspect` finds the admission under the intent's key and reconciles it (the original
 *   admission only: it can finish creating the reserved run, never another one). Nothing under
 *   the key is `absent`.
 * - `fence` claims the key so no admission under it can ever start a run, or answers the one that
 *   already did.
 * - `runState` reads the run: ended (completed, failed, cancelled); active (waiting or paused on
 *   purpose, or held by a live interpreter lease); admitted and never attached (it is handed to
 *   reconciliation, which drives it, and counts as active); otherwise interrupted. Anything it
 *   cannot read is `unknown`, which leaves the lane as it is.
 */
import type { FeedbackBinding, FeedbackDispatchIntent } from "@orrery/core";
import {
  readAdmissionExecutionStatus,
  runLeaseResource,
  type FeedbackAdmissionAnswer,
  type FeedbackRecoveryDeps,
  type Orchestrator,
} from "@orrery/engine";
import { lapsed } from "@orrery/store";
import type { AdmissionRetryModel } from "../admission-retry.js";
import { triggerAdmissionAnswer, triggerAuthority, type TriggerAdmissionOptions } from "./trigger-admission.js";

export interface TriggerRecoveryOptions extends Pick<
  TriggerAdmissionOptions,
  "workspaceId" | "credentials" | "bindings" | "authorizer"
> {
  admissions: Pick<AdmissionRetryModel, "find" | "reconcile" | "fence">;
  orchestrator: Pick<Orchestrator, "getSummary" | "stores">;
  /** The maintenance fence for reconciling, which can create the reserved run. */
  newAdmission?: () => void;
  now?: () => number;
}

const TERMINAL = new Set(["completed", "failed", "cancelled"]);
const WAITING = new Set(["waiting", "paused"]);

export function triggerRecovery(
  options: TriggerRecoveryOptions,
): Pick<FeedbackRecoveryDeps, "inspect" | "fence" | "runState"> {
  const now = options.now ?? Date.now;
  const reconcile = async (
    binding: FeedbackBinding,
    intent: FeedbackDispatchIntent,
    mode: "current" | "read",
  ): Promise<FeedbackAdmissionAnswer | { kind: "absent" }> => {
    const authority = triggerAuthority(options, binding, intent, mode);
    if (!authority.ok) return { kind: "refused", reason: authority.reason };
    const found = await options.admissions.find(intent.idempotencyKey, authority.authorities);
    if (found.state === "absent") return { kind: "absent" };
    return triggerAdmissionAnswer(
      await options.admissions.reconcile(found.operationId, authority.authorities, options.newAdmission),
    );
  };
  return {
    // Reconciling can finish creating the reserved run: only while the binding is enabled, as stored.
    inspect: (binding, intent) => reconcile(binding, intent, "current"),
    fence: async (binding, intent) => {
      // A fence can only stop a run: the stored binding need only still name the grant.
      const authority = triggerAuthority(options, binding, intent, "read");
      if (!authority.ok) return { kind: "refused", reason: authority.reason };
      const answer = await options.admissions.fence(
        intent.idempotencyKey,
        intent.command.workflowId,
        authority.authorities,
      );
      if (answer.state === "absent") throw new Error("a fence always answers a receipt");
      if (answer.state === "resolved" && (answer.result as { state?: string }).state === "fenced")
        return { kind: "fenced" };
      return triggerAdmissionAnswer(answer);
    },
    runState: async (binding, intent) => {
      const runId = intent.receipt?.runId;
      if (!runId) return "unknown";
      try {
        const { status } = await options.orchestrator.getSummary(runId);
        if (TERMINAL.has(status)) return "ended";
        if (WAITING.has(status)) return "active";
        const { stores } = options.orchestrator;
        const lease = await stores.leases.get(runLeaseResource(runId));
        if (lease && !lapsed(lease, now())) return "active";
        if ((await readAdmissionExecutionStatus(stores, runId)).state === "ready") {
          // Admitted and never driven: reconciling the admission hands it to execution.
          // A run admitted before a disable goes on (disable leaves running work).
          const answer = await reconcile(binding, intent, "read");
          return answer.kind === "accepted" ? "active" : "unknown";
        }
        return "interrupted";
      } catch {
        return "unknown";
      }
    },
  };
}
