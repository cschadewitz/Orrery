/**
 * The feedback dispatcher (#452; experimental flag `feedback-triggers`, #1852): admits one run per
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
 * A `dispatched` lane is reconciled, not dispatched again: its stored intent is evidence of an
 * earlier decision, not authority for a new admission. The admission under the intent's key is
 * looked up read-only (`lookup`) first; whatever it finds is recorded, and nothing is asked. Only
 * when nothing is claimed under the key is a new admission considered, and then only after every
 * check the sealed path makes, against the binding as it reads now; an intent that no longer
 * matches what would be built now (another workflow revision, head, principal or binding
 * revision) supersedes the batch instead. An answer that is not known (an error, an admission
 * call still in progress) leaves the lane `dispatched` for the next pass. An admission that needs
 * reconciling leaves it `uncertain` (`admission-uncertain`) for the recovery sweep, and so does a
 * claim the lookup finds still in progress: no call of this dispatcher is asking under the key
 * (a pass awaits its own call), so only reconciling the claim, which the sweep does under the
 * claim's lock, can finish it (a daemon killed mid-admission leaves exactly that). No timeout
 * frees a lane. A disabled binding's dispatched lane is only looked up.
 *
 * **The effect boundary.** Every admission is asked with a `FeedbackDispatchBoundary`, which the
 * dispatcher checks just before the call and the admission adapter checks again at each of its
 * authorization steps: this writer still holds its lease (the writer's guard) and the lane is
 * still this batch's, dispatched, under no higher fence; the binding still exists, enabled, at the
 * revision the batch was sealed under; and its profile digest is still current. A dispatcher that
 * lost its lease, or a binding paused, revoked or changed between the durable intent and the
 * call, admits nothing. The writer must have a guard.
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
import type { FeedbackBindingStore, FeedbackLaneStore, FeedbackLaneWriter } from "@orrery/store";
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

/** Why the effect boundary refused (`FeedbackDispatchBoundary.check`). */
export type FeedbackBoundaryRefusal = "fenced" | "binding-not-current" | "profile-changed";

/**
 * Checked immediately before an admission call and by the adapter at each authorization step.
 * `check` throws `REVISION_STALE` with `details.reason` a `FeedbackBoundaryRefusal`.
 */
export interface FeedbackDispatchBoundary {
  /** The binding and revision the batch was sealed under: the only one it may run as. */
  readonly expected: { readonly bindingId: string; readonly revision: number };
  check(): Promise<void>;
}

export interface FeedbackDispatcherDeps {
  lanes: FeedbackLaneStore;
  clock: Clock;
  /** Must have a `guard` (the lease store's `withOwnership`). */
  writer: FeedbackLaneWriter;
  /** The bindings as they stand: every decision reads its binding here, not from the caller. */
  bindings: Pick<FeedbackBindingStore, "get">;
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
  /** The admission already under the intent's key, read only; `absent` when nothing is claimed. */
  lookup(
    binding: FeedbackBinding,
    intent: FeedbackDispatchIntent,
  ): Promise<FeedbackAdmissionAnswer | { kind: "absent" }>;
  /** Admit the intent's command in process, as its principal, under its key, within `boundary`. */
  admit(
    binding: FeedbackBinding,
    intent: FeedbackDispatchIntent,
    boundary: FeedbackDispatchBoundary,
  ): Promise<FeedbackAdmissionAnswer>;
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
const refusal = (reason: FeedbackBoundaryRefusal, message: string) =>
  new OrreryError("REVISION_STALE", message, { reason });
/** The boundary's refusal reason, when `error` is one. */
export function feedbackBoundaryRefusal(error: unknown): FeedbackBoundaryRefusal | undefined {
  if (!isStale(error)) return undefined;
  const reason = (error as OrreryError).details?.["reason"];
  return reason === "fenced" || reason === "binding-not-current" || reason === "profile-changed" ? reason : undefined;
}

/** The command an intent for `batch` would carry now. */
function intentCommand(binding: FeedbackBinding, batch: FeedbackBatch, revision: string, headBranch: string) {
  return {
    workflowId: binding.workflowId,
    expectedWorkflowRevision: revision,
    gitRef: `refs/heads/${headBranch}`,
    expectedGitRefObject: batch.headSha,
    vars: { batchId: batch.batchId, repositoryId: batch.lane.repositoryId, prNumber: batch.lane.prNumber },
  };
}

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

