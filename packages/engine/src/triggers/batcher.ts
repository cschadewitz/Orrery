/**
 * The feedback batcher (#452; experimental flag `feedback-triggers`, #1852): moves accepted intake
 * observations into their pull request's lane, and seals a lane's pending events into one
 * immutable batch when the debounce says so and every quota allows it. Design:
 * docs/feedback-triggers.md, "Lane and batch".
 *
 * - **Intake.** The batcher is a named consumer of the intake journal, one per workspace and
 *   binding (`feedbackBatcherConsumer`), so a cursor never moves past entries it skipped as
 *   another binding's, and a re-enrolled repository starts its own. Accepted events join their
 *   lane's pending list (once: a replay finds them there); an `APPROVED` review from an enrolled
 *   reviewer resets the lane's round count. Lanes are written first, the cursor moved after, so a
 *   crash in between replays into lanes that already hold the events. The cursor moves only
 *   inside the writer's lease guard, after the binding is re-read at the same revision and still
 *   enabled: a worker that lost its lease, or works from a binding that changed, moves nothing.
 * - **Debounce.** A lane seals 60 seconds after its last pending event, and at most 5 minutes
 *   after its first, by the injected clock.
 * - **Quotas.** Before sealing, in order: the round limit (`round-limit`), the batches per pull
 *   request per day (`daily-batch-limit`), and the active batches per repository
 *   (`repository-run-limit`; a lane with a batch sealed, dispatched, running, publishing or
 *   uncertain is active). Over a quota the lane is `held` with that reason and keeps its events; it
 *   is checked again on the next pass. One active batch per lane is structural.
 * - **Profile.** The execution profile is checked before sealing; a changed one suspends the
 *   binding (`profile-changed`) and nothing is sealed.
 * - **Revalidation.** Before sealing, the pull request and the pending events are read again from
 *   the provider (`revalidate`): a pull request that is no longer eligible holds the lane with the
 *   router's reason; events gone at the provider leave the batch; the batch records the head it
 *   was checked against.
 * - **Sealing.** The batch is stored (write-once, id = digest of its content), then the lane moves
 *   to `sealed` naming it. A crash in between seals the same batch again.
 * - **Supersede.** A head that moves before admission returns the batch's events to the front of
 *   the pending list, to seal again against the new head (`supersedeFeedbackBatch`).
 *
 * Every lane write is a compare-and-swap under the dispatcher's fence (`FeedbackLaneStore`).
 */
import { createHash } from "node:crypto";
import {
  FEEDBACK_RECORD_VERSION,
  OrreryError,
  type Clock,
  type FeedbackBatch,
  type FeedbackBatchEvent,
  type FeedbackBinding,
  type FeedbackEvent,
  type FeedbackLane,
  type FeedbackLaneKey,
  type FeedbackLaneState,
  type FeedbackReasonCode,
} from "@orrery/core";
import {
  feedbackBatchId,
  type FeedbackBindingStore,
  type FeedbackLaneStore,
  type FeedbackLaneWriter,
} from "@orrery/store";
import { FEEDBACK_ROUTER_RULE_VERSION } from "./router.js";

/** The agreed debounce (#1852). */
export const FEEDBACK_BATCH_TIMING = { debounceMs: 60_000, maxWaitMs: 5 * 60_000 } as const;

/** The prefix of every batcher consumer name in the intake journal (`feedbackBatcherConsumer`). */
export const FEEDBACK_BATCHER_CONSUMER = "batcher";

/**
 * The intake journal consumer for `binding`'s batcher: scoped to its workspace and binding id, so
 * no two bindings (another workspace's, or one enrolled again) ever share a cursor.
 */
export function feedbackBatcherConsumer(binding: Pick<FeedbackBinding, "workspaceId" | "bindingId">): string {
  const scope = createHash("sha256").update(`${binding.workspaceId}\0${binding.bindingId}`, "utf8").digest("hex");
  return `${FEEDBACK_BATCHER_CONSUMER}:${scope.slice(0, 32)}`;
}

/** Lane states that hold a batch: each counts against the repository's active batches. */
const ACTIVE_STATES: ReadonlySet<FeedbackLaneState> = new Set([
  "sealed",
  "dispatched",
  "running",
  "publishing",
  "uncertain",
]);
/**
 * Held reasons a later pass checks again by itself: the quotas, and a pull request that was not
 * eligible when last read. Any other hold (a publisher gate, say) waits for whoever set it.
 */
