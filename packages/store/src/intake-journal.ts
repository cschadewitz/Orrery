/**
 * The intake journal (#450; feedback triggers #1852, incubating flag `feedback-triggers`): the
 * ninth store seam, on the `DurableInbox` base. It records what a source observed at a provider,
 * one log per source repository, and the checkpoint of the last complete scan in the same log.
 *
 * - **Identity.** An observation is unique on `(repositoryId, kind, nativeId, contentDigest)`. The
 *   same observation again (a replay, a rescan) is a no-op that returns the stored one; a different
 *   `contentDigest` for the same `(kind, nativeId)` is a new observation of the same event (an
 *   edit). `eventId` is derived from that identity, so it is the same on every backend and never
 *   recycled. A deleted event gets a tombstone; nothing is observed for it after that.
 * - **Order.** `observationSeq` numbers a source's observations gap-free from 0 (the inbox's
 *   `streamSeq` for the `observation` stream); `observedAt` is the store's clock at the write.
 *   Neither ever decides whether something is new.
 * - **Checkpoint after records.** A checkpoint is a record of the same log (`checkpoint` stream),
 *   numbered by `generation` from 1, so it is ordered after every observation it covers by
 *   construction. A writer names the generation it read; another writer that got there first is
 *   `RETRY_CONFLICT` and nothing is written.
 * - **Baseline.** Enrollment records what already existed as `baseline` observations, then one
 *   write-once baseline record per binding (`baseline` stream): the open pull requests it read in
 *   full and the highest pull request number at enrollment. A pull request at or below that number
 *   that was not in the baseline is adopted (its existing feedback baselined) the first time a scan
 *   reads it in full, and the adoption is recorded in the same stream. The binding is enrolling
 *   until its baseline record exists.
 * - **Consumers and fencing** are the inbox's: named consumers with their own cursors (the router
 *   is one, a coordinator could be another), and a fence that refuses a writer that lost its lease.
 * - **Readers never write.** Every read is a read of the log; nothing is cached or repaired.
 * - **No prose.** Records carry ids, digests, states and reason codes. Reviewer text lives in
 *   protected storage, named by `payloadRef`.
 *
 * Files: `<store>/intake/github-<repositoryId>.jsonl` on every durable backend (SQLite included),
 * so no table, migration or store format epoch. See docs/contracts/store-contracts-v1.md.
 */
import { join } from "node:path";
import { z } from "zod";
import {
  FeedbackEventSchema,
  FEEDBACK_RECORD_VERSION,
  GitObjectIdSchema,
  GitHubNumericIdSchema,
  OrreryError,
  type Clock,
  type FeedbackEvent,
  type FeedbackEventKind,
  type FeedbackReasonCode,
  type Logger,
} from "@orrery/core";
import {
  InMemoryDurableInbox,
  inboxDigest,
  JsonlDurableInbox,
  type DurableInbox,
  type InboxFence,
  type InboxItem,
  type InboxWriteOptions,
} from "./durable-inbox.js";
import { documentVersion } from "./store-contracts.js";

/** The store subdirectory every durable backend keeps intake logs in. */
export const INTAKE_JOURNAL_DIR = "intake";
/** At most this many pull requests in one checkpoint: the tracked-PR bound with room to spare. */
export const INTAKE_CHECKPOINT_MAX_PRS = 200;

const OBSERVATION = "observation";
const CHECKPOINT = "checkpoint";
const BASELINE = "baseline";
/** At most this many pull requests in one baseline. */
export const INTAKE_BASELINE_MAX_PRS = 1_000;

// The envelope less what the journal assigns.
const { eventId: _eventId, observationSeq: _seq, observedAt: _at, ...observationShape } = FeedbackEventSchema.shape;

/** One stored observation: the event envelope without `eventId`, `observationSeq` and `observedAt`. */
const StoredObservationSchema = z.strictObject({ type: z.literal(OBSERVATION), ...observationShape });

/**
 * The last complete scan of a source. Written only after every observation it covers, and only
 * when the scan it describes was complete; a partial scan writes none.
 */
