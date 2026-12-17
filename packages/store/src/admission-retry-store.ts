/** Indexed admission journal. Only opaque pointers/counters are public; records reuse ExecutionStore. */
import { createHmac, randomUUID } from "node:crypto";
import { mkdir, open, readFile, readdir, stat, unlink } from "node:fs/promises";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { z } from "zod";
import { CompactedRetryClaim, OrreryError, isOrreryError } from "@orrery/core";
import type {
  JsonValue,
  RetryClaimStore,
  RetryFaults,
  RetryLimits,
  RetryRecord,
  RetryScope,
  RetryTombstone,
} from "../../core/src/model/admission-retry.js";
import type { ExecutionStore } from "./execution-store.js";
import { withFileLock } from "./file-lock.js";
import { replaceFile } from "./durable-file.js";

const idPattern = /^retry_[a-f0-9-]{36}$/;
const Pointer = z.strictObject({ operationId: z.string().regex(idPattern), ref: z.string().uuid() });
const Pending = Pointer.extend({ ordinal: z.number().int().positive(), lookup: z.string().optional() });
/** A compacted claim's pointer (#399 part 3): the claim's record is gone, its tombstone stays. */
const TombPointer = z.strictObject({ operationId: z.string().regex(idPattern), tombstone: z.literal(1) });
const Counts = z.record(z.string(), z.number().int().nonnegative());
const Catalog = z.strictObject({
  /** Claims ever allocated: the entry ordinals. Compaction never lowers it. */
  total: z.number().int().nonnegative(),
  /** Live (uncompacted) claims per workspace / principal digest: what the quotas count. */
  workspaces: Counts,
  principals: Counts,
  pending: Pending.optional(),
  /** Compacted claims, counted apart from the quotas (#399 part 3). */
  tombstones: z
    .strictObject({ total: z.number().int().nonnegative(), workspaces: Counts, principals: Counts })
    .optional(),
  /**
   * Write-ahead for one compaction (#399 part 3). Whoever next holds the catalog mutex finishes
   * it: the tombstone and its pointer, then the quota move and this entry's removal in one
   * catalog publication, so a crash anywhere never moves a count twice or not at all.
   */
  compacting: Pointer.optional(),
});
const RecordSchema = z.strictObject({
  operationId: z.string().regex(idPattern),
  workspaceId: z.string(),
  principalId: z.string(),
  kind: z.enum([
    "request.submit",
    "run.admit",
    "revision.submit",
    "revision.replace",
    "run.continue",
    "run.recover",
    "input.answer",
    "run.cancel",
  ]),
  command: z.json(),
  canonical: z.string(),
  binding: z.record(z.string(), z.json()).optional(),
  result: z.json().optional(),
  phase: z.enum(["claimed", "bound", "accepted"]),
});
const Receipt = z.strictObject({
  admissionId: z.string().optional(),
  runId: z.string().optional(),
  requestId: z.string().optional(),
});
/** The command fields a caller's authority is checked against for a tombstone. */
const Grants = z.strictObject({
  workflowId: z.string().optional(),
  requestId: z.string().optional(),
  workItemId: z.string().optional(),
});
const TombSchema = z.strictObject({
  operationId: z.string().regex(idPattern),
  workspaceId: z.string(),
  principalId: z.string(),
  kind: RecordSchema.shape.kind,
  /** HMAC (lookup salt) of the claim's canonical command: tells a replay from a conflict. */
  digest: z.string().regex(/^[0-9a-f]{64}$/),
  receipt: Receipt,
  grants: Grants,
  binding: z.record(z.string(), z.string()),
});
/** Operation kinds whose accepted claims an operator may compact (#399 part 3). */
const COMPACTABLE = new Set<RetryRecord["kind"]>(["run.admit", "request.submit"]);
const unavailable = () => new OrreryError("RUN_STATE", "Retry admission journal is unavailable");
const tombId = (operationId: string) => `admission-retry-tomb-${operationId}`;

