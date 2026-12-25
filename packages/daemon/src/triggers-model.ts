/**
 * Feedback triggers' daemon reads (#1852, protocol 2.79; experimental flag `feedback-triggers`).
 *
 * `triggers.list` and `triggers.get` are answered from a `TriggersReadSource`: a read-only view of
 * the binding store, the lane store, the effect outbox, the intake journal's counts and the
 * poller's health record. The source has no method that writes, and this model calls nothing
 * else, so a read cannot advance a cursor, repair a projection or touch a lease; a store that
 * implements the source opens its files for reading only. Constructed only when the source is, so
 * without it the methods are not in the table and answer as unknown methods do.
 *
 * Every answer is bounded on the wire, whatever the stores hold: a `triggers.list` page stops at
 * `limit` bindings or `TRIGGERS_RESULT_MAX_BYTES`, a `triggers.get` page at `laneLimit` lanes or the
 * same bytes, and each list inside a view is capped by count and bytes with the rest counted
 * (`within`). A page always holds at least one row when any is left: one binding or one lane is
 * bounded far below the budget by those caps, and a row that somehow is not is refused, never cut.
 *
 * What a view leaves out, on purpose: reviewer prose (it lives only in protected payloads, which
 * this model never opens), the secret ids and command vectors of a binding, and anything a token
 * could be recovered from. Ids, logins for display, object ids, digests, counts and reason codes.
 */
import {
  OrreryError,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackDispatchIntent,
  type FeedbackEffectIntent,
  type FeedbackEffectOutcome,
  type FeedbackLane,
  type FeedbackLaneKey,
  type FeedbackReasonCode,
} from "@orrery/core";
import {
  TRIGGER_BATCH_EFFECTS_MAX,
  TRIGGER_BATCH_EVENTS_MAX,
  TRIGGER_LANE_BATCHES_MAX,
  TRIGGER_LANES_LIMIT_DEFAULT,
  TRIGGER_LIST_FIELD_MAX_BYTES,
  TRIGGER_PROTECTED_BRANCHES_MAX,
  TRIGGER_REVIEWERS_MAX,
  TRIGGERS_LIST_LIMIT_DEFAULT,
  TRIGGERS_RESULT_MAX_BYTES,
  type TriggerBatchView,
  type TriggerDetailView,
  type TriggerEffectView,
  type TriggerEventCountsView,
  type TriggerLaneView,
  type TriggerSourceHealthView,
  type TriggerSummaryView,
  type RunSummaryView,
  type TriggersChangedParams,
  type TriggersGetParams,
  type TriggersGetResult,
  type TriggersListParams,
  type TriggersListResult,
} from "@orrery/protocol";

/** The poller's health record for one binding, as the source keeps it. */
export interface TriggerSourceHealth {
  state: "healthy" | "backoff" | "saturated" | "failing";
  reason?: FeedbackReasonCode | undefined;
  lastCompleteScanAt?: string | undefined;
  lastScanAt?: string | undefined;
  dropped: number;
  saturatedPrs: number;
}

/** A run's trigger provenance (2.81): ids only. */
export type RunTriggerView = NonNullable<RunSummaryView["trigger"]>;

/** One effect: its intent and, once decided, its single outcome. */
export interface TriggerEffectRecord {
  intent: FeedbackEffectIntent;
  outcome?: FeedbackEffectOutcome | undefined;
}

/** A change a source tells its listeners about; ids only. */
export type TriggerChange = Omit<TriggersChangedParams, "subscriptionId">;

/**
 * What the reads need from the trigger stores, and nothing that writes. The stores implement it
 * (binding store, lane store, effect outbox, intake journal, poller health); tests use fakes.
 */