export const IntakeCheckpointSchema = z.strictObject({
  v: z.literal(FEEDBACK_RECORD_VERSION),
  /** Gap-free from 1. */
  generation: z.number().int().positive(),
  repositoryId: GitHubNumericIdSchema,
  bindingId: z.string().min(1).max(200),
  /** When the scan this checkpoint closes finished, by the writer's clock. */
  completedAt: z.string().datetime({ offset: true }),
  /** The open pull requests the scan read in full, with the head it saw on each. */
  prs: z
    .array(z.strictObject({ number: GitHubNumericIdSchema, headSha: GitObjectIdSchema }))
    .max(INTAKE_CHECKPOINT_MAX_PRS),
});
export type IntakeCheckpoint = z.infer<typeof IntakeCheckpointSchema>;

const StoredCheckpointSchema = z.strictObject({ type: z.literal(CHECKPOINT), checkpoint: IntakeCheckpointSchema });

/**
 * What existed when a binding was enrolled. Written once, after the `baseline` observations of
 * every pull request it names, and only when the scan read all of them in full.
 */
export const IntakeBaselineSchema = z.strictObject({
  v: z.literal(FEEDBACK_RECORD_VERSION),
  repositoryId: GitHubNumericIdSchema,
  bindingId: z.string().min(1).max(200),
  /** The highest pull request number of any state at enrollment; 0 when there was none. */
  maxPrNumber: z.number().int().nonnegative(),
  /** The open pull requests whose feedback was baselined, in full. */
  prNumbers: z.array(GitHubNumericIdSchema).max(INTAKE_BASELINE_MAX_PRS),
  completedAt: z.string().datetime({ offset: true }),
});
export type IntakeBaseline = z.infer<typeof IntakeBaselineSchema>;

const StoredBaselineSchema = z.strictObject({ type: z.literal(BASELINE), baseline: IntakeBaselineSchema });
/** A pull request at or below the baseline's number, not in it, whose feedback was baselined when first read. */
const StoredAdoptionSchema = z.strictObject({
  type: z.literal("adoption"),
  bindingId: z.string().min(1).max(200),
  prNumber: GitHubNumericIdSchema,
});

/** The inbox body: an observation, a checkpoint, a baseline or an adoption. */
export const IntakeRecordSchema = z.discriminatedUnion("type", [
  StoredObservationSchema,
  StoredCheckpointSchema,
  StoredBaselineSchema,
  StoredAdoptionSchema,
]);
export type IntakeRecord = z.infer<typeof IntakeRecordSchema>;

/** What a writer supplies for one observation. `state` is `baseline`, `accepted` or `suppressed`. */
export type IntakeObservation = Omit<FeedbackEvent, "eventId" | "observationSeq" | "observedAt">;

/** One observation as read, with its position in the source's log. */
export interface IntakeEntry {
  /** The inbox `seq`: what a consumer's cursor names. */
  seq: number;
  event: FeedbackEvent;
}

export interface IntakeQuery {
  /** Only entries after this `seq` (exclusive). */
  after?: number;
  /** At most this many, oldest first. */
  limit?: number;
}

export interface IntakeState {
  /** How many observations the source has. */
  observations: number;
  /** The last checkpoint's generation; 0 before the first. */
  generation: number;
  /** The inbox's next `seq`. */
  nextSeq: number;
  cursors: Record<string, number>;
  fence?: InboxFence;
}

export type IntakeWriteOptions = Pick<InboxWriteOptions, "fence" | "guard">;

/** A binding's baseline as read: the record, and the pull requests adopted since. */
export interface IntakeBaselineView extends IntakeBaseline {
  /** Sorted. */
  adopted: number[];
}

