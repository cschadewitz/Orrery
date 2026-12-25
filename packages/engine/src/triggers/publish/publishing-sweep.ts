/**
 * The publishing sweep (#453, #454; experimental flag `feedback-triggers`, #1852; design 9.5): walks
 * the lanes in `publishing` (the recovery sweep moved them there when their run ended), publishes
 * each batch's effects through `FeedbackPublication`, and frees the lane only when every effect
 * the batch needs has a settled outcome.
 *
 * - **At most `limit` lanes published per sweep, rotating within one process.** In a stable order
 *   (the lane id) that starts after the last lane the previous sweep handled and wraps around: a
 *   cursor kept in memory by this sweep object. A lane that stays pending or uncertain is not
 *   written to make room (it keeps its state and `updatedAt`); it waits for its turn again, so
 *   while the process runs a page full of such lanes cannot keep a later lane from its turn. This
 *   is not durable fairness: the cursor is lost on restart and the rotation begins at the first
 *   lane again. Nor is discovery bounded: every sweep reads the lane store's whole listing, which
 *   has no paged read.
 * - **Occupied until settled.** A pending or uncertain effect leaves the lane in `publishing`; the
 *   next sweep publishes again, which reconciles by reading, never by sending twice. No timeout
 *   frees it. The effect's own state (and its reason) is in the outbox. An effect left open that
 *   will not settle on its own (an uncertain one, or a push whose resend or authority is refused,
 *   `blocked`) asks for a person: the lane keeps `publishing` and takes that reason
 *   (`feedbackPublicationOpen`), written only when it changes, so Attention lists it (#2152).
 * - **How a batch ends.** Settled, the lane drops its batch and keeps its pending events:
 *   - pushed, or nothing to push from a completed run: free (`idle`, or `accumulating` when
 *     events are waiting);
 *   - a run that failed or was cancelled, with nothing pushed: `held` `run-interrupted`, a hold
 *     the batcher lifts with the next feedback, and the round is given back (#2327);
 *   - a push refused by the remote because the branch moved (`head-moved`): free as well, so the
 *     next batch seals against the new head;
 *   - a push a person stopped (`settled-by-person`): free as well, they have looked at it;
 *   - a push held by a gate or refused for any other reason: `held` with that reason, which the
 *     batcher does not lift by itself unless it is one it checks again (the pull request reasons).
 * - **A person can stop an open effect** (`settle`, `triggers.settleEffect`): only one the lane
 *   already asks a person about, and only after publishing once more could not decide it. The
 *   caller runs it between sweeps, never beside one.
 * - **Nothing guessed.** A run whose end cannot be read, a lane without its batch or intent, a run
 *   id that was never recorded, or a read that failed: the lane stays as it is.
 *
 * Every lane write is a compare-and-swap under the writer's fence; a lane another writer moved is
 * skipped for this sweep.
 */
import {
  OrreryError,
  type Clock,
  type FeedbackDispatchIntent,
  type FeedbackEffectOutcome,
  type FeedbackLane,
  type FeedbackLaneKey,
  type FeedbackReasonCode,
} from "@orrery/core";
import { feedbackLaneId, type FeedbackLaneStore, type FeedbackLaneWriter } from "@orrery/store";
import { feedbackRoundRefunded } from "../batcher.js";
import { FEEDBACK_RECOVERY_LIMIT } from "../recovery.js";
import {
  feedbackEffectIds,
  type FeedbackPublication,
  type FeedbackPublicationResult,
  type FeedbackRunEnd,
} from "./publication.js";

/** How a run ended, as publication needs it; `unknown` when it cannot be read now. */
export type FeedbackRunEndState = FeedbackRunEnd["status"] | "unknown";

export interface FeedbackPublishingDeps {
  lanes: FeedbackLaneStore;
  clock: Clock;
  writer: FeedbackLaneWriter;
  publication: Pick<FeedbackPublication, "publish"> & {
    /** `FeedbackPublication.stopEffect` for the lane's repository. Absent: `settle` is refused. */
    stopEffect?(key: FeedbackLaneKey, effectId: string): Promise<FeedbackEffectOutcome>;
  };
  /** How the batch's run (`intent.receipt.runId`) ended. */
  runEnd(intent: FeedbackDispatchIntent): Promise<FeedbackRunEndState>;
  /** Lanes per sweep (default `FEEDBACK_RECOVERY_LIMIT`). */
  limit?: number;
}