  /** The binding as stored now, when it is still `bindingId`. */
  private async current(bindingId: string): Promise<FeedbackBinding | undefined> {
    const now = await this.deps.bindings.get(bindingId);
    return now?.bindingId === bindingId ? now : undefined;
  }

  /** Dispatch `key`'s sealed batch, or reconcile its dispatched one. */
  async dispatch(given: FeedbackBinding, key: FeedbackLaneKey): Promise<FeedbackDispatchOutcome> {
    if (!this.deps.writer.guard)
      throw new OrreryError("CONFIG_INVALID", "the dispatcher admits only under its lease guard");
    const lane = await this.deps.lanes.get(key);
    if (!lane || (lane.state !== "sealed" && lane.state !== "dispatched")) return { kind: "waiting" };
    const binding = await this.current(given.bindingId);
    if (!binding) return { kind: "waiting" };
    const batch = await this.deps.lanes.getBatch(lane.activeBatchId!);
    if (!batch) throw new OrreryError("CONFIG_INVALID", `lane batch ${lane.activeBatchId} is not stored`);
    if (lane.state === "dispatched") {
      const intent = await this.deps.lanes.getIntent(batch.batchId);
      if (!intent) throw new OrreryError("CONFIG_INVALID", `dispatched batch ${batch.batchId} has no intent`);
      // Read only: what was claimed under the key settles the lane, and nothing is asked.
      let found: FeedbackAdmissionAnswer | { kind: "absent" };
      try {
        found = await this.deps.lookup(binding, intent);
      } catch {
        return { kind: "pending", batchId: batch.batchId };
      }
      if (found.kind === "pending") return this.unfinished(lane, batch, found.operationId);
      if (found.kind !== "absent") return this.settle(binding, lane, batch, found);
      if (binding.state !== "enabled") return { kind: "waiting" };
      // Nothing claimed: a new admission, under every check the sealed path makes.
      const gate = await this.gate(binding, key, lane, batch);
      if (gate.kind !== "ok") return gate.outcome;
      const now = intentCommand(binding, batch, gate.revision, gate.headBranch);
      if (intent.principalId !== binding.principal!.id || JSON.stringify(intent.command) !== JSON.stringify(now))
        return this.supersede(lane, batch, "binding-not-current", this.deps.clock.isoNow());
      return this.admit(binding, lane, batch, intent);
    }
    if (binding.state !== "enabled") return { kind: "waiting" };
    return this.dispatchSealed(binding, lane, batch);
  }

  /**
   * The checks before any new admission, on the binding as it reads now: it names this lane's
   * repository and workspace and a principal that still holds its grant, its profile is current,
   * the batch was sealed under its revision and profile, and the pull request is eligible with the
   * batch's head.
   */
  private async gate(
    binding: FeedbackBinding,
    key: FeedbackLaneKey,
    lane: FeedbackLane,
    batch: FeedbackBatch,
  ): Promise<
    { kind: "ok"; revision: string; headBranch: string } | { kind: "stop"; outcome: FeedbackDispatchOutcome }
  > {
    const stop = (outcome: FeedbackDispatchOutcome) => ({ kind: "stop" as const, outcome });
    const suspend = async (reason: FeedbackReasonCode) => {
      await this.deps.suspend(binding, reason);
      return stop({ kind: "suspended", reason });
    };
    const at = this.deps.clock.isoNow();
    if (key.workspaceId !== binding.workspaceId || key.repositoryId !== binding.repositoryId)
      return suspend("repository-mismatch");
    if (binding.principal === undefined || !(await this.deps.principalCurrent(binding)))
      return suspend("principal-revoked");
    if (!(await this.deps.profileCurrent(binding))) return suspend("profile-changed");
    const revision = await this.deps.workflowRevision(binding);
    if (revision === undefined) return suspend("profile-changed");
    // A batch sealed under another binding revision or profile seals again under this one.
    if (
      batch.bindingId !== binding.bindingId ||
      batch.bindingRevision !== binding.revision ||
      batch.profileDigest !== binding.profileDigest
    )
      return stop(await this.supersede(lane, batch, "binding-not-current", at));
    const pr = await this.deps.pullRequest(binding, lane.key);
    if (!pr.eligible) return stop(await this.supersede(lane, batch, pr.reason, at, true));
    if (pr.headSha !== batch.headSha) return stop(await this.supersede(lane, batch, "head-moved", at));
    return { kind: "ok", revision, headBranch: pr.headBranch };
  }