export interface IntakeJournal {
  /** Record one observation once; see the module comment. */
  observe(
    observation: IntakeObservation,
    options?: IntakeWriteOptions,
  ): Promise<{ event: FeedbackEvent; fresh: boolean }>;
  /**
   * Record that `(kind, nativeId)` is gone at the provider, as a tombstone of its last observation.
   * Undefined when it was never observed: there is nothing to tombstone.
   */
  tombstone(
    target: { repositoryId: number; kind: FeedbackEventKind; nativeId: number; reason: FeedbackReasonCode },
    options?: IntakeWriteOptions,
  ): Promise<{ event: FeedbackEvent; fresh: boolean } | undefined>;
  /** The source's observations, oldest first. */
  events(repositoryId: number, query?: IntakeQuery): Promise<IntakeEntry[]>;
  /** The observations after `consumer`'s cursor. */
  pending(repositoryId: number, consumer: string, query?: Omit<IntakeQuery, "after">): Promise<IntakeEntry[]>;
  /** Move `consumer`'s cursor to `seq` (an entry's `seq`), forward only. */
  advance(repositoryId: number, consumer: string, seq: number, options?: IntakeWriteOptions): Promise<void>;
  /** Every observation of one event, oldest first: the last is its current one. */
  history(repositoryId: number, kind: FeedbackEventKind, nativeId: number): Promise<FeedbackEvent[]>;
  /** The last checkpoint, if any. */
  checkpoint(repositoryId: number): Promise<IntakeCheckpoint | undefined>;
  /**
   * Write the next checkpoint. `expectedGeneration` is the generation the writer read (0 for
   * none); the new one is the next. Another checkpoint written since is `RETRY_CONFLICT`.
   */
  writeCheckpoint(
    checkpoint: Omit<IntakeCheckpoint, "v" | "generation">,
    expectedGeneration: number,
    options?: IntakeWriteOptions,
  ): Promise<IntakeCheckpoint>;
  /** The binding's baseline, if it was completed. Until then the binding is enrolling. */
  baseline(repositoryId: number, bindingId: string): Promise<IntakeBaselineView | undefined>;
  /**
   * Write the binding's baseline, once. A replay of the same record (whatever its `completedAt`)
   * returns the stored one; a different one is `RETRY_CONFLICT`. The caller writes it after the observations it covers.
   */
  writeBaseline(
    baseline: Omit<IntakeBaseline, "v">,
    options?: IntakeWriteOptions,
  ): Promise<{ baseline: IntakeBaseline; fresh: boolean }>;
  /**
   * Record that a pull request at or below the baseline's number, and not in it, had its existing
   * feedback baselined. Idempotent. Refused without a baseline, or for a pull request that is in
   * the baseline or above its number.
   */
  adopt(
    target: { repositoryId: number; bindingId: string; prNumber: number },
    options?: IntakeWriteOptions,
  ): Promise<{ fresh: boolean }>;
  /** Take the source's fence; every write must present it from then on. */
  acquireFence(repositoryId: number, holder: string, options?: Pick<InboxWriteOptions, "guard">): Promise<InboxFence>;
  state(repositoryId: number): Promise<IntakeState>;
  /** The repository ids that have a log. */
  sources(): Promise<number[]>;
}

/** The inbox id of a source repository's log. */
export function intakeInboxId(repositoryId: number): string {
  if (!GitHubNumericIdSchema.safeParse(repositoryId).success)
    throw new OrreryError("INBOX_INVALID", "a source repository id is a positive safe integer", { reason: "source" });
  return `github-${repositoryId}`;
}

/** The stable id of one observation: derived from its identity, the same on every backend. */
export function intakeEventId(identity: {
  repositoryId: number;
  kind: FeedbackEventKind;
  nativeId: number;
  contentDigest: string;
  tombstone?: boolean;
}): string {
  const { repositoryId, kind, nativeId, contentDigest, tombstone } = identity;
  return `iev_${documentVersion({ repositoryId, kind, nativeId, contentDigest, tombstone: tombstone === true }).slice(0, 32)}`;
}

const observationKey = (o: { kind: string; nativeId: number; contentDigest: string }) =>
  `${o.kind}:${o.nativeId}:${o.contentDigest}`;
const tombstoneKey = (o: { kind: string; nativeId: number }) => `${o.kind}:${o.nativeId}:tombstone`;

/**
 * What "the same observation" means under one key: the fields that identify it. A replay whose
 * subject, actor or review differs from the stored one is a conflict, not a no-op.
 */
function identityDigest(o: IntakeObservation, tombstone: boolean): string {
  return inboxDigest({
    repositoryId: o.source.repositoryId,
    kind: o.kind,
    nativeId: o.nativeId,
    contentDigest: o.contentDigest,
    reviewId: o.reviewId ?? null,
    prNumber: o.subject.prNumber,
    prNodeId: o.subject.prNodeId,
    actorId: o.actor.id,
    tombstone,
  });
}

