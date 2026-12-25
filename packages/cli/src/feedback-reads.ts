/**
 * The trigger reads `orrery serve` answers with the flag on (#1852, #2152; experimental flag
 * `feedback-triggers`): `triggers.list` and `triggers.get` over the stores the pipeline writes
 * (`feedback-pipeline.ts`), and `intake.list` and `intake.get` over the intake journal and its
 * protected payloads (#454).
 *
 * Reader paths never write. Every method here reads a file whole and parses it (the binding store,
 * the lane, batch and intent documents, the effect outbox's and the intake journal's logs); none
 * takes a lock, repairs a torn tail, creates a directory or moves a cursor. The poller's health is
 * the poller's own in-memory record, and changes are what this process's pipeline reports after a
 * cycle, ids only. A source health is `unknown` until this process has polled it.
 *
 * The intake reads show a binding and its observation as they stood at one moment (`current`),
 * though they are in two files: the binding is read before and after the journal, and the answer
 * is given only when both reads found the same generation. A generation is the digest of the whole
 * stored binding, its revision and its credential's id included, so it changes with every write and
 * a binding enrolled again under the same id never repeats one: equal at both ends means unchanged
 * between them, when the journal was read.
 *
 * Experimental, not a certified guard: each read lists its store whole (none is paged on disk), so a
 * read costs what the stores hold.
 */
import {
  OrreryError,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackEventState,
  type FeedbackLane,
  type FeedbackLaneKey,
} from "@orrery/core";
import type {
  IntakeBinding,
  IntakeReadSource,
  RunTriggerView,
  TriggerChange,
  TriggerHeldRun,
  TriggerSourceHealth,
  TriggersReadSource,
} from "@orrery/daemon";
import type { IntakeHealth } from "@orrery/integrations/github";
import {
  documentVersion,
  EffectOutbox,
  feedbackContentDigest,
  feedbackOutboxId,
  JsonFileDocumentStore,
  StoredFeedbackBatchSchema,
  StoredFeedbackIntentSchema,
  type FeedbackBindingStore,
  type IntakeJournal,
  type IntakePayloadStore,
} from "@orrery/store";
import { feedbackLaneFiles, feedbackLaneStore, feedbackOutboxInbox } from "./feedback-pipeline.js";

export interface FeedbackReadsWiring {
  storeDir: string;
  workspaceId: string;
  /** Only `list` and `get` are called. */
  bindings: Pick<FeedbackBindingStore, "list" | "get">;
  /** Only `events` is called. */
  journal: Pick<IntakeJournal, "events">;
  /** The protected payloads behind the journal; only `get` is called. */
  payloads: Pick<IntakePayloadStore, "get">;
}

/** The read source, with the seams the running poller and pipeline fill in once they start. */
export interface FeedbackReads {
  source: TriggersReadSource;
  /** What `intake.list` and `intake.get` read. */
  intake: IntakeReadSource;
  /**
   * The runs the binding's lanes hold now, for a pause that also cancels: each lane's active batch
   * whose dispatch intent recorded its admitted run. A run that has ended may still be among them.
   */
  heldRuns: (binding: FeedbackBinding) => Promise<TriggerHeldRun[]>;
  /** The poller whose health the reads show; until then every source is `unknown`. */
  attachHealth: (health: () => readonly IntakeHealth[]) => void;
  /** Tell `triggers.changed` subscribers about a change this process made. */
  changed: (change: TriggerChange) => void;
}

/** The poller's record as the read model takes it: its state in the protocol's words. */
export function triggerSourceHealth(health: IntakeHealth): TriggerSourceHealth {
  const state =
    health.state === "blocked"
      ? "failing"
      : health.state === "backoff" || health.state === "saturated"
        ? health.state
        : "healthy";
  return {
    state,
    reason: health.reason,
    lastCompleteScanAt: health.lastCompleteAt,
    lastScanAt: health.lastScanAt,
    dropped: health.counts?.dropped ?? 0,
    saturatedPrs: health.saturated?.prNumbers.length ?? 0,
  };
}

/** How often `current` reads again when the binding was written while it read. */
const SNAPSHOT_ATTEMPTS = 5;

/** The binding as the intake reads hold it; see the module comment for its generation. */
const intakeBinding = (binding: FeedbackBinding): IntakeBinding => ({
  repositoryId: binding.repositoryId,
  generation: documentVersion(binding),
});

const sameLane = (a: FeedbackLaneKey, b: FeedbackLaneKey) =>
  a.workspaceId === b.workspaceId && a.repositoryId === b.repositoryId && a.prNumber === b.prNumber;

