/**
 * The feedback recovery sweep (#452, #454; experimental flag `feedback-triggers`, #1852): walks the
 * lanes that have asked for admission and have no settled outcome, and moves each forward or
 * leaves it occupied with the reason. Design: docs/feedback-triggers.md, "Dispatch through
 * existing admission" (Recovery).
 *
 * - **Bounded, and every lane reached.** One sweep reads one page of at most `limit` lanes from
 *   the store (`FeedbackLaneStore.page`), in lane-id order, and recovers those among them that
 *   need it. The sweep keeps the cursor and starts the next sweep after the last lane it read,
 *   wrapping to the first lane after the last page, so a page of lanes left unchanged never
 *   holds back the lanes after it: every lane is read within `ceil(lanes / limit)` sweeps, and
 *   nothing is written to a lane only to move it along. The cursor lives in the sweep, so a
 *   daemon restart starts again from the first lane. It runs at daemon start and on a timer
 *   (`startFeedbackRecovery`).
 * - **Receipts, never a second run.** A `dispatched` or `uncertain` lane's admission is looked up
 *   under its stored key (`inspect`, which reconciles the original admission and never admits
 *   under another key). Accepted: the receipt is recorded and the lane runs. Nothing under the
 *   key: an uncertain lane goes back to `dispatched`, for the dispatcher to ask again with the
 *   same intent. A final refusal ends or holds the batch as the dispatcher would. Anything not
 *   known leaves the lane `uncertain`, occupied; no timeout frees it.
 * - **Disable races.** For a binding that is not enabled, the key is fenced instead
 *   (`fence`): afterwards no admission under it can start a run. An admission that won the race is
 *   answered by the fence and its run goes on (disable leaves running work); a fenced key returns
 *   the batch's events to the lane, which does not seal while the binding is not enabled.
 * - **Runs.** A `running` lane whose run ended moves to `publishing` (publication decides the
 *   rest). A run that started and was interrupted, with nothing driving it, ends the batch: the
 *   lane is held `run-interrupted` without a batch, so the next batch seals from the current head.
 *   The run itself is left to the existing recovery (`docs/recovery.md`); nothing here resumes or
 *   re-runs it.
 *
 * Every lane write is a compare-and-swap under the writer's fence; a lane another writer moved is
 * skipped for this sweep.
 */
import {
  OrreryError,
  type Clock,
  type FeedbackBinding,
  type FeedbackDispatchIntent,
  type FeedbackLane,
  type FeedbackLaneKey,
  type FeedbackReasonCode,
} from "@orrery/core";
import type { FeedbackLaneStore, FeedbackLaneWriter } from "@orrery/store";
import { feedbackRoundRefunded, supersedeFeedbackBatch } from "./batcher.js";
import type { FeedbackAdmissionAnswer } from "./dispatcher.js";

/** Lanes per sweep, unless the composition says otherwise. */
export const FEEDBACK_RECOVERY_LIMIT = 32;
/** How often the sweep runs after the one at start. */
export const FEEDBACK_RECOVERY_INTERVAL_MS = 60_000;

/** A run, as the sweep needs to know it. */
export type FeedbackRunState =
  /** Not ended, and being driven (or waiting on purpose). */
  | "active"
  /** Completed, failed or cancelled. */
  | "ended"
  /** Started, not ended, and nothing drives it. */
  | "interrupted"
  /** Could not be read. */
  | "unknown";

