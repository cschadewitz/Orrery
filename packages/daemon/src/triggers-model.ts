/**
 * Feedback triggers' daemon reads (#1852, protocol 2.79; incubating flag `feedback-triggers`).
 *
 * `triggers.list` and `triggers.get` are answered from a `TriggersReadSource`: a read-only view of
 * the binding store, the lane store, the effect outbox, the intake journal's counts and the
 * poller's health record. The source has no method that writes, and this model calls nothing
 * else, so a read cannot advance a cursor, repair a projection or touch a lease; a store that
 * implements the source opens its files for reading only. Constructed only when the source is, so
 * without it the methods are not in the table and answer as unknown methods do.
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
  TRIGGER_LANE_BATCHES_MAX,
  TRIGGER_LANES_MAX,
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
  list(): Promise<TriggersListResult>;
  get(params: TriggersGetParams): Promise<TriggersGetResult>;
  /** Add `trigger` to each run summary a dispatch intent admitted (2.81); others are returned as they are. */
  withTriggers<T extends Pick<RunSummaryView, "id" | "trigger">>(runs: readonly T[]): Promise<T[]>;
  /** The source's change seam, when it has one. */
  readonly changes: TriggerChangeSource | undefined;
}

export interface TriggerChangeSource {
  onChange(listener: (change: TriggerChange) => void): () => void;
}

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

/** The order `triggers.get` shows lanes in: any that is not idle first, then the latest change. */
function laneOrder(a: FeedbackLane, b: FeedbackLane): number {
  const idle = Number(a.state === "idle") - Number(b.state === "idle");
  return idle || b.updatedAt.localeCompare(a.updatedAt) || a.key.prNumber - b.key.prNumber;
}

export function triggersModel(options: TriggersModelOptions): TriggersModel {
  const { source } = options;
  const now = options.now ?? (() => new Date());
  const today = () => now().toISOString().slice(0, 10);

  const summary = async (binding: FeedbackBinding, lanes: readonly FeedbackLane[]): Promise<TriggerSummaryView> => ({
    bindingId: binding.bindingId,
    revision: binding.revision,
    provider: binding.provider,
    repositoryId: binding.repositoryId,
    repositoryName: binding.repositoryName,
    state: binding.state,
    ...(binding.reason !== undefined ? { reason: binding.reason } : {}),
    workflowId: binding.workflowId,
    agentId: binding.agentId,
    reviewers: binding.reviewers.map(({ id, login }) => ({ id, login })),
    source: healthView(await source.health(binding.bindingId)),
    events: await source.eventCounts(binding.bindingId),
    lanes: laneCounts(lanes),
  });

  const batchView = async (batch: FeedbackBatch): Promise<TriggerBatchView> => {
    const dispatch = await source.dispatch(batch.batchId);
    const effects = await source.effects(batch.batchId);
    return {
      batchId: batch.batchId,
      sequence: batch.sequence,
      headSha: batch.headSha,
      bindingRevision: batch.bindingRevision,
      profileDigest: batch.profileDigest,
      ruleVersion: batch.ruleVersion,
      sealedAt: batch.sealedAt,
      events: batch.events.map(({ eventId, kind, nativeId }) => ({ eventId, kind, nativeId })),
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
      effects: effects.map(effectView),
    };
  };

  const laneView = async (lane: FeedbackLane): Promise<TriggerLaneView> => {
    const batches = await source.batches(lane.key, TRIGGER_LANE_BATCHES_MAX);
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

    async list() {
      const asOf = now().toISOString();
      const bindings = [...(await source.bindings())].sort(
        (a, b) => a.repositoryName.localeCompare(b.repositoryName) || a.bindingId.localeCompare(b.bindingId),
      );
      const triggers = await Promise.all(
        bindings.map(async (binding) => summary(binding, await source.lanes(binding))),
      );
      return { triggers, asOf };
    },

    async get(params) {
      const asOf = now().toISOString();
      const binding = await source.binding(params.bindingId);
      if (!binding)
        throw new OrreryError("TRIGGER_NOT_FOUND", `no feedback trigger '${params.bindingId}' in this workspace`, {
          bindingId: params.bindingId,
        });
      const lanes = [...(await source.lanes(binding))].sort(laneOrder);
      const shown = lanes.slice(0, TRIGGER_LANES_MAX);
      const trigger: TriggerDetailView = {
        ...(await summary(binding, lanes)),
        profileDigest: binding.profileDigest,
        protectedBranches: [...binding.protectedBranches],
        limits: { ...binding.limits },
        ...(binding.baseline ? { baseline: { ...binding.baseline } } : {}),
        laneViews: await Promise.all(shown.map(laneView)),
        omittedLanes: lanes.length - shown.length,
      };
      return { trigger, asOf };
    },
  };
}
