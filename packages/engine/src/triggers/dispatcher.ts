/**
 * The feedback dispatcher (#452; incubating flag `feedback-triggers`, #1852): admits one run per
 * sealed batch through the existing direct admission, as the binding's trigger principal.
 * Design: docs/feedback-triggers.md, "Dispatch through existing admission".
 *
 * For a sealed batch, in order:
 *
 * 1. **Checks.** The binding is enabled, names this lane's repository and workspace, and has a
 *    trigger principal that still holds its grant (else the binding is suspended,
 *    `principal-revoked`); its profile digest is current (else suspended, `profile-changed`). The
 *    pull request is read again: one that is no longer eligible, or whose head is no longer the
 *    batch's, supersedes the batch (its events return to the lane, to seal again).
 * 2. **Intent.** The exact command (workflow, expected revision, the head branch as a full ref,
 *    the head the batch was verified against as the expected object, and vars that carry only the
 *    batch id and provider ids) and an idempotency key derived from the batch id are stored and
 *    synced (`FeedbackLaneStore.putIntent`), then the lane moves `sealed` to `dispatched` by
 *    compare-and-swap. Of two dispatchers on one sealed lane, one wins that write; the other
 *    calls nothing.
 * 3. **Admission.** The injected `admit` calls admission in process; the receipt (operation,
 *    admission and run ids) is recorded on the intent and the lane moves to `running`.
 *
 * A `dispatched` lane is replayed: the stored intent, never a rebuilt one, so a lost response or a
 * restart gets the original admission back, and a command that changed under the key is
 * `RETRY_CONFLICT` and no run (the lane holds, `retry-conflict`). An answer that is not known
 * (an error, an admission still in progress) leaves the lane `dispatched` for the next pass; an
 * admission that needs reconciling leaves it `uncertain` (`admission-uncertain`) for the recovery
 * sweep. No timeout frees a lane. A disabled binding's dispatched lane is not replayed.
 */
import {
  FEEDBACK_RECORD_VERSION,
  OrreryError,
  type Clock,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackDispatchIntent,
  type FeedbackLane,
  type FeedbackLaneKey,
  type FeedbackReasonCode,
} from "@orrery/core";
import type { FeedbackLaneStore, FeedbackLaneWriter } from "@orrery/store";
import { supersedeFeedbackBatch } from "./batcher.js";

/** The idempotency key of a batch's admission: derived from the batch id, nothing else. */
export function feedbackIdempotencyKey(batchId: string): string {
  return `feedback.${batchId}`;
}

/** The pull request as the provider says it is now. */
export type FeedbackPullRequestNow =
  { eligible: false; reason: FeedbackReasonCode } | { eligible: true; headSha: string; headBranch: string };

/** What in-process admission answered for an intent. */
export type FeedbackAdmissionAnswer =
  | { kind: "accepted"; operationId: string; admissionId: string; runId: string }
  /** Not known yet (an admission under the key still in progress): ask again. */
  | { kind: "pending"; operationId?: string }
  /** Claimed, and incomplete: only reconciling the original admission can finish it. */
  | { kind: "reconcile"; operationId: string; admissionId: string; runId?: string }
  /**
   * No run under this key, finally: the ref moved (`head-moved`), the key holds another command
   * (`retry-conflict`), the trigger principal cannot act (`principal-revoked`, nothing was asked),
   * or admission refused before claiming the key (`admission-refused`).
   */
  | {
      kind: "refused";
      reason: "head-moved" | "retry-conflict" | "principal-revoked" | "admission-refused";
      operationId?: string;
      admissionId?: string;
    };

export interface FeedbackDispatcherDeps {
  lanes: FeedbackLaneStore;
  clock: Clock;
  writer: FeedbackLaneWriter;
  /** Read the lane's pull request again, from the provider. */
  pullRequest(binding: FeedbackBinding, key: FeedbackLaneKey): Promise<FeedbackPullRequestNow>;
  /** Whether the binding's trigger principal still holds exactly its grant. */
  principalCurrent(binding: FeedbackBinding): Promise<boolean>;
  /** Whether the binding's profile digest is still current (`feedbackProfileCurrent`). */
  profileCurrent(binding: FeedbackBinding): Promise<boolean>;
  /** The binding's workflow revision now, or `undefined` when it is not loaded. */
  workflowRevision(binding: FeedbackBinding): Promise<string | undefined>;
  /** Suspend the binding: it fails closed until a person acts. */
  suspend(binding: FeedbackBinding, reason: FeedbackReasonCode): Promise<void>;
  /** Admit the intent's command in process, as its principal, under its key. */
  admit(binding: FeedbackBinding, intent: FeedbackDispatchIntent): Promise<FeedbackAdmissionAnswer>;
}