export interface TriggersReadSource {
  /** Every binding in this workspace, in any order. */
  bindings(): Promise<readonly FeedbackBinding[]>;
  binding(bindingId: string): Promise<FeedbackBinding | undefined>;
  /** The binding's lanes, in any order. */
  lanes(binding: FeedbackBinding): Promise<readonly FeedbackLane[]>;
  /** The lane's sealed batches, newest first, at most `limit`. */
  batches(lane: FeedbackLaneKey, limit: number): Promise<readonly FeedbackBatch[]>;
  /** The batch's dispatch intent, once it is durable. */
  dispatch(batchId: string): Promise<FeedbackDispatchIntent | undefined>;
  /** The batch's effects, in the order their intents were written. */
  effects(batchId: string): Promise<readonly TriggerEffectRecord[]>;
  /** The poller's last health record; absent before the first poll. */
  health(bindingId: string): Promise<TriggerSourceHealth | undefined>;
  /** The intake journal's latest observation of each event, counted by state. */
  eventCounts(bindingId: string): Promise<TriggerEventCountsView>;
  /**
   * The trigger provenance of each of these runs that a dispatch intent recorded as its admitted
   * run (2.81). A run no intent names is absent, whatever its vars or principal look like.
   */
  runTriggers(runIds: readonly string[]): Promise<ReadonlyMap<string, RunTriggerView>>;
  /** This process's trigger writes, for `triggers.changed`. */
  onChange?(listener: (change: TriggerChange) => void): () => void;
}

export interface TriggersModelOptions {
  source: TriggersReadSource;
  now?: () => Date;
}

export interface TriggersModel {
  list(params?: TriggersListParams): Promise<TriggersListResult>;
  get(params: TriggersGetParams): Promise<TriggersGetResult>;
  /** Add `trigger` to each run summary a dispatch intent admitted (2.81); others are returned as they are. */
  withTriggers<T extends Pick<RunSummaryView, "id" | "trigger">>(runs: readonly T[]): Promise<T[]>;
  /** The source's change seam, when it has one. */
  readonly changes: TriggerChangeSource | undefined;
}

export interface TriggerChangeSource {
  onChange(listener: (change: TriggerChange) => void): () => void;
}

/** Bytes `value` takes as JSON: what the wire carries. */
const bytes = (value: unknown): number => Buffer.byteLength(JSON.stringify(value), "utf8");

/**
 * The longest prefix of `items` with at most `count` entries and at most `max` bytes as a JSON
 * array, and how many were left out. Never a partial entry.
 */
export function within<T>(items: readonly T[], count: number, max: number): { kept: T[]; omitted: number } {
  const kept: T[] = [];
  let used = 2;
  for (const item of items) {
    if (kept.length === count) break;
    const size = bytes(item) + (kept.length ? 1 : 0);
    if (used + size > max) break;
    kept.push(item);
    used += size;
  }
  return { kept, omitted: items.length - kept.length };
}

/**
 * Room left for rows once the frame around a result is counted: the response envelope and its id,
 * which `bytes(result)` does not see.
 */
const RESULT_BUDGET = TRIGGERS_RESULT_MAX_BYTES - 1024;

/** A row that alone does not fit an empty page: the caps above make this a store fault. */
const overBudget = (what: string, details: Record<string, unknown>) =>
  new OrreryError("STORE_FORMAT", `a feedback trigger ${what} does not fit one answer`, {
    reason: "over-budget",
    ...details,
  });

const UNKNOWN_HEALTH: TriggerSourceHealthView = { state: "unknown", dropped: 0, saturatedPrs: 0 };

function healthView(health: TriggerSourceHealth | undefined): TriggerSourceHealthView {
  if (!health) return UNKNOWN_HEALTH;
  return {
    state: health.state,
    ...(health.reason !== undefined ? { reason: health.reason } : {}),
    ...(health.lastCompleteScanAt !== undefined ? { lastCompleteScanAt: health.lastCompleteScanAt } : {}),
    ...(health.lastScanAt !== undefined ? { lastScanAt: health.lastScanAt } : {}),
    dropped: health.dropped,
    saturatedPrs: health.saturatedPrs,
  };
}

function laneCounts(lanes: readonly FeedbackLane[]): TriggerSummaryView["lanes"] {
  const counts: TriggerSummaryView["lanes"] = {};
  for (const lane of lanes) counts[lane.state] = (counts[lane.state] ?? 0) + 1;
  return counts;
}

