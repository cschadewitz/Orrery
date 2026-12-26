/**
 * Feedback lanes and sealed batches (#452; experimental flag `feedback-triggers`, #1852): one lane
 * document per `(workspaceId, repositoryId, prNumber)` and one immutable record per sealed batch.
 * Design: docs/feedback-triggers.md, "Lane and batch".
 *
 * Both sit on a `VersionedDocumentStore` (memory, file or SQLite), so every write is a
 * compare-and-swap on the stored version, atomic across processes where the backend is.
 *
 * - **Lanes.** A write names the generation it read (`null`: the lane must not exist yet) and
 *   stores `generation + 1`. It also presents the writer's fence token: a token lower than the
 *   one the lane was last written under is refused (`REVISION_STALE`, reason `fenced`), so a
 *   dispatcher that lost its lease cannot write a lane its successor has written. The writer's
 *   `guard` wraps the write (the lease store's `withOwnership`), so a stale holder is refused even
 *   for a lane its successor has not reached yet.
 * - **Batches.** Write-once by `batchId`, which is the digest of the batch's content. The same
 *   batch again is a no-op; another batch under that id is `RETRY_CONFLICT`.
 * - **Dispatch intents.** One per batch, written before the admission call: the exact command
 *   and idempotency key, write-once (another intent for the batch is `RETRY_CONFLICT`). Its
 *   receipt is filled once from the admission's answer and never changed afterwards.
 * - **Readers never write.**
 */
import { z } from "zod";
import {
  FeedbackBatchSchema,
  FeedbackDispatchIntentSchema,
  FeedbackLaneSchema,
  OrreryError,
  type FeedbackBatch,
  type FeedbackDispatchIntent,
  type FeedbackLane,
  type FeedbackLaneKey,
} from "@orrery/core";
import { documentVersion, type VersionedDocumentStore } from "./store-contracts.js";

/** The document id of a lane. */
export function feedbackLaneId(key: FeedbackLaneKey): string {
  return `lane:${key.workspaceId}:${key.repositoryId}:${key.prNumber}`;
}

/** A lane as stored: its document id and the lane. */
export const StoredFeedbackLaneSchema = z.strictObject({ id: z.string(), lane: FeedbackLaneSchema });
export type StoredFeedbackLane = z.infer<typeof StoredFeedbackLaneSchema>;
/** A batch as stored: its document id (the batch id) and the batch. */
export const StoredFeedbackBatchSchema = z.strictObject({ id: z.string(), batch: FeedbackBatchSchema });
export type StoredFeedbackBatch = z.infer<typeof StoredFeedbackBatchSchema>;
/** A dispatch intent as stored: its document id (the batch id) and the intent. */
export const StoredFeedbackIntentSchema = z.strictObject({ id: z.string(), intent: FeedbackDispatchIntentSchema });
export type StoredFeedbackIntent = z.infer<typeof StoredFeedbackIntentSchema>;

/** Who is writing: its fence token, and the wrapper that checks it still holds its lease. */
export interface FeedbackLaneWriter {
  fence: number;
  /** Runs the write; throws to refuse it. The lease store's `withOwnership`, typically. */
  guard?: <T>(write: () => Promise<T>) => Promise<T>;
}

const stale = (message: string, details: Record<string, unknown>) =>
  new OrreryError("REVISION_STALE", message, details);

export class FeedbackLaneStore {
  constructor(
    private readonly lanes: VersionedDocumentStore<StoredFeedbackLane>,
    private readonly batches: VersionedDocumentStore<StoredFeedbackBatch>,
    private readonly intents?: VersionedDocumentStore<StoredFeedbackIntent>,
  ) {}

  private intentStore(): VersionedDocumentStore<StoredFeedbackIntent> {
    if (!this.intents) throw new OrreryError("NOT_SUPPORTED", "this lane store keeps no dispatch intents");
    return this.intents;
  }

  async getIntent(batchId: string): Promise<FeedbackDispatchIntent | undefined> {
    return (await this.intentStore().get(batchId))?.intent;
  }

  /**
   * Store the dispatch intent for its batch once, before the admission call. The same intent again
   * (whenever it was built) returns the stored one, with any receipt it has; a different one is
   * `RETRY_CONFLICT`.
   */
  async putIntent(intent: FeedbackDispatchIntent, writer: FeedbackLaneWriter): Promise<FeedbackDispatchIntent> {
    const parsed = FeedbackDispatchIntentSchema.parse(intent);
    if (parsed.receipt) throw new OrreryError("CONFIG_INVALID", "an intent is stored before its receipt exists");
    const run = writer.guard ?? (<T>(write: () => Promise<T>) => write());
    return run(async () => {
      const store = this.intentStore();
      const result = await store.putIfVersion({ id: parsed.batchId, intent: structuredClone(parsed) }, null);
      if (result.ok) return parsed;
      const existing = result.current?.doc.intent;
      if (existing && intentCommand(existing) === intentCommand(parsed)) return existing;
      throw new OrreryError("RETRY_CONFLICT", `another dispatch intent is stored for batch ${parsed.batchId}`);
    });
  }