export interface FeedbackRecoveryDeps {
  lanes: Pick<FeedbackLaneStore, "page" | "getIntent" | "getBatch" | "recordReceipt" | "write">;
  clock: Clock;
  writer: FeedbackLaneWriter;
  /** Lanes read per sweep, recovering or not (default `FEEDBACK_RECOVERY_LIMIT`). */
  limit?: number;
  /** The binding of a lane's repository in its workspace, as stored now. */
  binding(key: FeedbackLaneKey): Promise<FeedbackBinding | undefined>;
  /** The admission under the intent's key, reconciled; `absent` when nothing is claimed. Never admits. */
  inspect(
    binding: FeedbackBinding,
    intent: FeedbackDispatchIntent,
  ): Promise<FeedbackAdmissionAnswer | { kind: "absent" }>;
  /** Fence the intent's key: the admission already under it, or `fenced` (none ever will be). */
  fence(
    binding: FeedbackBinding,
    intent: FeedbackDispatchIntent,
  ): Promise<FeedbackAdmissionAnswer | { kind: "fenced" }>;
  /** The state of the batch's run (`intent.receipt.runId`). */
  runState(binding: FeedbackBinding, intent: FeedbackDispatchIntent): Promise<FeedbackRunState>;
}

export type FeedbackRecoveryOutcome =
  | { key: FeedbackLaneKey; kind: "running" | "redispatch" | "publishing" | "superseded" | "unchanged" }
  | { key: FeedbackLaneKey; kind: "held" | "uncertain" | "ended"; reason: FeedbackReasonCode }
  /** Another writer moved the lane during the sweep: skipped until the next one. */
  | { key: FeedbackLaneKey; kind: "skipped" };

const RECOVERING: ReadonlySet<FeedbackLane["state"]> = new Set(["dispatched", "running", "uncertain"]);
const isStale = (error: unknown) => error instanceof OrreryError && error.code === "REVISION_STALE";

export class FeedbackRecoverySweep {
  /** Where the next sweep starts: after this lane id, or from the first lane. */
  private cursor: string | undefined;

  constructor(private readonly deps: FeedbackRecoveryDeps) {}

  private write(lane: FeedbackLane, next: FeedbackLane): Promise<FeedbackLane> {
    return this.deps.lanes.write(
      { ...next, generation: lane.generation + 1, fence: this.deps.writer.fence },
      lane.generation,
      this.deps.writer,
    );
  }

  /** One bounded sweep: the next page of lanes. */
  async sweep(): Promise<FeedbackRecoveryOutcome[]> {
    const limit = this.deps.limit ?? FEEDBACK_RECOVERY_LIMIT;
    const page = await this.deps.lanes.page({ limit, ...(this.cursor !== undefined ? { after: this.cursor } : {}) });
    // The next sweep reads the page after this one, or starts over after the last.
    this.cursor = page.next;
    const lanes = page.lanes.filter((lane) => RECOVERING.has(lane.state) && lane.activeBatchId !== undefined);
    const outcomes: FeedbackRecoveryOutcome[] = [];
    for (const lane of lanes) {
      try {
        outcomes.push(await this.recover(lane));
      } catch (error) {
        if (!isStale(error)) throw error;
        outcomes.push({ key: lane.key, kind: "skipped" });
      }
    }
    return outcomes;
  }