function effectView({ intent, outcome }: TriggerEffectRecord): TriggerEffectView {
  return {
    effectId: intent.effectId,
    kind: intent.kind,
    runId: intent.runId,
    createdAt: intent.createdAt,
    ...(intent.kind === "push"
      ? { ref: intent.ref, expectedHead: intent.expectedHead, candidate: intent.candidate }
      : {}),
    ...(outcome
      ? {
          outcome: {
            outcome: outcome.outcome,
            ...(outcome.reason !== undefined ? { reason: outcome.reason } : {}),
            at: outcome.at,
            ...(outcome.kind === "push" && outcome.remoteHead !== undefined ? { remoteHead: outcome.remoteHead } : {}),
            ...(outcome.kind === "comment" && outcome.commentId !== undefined ? { commentId: outcome.commentId } : {}),
          },
        }
      : {}),
  };
}

/** The order `triggers.get` pages lanes in: by pull request number, highest first. It never moves. */
function laneOrder(a: FeedbackLane, b: FeedbackLane): number {
  return b.key.prNumber - a.key.prNumber;
}

export function triggersModel(options: TriggersModelOptions): TriggersModel {
  const { source } = options;
  const now = options.now ?? (() => new Date());
  const today = () => now().toISOString().slice(0, 10);

  const summary = async (binding: FeedbackBinding, lanes: readonly FeedbackLane[]): Promise<TriggerSummaryView> => {
    const reviewers = within(
      binding.reviewers.map(({ id, login }) => ({ id, login })),
      TRIGGER_REVIEWERS_MAX,
      TRIGGER_LIST_FIELD_MAX_BYTES,
    );
    return {
      bindingId: binding.bindingId,
      revision: binding.revision,
      provider: binding.provider,
      repositoryId: binding.repositoryId,
      repositoryName: binding.repositoryName,
      state: binding.state,
      ...(binding.reason !== undefined ? { reason: binding.reason } : {}),
      workflowId: binding.workflowId,
      agentId: binding.agentId,
      reviewers: reviewers.kept,
      omittedReviewers: reviewers.omitted,
      source: healthView(await source.health(binding.bindingId)),
      events: await source.eventCounts(binding.bindingId),
      lanes: laneCounts(lanes),
    };
  };

  const batchView = async (batch: FeedbackBatch): Promise<TriggerBatchView> => {
    const dispatch = await source.dispatch(batch.batchId);
    const events = within(
      batch.events.map(({ eventId, kind, nativeId }) => ({ eventId, kind, nativeId })),
      TRIGGER_BATCH_EVENTS_MAX,
      TRIGGER_LIST_FIELD_MAX_BYTES,
    );
    const effects = within(
      (await source.effects(batch.batchId)).map(effectView),
      TRIGGER_BATCH_EFFECTS_MAX,
      TRIGGER_LIST_FIELD_MAX_BYTES,
    );
    return {
      batchId: batch.batchId,
      sequence: batch.sequence,
      headSha: batch.headSha,
      bindingRevision: batch.bindingRevision,
      profileDigest: batch.profileDigest,
      ruleVersion: batch.ruleVersion,
      sealedAt: batch.sealedAt,
      events: events.kept,
      omittedEvents: events.omitted,
      ...(dispatch
        ? {
            dispatch: {
              createdAt: dispatch.createdAt,
              ...(dispatch.receipt?.operationId !== undefined ? { operationId: dispatch.receipt.operationId } : {}),
              ...(dispatch.receipt?.admissionId !== undefined ? { admissionId: dispatch.receipt.admissionId } : {}),
              ...(dispatch.receipt?.runId !== undefined ? { runId: dispatch.receipt.runId } : {}),
            },
          }
        : {}),
      effects: effects.kept,
      omittedEffects: effects.omitted,
    };
  };

  const laneView = async (lane: FeedbackLane): Promise<TriggerLaneView> => {
    // One more than is shown, to say whether there are older ones without counting them all.
    const batches = await source.batches(lane.key, TRIGGER_LANE_BATCHES_MAX + 1);
    return {
      prNumber: lane.key.prNumber,
      state: lane.state,
      ...(lane.reason !== undefined ? { reason: lane.reason } : {}),
      ...(lane.activeBatchId !== undefined ? { activeBatchId: lane.activeBatchId } : {}),
      pending: lane.pending.length,
      ...(lane.pendingFirstAt !== undefined ? { pendingFirstAt: lane.pendingFirstAt } : {}),
      ...(lane.pendingLastAt !== undefined ? { pendingLastAt: lane.pendingLastAt } : {}),
      rounds: lane.rounds,
      // A quota counted on another day is today's zero, not yesterday's count.
      batchesToday: lane.quota.day === today() ? lane.quota.batches : 0,
      updatedAt: lane.updatedAt,
      batches: await Promise.all(batches.slice(0, TRIGGER_LANE_BATCHES_MAX).map(batchView)),
      olderBatches: batches.length > TRIGGER_LANE_BATCHES_MAX,
    };
  };

  return {
    changes: source.onChange ? { onChange: (listener) => source.onChange!(listener) } : undefined,

    async withTriggers(runs) {
      if (!runs.length) return [...runs];
      const known = await source.runTriggers(runs.map((run) => run.id));
      return runs.map((run) => {
        const trigger = known.get(run.id);
        return trigger ? { ...run, trigger: { ...trigger } } : run;
      });
    },

    async list(params = {}) {
      const asOf = now().toISOString();
      const limit = params.limit ?? TRIGGERS_LIST_LIMIT_DEFAULT;
      const after = params.cursor;
      // By id: an id never changes, so a page's place in the order never moves.
      const bindings = [...(await source.bindings())]
        .filter((binding) => after === undefined || binding.bindingId > after)
        .sort((a, b) => (a.bindingId < b.bindingId ? -1 : a.bindingId > b.bindingId ? 1 : 0));
      const result: TriggersListResult = { triggers: [], asOf };
      let used = bytes(result) + bytes({ nextCursor: "x".repeat(200) });
      for (const binding of bindings) {
        if (result.triggers.length === limit) break;
        const view = await summary(binding, await source.lanes(binding));
        const size = bytes(view) + 1;
        if (used + size > RESULT_BUDGET) {
          if (!result.triggers.length) throw overBudget("summary", { bindingId: binding.bindingId });
          break;
        }
        result.triggers.push(view);
        used += size;
      }
      const last = result.triggers.at(-1);
      if (last && bindings.length > result.triggers.length) result.nextCursor = last.bindingId;
      return result;
    },

    async get(params) {
      const asOf = now().toISOString();
      const binding = await source.binding(params.bindingId);
      if (!binding)
        throw new OrreryError("TRIGGER_NOT_FOUND", `no feedback trigger '${params.bindingId}' in this workspace`, {
          bindingId: params.bindingId,
        });
      const lanes = await source.lanes(binding);
      const states = params.laneStates ? new Set(params.laneStates) : undefined;
      const matching = lanes.filter((lane) => !states || states.has(lane.state)).sort(laneOrder);
      const after = params.laneCursor;
      const rest = after === undefined ? matching : matching.filter((lane) => lane.key.prNumber < after);
      const limit = params.laneLimit ?? TRIGGER_LANES_LIMIT_DEFAULT;
      const branches = within(binding.protectedBranches, TRIGGER_PROTECTED_BRANCHES_MAX, TRIGGER_LIST_FIELD_MAX_BYTES);
      const trigger: TriggerDetailView = {
        ...(await summary(binding, lanes)),
        profileDigest: binding.profileDigest,
        protectedBranches: branches.kept,
        omittedProtectedBranches: branches.omitted,
        limits: { ...binding.limits },
        ...(binding.baseline ? { baseline: { ...binding.baseline } } : {}),
        laneViews: [],
        lanesTotal: matching.length,
      };
      const result: TriggersGetResult = { trigger, asOf };
      let used = bytes(result) + bytes({ nextLaneCursor: Number.MAX_SAFE_INTEGER });
      // One lane at a time, so a page reads no more of the stores than it can send.
      for (const lane of rest) {
        if (trigger.laneViews.length === limit) break;
        const view = await laneView(lane);
        const size = bytes(view) + 1;
        if (used + size > RESULT_BUDGET) {
          if (!trigger.laneViews.length)
            throw overBudget("lane", { bindingId: binding.bindingId, prNumber: lane.key.prNumber });
          break;
        }
        trigger.laneViews.push(view);
        used += size;
      }
      const last = trigger.laneViews.at(-1);
      if (last && rest.length > trigger.laneViews.length) trigger.nextLaneCursor = last.prNumber;
      return result;
    },
  };
}