export type FeedbackPublishingOutcome =
  | { key: FeedbackLane["key"]; kind: "ended" | "unchanged" | "skipped" }
  /**
   * Effects not yet settled: the lane stays in `publishing`. `reason`: why one is left open for a
   * person; `marked` when this sweep wrote that reason (or cleared it) on the lane.
   */
  | {
      key: FeedbackLane["key"];
      kind: "pending";
      result: FeedbackPublicationResult;
      reason?: FeedbackReasonCode;
      marked?: boolean;
    }
  | { key: FeedbackLane["key"]; kind: "held"; result: FeedbackPublicationResult }
  /** Publishing failed before an outcome (a read that threw): the lane stays, the next sweep retries. */
  | { key: FeedbackLane["key"]; kind: "error"; error: unknown };

const isStale = (error: unknown) => error instanceof OrreryError && error.code === "REVISION_STALE";

/** The lane's state once its batch's publication settled: the hold reason, or none (free). */
export function feedbackPublicationHold(result: FeedbackPublicationResult) {
  const push = result.push;
  if (!push || push.state === "success") return undefined;
  const reason = push.outcome?.reason;
  if (push.state === "failed" && (reason === "head-moved" || reason === "settled-by-person")) return undefined;
  return reason ?? result.reason ?? "provider-refused";
}

/**
 * The hold for a batch whose run failed or was cancelled and pushed nothing (#2327): the lane is
 * held `run-interrupted`, as the recovery sweep holds a run that was interrupted, so the lane says
 * why and Attention lists it, and the next accepted feedback seals a new batch from the current
 * head (`run-interrupted` is a hold the batcher checks again). `undefined` when a push was
 * recorded: its own outcome decides (`feedbackPublicationHold`).
 */
export function feedbackRunNotCompleted(result: FeedbackPublicationResult): FeedbackReasonCode | undefined {
  return result.push ? undefined : "run-interrupted";
}

/**
 * Why an unsettled publication asks for a person, or `undefined` while it may still settle on its
 * own: an effect whose authority or resend is refused (`blocked`, with why), or one whose outcome
 * is uncertain (`effect-uncertain`), which a sweep reconciles by reading but never sends again.
 */
export function feedbackPublicationOpen(result: FeedbackPublicationResult): FeedbackReasonCode | undefined {
  const { push, comment } = result;
  if (push?.blocked) return push.blocked;
  if (comment?.blocked) return comment.blocked;
  if (push?.state === "uncertain" || comment?.state === "uncertain") return "effect-uncertain";
  return undefined;
}

/** One effect a person asked to stop, as they were shown it. */
export interface FeedbackSettleRequest {
  key: FeedbackLaneKey;
  effectId: string;
  /** The reason the lane showed for the open effect. */
  reason: string;
}

export interface FeedbackSettled {
  /** `person`: stopped as asked. `read`: publishing once more decided it first, and that stands. */
  by: "person" | "read";
  outcome: FeedbackEffectOutcome;
}

const moved = (effectId: string, message: string) => new OrreryError("REVISION_STALE", message, { effectId });

export class FeedbackPublishingSweep {
  /** The id of the last lane a sweep handled: the next sweep starts after it. */
  private cursor: string | undefined;

  constructor(private readonly deps: FeedbackPublishingDeps) {}

  /** One sweep of at most `limit` lanes, from where the last one in this process stopped. */
  async sweep(): Promise<FeedbackPublishingOutcome[]> {
    const limit = this.deps.limit ?? FEEDBACK_RECOVERY_LIMIT;
    const publishing = (await this.deps.lanes.list())
      .filter((lane) => lane.state === "publishing" && lane.activeBatchId !== undefined)
      .map((lane) => ({ id: feedbackLaneId(lane.key), lane }))
      .sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
    const after = this.cursor;
    const start =
      after === undefined
        ? 0
        : Math.max(
            0,
            publishing.findIndex(({ id }) => id > after),
          );
    const page = [...publishing.slice(start), ...publishing.slice(0, start)].slice(0, limit);
    const outcomes: FeedbackPublishingOutcome[] = [];
    for (const { id, lane } of page) {
      try {
        outcomes.push(await this.publish(lane));
      } catch (error) {
        // One lane's failure does not stop the others; its own state is left as it was.
        outcomes.push(isStale(error) ? { key: lane.key, kind: "skipped" } : { key: lane.key, kind: "error", error });
      }
      this.cursor = id;
    }
    return outcomes;
  }