function invalid(reason: string, message: string, details: Record<string, unknown> = {}): OrreryError {
  return new OrreryError("INBOX_INVALID", message, { reason, ...details });
}

/** The event an observation item reads as; a stored record that does not make one fails the read. */
function eventOf(item: InboxItem<IntakeRecord>): FeedbackEvent {
  const body = item.body;
  if (body.type !== OBSERVATION) throw new Error("not an observation");
  const { type: _type, ...observation } = body;
  const event = FeedbackEventSchema.safeParse({
    ...observation,
    eventId: intakeEventId({
      ...observation,
      repositoryId: observation.source.repositoryId,
      tombstone: observation.state === "tombstoned",
    }),
    observationSeq: item.streamSeq,
    observedAt: item.at,
  });
  if (!event.success)
    throw invalid("unreadable", `intake ${observation.source.repositoryId}: record ${item.seq} is not an event`, {
      seq: item.seq,
    });
  return event.data;
}

/** How many times a write that depends on what it read re-reads after another writer moved the log. */
const WRITE_ATTEMPTS = 8;

export class InboxIntakeJournal implements IntakeJournal {
  constructor(private readonly inbox: DurableInbox<IntakeRecord>) {}

  async observe(observation: IntakeObservation, options: IntakeWriteOptions = {}) {
    if (observation.state !== "baseline" && observation.state !== "accepted" && observation.state !== "suppressed")
      throw invalid("state", `an observation is written as baseline, accepted or suppressed, not ${observation.state}`);
    return this.write(observation, false, options);
  }

  async tombstone(
    target: { repositoryId: number; kind: FeedbackEventKind; nativeId: number; reason: FeedbackReasonCode },
    options: IntakeWriteOptions = {},
  ) {
    const last = (await this.history(target.repositoryId, target.kind, target.nativeId)).at(-1);
    if (!last) return undefined;
    const { eventId: _id, observationSeq: _seq, observedAt: _at, payloadRef: _payload, ...rest } = last;
    return this.write({ ...rest, state: "tombstoned", reason: target.reason }, true, options);
  }

  /** Validate, check against the log, and append at exactly the `seq` the check saw. */
  private async write(observation: IntakeObservation, tombstone: boolean, options: IntakeWriteOptions) {
    const repositoryId = observation.source.repositoryId;
    const inboxId = intakeInboxId(repositoryId);
    const body = StoredObservationSchema.safeParse({ type: OBSERVATION, ...observation });
    const provisional = FeedbackEventSchema.safeParse({
      ...observation,
      eventId: "pending",
      observationSeq: 0,
      observedAt: new Date(0).toISOString(),
    });
    if (!body.success || !provisional.success)
      throw invalid("observation", `intake ${repositoryId}: the observation does not match the event envelope`, {
        issues: (body.error ?? provisional.error)?.issues.slice(0, 5).map((i) => i.path.join(".")),
      });
    const key = tombstone ? tombstoneKey(observation) : observationKey(observation);
    for (let attempt = 0; attempt < WRITE_ATTEMPTS; attempt++) {
      const records = await this.inbox.read(inboxId);
      const replay = records.find((r) => r.type === "inbox.item" && r.key === key);
      // Nothing is observed of an event after its tombstone; a replay of the tombstone is fine.
      const gone = records.some((r) => r.type === "inbox.item" && r.key === tombstoneKey(observation));
      if (gone && !replay)
        throw new OrreryError(
          "RETRY_CONFLICT",
          `intake ${repositoryId}: ${observation.kind} ${observation.nativeId} is tombstoned`,
          {
            reason: "tombstoned",
            repositoryId,
          },
        );
      try {
        const { item, fresh } = await this.inbox.append(
          inboxId,
          { key, body: body.data, digest: identityDigest(observation, tombstone), stream: OBSERVATION },
          { ...options, expectedSeq: records.length },
        );
        return { event: eventOf(item), fresh };
      } catch (error) {
        if (error instanceof OrreryError && error.code === "REVISION_STALE" && error.details?.reason === "moved")
          continue;
        throw error;
      }
    }
    throw new OrreryError("RETRY_CONFLICT", `intake ${repositoryId} kept moving under this write; try again`, {
      reason: "contended",
      repositoryId,
    });
  }