  /** Record the admission's receipt on a batch's intent, once. The same receipt again is a no-op. */
  async recordReceipt(
    batchId: string,
    receipt: NonNullable<FeedbackDispatchIntent["receipt"]>,
    writer: FeedbackLaneWriter,
  ): Promise<FeedbackDispatchIntent> {
    const run = writer.guard ?? (<T>(write: () => Promise<T>) => write());
    return run(async () => {
      const store = this.intentStore();
      const current = await store.getVersioned(batchId);
      if (!current) throw new OrreryError("CONFIG_INVALID", `no dispatch intent for batch ${batchId}`);
      const stored = current.doc.intent.receipt;
      if (stored) {
        // A receipt only ever gains what it lacked; nothing it says is replaced.
        const fields = ["operationId", "admissionId", "runId"] as const;
        if (fields.some((k) => stored[k] !== undefined && receipt[k] !== undefined && stored[k] !== receipt[k]))
          throw new OrreryError("RETRY_CONFLICT", `batch ${batchId}'s receipt already names another admission`);
        if (fields.every((k) => receipt[k] === undefined || stored[k] !== undefined)) return current.doc.intent;
      }
      const intent = FeedbackDispatchIntentSchema.parse({ ...current.doc.intent, receipt: { ...stored, ...receipt } });
      const result = await store.putIfVersion({ id: batchId, intent }, current.version);
      if (!result.ok) throw stale(`batch ${batchId}'s intent moved while its receipt was written`, { reason: "moved" });
      return intent;
    });
  }

  async get(key: FeedbackLaneKey): Promise<FeedbackLane | undefined> {
    return (await this.lanes.get(feedbackLaneId(key)))?.lane;
  }

  /** Every lane, or those of one repository. */
  async list(filter?: { workspaceId: string; repositoryId: number }): Promise<FeedbackLane[]> {
    const all = await this.lanes.list(
      filter &&
        (({ lane }) => lane.key.workspaceId === filter.workspaceId && lane.key.repositoryId === filter.repositoryId),
    );
    return all.map(({ lane }) => lane);
  }

  /**
   * At most `limit` lanes, in lane-id order after the cursor `after` (a `next` this returned
   * earlier), and the cursor for the page after; `next` is absent once the last page is read.
   * Reads at most `limit` documents, whatever their state.
   */
  async page(options: { limit: number; after?: string }): Promise<{ lanes: FeedbackLane[]; next?: string }> {
    const page = await this.lanes.query({
      limit: options.limit,
      ...(options.after !== undefined ? { after: options.after } : {}),
    });
    return { lanes: page.items.map(({ lane }) => lane), ...(page.next !== undefined ? { next: page.next } : {}) };
  }

  /**
   * Write `lane`, which must be at generation `expected + 1` (`0` when `expected` is `null`), only
   * while the stored lane is still at `expected` and was not written under a higher fence.
   */
  async write(lane: FeedbackLane, expected: number | null, writer: FeedbackLaneWriter): Promise<FeedbackLane> {
    const next = FeedbackLaneSchema.parse(lane);
    const id = feedbackLaneId(next.key);
    if (next.generation !== (expected === null ? 0 : expected + 1))
      throw new OrreryError("CONFIG_INVALID", `a lane write moves its generation by one (lane ${id})`);
    if (next.fence !== writer.fence)
      throw new OrreryError("CONFIG_INVALID", `a lane is written under the writer's own fence (lane ${id})`);
    const run = writer.guard ?? (<T>(write: () => Promise<T>) => write());
    return run(async () => {
      const current = await this.lanes.getVersioned(id);
      const generation = current ? current.doc.lane.generation : null;
      if (generation !== expected)
        throw stale(`lane ${id} is at generation ${generation ?? "none"}, not ${expected ?? "none"}`, {
          reason: "moved",
          generation,
        });
      if (current && current.doc.lane.fence > writer.fence)
        throw stale(`lane ${id} was written under fence ${current.doc.lane.fence}; fence ${writer.fence} is stale`, {
          reason: "fenced",
          fence: current.doc.lane.fence,
        });
      const result = await this.lanes.putIfVersion(
        { id, lane: structuredClone(next) },
        current ? current.version : null,
      );
      if (!result.ok) throw stale(`lane ${id} moved while it was written`, { reason: "moved" });
      return next;
    });
  }

  async getBatch(batchId: string): Promise<FeedbackBatch | undefined> {
    return (await this.batches.get(batchId))?.batch;
  }

  /** Store a sealed batch once. Its id must be the digest of its content. */
  async putBatch(batch: FeedbackBatch, writer: FeedbackLaneWriter): Promise<FeedbackBatch> {
    const sealed = FeedbackBatchSchema.parse(batch);
    if (sealed.batchId !== feedbackBatchId(sealed))
      throw new OrreryError("CONFIG_INVALID", "a batch's id is the digest of its content");
    const run = writer.guard ?? (<T>(write: () => Promise<T>) => write());
    return run(async () => {
      const result = await this.batches.putIfVersion({ id: sealed.batchId, batch: structuredClone(sealed) }, null);
      if (result.ok) return sealed;
      const existing = result.current?.doc.batch;
      if (existing && feedbackBatchId(existing) === sealed.batchId) return existing;
      throw new OrreryError("RETRY_CONFLICT", `another batch is stored as ${sealed.batchId}`);
    });
  }
}

/** What makes an intent this intent: everything but when it was built and what it got back. */
function intentCommand(intent: FeedbackDispatchIntent): string {
  const { receipt: _receipt, createdAt: _createdAt, ...rest } = intent;
  return documentVersion(rest);
}

/**
 * A batch's id: the digest of everything that makes it this batch (lane, sequence, head, binding
 * revision, profile, rule version and the ordered events with their digests), not when it was
 * sealed.
 */
export function feedbackBatchId(batch: Omit<FeedbackBatch, "v" | "batchId" | "sealedAt">): string {
  const { lane, sequence, headSha, bindingId, bindingRevision, profileDigest, ruleVersion, events } = batch;
  const content = { lane, sequence, headSha, bindingId, bindingRevision, profileDigest, ruleVersion, events };
  return `sha256:${documentVersion(content)}`;
}