const RECHECKED_HOLDS: ReadonlySet<FeedbackReasonCode> = new Set([
  "round-limit",
  "daily-batch-limit",
  "repository-run-limit",
  "pr-not-open",
  "pr-draft",
  "pr-fork",
  "pr-default-branch",
  "pr-protected-branch",
  "pr-opt-out-label",
  // The batch's run was interrupted and ended: the next batch starts from the current head.
  "run-interrupted",
]);

/** The narrow part of the intake journal the batcher reads (the journal satisfies it). */
export interface FeedbackIntakeSource {
  pending(repositoryId: number, consumer: string): Promise<{ seq: number; event: FeedbackEvent }[]>;
  advance(repositoryId: number, consumer: string, seq: number): Promise<void>;
}

/** The provider's current answer for a lane's pull request and pending events. */
export type FeedbackRevalidation =
  | { eligible: false; reason: FeedbackReasonCode }
  | {
      eligible: true;
      /** The pull request's head now. */
      headSha: string;
      /** The pending events still current, in order, at most one per `(kind, nativeId)`. */
      events: FeedbackBatchEvent[];
    };

export interface FeedbackBatcherDeps {
  lanes: FeedbackLaneStore;
  intake: FeedbackIntakeSource;
  /** The bindings as they stand: the batcher re-reads its binding before it moves a cursor or seals. */
  bindings: Pick<FeedbackBindingStore, "get">;
  clock: Clock;
  writer: FeedbackLaneWriter;
  /** Read the pull request and the pending events again, from the provider. */
  revalidate(binding: FeedbackBinding, key: FeedbackLaneKey, pending: readonly string[]): Promise<FeedbackRevalidation>;
  /** Whether the binding's profile digest is still current (`feedbackProfileCurrent`). */
  profileCurrent(binding: FeedbackBinding): Promise<boolean>;
  /** Suspend the binding: it fails closed until a person acts. */
  suspend(binding: FeedbackBinding, reason: FeedbackReasonCode): Promise<void>;
}

const utcDay = (ms: number) => new Date(ms).toISOString().slice(0, 10);

function emptyLane(key: FeedbackLaneKey, at: string): FeedbackLane {
  return {
    v: FEEDBACK_RECORD_VERSION,
    key,
    generation: 0,
    fence: 0,
    state: "idle",
    lastSequence: 0,
    pending: [],
    rounds: 0,
    quota: { day: at.slice(0, 10), batches: 0 },
    updatedAt: at,
  };
}

/** `lane` with `eventId` pending, or `undefined` when it already is (nothing to write). */
export function acceptIntoLane(lane: FeedbackLane, eventId: string, at: string): FeedbackLane | undefined {
  if (lane.pending.includes(eventId)) return undefined;
  return {
    ...lane,
    state: lane.state === "idle" ? "accumulating" : lane.state,
    pending: [...lane.pending, eventId],
    pendingFirstAt: lane.pendingFirstAt ?? at,
    pendingLastAt: at,
  };
}

/** Whether `lane`'s pending events are due to seal at `now`. */
export function feedbackLaneDue(lane: FeedbackLane, now: number, timing = FEEDBACK_BATCH_TIMING): boolean {
  if (!lane.pending.length || !lane.pendingFirstAt || !lane.pendingLastAt) return false;
  return (
    now - Date.parse(lane.pendingLastAt) >= timing.debounceMs ||
    now - Date.parse(lane.pendingFirstAt) >= timing.maxWaitMs
  );
}

/** Lane states whose batch may still be superseded, when it is known that no run exists for it. */
const SUPERSEDABLE: ReadonlySet<FeedbackLaneState> = new Set(["sealed", "dispatched", "uncertain"]);

/**
 * `lane` after its batch was superseded before any run: the head moved before admission,
 * admission refused finally because it had (`GIT_REF_MOVED`), or its key was fenced.
 */
export function supersedeFeedbackBatch(lane: FeedbackLane, batch: FeedbackBatch, at: string): FeedbackLane {
  if (!SUPERSEDABLE.has(lane.state) || lane.activeBatchId !== batch.batchId)
    throw new Error(`only the lane's batch that never ran can be superseded`);
  const returned = batch.events.map((e) => e.eventId).filter((id) => !lane.pending.includes(id));
  const { activeBatchId: _batch, reason: _reason, ...rest } = lane;
  const sameDay = lane.quota.day === batch.sealedAt.slice(0, 10);
  return {
    ...rest,
    state: "accumulating",
    pending: [...returned, ...lane.pending],
    pendingFirstAt: lane.pendingFirstAt ?? at,
    pendingLastAt: lane.pendingLastAt ?? at,
    // It never ran: it is not a round, and it does not count against the day.
    rounds: feedbackRoundRefunded(lane.rounds),
    quota: sameDay ? { ...lane.quota, batches: Math.max(0, lane.quota.batches - 1) } : lane.quota,
    updatedAt: at,
  };
}