export type FeedbackDispatchOutcome =
  | { kind: "running"; batchId: string; operationId: string; runId: string }
  | { kind: "superseded"; batchId: string; reason: FeedbackReasonCode }
  | { kind: "held"; batchId: string; reason: FeedbackReasonCode }
  | { kind: "uncertain"; batchId: string; reason: FeedbackReasonCode }
  | { kind: "suspended"; reason: FeedbackReasonCode }
  /** Asked, and not answered yet: the lane stays `dispatched` and the next pass asks again. */
  | { kind: "pending"; batchId: string }
  /** Nothing to do now (no sealed or dispatched batch, a disabled binding, or another writer won). */
  | { kind: "waiting" };

const isStale = (error: unknown) => error instanceof OrreryError && error.code === "REVISION_STALE";

export class FeedbackDispatcher {
  constructor(private readonly deps: FeedbackDispatcherDeps) {}

  /** Write `next` over `lane` (read at its generation), under the writer's fence. */
  private write(lane: FeedbackLane, next: FeedbackLane): Promise<FeedbackLane> {
    return this.deps.lanes.write(
      { ...next, generation: lane.generation + 1, fence: this.deps.writer.fence },
      lane.generation,
      this.deps.writer,
    );
  }

  /** Dispatch `key`'s sealed batch, or replay its dispatched one. */
  async dispatch(binding: FeedbackBinding, key: FeedbackLaneKey): Promise<FeedbackDispatchOutcome> {
    const lane = await this.deps.lanes.get(key);
    if (!lane || (lane.state !== "sealed" && lane.state !== "dispatched") || binding.state !== "enabled")
      return { kind: "waiting" };
    if (
      key.workspaceId !== binding.workspaceId ||
      key.repositoryId !== binding.repositoryId ||
      binding.principal === undefined
    ) {
      await this.deps.suspend(binding, binding.principal === undefined ? "principal-revoked" : "repository-mismatch");
      return {
        kind: "suspended",
        reason: binding.principal === undefined ? "principal-revoked" : "repository-mismatch",
      };
    }
    const batch = await this.deps.lanes.getBatch(lane.activeBatchId!);
    if (!batch) throw new OrreryError("CONFIG_INVALID", `lane batch ${lane.activeBatchId} is not stored`);
    if (lane.state === "dispatched") {
      const intent = await this.deps.lanes.getIntent(batch.batchId);
      if (!intent) throw new OrreryError("CONFIG_INVALID", `dispatched batch ${batch.batchId} has no intent`);
      return this.admit(binding, lane, batch, intent);
    }
    return this.dispatchSealed(binding, lane, batch);
  }

  private async dispatchSealed(
    binding: FeedbackBinding,
    lane: FeedbackLane,
    batch: FeedbackBatch,
  ): Promise<FeedbackDispatchOutcome> {
    const at = this.deps.clock.isoNow();
    if (!(await this.deps.principalCurrent(binding))) {
      await this.deps.suspend(binding, "principal-revoked");
      return { kind: "suspended", reason: "principal-revoked" };
    }
    if (!(await this.deps.profileCurrent(binding))) {
      await this.deps.suspend(binding, "profile-changed");
      return { kind: "suspended", reason: "profile-changed" };
    }
    const revision = await this.deps.workflowRevision(binding);
    if (revision === undefined) {
      await this.deps.suspend(binding, "profile-changed");
      return { kind: "suspended", reason: "profile-changed" };
    }
    // A batch sealed under another binding revision or profile seals again under this one.
    if (
      batch.bindingId !== binding.bindingId ||
      batch.bindingRevision !== binding.revision ||
      batch.profileDigest !== binding.profileDigest
    )
      return this.supersede(lane, batch, "binding-not-current", at);
    const pr = await this.deps.pullRequest(binding, lane.key);
    if (!pr.eligible) return this.supersede(lane, batch, pr.reason, at, true);
    if (pr.headSha !== batch.headSha) return this.supersede(lane, batch, "head-moved", at);

    // Stored and synced before the lane says it was dispatched, and before any call. A stored
    // intent (a crash before the lane moved) is the one used: a rebuilt one would conflict.
    const intent = await this.deps.lanes.putIntent(
      {
        v: FEEDBACK_RECORD_VERSION,
        batchId: batch.batchId,
        lane: lane.key,
        idempotencyKey: feedbackIdempotencyKey(batch.batchId),
        principalId: binding.principal!.id,
        command: {
          workflowId: binding.workflowId,
          expectedWorkflowRevision: revision,
          gitRef: `refs/heads/${pr.headBranch}`,
          expectedGitRefObject: batch.headSha,
          vars: { batchId: batch.batchId, repositoryId: lane.key.repositoryId, prNumber: lane.key.prNumber },
        },
        createdAt: at,
      },
      this.deps.writer,
    );
    let dispatched: FeedbackLane;
    try {
      dispatched = await this.write(lane, { ...lane, state: "dispatched", updatedAt: at });
    } catch (error) {
      // Another dispatcher moved the lane first: it makes the call, this one makes none.
      if (isStale(error)) return { kind: "waiting" };
      throw error;
    }
    return this.admit(binding, dispatched, batch, intent);
  }