  async events(repositoryId: number, query: IntakeQuery = {}): Promise<IntakeEntry[]> {
    const items = await this.inbox.items(intakeInboxId(repositoryId), { ...query, stream: OBSERVATION });
    return items.map((item) => ({ seq: item.seq, event: eventOf(item) }));
  }

  async pending(repositoryId: number, consumer: string, query: Omit<IntakeQuery, "after"> = {}) {
    const items = await this.inbox.pending(intakeInboxId(repositoryId), consumer, { ...query, stream: OBSERVATION });
    return items.map((item) => ({ seq: item.seq, event: eventOf(item) }));
  }

  async advance(repositoryId: number, consumer: string, seq: number, options: IntakeWriteOptions = {}) {
    await this.inbox.advance(intakeInboxId(repositoryId), consumer, seq, options);
  }

  async history(repositoryId: number, kind: FeedbackEventKind, nativeId: number): Promise<FeedbackEvent[]> {
    return (await this.events(repositoryId))
      .map((entry) => entry.event)
      .filter((event) => event.kind === kind && event.nativeId === nativeId);
  }

  async checkpoint(repositoryId: number): Promise<IntakeCheckpoint | undefined> {
    const items = await this.inbox.items(intakeInboxId(repositoryId), { stream: CHECKPOINT });
    const last = items.at(-1)?.body;
    return last?.type === CHECKPOINT ? last.checkpoint : undefined;
  }

  async writeCheckpoint(
    input: Omit<IntakeCheckpoint, "v" | "generation">,
    expectedGeneration: number,
    options: IntakeWriteOptions = {},
  ): Promise<IntakeCheckpoint> {
    if (!Number.isSafeInteger(expectedGeneration) || expectedGeneration < 0)
      throw invalid("generation", "an expected checkpoint generation is a whole number");
    const parsed = IntakeCheckpointSchema.safeParse({
      ...input,
      v: FEEDBACK_RECORD_VERSION,
      generation: expectedGeneration + 1,
    });
    if (!parsed.success) throw invalid("checkpoint", `intake ${input.repositoryId}: the checkpoint is not valid`);
    const { repositoryId, generation } = parsed.data;
    const inboxId = intakeInboxId(repositoryId);
    // The key is the generation: two writers that read the same one cannot both write the next.
    const key = `checkpoint:${generation}`;
    const body: IntakeRecord = { type: CHECKPOINT, checkpoint: parsed.data };
    for (let attempt = 0; attempt < WRITE_ATTEMPTS; attempt++) {
      const records = await this.inbox.read(inboxId);
      const stored = records.some((r) => r.type === "inbox.item" && r.key === key);
      const current = records.filter((r) => r.type === "inbox.item" && r.stream === CHECKPOINT).length;
      // A replay of the stored checkpoint returns it; anything else must extend exactly the last one.
      if (!stored && current !== expectedGeneration)
        throw new OrreryError("RETRY_CONFLICT", `intake ${repositoryId}: the checkpoint moved since it was read`, {
          reason: "checkpoint-moved",
          repositoryId,
          expectedGeneration,
          generation: current,
        });
      try {
        const { item } = await this.inbox.append(
          inboxId,
          { key, body, stream: CHECKPOINT },
          { ...options, ...(stored ? {} : { expectedSeq: records.length }) },
        );
        return (item.body as z.infer<typeof StoredCheckpointSchema>).checkpoint;
      } catch (error) {
        if (error instanceof OrreryError && error.code === "REVISION_STALE" && error.details?.reason === "moved")
          continue;
        throw error;
      }
    }
    throw new OrreryError("RETRY_CONFLICT", `intake ${repositoryId} kept moving under this write; try again`, {
      reason: "contended",
      repositoryId,
    });
  }

  async baseline(repositoryId: number, bindingId: string): Promise<IntakeBaselineView | undefined> {
    const items = await this.inbox.items(intakeInboxId(repositoryId), { stream: BASELINE });
    let baseline: IntakeBaseline | undefined;
    const adopted: number[] = [];
    for (const { body } of items) {
      if (body.type === BASELINE && body.baseline.bindingId === bindingId) baseline = body.baseline;
      else if (body.type === "adoption" && body.bindingId === bindingId) adopted.push(body.prNumber);
    }
    return baseline && { ...baseline, adopted: adopted.sort((a, b) => a - b) };
  }