export function feedbackReads(wiring: FeedbackReadsWiring): FeedbackReads {
  const { workspaceId } = wiring;
  const files = feedbackLaneFiles(wiring.storeDir);
  const lanes = feedbackLaneStore(wiring.storeDir);
  const batches = new JsonFileDocumentStore(files.batches, StoredFeedbackBatchSchema);
  const intents = new JsonFileDocumentStore(files.intents, StoredFeedbackIntentSchema);
  const outbox = new EffectOutbox(feedbackOutboxInbox(wiring.storeDir));
  const listeners = new Set<(change: TriggerChange) => void>();
  let health: () => readonly IntakeHealth[] = () => [];

  const ours = (binding: FeedbackBinding | undefined) =>
    binding !== undefined && binding.workspaceId === workspaceId ? binding : undefined;

  const source: TriggersReadSource = {
    async bindings() {
      return (await wiring.bindings.list()).filter((binding) => binding.workspaceId === workspaceId);
    },
    async binding(bindingId) {
      return ours(await wiring.bindings.get(bindingId));
    },
    async lanes(binding): Promise<FeedbackLane[]> {
      return lanes.list({ workspaceId, repositoryId: binding.repositoryId });
    },
    async batches(key, limit): Promise<FeedbackBatch[]> {
      const sealed = await batches.list(({ batch }) => sameLane(batch.lane, key));
      return sealed
        .map(({ batch }) => batch)
        .sort((a, b) => b.sequence - a.sequence)
        .slice(0, limit);
    },
    async dispatch(batchId) {
      return lanes.getIntent(batchId);
    },
    async effects(batchId) {
      const [batch] = await batches.list(({ batch }) => batch.batchId === batchId);
      if (!batch || batch.batch.lane.workspaceId !== workspaceId) return [];
      // The outbox keeps one log per repository; its views are in the order their intents were written.
      const views = await outbox.list(feedbackOutboxId(batch.batch.lane.repositoryId));
      return views
        .filter((view) => view.intent.batchId === batchId)
        .map((view) => ({ intent: view.intent, outcome: view.outcome ?? view.uncertain }));
    },
    async health(bindingId) {
      const record = health().find((h) => h.bindingId === bindingId);
      return record ? triggerSourceHealth(record) : undefined;
    },
    async eventCounts(bindingId) {
      const counts: Record<FeedbackEventState, number> = {
        baseline: 0,
        accepted: 0,
        suppressed: 0,
        superseded: 0,
        tombstoned: 0,
      };
      const binding = ours(await wiring.bindings.get(bindingId));
      if (!binding) return counts;
      // The latest observation of each event decides its state.
      const latest = new Map<string, { seq: number; state: FeedbackEventState }>();
      for (const { event } of await wiring.journal.events(binding.repositoryId)) {
        if (event.source.bindingId !== bindingId) continue;
        const seen = latest.get(event.eventId);
        if (!seen || seen.seq < event.observationSeq)
          latest.set(event.eventId, { seq: event.observationSeq, state: event.state });
      }
      for (const { state } of latest.values()) counts[state]++;
      return counts;
    },
    async runTriggers(runIds) {
      const out = new Map<string, RunTriggerView>();
      if (runIds.length === 0) return out;
      const wanted = new Set(runIds);
      // Only a run a dispatch intent recorded as its admitted run, with the batch that intent names.
      const admitted = await intents.list(({ intent }) => {
        const runId = intent.receipt?.runId;
        return runId !== undefined && wanted.has(runId) && intent.lane.workspaceId === workspaceId;
      });
      for (const { intent } of admitted) {
        const sealed = (await batches.list(({ batch }) => batch.batchId === intent.batchId))[0]?.batch;
        if (!sealed || !sameLane(sealed.lane, intent.lane)) continue;
        out.set(intent.receipt!.runId!, {
          bindingId: sealed.bindingId,
          repositoryId: intent.lane.repositoryId,
          prNumber: intent.lane.prNumber,
          batchId: intent.batchId,
        });
      }
      return out;
    },
    onChange(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };

  const observations = async (binding: FeedbackBinding) =>
    (await wiring.journal.events(binding.repositoryId))
      .map(({ event }) => event)
      .filter((event) => event.source.bindingId === binding.bindingId);

  const intake: IntakeReadSource = {
    async binding(bindingId) {
      const binding = ours(await wiring.bindings.get(bindingId));
      return binding && intakeBinding(binding);
    },
    async events(bindingId, { after, limit }) {
      const binding = ours(await wiring.bindings.get(bindingId));
      if (!binding) return [];
      return (await observations(binding))
        .filter((event) => after === undefined || event.observationSeq > after)
        .slice(0, limit);
    },
    async current(bindingId, eventId) {
      let before = ours(await wiring.bindings.get(bindingId));
      for (let attempt = 0; attempt < SNAPSHOT_ATTEMPTS; attempt++) {
        if (!before) return { binding: undefined, event: undefined };
        const event = (await observations(before)).find((e) => e.eventId === eventId);
        const after = ours(await wiring.bindings.get(bindingId));
        const held = intakeBinding(before);
        if (after && intakeBinding(after).generation === held.generation) return { binding: held, event };
        before = after;
      }
      throw new OrreryError("REVISION_STALE", `${bindingId} kept changing while it was read; read it again`, {
        bindingId,
        eventId,
      });
    },
    async payload(event) {
      // The store refuses a payload that is not this event's own, or not of its digest.
      const payload = await wiring.payloads.get(event);
      if (!payload) return undefined;
      return {
        contentDigest: feedbackContentDigest(payload),
        body: payload.body,
        ...(payload.kind === "review_comment"
          ? { path: payload.path, ...(payload.line !== null ? { line: payload.line } : {}) }
          : {}),
      };
    },
  };

  const heldRuns = async (binding: FeedbackBinding): Promise<TriggerHeldRun[]> => {
    const held: TriggerHeldRun[] = [];
    for (const lane of await lanes.list({ workspaceId, repositoryId: binding.repositoryId })) {
      if (lane.activeBatchId === undefined) continue;
      const [batch, intent] = await Promise.all([
        lanes.getBatch(lane.activeBatchId),
        lanes.getIntent(lane.activeBatchId),
      ]);
      const runId = intent?.receipt?.runId;
      if (!batch || runId === undefined || batch.bindingId !== binding.bindingId) continue;
      held.push({
        runId,
        bindingId: batch.bindingId,
        batchId: batch.batchId,
        bindingRevision: batch.bindingRevision,
      });
    }
    return held;
  };

  return {
    source,
    intake,
    heldRuns,
    attachHealth: (read) => {
      health = read;
    },
    changed: (change) => {
      for (const listener of listeners) {
        try {
          listener(change);
        } catch {
          // A listener's failure is its own; the others still hear the change.
        }
      }
    },
  };
}