  private async dispatchSealed(
    binding: FeedbackBinding,
    lane: FeedbackLane,
    batch: FeedbackBatch,
  ): Promise<FeedbackDispatchOutcome> {
    const at = this.deps.clock.isoNow();
    const gate = await this.gate(binding, lane.key, lane, batch);
    if (gate.kind !== "ok") return gate.outcome;

    // Stored and synced before the lane says it was dispatched, and before any call. A stored
    // intent (a crash before the lane moved) is the one used: a rebuilt one would conflict.
    const intent = await this.deps.lanes.putIntent(
      {
        v: FEEDBACK_RECORD_VERSION,
        batchId: batch.batchId,
        lane: lane.key,
        idempotencyKey: feedbackIdempotencyKey(batch.batchId),
        principalId: binding.principal!.id,
        command: intentCommand(binding, batch, gate.revision, gate.headBranch),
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

  /** The effect boundary for `batch` on `lane` (see the module comment). */
  private boundary(lane: FeedbackLane, batch: FeedbackBatch): FeedbackDispatchBoundary {
    const { writer, lanes } = this.deps;
    const guard = writer.guard!;
    return {
      expected: { bindingId: batch.bindingId, revision: batch.bindingRevision },
      check: async () => {
        try {
          await guard(async () => {
            const now = await lanes.get(lane.key);
            if (!now || now.state !== "dispatched" || now.activeBatchId !== batch.batchId || now.fence > writer.fence)
              throw refusal("fenced", `lane ${lane.key.prNumber} is no longer this dispatcher's dispatched batch`);
          });
        } catch (error) {
          // The guard refuses a writer that no longer holds its lease (RUN_LEASED): fenced too.
          if (feedbackBoundaryRefusal(error) !== undefined) throw error;
          throw refusal("fenced", `this dispatcher no longer holds its lease: ${(error as Error).message}`);
        }
        const binding = await this.current(batch.bindingId);
        if (!binding || binding.revision !== batch.bindingRevision || binding.state !== "enabled")
          throw refusal(
            "binding-not-current",
            `binding ${batch.bindingId} is not at revision ${batch.bindingRevision}`,
          );
        if (binding.profileDigest !== batch.profileDigest || !(await this.deps.profileCurrent(binding)))
          throw refusal("profile-changed", `binding ${batch.bindingId}'s profile changed`);
      },
    };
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
    const boundary = this.boundary(lane, batch);
    try {
      await boundary.check();
    } catch (error) {
      const reason = feedbackBoundaryRefusal(error);
      if (reason === undefined) throw error;
      // Nothing was asked. The lane stays dispatched: the next pass looks the key up first.
      if (reason === "profile-changed") {
        await this.deps.suspend(binding, "profile-changed");
        return { kind: "suspended", reason: "profile-changed" };
      }
      return { kind: "waiting" };
    }
    let answer: FeedbackAdmissionAnswer;
    try {
      answer = await this.deps.admit(binding, intent, boundary);
    } catch {
      // Not known whether it was admitted: the lane stays dispatched and the key is looked up.
      return { kind: "pending", batchId: batch.batchId };
    }
    return this.settle(binding, lane, batch, answer);
  }

  /**
   * A claim under the key that the lookup found still in progress, with no call of this
   * dispatcher asking: recorded, and the lane left `uncertain` for the recovery sweep to reconcile.
   */
  private async unfinished(
    lane: FeedbackLane,
    batch: FeedbackBatch,
    operationId: string | undefined,
  ): Promise<FeedbackDispatchOutcome> {
    if (operationId !== undefined)
      await this.deps.lanes.recordReceipt(batch.batchId, { operationId }, this.deps.writer);
    await this.write(lane, {
      ...lane,
      state: "uncertain",
      reason: "admission-uncertain",
      updatedAt: this.deps.clock.isoNow(),
    });
    return { kind: "uncertain", batchId: batch.batchId, reason: "admission-uncertain" };
  }

  /** Record what admission answered for `batch` and move the lane on. */
  private async settle(
    binding: FeedbackBinding,
    lane: FeedbackLane,
    batch: FeedbackBatch,
    answer: FeedbackAdmissionAnswer,
  ): Promise<FeedbackDispatchOutcome> {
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