/** Protected snapshots of retry records: `admission-retry-<ref>`, never the key or salt entries. */
const SNAPSHOT = /^admission-retry-([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\.generation\.json$/;
const SNAPSHOT_REF = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const KEY_MAPPING = /^admission-retry-key-[0-9a-f]{64}\.generation\.json$/;
const TOMB = /^admission-retry-tomb-retry_[a-f0-9-]{36}\.generation\.json$/;

/**
 * What the retry journal holds and what it costs on disk (#399), measured without a lock and
 * without writing anything. Writers may move it while it is measured, so it is an estimate for
 * a person deciding on retention, never an input to a cleanup.
 */
/**
 * Files, their logical size, and the space the filesystem allocated for them (`stat.blocks`;
 * 0 where the platform does not report blocks). Each file is small, so a file's allocation unit,
 * not its bytes, is most of what a claim costs.
 */
export interface RetryFileUsage {
  count: number;
  bytes: number;
  allocatedBytes: number;
}

/** What one `reclaim` call did (#399 part 2). */
export interface RetryReclaimResult {
  /** Snapshots looked at in this call (at most the limit). */
  examined: number;
  /** Superseded snapshots removed: ones a valid, newer pointer has replaced. */
  removed: number;
  /** Snapshots a pointer or the pending entry still names. */
  kept: number;
  /** Snapshots left alone: unreadable, pointerless, or their claim busy. Never removed on a guess. */
  skipped: number;
  /** True when the limit stopped the call before every snapshot was looked at. */
  remaining: boolean;
  /** When `remaining`: pass as `after` to continue past every snapshot this call looked at. */
  next?: string;
}

/** What one `compactOld` call did (#399 part 3). */
export interface RetryCompactResult {
  /** Claims looked at in this call (at most the limit). */
  examined: number;
  /** Claims compacted to a tombstone by this call. */
  compacted: number;
  /** Claims left as they are: not a finished admission, not old enough, or already compacted. */
  kept: number;
  /** Claims left alone because they were busy or changed while this call judged them. */
  skipped: number;
  /** True when the limit stopped the call before every claim was looked at. */
  remaining: boolean;
  /** When `remaining`: pass as `after` to continue past every claim this call looked at. */
  next?: string;
}

/** How often a reader follows a moving pointer before it refuses (#399). */
const MAX_POINTER_REFRESHES = 4;

/** A snapshot a pointer named is no longer there (reclaimed after the pointer was read). */
class SnapshotGone extends Error {}

export interface RetryRetentionReport {
  /**
   * Claims the catalog has allocated, whether one publication or compaction is still pending,
   * and how many claims have been compacted to tombstones (#399 part 3).
   */
  catalog: { total: number; pending: boolean; compacting: boolean; tombstones: number };
  /** Claims found through their pointers, by phase, operation kind and (accepted only) receipt state. */
  claims: {
    total: number;
    /** Pointers that name a tombstone rather than a record (counted in `total`). */
    compacted: number;
    byPhase: Record<RetryRecord["phase"], number>;
    byKind: Record<string, number>;
    byReceipt: Record<string, number>;
  };
  /**
   * Sealed record snapshots: `current` are the ones pointers name; `superseded` are earlier
   * phases of a claim (each phase seals a new immutable snapshot) and snapshots whose
   * publication failed, which nothing reads again.
   */
  snapshots: { current: RetryFileUsage; superseded: RetryFileUsage };
  /** Protected idempotency-key mappings (one per keyed claim, compacted or not). */
  keyMappings: RetryFileUsage;
  /** Protected tombstones of compacted claims. */
  tombstones: RetryFileUsage;
  /** Public journal files (pointers, entries, catalog, cursor). */
  journal: RetryFileUsage;
  /** The quotas, and how close the fullest workspace and principal are to them. */
  quota: RetryLimits & { fullestWorkspace: number; fullestPrincipal: number };
}

export class FileRetryClaimStore implements RetryClaimStore {
  private readonly dir: string;
  private readonly limits: RetryLimits;
  constructor(
    private readonly options: {
      storeDir: string;
      execution: ExecutionStore;
      faults: RetryFaults;
      limits?: Partial<RetryLimits>;
      lockTimeoutMs?: number;
    },
  ) {
    this.dir = join(options.storeDir, "admission-retries");
    this.limits = { maxClaimsPerWorkspace: 100_000, maxClaimsPerPrincipal: 10_000, ...options.limits };
    if (Object.values(this.limits).some((n) => !Number.isSafeInteger(n) || n <= 0))
      throw new OrreryError("CONFIG_INVALID", "Retry quotas must be positive integers");
  }
  private async mutex<T>(name: string, action: () => Promise<T>): Promise<T> {
    await mkdir(this.dir, { recursive: true, mode: 0o700 });
    return withFileLock(join(this.dir, `${name}.lock`), action, { timeoutMs: this.options.lockTimeoutMs ?? 100 });
  }
  lock<T>(operationId: string, action: () => Promise<T>): Promise<T> {
    if (!idPattern.test(operationId)) throw unavailable();
    return this.mutex(operationId, action);
  }
  private async json(name: string): Promise<unknown> {
    try {
      return JSON.parse(await readFile(join(this.dir, name), "utf8")) as unknown;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
      throw unavailable();
    }
  }
  private async publish(name: string, value: unknown): Promise<void> {
    const tmp = join(this.dir, `${randomUUID()}.tmp`);
    try {
      const handle = await open(tmp, "wx", 0o600);
      try {
        await handle.writeFile(JSON.stringify(value));
        await handle.sync();
      } finally {
        await handle.close();
      }
      await replaceFile(tmp, join(this.dir, name));
      if (process.platform !== "win32") {
        for (const dir of [this.dir, this.options.storeDir]) {
          const handle = await open(dir, "r");
          try {
            await handle.sync();
          } finally {
            await handle.close();
          }
        }
      }
    } finally {
      await unlink(tmp).catch(() => undefined);
    }
  }
  private async catalog(): Promise<z.infer<typeof Catalog>> {
    const raw = await this.json("catalog.json");
    const catalog = raw === undefined ? { total: 0, workspaces: {}, principals: {} } : Catalog.parse(raw);
    // Complete one write-ahead publication before accepting any other allocation.
    if (catalog.pending) {
      const { ordinal, lookup, ...pointer } = catalog.pending;
      // `reclaim` never removes the pending snapshot (it checks under this same mutex), so a
      // missing one here is damage, not a race.
      await this.readMaterial(pointer).catch((error: unknown) => {
        throw error instanceof SnapshotGone ? unavailable() : error;
      });
      await this.publish(`${pointer.operationId}.json`, pointer);
      await this.publish(`entry-${ordinal}.json`, { operationId: pointer.operationId });
      if (lookup) {
        const keyId = `admission-retry-key-${lookup}`;
        const existing = await this.options.execution.getGeneration(keyId);
        if (existing === undefined)
          await this.options.execution.putGeneration(keyId, { operationId: pointer.operationId });
        else if (Pointer.pick({ operationId: true }).parse(existing).operationId !== pointer.operationId)
          throw unavailable();
      }
      delete catalog.pending;
      await this.publish("catalog.json", catalog);
    }
    if (catalog.compacting) await this.finishCompaction(catalog);
    return catalog;
  }
  /**
   * Finish the compaction `catalog.compacting` names (#399 part 3). Caller holds the catalog
   * mutex. Every step is repeatable: the tombstone is write-once and compared when it exists, the
   * pointer swap is a replacement, and the quota move happens only in the publication that also
   * clears the write-ahead entry. A claim whose pointer moved off the named snapshot is left as
   * it is, and only the entry is cleared.
   */
  private async finishCompaction(catalog: z.infer<typeof Catalog>): Promise<void> {
    const target = catalog.compacting!;
    const salt = await this.salt(false);
    const tomb = await this.lock(target.operationId, async () => {
      const value = await this.json(`${target.operationId}.json`);
      const swapped = TombPointer.safeParse(value);
      if (swapped.success) {
        if (swapped.data.operationId !== target.operationId) throw unavailable();
        return this.readTomb(target.operationId);
      }
      const pointer = Pointer.safeParse(value);
      if (!pointer.success || pointer.data.operationId !== target.operationId) throw unavailable();
      if (pointer.data.ref !== target.ref) return undefined;
      const record = await this.readMaterial(pointer.data).catch((error: unknown) => {
        throw error instanceof SnapshotGone ? unavailable() : error;
      });
      const tomb = tombOf(record, salt);
      if (!tomb) return undefined;
      const existing = await this.options.execution.getGeneration(tombId(record.operationId));
      if (existing === undefined) await this.options.execution.putGeneration(tombId(record.operationId), tomb);
      else if (!isDeepStrictEqual(TombSchema.safeParse(existing).data, tomb)) throw unavailable();
      await this.publish(`${record.operationId}.json`, { operationId: record.operationId, tombstone: 1 });
      return tomb;
    });
    if (tomb) {
      const workspace = hmac(salt, [tomb.workspaceId]),
        principal = hmac(salt, [tomb.workspaceId, tomb.principalId]);
      const tombstones = catalog.tombstones ?? { total: 0, workspaces: {}, principals: {} };
      for (const [live, dead, id] of [
        [catalog.workspaces, tombstones.workspaces, workspace],
        [catalog.principals, tombstones.principals, principal],
      ] as const) {
        const count = live[id] ?? 0;
        if (count <= 0) throw unavailable();
        if (count === 1) delete live[id];
        else live[id] = count - 1;
        dead[id] = (dead[id] ?? 0) + 1;
      }
      tombstones.total++;
      catalog.tombstones = tombstones;
    }
    delete catalog.compacting;
    await this.publish("catalog.json", catalog);
    // The compacted snapshot is now superseded. Remove it where a replaced pointer is proven
    // durable; anything left (a crash here, earlier phases) is for `reclaim`.
    if (tomb && process.platform !== "win32")
      await this.options.execution.removeRetrySnapshot?.(target.ref).catch(() => undefined);
  }
  private async readTomb(operationId: string): Promise<z.infer<typeof TombSchema>> {
    let value: unknown;
    try {
      value = await this.options.execution.getGeneration(tombId(operationId));
    } catch {
      throw unavailable();
    }
    const parsed = TombSchema.safeParse(value);
    if (!parsed.success || parsed.data.operationId !== operationId) throw unavailable();
    return parsed.data;
  }
  /**
   * The tombstone a compacted claim left (#399 part 3), or undefined when the claim is not
   * compacted (or never existed). Says nothing about scope: the caller checks it.
   */
  async tombstone(operationId: string): Promise<RetryTombstone | undefined> {
    if (!idPattern.test(operationId)) throw unavailable();
    const swapped = TombPointer.safeParse(await this.json(`${operationId}.json`));
    if (!swapped.success) return undefined;
    if (swapped.data.operationId !== operationId) throw unavailable();
    const { digest: _digest, ...tomb } = await this.readTomb(operationId);
    return tomb;
  }
  private async salt(allowCreate: boolean): Promise<string> {
    // Lookup salt is sealed by the existing execution key. No additional key file/lifecycle.
    const id = "admission-retry-lookup";
    let value = await this.options.execution.getGeneration(id);
    if (value === undefined) {
      if (!allowCreate) throw unavailable();
      await this.options.execution.putGeneration(id, { salt: randomUUID() });
      value = await this.options.execution.getGeneration(id);
    }
    return z.strictObject({ salt: z.string().uuid() }).parse(value).salt;
  }
  async claim(
    scope: RetryScope,
    key: string | undefined,
    command: JsonValue,
    canonical: string,
    validateFresh?: () => Promise<void>,
  ): Promise<{ record: RetryRecord; fresh: boolean }> {
    let entered = false;
    try {
      return await this.mutex("catalog", async () => {
        entered = true;
        const catalog = await this.catalog();
        const salt = await this.salt(catalog.total === 0);
        const digest = (value: unknown) => hmac(salt, value);
        const lookup = key === undefined ? undefined : digest([scope.workspaceId, scope.principalId, scope.kind, key]);
        const existing = lookup ? await this.lookup(scope, lookup, { salt, canonical }) : undefined;
        if (existing) return { record: existing, fresh: false };
        const workspace = digest([scope.workspaceId]),
          principal = digest([scope.workspaceId, scope.principalId]);
        if (
          (catalog.workspaces[workspace] ?? 0) >= this.limits.maxClaimsPerWorkspace ||
          (catalog.principals[principal] ?? 0) >= this.limits.maxClaimsPerPrincipal
        )
          throw this.options.faults.limit();
        // Existing records returned above never revalidate moving state. A fresh
        // refusal leaves no sealed claim, lookup entry, quota charge or publication.
        // The trusted validator must not acquire a fence or mutate this journal.
        if (validateFresh) await validateFresh();
        const record: RetryRecord = {
          ...scope,
          operationId: `retry_${randomUUID()}`,
          command,
          canonical,
          phase: "claimed",
        };
        const ref = await this.seal(record);
        catalog.total++;
        catalog.workspaces[workspace] = (catalog.workspaces[workspace] ?? 0) + 1;
        catalog.principals[principal] = (catalog.principals[principal] ?? 0) + 1;
        catalog.pending = {
          operationId: record.operationId,
          ref,
          ordinal: catalog.total,
          ...(lookup ? { lookup } : {}),
        };
        await this.publish("catalog.json", catalog);
        await this.catalog();
        return { record, fresh: true };
      });
    } catch (error) {
      if (!entered && key !== undefined && isOrreryError(error, "STORE_LOCK_TIMEOUT")) {
        // Only immutable, already-published lookup material is safe without the catalog
        // mutex. Never recover pending catalog work or create a salt/key/claim here.
        // The engine still reauthorizes, compares intent, and reloads under the original
        // operation mutex before validating an accepted receipt or returning it.
        try {
          const salt = await this.salt(false);
          const lookup = createHmac("sha256", salt)
            .update(JSON.stringify([scope.workspaceId, scope.principalId, scope.kind, key]))
            .digest("hex");
          const record = await this.lookup(scope, lookup, { salt, canonical });
          if (record?.phase === "accepted") return { record, fresh: false };
        } catch {
          // A missing, corrupt or mismatched lookup must retain the original refusal.
        }
      }
      throw error;
    }
  }
  async find(scope: RetryScope, key: string): Promise<RetryRecord | undefined> {
    // No salt yet means no key was ever claimed; never create one here.
    let salt: string;
    try {
      salt = await this.salt(false);
    } catch {
      return undefined;
    }
    const lookup = createHmac("sha256", salt)
      .update(JSON.stringify([scope.workspaceId, scope.principalId, scope.kind, key]))
      .digest("hex");
    return this.lookup(scope, lookup);
  }
  /**
   * The record a key's lookup names. A compacted claim (#399 part 3) throws `CompactedRetryClaim`
   * (with whether `replay` matches), never undefined, so a used key can never be claimed again.
   * The engine authorizes the caller for the tombstone before it answers expired or conflict.
   */
  private async lookup(
    scope: RetryScope,
    lookup: string,
    replay?: { salt: string; canonical: string },
  ): Promise<RetryRecord | undefined> {
    const pointer = await this.options.execution.getGeneration(`admission-retry-key-${lookup}`);
    if (pointer === undefined) return undefined;
    const { operationId } = Pointer.pick({ operationId: true }).parse(pointer);
    const record = await this.read(operationId);
    if (!record) {
      const tomb = TombPointer.safeParse(await this.json(`${operationId}.json`)).success
        ? await this.readTomb(operationId)
        : undefined;
      if (
        !tomb ||
        tomb.workspaceId !== scope.workspaceId ||
        tomb.principalId !== scope.principalId ||
        tomb.kind !== scope.kind
      )
        throw unavailable();
      // Never an answer by itself: the engine authorizes the caller for the tombstone first.
      throw new CompactedRetryClaim(
        operationId,
        replay ? hmac(replay.salt, ["command", scope.kind, replay.canonical]) === tomb.digest : undefined,
      );
    }
    if (
      !record ||
      record.workspaceId !== scope.workspaceId ||
      record.principalId !== scope.principalId ||
      record.kind !== scope.kind
    )
      throw unavailable();
    return record;
  }
  private async seal(record: RetryRecord): Promise<string> {
    const ref = randomUUID();
    await this.options.execution.putGeneration(`admission-retry-${ref}`, RecordSchema.parse(record));
    return ref;
  }
  private async readMaterial(pointer: z.infer<typeof Pointer>): Promise<RetryRecord> {
    let value: unknown;
    try {
      value = await this.options.execution.getGeneration(`admission-retry-${pointer.ref}`);
    } catch {
      throw unavailable();
    }
    // Reclaimed after the pointer was read (#399): the caller may read a newer pointer.
    if (value === undefined) throw new SnapshotGone();
    try {
      const record = RecordSchema.parse(value);
      if (
        record.operationId !== pointer.operationId ||
        (record.phase === "accepted" && record.result === undefined) ||
        (record.phase !== "claimed" && !record.binding)
      )
        throw unavailable();
      return record;
    } catch {
      throw unavailable();
    }
  }
  async read(operationId: string): Promise<RetryRecord | undefined> {
    if (!idPattern.test(operationId)) throw unavailable();
    // A reader without the operation mutex can lose the snapshot its pointer named to `reclaim`,
    // which removes a snapshot only after a newer pointer is durable (#399). Read the pointer
    // again and follow it while it keeps moving; each move is a completed write, and a claim has
    // only a few. A pointer that stays on a missing snapshot is unavailable, never absent, so a
    // refresh never turns into new work.
    let previous: string | undefined;
    for (let attempt = 0; attempt <= MAX_POINTER_REFRESHES; attempt++) {
      const value = await this.json(`${operationId}.json`);
      if (value === undefined) {
        if (previous !== undefined) throw unavailable();
        return undefined;
      }
      // A compacted claim (#399 part 3) has no record: `tombstone` says what it left.
      const swapped = TombPointer.safeParse(value);
      if (swapped.success) {
        if (swapped.data.operationId !== operationId) throw unavailable();
        return undefined;
      }
      const parsed = Pointer.safeParse(value);
      if (!parsed.success || parsed.data.operationId !== operationId) throw unavailable();
      if (parsed.data.ref === previous) throw unavailable();
      previous = parsed.data.ref;
      try {
        return await this.readMaterial(parsed.data);
      } catch (error) {
        if (!(error instanceof SnapshotGone)) throw error;
      }
    }
    throw unavailable();
  }

  /**
   * Remove record snapshots a valid, newer pointer has replaced (#399 part 2): the earlier phases
   * of a claim. A snapshot whose claim has no pointer is never removed here (a crashed claim and
   * a damaged published one look alike). Changes no answer the journal gives. At most `limit`
   * snapshots are examined per call, in ref order; when some remain, `next` continues after them.
   *
   * Each candidate is judged under the catalog mutex (no claim can be between sealing a snapshot
   * and publishing its pending entry) and, when its claim is known, that claim's operation mutex
   * (`write` seals and publishes under it), by rereading the pointer. A snapshot that cannot be
   * read, or whose claim is busy, is skipped and counted, never removed on a guess.
   */
  async reclaim(
    options: { limit?: number; after?: string; platform?: NodeJS.Platform } = {},
  ): Promise<RetryReclaimResult> {
    refuseOnWindows(options.platform, "Reclaiming retry snapshots");
    const limit = options.limit ?? 1_000;
    if (!Number.isSafeInteger(limit) || limit <= 0)
      throw new OrreryError("CONFIG_INVALID", "limit must be a positive integer");
    if (options.after !== undefined && !SNAPSHOT_REF.test(options.after))
      throw new OrreryError("CONFIG_INVALID", "after must be a snapshot ref a previous reclaim returned as next");
    const remove = this.options.execution.removeRetrySnapshot?.bind(this.options.execution);
    if (!remove) throw new OrreryError("NOT_SUPPORTED", "This store cannot reclaim retry snapshots");
    const result: RetryReclaimResult = { examined: 0, removed: 0, kept: 0, skipped: 0, remaining: false };
    const privateDir = join(this.options.storeDir, "private-execution");
    // Sorted, so `after` is a stable continuation: a later call starts past every snapshot this
    // one kept or skipped, and a page full of current or busy snapshots cannot starve the rest.
    const refs: string[] = [];
    for (const name of await names(privateDir)) {
      const match = SNAPSHOT.exec(name);
      if (match && (options.after === undefined || match[1]! > options.after)) refs.push(match[1]!);
    }
    refs.sort();
    for (const ref of refs) {
      if (result.examined >= limit) {
        result.remaining = true;
        break;
      }
      result.examined++;
      result.next = ref;
      try {
        const outcome = await this.mutex("catalog", async () => {
          const raw = await this.json("catalog.json");
          const catalog = raw === undefined ? undefined : Catalog.parse(raw);
          if (catalog?.pending?.ref === ref || catalog?.compacting?.ref === ref) return "kept";
          let operationId: string;
          try {
            const value = await this.options.execution.getGeneration(`admission-retry-${ref}`);
            if (value === undefined) return "gone";
            operationId = RecordSchema.parse(value).operationId;
          } catch {
            return "skipped";
          }
          return this.lock(operationId, async () => {
            const pointer = await this.json(`${operationId}.json`);
            const swapped = TombPointer.safeParse(pointer);
            if (swapped.success) {
              // Compacted (#399 part 3): every snapshot of the claim is superseded once its
              // tombstone is readable.
              if (swapped.data.operationId !== operationId) return "skipped";
              try {
                await this.readTomb(operationId);
              } catch {
                return "skipped";
              }
              return (await remove(ref)) ? "removed" : "gone";
            }
            if (pointer !== undefined) {
              const parsed = Pointer.safeParse(pointer);
              if (!parsed.success || parsed.data.operationId !== operationId) return "skipped";
              if (parsed.data.ref === ref) return "kept";
              // The pointer has moved past this snapshot. Remove it only if what the pointer names
              // now is itself readable, valid material of this claim: otherwise the journal is
              // damaged (a reader gets RUN_STATE) and this may be the last readable material.
              // The check reads only; it never repairs or rolls back the pointer.
              try {
                await this.readMaterial(parsed.data);
              } catch {
                return "skipped";
              }
              return (await remove(ref)) ? "removed" : "gone";
            }
            // No pointer: either a claim that crashed before publishing, or damage to a published
            // one whose snapshots are its last recovery evidence. This pass cannot tell them apart
            // cheaply and safely, so it leaves every pointerless snapshot alone (#399 review).
            return "skipped";
          });
        });
        if (outcome === "removed") result.removed++;
        else if (outcome === "kept") result.kept++;
        else if (outcome === "skipped") result.skipped++;
      } catch (error) {
        if (!isOrreryError(error, "STORE_LOCK_TIMEOUT")) throw error;
        result.skipped++;
      }
    }
    if (!result.remaining) delete result.next;
    return result;
  }

  /**
   * Compact one finished claim to a tombstone (#399 part 3). Only an accepted `run.admit` or
   * `request.submit` claim whose receipt is `accepted` with a run qualifies, and only when
   * `check` (the operator's age rule, judged on a copy of the record) agrees. The key stays
   * taken: replaying it answers `RETRY_EXPIRED` with the receipt's ids, and a different command
   * under it still conflicts. The command, binding and full receipt are gone.
   *
   * The record is judged outside any lock, then read again under the catalog mutex and the
   * claim's own mutex and compacted only if it has not changed. Refused on Windows, where a
   * replaced pointer is not proven durable yet (#947).
   */
  async compact(
    operationId: string,
    options: { check(record: RetryRecord): Promise<boolean>; platform?: NodeJS.Platform },
  ): Promise<"compacted" | "kept" | "changed"> {
    refuseOnWindows(options.platform, "Compacting retry claims");
    const record = await this.read(operationId);
    if (!record || !compactable(record)) return "kept";
    if (!(await options.check(structuredClone(record)))) return "kept";
    return this.mutex("catalog", async () => {
      const catalog = await this.catalog();
      const started = await this.lock(operationId, async () => {
        const value = await this.json(`${operationId}.json`);
        const pointer = Pointer.safeParse(value);
        if (!pointer.success || pointer.data.operationId !== operationId) return false;
        let current: RetryRecord;
        try {
          current = await this.readMaterial(pointer.data);
        } catch {
          return false;
        }
        if (!isDeepStrictEqual(current, record)) return false;
        catalog.compacting = pointer.data;
        await this.publish("catalog.json", catalog);
        return true;
      });
      if (!started) return "changed";
      await this.finishCompaction(catalog);
      return TombPointer.safeParse(await this.json(`${operationId}.json`)).success ? "compacted" : "changed";
    });
  }
  /**
   * `compact` across the journal (#399 part 3): at most `limit` claims per call, in operation id
   * order; when some remain, `next` continues after them. A claim that is busy is skipped and
   * counted, never waited for.
   */
  async compactOld(options: {
    check(record: RetryRecord): Promise<boolean>;
    limit?: number;
    after?: string;
    platform?: NodeJS.Platform;
  }): Promise<RetryCompactResult> {
    refuseOnWindows(options.platform, "Compacting retry claims");
    const limit = options.limit ?? 1_000;
    if (!Number.isSafeInteger(limit) || limit <= 0)
      throw new OrreryError("CONFIG_INVALID", "limit must be a positive integer");
    if (options.after !== undefined && !idPattern.test(options.after))
      throw new OrreryError("CONFIG_INVALID", "after must be an operation id a previous compaction returned as next");
    const result: RetryCompactResult = { examined: 0, compacted: 0, kept: 0, skipped: 0, remaining: false };
    const ids = (await names(this.dir))
      .map((name) => /^(retry_[a-f0-9-]{36})\.json$/.exec(name)?.[1])
      .filter((id): id is string => id !== undefined && (options.after === undefined || id > options.after));
    for (const id of ids) {
      if (result.examined >= limit) {
        result.remaining = true;
        break;
      }
      result.examined++;
      result.next = id;
      try {
        const outcome = await this.compact(id, options);
        if (outcome === "compacted") result.compacted++;
        else if (outcome === "kept") result.kept++;
        else result.skipped++;
      } catch (error) {
        if (!isOrreryError(error, "STORE_LOCK_TIMEOUT")) throw error;
        result.skipped++;
      }
    }
    if (!result.remaining) delete result.next;
    return result;
  }

  /** Caller holds the operation mutex. Immutable payload precedes the durable pointer swap. */
  async write(record: RetryRecord): Promise<void> {
    const previous = await this.read(record.operationId);
    if (
      !previous ||
      previous.canonical !== record.canonical ||
      previous.kind !== record.kind ||
      previous.principalId !== record.principalId ||
      previous.workspaceId !== record.workspaceId ||
      !isDeepStrictEqual(previous.command, record.command)
    )
      throw unavailable();
    if (previous.binding && !isDeepStrictEqual(previous.binding, record.binding)) throw this.options.faults.conflict();
    if (isDeepStrictEqual(previous, record)) return;
    const ref = await this.seal(record);
    await this.publish(`${record.operationId}.json`, { operationId: record.operationId, ref });
  }
  async batch(): Promise<string[]> {
    return this.mutex("catalog", async () => {
      const catalog = await this.catalog();
      const stored = await this.json("cursor.json");
      const cursor = stored === undefined ? 0 : z.number().int().nonnegative().parse(stored);
      const begin = cursor >= catalog.total ? 0 : cursor;
      const end = Math.min(begin + 100, catalog.total);
      const ids: string[] = [];
      for (let i = begin + 1; i <= end; i++) {
        const id = Pointer.pick({ operationId: true }).parse(await this.json(`entry-${i}.json`)).operationId;
        // A compacted claim (#399 part 3) has nothing left to recover; its reader would refuse.
        if (TombPointer.safeParse(await this.json(`${id}.json`)).success) continue;
        ids.push(id);
      }
      // Recovery revisits an empty catalog or one complete page every tick. A
      // redundant fsync here can hold the shared catalog mutex past a foreground
      // claim's acquisition deadline. Changed pages still publish durably.
      if (end !== cursor) await this.publish("cursor.json", end);
      return ids;
    });
  }
  /**
   * Measure the journal (#399). Read-only: takes no lock, never repairs a pending publication,
   * never creates a salt and never moves the discovery cursor. A claim that cannot be read is
   * counted as `unreadable` in `claims.byReceipt` rather than failing the whole report.
   */
  async retention(): Promise<RetryRetentionReport> {
    const raw = await this.json("catalog.json");
    const catalog = raw === undefined ? { total: 0, workspaces: {}, principals: {} } : Catalog.parse(raw);
    const report: RetryRetentionReport = {
      catalog: {
        total: catalog.total,
        pending: catalog.pending !== undefined,
        compacting: catalog.compacting !== undefined,
        tombstones: catalog.tombstones?.total ?? 0,
      },
      claims: { total: 0, compacted: 0, byPhase: { claimed: 0, bound: 0, accepted: 0 }, byKind: {}, byReceipt: {} },
      snapshots: { current: usage(), superseded: usage() },
      keyMappings: usage(),
      tombstones: usage(),
      journal: usage(),
      quota: {
        ...this.limits,
        fullestWorkspace: Math.max(0, ...Object.values(catalog.workspaces)),
        fullestPrincipal: Math.max(0, ...Object.values(catalog.principals)),
      },
    };
    const current = new Set<string>(
      [catalog.pending?.ref, catalog.compacting?.ref].filter((ref): ref is string => ref !== undefined),
    );
    const bump = (counts: Record<string, number>, key: string) => (counts[key] = (counts[key] ?? 0) + 1);
    for (const name of await names(this.dir)) {
      await count(report.journal, join(this.dir, name));
      if (!/^retry_[a-f0-9-]{36}\.json$/.test(name)) continue;
      const value = await this.json(name).catch(() => undefined);
      if (TombPointer.safeParse(value).success) {
        report.claims.total++;
        report.claims.compacted++;
        continue;
      }
      const parsed = Pointer.safeParse(value);
      if (!parsed.success) {
        bump(report.claims.byReceipt, "unreadable");
        continue;
      }
      current.add(parsed.data.ref);
      report.claims.total++;
      let record: RetryRecord;
      try {
        record = await this.readMaterial(parsed.data);
      } catch {
        bump(report.claims.byReceipt, "unreadable");
        continue;
      }
      report.claims.byPhase[record.phase]++;
      bump(report.claims.byKind, record.kind);
      if (record.phase === "accepted") {
        const state = (record.result as { state?: unknown } | null)?.state;
        bump(report.claims.byReceipt, typeof state === "string" ? state : "other");
      }
    }
    const privateDir = join(this.options.storeDir, "private-execution");
    for (const name of await names(privateDir)) {
      const snapshot = SNAPSHOT.exec(name);
      const bucket = snapshot
        ? current.has(snapshot[1]!)
          ? report.snapshots.current
          : report.snapshots.superseded
        : KEY_MAPPING.test(name)
          ? report.keyMappings
          : TOMB.test(name)
            ? report.tombstones
            : undefined;
      if (bucket) await count(bucket, join(privateDir, name));
    }
    return report;
  }
  /** Closed bootstrap observation. Never calls catalog()/batch(): those can repair a
   * pending publication or advance a cursor. Retained history is conservatively parked. */
  async closedWorkState(): Promise<"empty" | "parked" | "unsupported-generation"> {
    try {
      const raw = await this.json("catalog.json");
      let names: string[];
      try {
        names = await readdir(this.dir);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "ENOENT")
          return raw === undefined ? "empty" : "unsupported-generation";
        throw error;
      }
      const catalog =
        raw === undefined ? { total: 0, workspaces: {}, principals: {}, pending: undefined } : Catalog.parse(raw);
      if (catalog.pending) return "parked";
      if (catalog.total > 0) return "parked";
      if ([...Object.values(catalog.workspaces), ...Object.values(catalog.principals)].some((count) => count !== 0))
        return "unsupported-generation";
      const cursor = await this.json("cursor.json");
      if (cursor !== undefined && cursor !== 0) return "unsupported-generation";
      return names.every((name) => ["catalog.json", "cursor.json"].includes(name)) ? "empty" : "unsupported-generation";
    } catch {
      return "unsupported-generation";
    }
  }
}

async function names(dir: string): Promise<string[]> {
  try {
    return (await readdir(dir)).sort();
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
    throw error;
  }
}

const usage = (): RetryFileUsage => ({ count: 0, bytes: 0, allocatedBytes: 0 });

/** Add one file to `usage`; a file a writer removed after it was listed (a temporary file) adds nothing. */
async function count(usage: RetryFileUsage, path: string): Promise<void> {
  try {
    const { size, blocks } = await stat(path);
    usage.count++;
    usage.bytes += size;
    usage.allocatedBytes += (blocks ?? 0) * 512;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
}

function hmac(salt: string, value: unknown): string {
  return createHmac("sha256", salt).update(JSON.stringify(value)).digest("hex");
}

/**
 * The pointer publisher syncs its directory everywhere but Windows, where a replaced pointer is
 * not proven durable before a power loss. Removing or compacting what it replaced could leave a
 * pointer that rolls back to nothing, so Windows waits for that proof (#947's power-cut harness).
 */
function refuseOnWindows(platform: NodeJS.Platform | undefined, what: string): void {
  if ((platform ?? process.platform) === "win32")
    throw new OrreryError(
      "NOT_SUPPORTED",
      `${what} is not available on Windows yet: a replaced pointer is not proven durable there`,
    );
}

const strings = (value: unknown, keys: readonly string[]): Record<string, string> =>
  value && typeof value === "object" && !Array.isArray(value)
    ? Object.fromEntries(
        keys.flatMap((key) => {
          const field = (value as Record<string, unknown>)[key];
          return typeof field === "string" ? [[key, field]] : [];
        }),
      )
    : {};

/** A finished admission whose receipt names its run: the only claims compaction touches. */
function compactable(record: RetryRecord): boolean {
  const receipt = strings(record.result, ["state", "runId"]);
  return COMPACTABLE.has(record.kind) && record.phase === "accepted" && receipt.state === "accepted" && !!receipt.runId;
}

function tombOf(record: RetryRecord, salt: string): z.infer<typeof TombSchema> | undefined {
  if (!compactable(record)) return undefined;
  return TombSchema.parse({
    operationId: record.operationId,
    workspaceId: record.workspaceId,
    principalId: record.principalId,
    kind: record.kind,
    digest: hmac(salt, ["command", record.kind, record.canonical]),
    receipt: strings(record.result, ["admissionId", "runId", "requestId"]),
    grants: strings(record.command, ["workflowId", "requestId", "workItemId"]),
    binding: strings(record.binding, Object.keys(record.binding ?? {})),
  });
}