  async writeBaseline(input: Omit<IntakeBaseline, "v">, options: IntakeWriteOptions = {}) {
    const parsed = IntakeBaselineSchema.safeParse({ ...input, v: FEEDBACK_RECORD_VERSION });
    if (!parsed.success) throw invalid("baseline", `intake ${input.repositoryId}: the baseline is not valid`);
    const baseline = { ...parsed.data, prNumbers: [...new Set(parsed.data.prNumbers)].sort((a, b) => a - b) };
    const { item, fresh } = await this.inbox.append(
      intakeInboxId(baseline.repositoryId),
      {
        key: `baseline:${baseline.bindingId}`,
        body: { type: BASELINE, baseline },
        // The same baseline taken again (a resumed enrollment) is a replay, whenever it finished.
        digest: inboxDigest({ ...baseline, completedAt: null }),
        stream: BASELINE,
      },
      options,
    );
    return { baseline: (item.body as z.infer<typeof StoredBaselineSchema>).baseline, fresh };
  }

  async adopt(
    target: { repositoryId: number; bindingId: string; prNumber: number },
    options: IntakeWriteOptions = {},
  ): Promise<{ fresh: boolean }> {
    const { repositoryId, bindingId, prNumber } = target;
    const parsed = StoredAdoptionSchema.safeParse({ type: "adoption", bindingId, prNumber });
    if (!parsed.success) throw invalid("adoption", `intake ${repositoryId}: the adoption is not valid`);
    // The baseline is write-once, so what is checked here cannot change before the append.
    const baseline = await this.baseline(repositoryId, bindingId);
    if (!baseline)
      throw invalid("no-baseline", `intake ${repositoryId}: binding ${bindingId} has no baseline to adopt into`);
    if (prNumber > baseline.maxPrNumber || baseline.prNumbers.includes(prNumber))
      throw invalid("not-adoptable", `intake ${repositoryId}: pull request ${prNumber} is not adopted by a baseline`, {
        prNumber,
      });
    const { fresh } = await this.inbox.append(
      intakeInboxId(repositoryId),
      { key: `adoption:${bindingId}:${prNumber}`, body: parsed.data, stream: BASELINE },
      options,
    );
    return { fresh };
  }

  acquireFence(repositoryId: number, holder: string, options: Pick<InboxWriteOptions, "guard"> = {}) {
    return this.inbox.acquireFence(intakeInboxId(repositoryId), holder, options);
  }

  async state(repositoryId: number): Promise<IntakeState> {
    const inboxId = intakeInboxId(repositoryId);
    const records = await this.inbox.read(inboxId);
    const state = await this.inbox.state(inboxId);
    let observations = 0;
    let generation = 0;
    for (const r of records) {
      if (r.type !== "inbox.item") continue;
      if (r.stream === OBSERVATION) observations++;
      else if (r.stream === CHECKPOINT) generation++;
    }
    return { observations, generation, ...state };
  }

  async sources(): Promise<number[]> {
    return (await this.inbox.list())
      .map((id) => /^github-(\d+)$/.exec(id)?.[1])
      .filter((id): id is string => id !== undefined)
      .map(Number)
      .filter((id) => GitHubNumericIdSchema.safeParse(id).success)
      .sort((a, b) => a - b);
  }
}

/** The intake journal in this process's memory. No durability. */
export function inMemoryIntakeJournal(clock?: Clock): IntakeJournal {
  return new InboxIntakeJournal(new InMemoryDurableInbox<IntakeRecord>(IntakeRecordSchema, clock));
}

/** The intake journal under `<storeDir>/intake`, on any durable backend. */
export function jsonlIntakeJournal(storeDir: string, options: { clock?: Clock; logger?: Logger } = {}): IntakeJournal {
  return new InboxIntakeJournal(
    new JsonlDurableInbox<IntakeRecord>(join(storeDir, INTAKE_JOURNAL_DIR), IntakeRecordSchema, options),
  );
}
