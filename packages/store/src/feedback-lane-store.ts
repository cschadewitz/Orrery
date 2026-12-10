/**
 * Feedback lanes and sealed batches (#452; incubating flag `feedback-triggers`, #1852): one lane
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
 * - **Readers never write.**
 */
import { z } from "zod";
import {
  FeedbackBatchSchema,
  FeedbackLaneSchema,
  OrreryError,
  type FeedbackBatch,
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
  ) {}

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