/**
 * A round given back (#2327): a batch whose run ended without publishing anything did not push to
 * the pull request, so it is not a round of the loop the round limit bounds. It still counts
 * against the day's batches, which bound how often a failing run is tried.
 */
export function feedbackRoundRefunded(rounds: number): number {
  return Math.max(0, rounds - 1);
}

function held(lane: FeedbackLane, reason: FeedbackReasonCode, at: string): FeedbackLane {
  return { ...lane, state: "held", reason, updatedAt: at };
}

export type FeedbackSealOutcome =
  | { kind: "sealed"; batch: FeedbackBatch }
  | { kind: "held"; reason: FeedbackReasonCode }
  | { kind: "emptied" }
  | { kind: "suspended" }
  | { kind: "waiting" };

export class FeedbackBatcher {
  constructor(private readonly deps: FeedbackBatcherDeps) {}

  /** Write `next` over `lane` (read at its generation), under the writer's fence. */
  private write(lane: FeedbackLane | undefined, next: FeedbackLane): Promise<FeedbackLane> {
    const generation = lane ? lane.generation + 1 : 0;
    return this.deps.lanes.write(
      { ...next, generation, fence: this.deps.writer.fence },
      lane ? lane.generation : null,
      this.deps.writer,
    );
  }

  /** Whether `binding` is still the stored binding, at the same revision, and enabled. */
  private async current(binding: FeedbackBinding): Promise<boolean> {
    const now = await this.deps.bindings.get(binding.bindingId);
    return (
      now !== undefined &&
      now.bindingId === binding.bindingId &&
      now.revision === binding.revision &&
      now.state === "enabled"
    );
  }

  /** Move the binding's new intake observations into lanes; returns the lanes touched. */
  async intake(binding: FeedbackBinding): Promise<FeedbackLaneKey[]> {
    const guard = this.deps.writer.guard;
    // The cursor carries no fence of its own: only the lease guard can stop a worker that lost
    // its lease from moving it, so without one nothing is consumed.
    if (!guard)
      throw new OrreryError("CONFIG_INVALID", "the batcher moves the intake cursor only under its lease guard");
    if (!(await this.current(binding))) return [];
    const consumer = feedbackBatcherConsumer(binding);
    const entries = await this.deps.intake.pending(binding.repositoryId, consumer);
    if (!entries.length) return [];
    const at = this.deps.clock.isoNow();
    const touched = new Map<number, { accept: string[]; approved: boolean }>();
    const enrolled = new Set(binding.reviewers.map((r) => r.id));
    for (const { event } of entries) {
      if (event.source.repositoryId !== binding.repositoryId || event.source.bindingId !== binding.bindingId) continue;
      const pr = event.subject.prNumber;
      const entry = touched.get(pr) ?? { accept: [], approved: false };
      if (event.state === "accepted") entry.accept.push(event.eventId);
      else if (event.kind === "review" && event.reviewState === "APPROVED" && enrolled.has(event.actor.id))
        entry.approved = true;
      else continue;
      touched.set(pr, entry);
    }
    const keys: FeedbackLaneKey[] = [];
    for (const [prNumber, { accept, approved }] of touched) {
      const key = { workspaceId: binding.workspaceId, repositoryId: binding.repositoryId, prNumber };
      const lane = await this.deps.lanes.get(key);
      let next = lane ?? emptyLane(key, at);
      let changed = !lane;
      for (const eventId of accept) {
        const accepted = acceptIntoLane(next, eventId, at);
        if (accepted) [next, changed] = [accepted, true];
      }
      if (approved && next.rounds > 0) {
        next = { ...next, rounds: 0 };
        // An approval ends a round-limit hold.
        if (next.state === "held" && next.reason === "round-limit") next = this.unheld(next);
        changed = true;
      }
      if (changed) await this.write(lane, { ...next, updatedAt: at });
      keys.push(key);
    }
    // Under the lease guard, which refuses a worker that no longer holds the lease, and only
    // while the binding is still the one these entries were read for.
    await guard(async () => {
      if (!(await this.current(binding)))
        throw new OrreryError("REVISION_STALE", `binding ${binding.bindingId} changed; the intake cursor stays`, {
          reason: "binding-not-current",
        });
      await this.deps.intake.advance(binding.repositoryId, consumer, entries.at(-1)!.seq);
    });
    return keys;
  }

