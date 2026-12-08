/** Indexed admission journal. Only opaque pointers/counters are public; records reuse ExecutionStore. */
import { createHmac, randomUUID } from "node:crypto";
import { mkdir, open, readFile, readdir, stat, unlink } from "node:fs/promises";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { z } from "zod";
import { OrreryError, isOrreryError } from "@orrery/core";
import type {
  JsonValue,
  RetryClaimStore,
  RetryFaults,
  RetryLimits,
  RetryRecord,
  RetryScope,
} from "../../core/src/model/admission-retry.js";
import type { ExecutionStore } from "./execution-store.js";
import { withFileLock } from "./file-lock.js";
import { replaceFile } from "./durable-file.js";

const idPattern = /^retry_[a-f0-9-]{36}$/;
const Pointer = z.strictObject({ operationId: z.string().regex(idPattern), ref: z.string().uuid() });
const Pending = Pointer.extend({ ordinal: z.number().int().positive(), lookup: z.string().optional() });
const Catalog = z.strictObject({
  total: z.number().int().nonnegative(),
  workspaces: z.record(z.string(), z.number().int().nonnegative()),
  principals: z.record(z.string(), z.number().int().nonnegative()),
  pending: Pending.optional(),
});
const RecordSchema = z.strictObject({
  operationId: z.string().regex(idPattern),
  workspaceId: z.string(),
  principalId: z.string(),
  kind: z.enum(["request.submit", "run.admit", "revision.submit", "revision.replace", "run.continue", "run.recover"]),
  command: z.json(),
  canonical: z.string(),
  binding: z.record(z.string(), z.json()).optional(),
  result: z.json().optional(),
  phase: z.enum(["claimed", "bound", "accepted"]),
});
const unavailable = () => new OrreryError("RUN_STATE", "Retry admission journal is unavailable");

/** Protected snapshots of retry records: `admission-retry-<ref>`, never the key or salt entries. */
const SNAPSHOT = /^admission-retry-([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\.generation\.json$/;
const SNAPSHOT_REF = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const KEY_MAPPING = /^admission-retry-key-[0-9a-f]{64}\.generation\.json$/;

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
  /** Superseded or never-published snapshots removed. */
  removed: number;
  /** Snapshots a pointer or the pending entry still names. */
  kept: number;
  /** Snapshots left alone: unreadable, or their claim busy. Never removed on a guess. */
  skipped: number;
  /** True when the limit stopped the call before every snapshot was looked at. */
  remaining: boolean;
  /** When `remaining`: pass as `after` to continue past every snapshot this call looked at. */
  next?: string;
}

/** How often a reader follows a moving pointer before it refuses (#399). */
const MAX_POINTER_REFRESHES = 4;

/** A snapshot a pointer named is no longer there (reclaimed after the pointer was read). */
class SnapshotGone extends Error {}

export interface RetryRetentionReport {
  /** Claims the catalog has allocated, and whether one publication is still pending. */
  catalog: { total: number; pending: boolean };
  /** Claims found through their pointers, by phase, operation kind and (accepted only) receipt state. */
  claims: {
    total: number;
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
  /** Protected idempotency-key mappings (one per keyed claim). */
  keyMappings: RetryFileUsage;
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
    return catalog;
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
        const digest = (value: unknown) => createHmac("sha256", salt).update(JSON.stringify(value)).digest("hex");
        const lookup = key === undefined ? undefined : digest([scope.workspaceId, scope.principalId, scope.kind, key]);
        const existing = lookup ? await this.lookup(scope, lookup) : undefined;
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
          const record = await this.lookup(scope, lookup);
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
  private async lookup(scope: RetryScope, lookup: string): Promise<RetryRecord | undefined> {
    const pointer = await this.options.execution.getGeneration(`admission-retry-key-${lookup}`);
    if (pointer === undefined) return undefined;
    const { operationId } = Pointer.pick({ operationId: true }).parse(pointer);
    const record = await this.read(operationId);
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
   * Remove record snapshots no pointer names (#399 part 2): earlier phases of a claim and
   * snapshots whose publication failed. Changes no answer the journal gives. At most `limit`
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
    // The pointer publisher syncs its directory everywhere but Windows, where a replaced
    // pointer is not proven durable before a power loss. Removing the snapshot it replaced
    // would leave a pointer that can roll back to nothing, so Windows waits for that proof
    // (#947's power-cut harness) and refuses here.
    if ((options.platform ?? process.platform) === "win32")
      throw new OrreryError(
        "NOT_SUPPORTED",
        "Reclaiming retry snapshots is not available on Windows yet: a replaced pointer is not proven durable there",
      );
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
    // Operations the catalog has published (`entry-<n>.json`). Entries are only ever added, so
    // the set is extended under the catalog mutex to the catalog's current total before each
    // judgement. A missing or unreadable entry makes every pointerless claim unknown.
    const published = new Set<string>();
    let read = 0;
    let complete = true;
    const extend = async (total: number, pending: number | undefined) => {
      for (; read < total; read++) {
        // The pending claim's entry is published by the next catalog repair; it is not missing.
        if (read + 1 === pending) continue;
        const entry = Pointer.pick({ operationId: true }).safeParse(
          await this.json(`entry-${read + 1}.json`).catch(() => undefined),
        );
        if (entry.success) published.add(entry.data.operationId);
        else complete = false;
      }
    };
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
          if (catalog?.pending?.ref === ref) return "kept";
          await extend(catalog?.total ?? 0, catalog?.pending?.ordinal);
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
            if (pointer !== undefined) {
              const parsed = Pointer.safeParse(pointer);
              if (!parsed.success || parsed.data.operationId !== operationId) return "skipped";
              if (parsed.data.ref === ref) return "kept";
              // The pointer has moved past this snapshot and is durable: nothing reads it again.
              return (await remove(ref)) ? "removed" : "gone";
            }
            // No pointer. Only a claim the catalog never published is an orphan: sealed under the
            // catalog mutex, crashed before its pending entry, and (every claim gets a new
            // operation id) never able to gain a pointer. A published or pending claim whose
            // pointer is missing is damage, and this snapshot may be its last evidence: keep it.
            if (!complete || published.has(operationId) || catalog?.pending?.operationId === operationId)
              return "skipped";
            return (await remove(ref)) ? "removed" : "gone";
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
      for (let i = begin + 1; i <= end; i++)
        ids.push(Pointer.pick({ operationId: true }).parse(await this.json(`entry-${i}.json`)).operationId);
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
      catalog: { total: catalog.total, pending: catalog.pending !== undefined },
      claims: { total: 0, byPhase: { claimed: 0, bound: 0, accepted: 0 }, byKind: {}, byReceipt: {} },
      snapshots: { current: usage(), superseded: usage() },
      keyMappings: usage(),
      journal: usage(),
      quota: {
        ...this.limits,
        fullestWorkspace: Math.max(0, ...Object.values(catalog.workspaces)),
        fullestPrincipal: Math.max(0, ...Object.values(catalog.principals)),
      },
    };
    const current = new Set<string>(catalog.pending ? [catalog.pending.ref] : []);
    const bump = (counts: Record<string, number>, key: string) => (counts[key] = (counts[key] ?? 0) + 1);
    for (const name of await names(this.dir)) {
      await count(report.journal, join(this.dir, name));
      if (!/^retry_[a-f0-9-]{36}\.json$/.test(name)) continue;
      const parsed = Pointer.safeParse(await this.json(name).catch(() => undefined));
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