  /** The batch's events back to the lane (and the lane held, for a pull request not eligible). */
  private async supersede(
    lane: FeedbackLane,
    batch: FeedbackBatch,
    reason: FeedbackReasonCode,
    at: string,
    hold = false,
  ): Promise<FeedbackDispatchOutcome> {
    const next = supersedeFeedbackBatch(lane, batch, at);
    await this.write(lane, hold ? { ...next, state: "held", reason } : next);
    return { kind: "superseded", batchId: batch.batchId, reason };
  }

  private async admit(
    binding: FeedbackBinding,
    lane: FeedbackLane,
    batch: FeedbackBatch,
    intent: FeedbackDispatchIntent,
  ): Promise<FeedbackDispatchOutcome> {
    let answer: FeedbackAdmissionAnswer;
    try {
      answer = await this.deps.admit(binding, intent);
    } catch {
      // Not known whether it was admitted: the lane stays dispatched and the same key asks again.
      return { kind: "pending", batchId: batch.batchId };
    }
    const at = this.deps.clock.isoNow();
    const { writer, lanes } = this.deps;
    const receipt = (operationId?: string, admissionId?: string, runId?: string) =>
      operationId === undefined
        ? Promise.resolve()
        : lanes.recordReceipt(
            batch.batchId,
            {
              operationId,
              ...(admissionId !== undefined ? { admissionId } : {}),
              ...(runId !== undefined ? { runId } : {}),
            },
            writer,
          );
    switch (answer.kind) {
      case "accepted":
        await receipt(answer.operationId, answer.admissionId, answer.runId);
        await this.write(lane, { ...lane, state: "running", updatedAt: at });
        return { kind: "running", batchId: batch.batchId, operationId: answer.operationId, runId: answer.runId };
      case "pending":
        await receipt(answer.operationId);
        return { kind: "pending", batchId: batch.batchId };
      case "reconcile":
        await receipt(answer.operationId, answer.admissionId, answer.runId);
        await this.write(lane, { ...lane, state: "uncertain", reason: "admission-uncertain", updatedAt: at });
        return { kind: "uncertain", batchId: batch.batchId, reason: "admission-uncertain" };
      case "refused":
        await receipt(answer.operationId, answer.admissionId);
        switch (answer.reason) {
          case "head-moved":
            return this.supersede(lane, batch, "head-moved", at);
          case "principal-revoked":
            // Nothing was asked now; an earlier ask under this key may have been answered. The
            // recovery sweep decides, under a principal that can look.
            await this.deps.suspend(binding, "principal-revoked");
            await this.write(lane, { ...lane, state: "uncertain", reason: "principal-revoked", updatedAt: at });
            return { kind: "uncertain", batchId: batch.batchId, reason: "principal-revoked" };
          case "retry-conflict":
          case "admission-refused":
            await this.write(lane, { ...lane, state: "held", reason: answer.reason, updatedAt: at });
            return { kind: "held", batchId: batch.batchId, reason: answer.reason };
        }
    }
  }

  /** One pass for a binding: every sealed or dispatched lane of its repository, in turn. */
  async pass(binding: FeedbackBinding): Promise<FeedbackDispatchOutcome[]> {
    if (binding.state !== "enabled") return [];
    const outcomes: FeedbackDispatchOutcome[] = [];
    for (const lane of await this.deps.lanes.list({
      workspaceId: binding.workspaceId,
      repositoryId: binding.repositoryId,
    })) {
      if (lane.state !== "sealed" && lane.state !== "dispatched") continue;
      const outcome = await this.dispatch(binding, lane.key);
      outcomes.push(outcome);
      if (outcome.kind === "suspended") break;
    }
    return outcomes;
  }
}