  /** A held lane released: back to accumulating, or idle with nothing pending. */
  private unheld(lane: FeedbackLane): FeedbackLane {
    const { reason: _reason, ...rest } = lane;
    return { ...rest, state: rest.pending.length ? "accumulating" : "idle" };
  }

  /** Seal `key`'s pending events if they are due and every quota allows it. */
  async seal(binding: FeedbackBinding, key: FeedbackLaneKey): Promise<FeedbackSealOutcome> {
    const { clock } = this.deps;
    const lane = await this.deps.lanes.get(key);
    if (!lane || binding.state !== "enabled" || !(await this.current(binding))) return { kind: "waiting" };
    const sealable =
      lane.activeBatchId === undefined &&
      (lane.state === "accumulating" ||
        (lane.state === "held" && lane.reason !== undefined && RECHECKED_HOLDS.has(lane.reason)));
    if (!sealable || !feedbackLaneDue(lane, clock.now())) return { kind: "waiting" };
    const at = clock.isoNow();
    const day = utcDay(clock.now());
    const quota = lane.quota.day === day ? lane.quota : { day, batches: 0 };
    const hold = async (reason: FeedbackReasonCode): Promise<FeedbackSealOutcome> => {
      if (lane.state !== "held" || lane.reason !== reason) await this.write(lane, held({ ...lane, quota }, reason, at));
      return { kind: "held", reason };
    };

    if (lane.rounds >= binding.limits.rounds) return hold("round-limit");
    if (quota.batches >= binding.limits.batchesPerPrPerDay) return hold("daily-batch-limit");
    const active = (
      await this.deps.lanes.list({ workspaceId: key.workspaceId, repositoryId: key.repositoryId })
    ).filter((other) => other.key.prNumber !== key.prNumber && ACTIVE_STATES.has(other.state)).length;
    if (active >= binding.limits.runsPerRepository) return hold("repository-run-limit");

    if (!(await this.deps.profileCurrent(binding))) {
      await this.deps.suspend(binding, "profile-changed");
      return { kind: "suspended" };
    }

    const now = await this.deps.revalidate(binding, key, lane.pending);
    if (!now.eligible) return hold(now.reason);
    if (!now.events.length) {
      const { reason: _reason, pendingFirstAt: _first, pendingLastAt: _last, ...rest } = lane;
      await this.write(lane, { ...rest, state: "idle", pending: [], quota, updatedAt: at });
      return { kind: "emptied" };
    }
    const content = {
      lane: key,
      sequence: lane.lastSequence + 1,
      headSha: now.headSha,
      bindingId: binding.bindingId,
      bindingRevision: binding.revision,
      profileDigest: binding.profileDigest,
      ruleVersion: FEEDBACK_ROUTER_RULE_VERSION,
      events: now.events,
    };
    const batch = await this.deps.lanes.putBatch(
      { v: FEEDBACK_RECORD_VERSION, batchId: feedbackBatchId(content), ...content, sealedAt: at },
      this.deps.writer,
    );
    const { reason: _reason, pendingFirstAt: _first, pendingLastAt: _last, ...rest } = lane;
    await this.write(lane, {
      ...rest,
      state: "sealed",
      activeBatchId: batch.batchId,
      lastSequence: batch.sequence,
      pending: [],
      rounds: lane.rounds + 1,
      quota: { day, batches: quota.batches + 1 },
      updatedAt: at,
    });
    return { kind: "sealed", batch };
  }

  /** One pass for a binding: intake, then every lane of its repository that may seal. */
  async pass(binding: FeedbackBinding): Promise<FeedbackSealOutcome[]> {
    if (binding.state !== "enabled") return [];
    await this.intake(binding);
    const outcomes: FeedbackSealOutcome[] = [];
    for (const lane of await this.deps.lanes.list({
      workspaceId: binding.workspaceId,
      repositoryId: binding.repositoryId,
    })) {
      const outcome = await this.seal(binding, lane.key);
      outcomes.push(outcome);
      if (outcome.kind === "suspended") break;
    }
    return outcomes;
  }
}