  /**
   * Stop the open effect a person was asked about, so its lane can go on. Refused (`REVISION_STALE`,
   * nothing written) unless the lane still publishes that effect's batch for the reason they were
   * shown. The lane is published once more first: if that decides the effect, its outcome stands
   * and nothing is stopped. A publish that throws (the provider cannot be read) does not keep a
   * person from stopping it, unless it threw because this writer no longer holds the lane. After
   * the outcome is durable the lane is published again, which ends it or goes on to the comment;
   * if that fails, the next sweep does it.
   */
  async settle({ key, effectId, reason }: FeedbackSettleRequest): Promise<FeedbackSettled> {
    const { lanes, publication } = this.deps;
    if (!publication.stopEffect)
      throw new OrreryError("NOT_SUPPORTED", "this publisher cannot stop an effect", { effectId });
    const lane = await lanes.get(key);
    const ids = lane?.activeBatchId === undefined ? undefined : feedbackEffectIds(lane.activeBatchId);
    const named = ids?.push === effectId || ids?.comment === effectId;
    if (!lane || !named || lane.state !== "publishing" || lane.reason === undefined || lane.reason !== reason)
      throw moved(effectId, `effect ${effectId} is no longer open for the reason shown; read the trigger again`);

    try {
      // Its run cannot be read now, so nothing says what this effect is still waiting for.
      if ((await this.publish(lane)).kind === "unchanged")
        throw moved(effectId, `the run of effect ${effectId} cannot be read now; try again later`);
    } catch (error) {
      if (isStale(error)) throw error;
    }

    // An effect that publish just decided keeps its outcome: this only stops an open one.
    const outcome = await publication.stopEffect(key, effectId);
    const now = await lanes.get(key);
    if (now?.state === "publishing" && now.activeBatchId === lane.activeBatchId)
      await this.publish(now).catch(() => undefined);
    return { by: outcome.reason === "settled-by-person" ? "person" : "read", outcome };
  }

  private async publish(lane: FeedbackLane): Promise<FeedbackPublishingOutcome> {
    const { key } = lane;
    const batchId = lane.activeBatchId!;
    const [intent, batch] = await Promise.all([this.deps.lanes.getIntent(batchId), this.deps.lanes.getBatch(batchId)]);
    const runId = intent?.receipt?.runId;
    if (!intent || !batch || !runId) return { key, kind: "unchanged" };
    const status = await this.deps.runEnd(intent);
    if (status === "unknown") return { key, kind: "unchanged" };
    const result = await this.deps.publication.publish({ batch, runId, status });
    const at = this.deps.clock.isoNow();
    if (!result.complete) {
      const reason = feedbackPublicationOpen(result);
      const pending = { key, kind: "pending" as const, result, ...(reason ? { reason } : {}) };
      if (reason === lane.reason) return pending;
      const { reason: _was, ...open } = lane;
      await this.deps.lanes.write(
        {
          ...open,
          ...(reason ? { reason } : {}),
          generation: lane.generation + 1,
          fence: this.deps.writer.fence,
          updatedAt: at,
        },
        lane.generation,
        this.deps.writer,
      );
      return { ...pending, marked: true };
    }

    const { activeBatchId: _batch, reason: _reason, ...rest } = lane;
    const hold =
      feedbackPublicationHold(result) ?? (status === "completed" ? undefined : feedbackRunNotCompleted(result));
    const next: FeedbackLane = !hold
      ? { ...rest, state: rest.pending.length ? "accumulating" : "idle", updatedAt: at }
      : hold === "run-interrupted"
        ? { ...rest, state: "held", reason: hold, rounds: feedbackRoundRefunded(rest.rounds), updatedAt: at }
        : { ...rest, state: "held", reason: hold, updatedAt: at };
    await this.deps.lanes.write(
      { ...next, generation: lane.generation + 1, fence: this.deps.writer.fence },
      lane.generation,
      this.deps.writer,
    );
    return hold ? { key, kind: "held", result } : { key, kind: "ended" };
  }
}