  private async recover(lane: FeedbackLane): Promise<FeedbackRecoveryOutcome> {
    const { key } = lane;
    const unchanged = { key, kind: "unchanged" } as const;
    const batchId = lane.activeBatchId!;
    const [binding, intent, batch] = await Promise.all([
      this.deps.binding(key),
      this.deps.lanes.getIntent(batchId),
      this.deps.lanes.getBatch(batchId),
    ]);
    // Nothing to look up under, or no one to look as: the lane stays as it is, occupied.
    if (!binding || !intent || !batch) return unchanged;
    const at = this.deps.clock.isoNow();
    const uncertain = async (reason: FeedbackReasonCode): Promise<FeedbackRecoveryOutcome> => {
      if (lane.state !== "uncertain" || lane.reason !== reason)
        await this.write(lane, { ...lane, state: "uncertain", reason, updatedAt: at });
      return { key, kind: "uncertain", reason };
    };

    if (lane.state === "running") {
      if (!intent.receipt?.runId) return uncertain("admission-uncertain");
      const run = await this.deps.runState(binding, intent);
      if (run === "ended") {
        await this.write(lane, { ...lane, state: "publishing", updatedAt: at });
        return { key, kind: "publishing" };
      }
      if (run === "interrupted") {
        const { activeBatchId: _batch, ...rest } = lane;
        // Nothing was published, so it is not a round (#2327); it still counts against the day.
        await this.write(lane, {
          ...rest,
          state: "held",
          reason: "run-interrupted",
          rounds: feedbackRoundRefunded(rest.rounds),
          updatedAt: at,
        });
        return { key, kind: "ended", reason: "run-interrupted" };
      }
      return unchanged;
    }

    // dispatched or uncertain: the admission under the stored key decides.
    const enabled = binding.state === "enabled";
    // An enabled binding's dispatched lane is the dispatcher's to ask again.
    if (enabled && lane.state === "dispatched") return unchanged;
    let answer: FeedbackAdmissionAnswer | { kind: "absent" } | { kind: "fenced" };
    try {
      answer = enabled ? await this.deps.inspect(binding, intent) : await this.deps.fence(binding, intent);
    } catch {
      return uncertain("admission-uncertain");
    }
    const receipt = (operationId?: string, admissionId?: string, runId?: string) =>
      operationId === undefined
        ? Promise.resolve()
        : this.deps.lanes.recordReceipt(
            batchId,
            {
              operationId,
              ...(admissionId !== undefined ? { admissionId } : {}),
              ...(runId !== undefined ? { runId } : {}),
            },
            this.deps.writer,
          );
    const clear = (): FeedbackLane => {
      const { reason: _reason, ...rest } = lane;
      return rest;
    };
    switch (answer.kind) {
      case "accepted":
        await receipt(answer.operationId, answer.admissionId, answer.runId);
        await this.write(lane, { ...clear(), state: "running", updatedAt: at });
        return { key, kind: "running" };
      case "absent":
        // Nothing was claimed under the key: asking again with the same intent is safe.
        await this.write(lane, { ...clear(), state: "dispatched", updatedAt: at });
        return { key, kind: "redispatch" };
      case "fenced":
        await this.write(lane, supersedeFeedbackBatch(lane, batch, at));
        return { key, kind: "superseded" };
      case "pending":
      case "reconcile":
        await receipt(answer.operationId, "admissionId" in answer ? answer.admissionId : undefined);
        return uncertain("admission-uncertain");
      case "refused":
        await receipt(answer.operationId, answer.admissionId);
        if (answer.reason === "head-moved") {
          await this.write(lane, supersedeFeedbackBatch(lane, batch, at));
          return { key, kind: "superseded" };
        }
        if (answer.reason === "principal-revoked") return uncertain("principal-revoked");
        await this.write(lane, { ...lane, state: "held", reason: answer.reason, updatedAt: at });
        return { key, kind: "held", reason: answer.reason };
    }
  }
}

/**
 * Run `sweep` now and then every `intervalMs`, one at a time (a sweep still running when the
 * timer fires is not started twice). Errors go to `onError`; the next sweep runs regardless.
 * Returns a stop function that waits for a sweep in progress.
 */
export function startFeedbackRecovery(options: {
  sweep: () => Promise<unknown>;
  intervalMs?: number;
  onError?: (error: unknown) => void;
}): () => Promise<void> {
  let running: Promise<void> | undefined;
  let stopped = false;
  const run = () => {
    if (stopped || running) return;
    running = options
      .sweep()
      .then(
        () => undefined,
        (error: unknown) => options.onError?.(error),
      )
      .finally(() => {
        running = undefined;
      });
  };
  run();
  const timer = setInterval(run, options.intervalMs ?? FEEDBACK_RECOVERY_INTERVAL_MS);
  timer.unref?.();
  return async () => {
    stopped = true;
    clearInterval(timer);
    await running;
  };
}
