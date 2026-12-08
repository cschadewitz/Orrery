/**
 * #399 part 3: compacting finished admissions to tombstones. The key stays taken: a lookup
 * signals the tombstone (the engine authorizes, then answers RETRY_EXPIRED or a conflict), and the
 * claim's quota charge moves to separate tombstone counters in one catalog publication.
 */
import { mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CompactedRetryClaim, OrreryError } from "@orrery/core";
import type { JsonValue, RetryRecord, RetryScope } from "../../core/src/model/admission-retry.js";
import { FileRetryClaimStore } from "../src/admission-retry-store.js";
import { FileExecutionStore } from "../src/execution-store.js";

const directories: string[] = [];
afterEach(async () => {
  vi.restoreAllMocks();
  for (const dir of directories.splice(0)) await rm(dir, { recursive: true, force: true });
});
const faults = {
  conflict: () => new OrreryError("RETRY_CONFLICT", "Conflict"),
  limit: () => new OrreryError("RETRY_LIMIT", "Limit"),
};
const scope: RetryScope = { principalId: "alice", workspaceId: "workspace", kind: "run.admit" };
const always = { check: async () => true };

async function fixture(limits: { maxClaimsPerPrincipal?: number } = {}) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-retry-compact-"));
  directories.push(dir);
  const execution = new FileExecutionStore(dir);
  const options = { storeDir: dir, execution, faults, limits, lockTimeoutMs: 2_000 };
  return { dir, execution, options, store: new FileRetryClaimStore(options) };
}
const command = (i: number) => ({ workflowId: "review-and-fix", requestId: `req_${i}`, vars: { issue: `#${i}` } });

async function admit(
  store: FileRetryClaimStore,
  i: number,
  phase: RetryRecord["phase"] = "accepted",
  result: unknown = { state: "accepted", admissionId: `adm_${i}`, runId: `run_${i}` },
  kind: RetryScope["kind"] = "run.admit",
) {
  const value = command(i);
  const { record } = await store.claim({ ...scope, kind }, `key-${i}`, value, JSON.stringify(value));
  if (phase === "claimed") return record;
  const bound: RetryRecord = { ...record, phase: "bound", binding: { admissionId: `adm_${i}` } };
  await store.lock(record.operationId, () => store.write(bound));
  if (phase === "bound") return bound;
  const accepted = { ...bound, phase: "accepted", result } as RetryRecord;
  await store.lock(record.operationId, () => store.write(accepted));
  return accepted;
}
const catalogPath = (dir: string) => join(dir, "admission-retries", "catalog.json");
const readCatalog = async (dir: string) => JSON.parse(await readFile(catalogPath(dir), "utf8")) as Record<string, any>;
const replay = (store: FileRetryClaimStore, i: number, value: JsonValue = command(i)) =>
  store.claim(scope, `key-${i}`, value, JSON.stringify(value));

// A replaced pointer is not proven durable on Windows yet, so compaction refuses there (below).
const windows = process.platform === "win32";

describe.skipIf(windows)("compacting finished admissions", () => {
  it("keeps the key taken: a lookup signals the tombstone and whether the command matches", async () => {
    const { store } = await fixture();
    const record = await admit(store, 1);
    expect(await store.compact(record.operationId, always)).toBe("compacted");

    expect(await store.read(record.operationId)).toBeUndefined();
    expect(await store.tombstone(record.operationId)).toEqual({
      operationId: record.operationId,
      workspaceId: "workspace",
      principalId: "alice",
      kind: "run.admit",
      receipt: { admissionId: "adm_1", runId: "run_1" },
      grants: { workflowId: "review-and-fix", requestId: "req_1" },
      binding: { admissionId: "adm_1" },
    });
    // Never an answer from the store: the engine authorizes the caller first.
    await expect(replay(store, 1)).rejects.toMatchObject({ operationId: record.operationId, matches: true });
    await expect(store.find(scope, "key-1")).rejects.toMatchObject({
      operationId: record.operationId,
      matches: undefined,
    });
    await expect(replay(store, 1, command(2))).rejects.toMatchObject({
      operationId: record.operationId,
      matches: false,
    });
    await expect(replay(store, 1, command(2))).rejects.toBeInstanceOf(CompactedRetryClaim);
    // The same key in another scope is another claim; a tombstone is never revealed across scopes.
    expect(
      (await store.claim({ ...scope, principalId: "bob" }, "key-1", command(1), JSON.stringify(command(1)))).fresh,
    ).toBe(true);
    // Compacting again changes nothing.
    expect(await store.compact(record.operationId, always)).toBe("kept");
  });

  it("moves the quota charge to tombstone counters, so the principal can claim again", async () => {
    const { store, dir } = await fixture({ maxClaimsPerPrincipal: 2 });
    const first = await admit(store, 1);
    await admit(store, 2);
    await expect(admit(store, 3)).rejects.toMatchObject({ code: "RETRY_LIMIT" });
    await store.compact(first.operationId, always);
    const catalog = await readCatalog(dir);
    expect(catalog.total).toBe(2);
    expect(Object.values(catalog.principals)).toEqual([1]);
    expect(catalog.tombstones).toMatchObject({ total: 1 });
    expect(Object.values(catalog.tombstones.principals)).toEqual([1]);
    expect(catalog.compacting).toBeUndefined();
    await admit(store, 3);
    const report = await store.retention();
    expect(report.catalog).toEqual({ total: 3, pending: false, compacting: false, tombstones: 1 });
    expect(report.claims).toMatchObject({ total: 3, compacted: 1, byPhase: { accepted: 2 } });
    expect(report.tombstones.count).toBe(1);
    // The compacted claim's current snapshot is gone; its earlier phases are reclaim's.
    expect(await store.reclaim()).toMatchObject({ removed: 3 * 2, skipped: 0 });
    expect((await store.retention()).snapshots.superseded.count).toBe(0);
  });

  it("compacts only accepted run.admit and request.submit claims whose receipt names a run, when check agrees", async () => {
    const { store } = await fixture();
    const kept = [
      await admit(store, 1, "claimed"),
      await admit(store, 2, "bound"),
      await admit(store, 3, "accepted", { state: "recoverable-failure", admissionId: "adm_3" }),
      await admit(store, 4, "accepted", { state: "fenced", admissionId: "fence_4" }),
      await admit(store, 5, "accepted", { state: "accepted", revisionId: "r" }, "revision.submit"),
    ];
    const old = await admit(store, 6);
    const request = await admit(
      store,
      7,
      "accepted",
      { state: "accepted", admissionId: "adm_7", requestId: "req_7", runId: "run_7" },
      "request.submit",
    );
    const young = await admit(store, 8);
    const check = vi.fn(async (record: RetryRecord) => record.operationId !== young.operationId);
    expect(await store.compactOld({ check })).toEqual({
      examined: 8,
      compacted: 2,
      kept: 6,
      skipped: 0,
      remaining: false,
    });
    // `check` is asked only about qualifying claims, on a copy.
    expect(check.mock.calls.map(([record]) => record.operationId).sort()).toEqual(
      [old.operationId, request.operationId, young.operationId].sort(),
    );
    for (const record of [...kept, young]) expect(await store.read(record.operationId)).toEqual(record);
    expect(await store.tombstone(request.operationId)).toMatchObject({
      kind: "request.submit",
      receipt: { admissionId: "adm_7", requestId: "req_7", runId: "run_7" },
    });
  });

  it("pages with limit and next", async () => {
    const { store } = await fixture();
    for (let i = 0; i < 5; i++) await admit(store, i);
    const first = await store.compactOld({ ...always, limit: 2 });
    expect(first).toMatchObject({ examined: 2, compacted: 2, remaining: true });
    const second = await store.compactOld({ ...always, limit: 10, after: first.next! });
    expect(second).toEqual({ examined: 3, compacted: 3, kept: 0, skipped: 0, remaining: false });
    expect((await store.retention()).claims.compacted).toBe(5);
    await expect(store.compactOld({ ...always, after: "not-an-id" })).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(store.compactOld({ ...always, limit: 0 })).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("leaves a claim that changed after it was judged", async () => {
    const { store, dir } = await fixture();
    const record = await admit(store, 1);
    const check = async () => {
      // Another writer moves the claim on between the judgement and the locked re-read.
      await store.lock(record.operationId, () =>
        store.write({ ...record, result: { state: "accepted", admissionId: "adm_1", runId: "run_other" } }),
      );
      return true;
    };
    expect(await store.compact(record.operationId, { check })).toBe("changed");
    expect(await store.read(record.operationId)).toMatchObject({ result: { runId: "run_other" } });
    expect((await readCatalog(dir)).tombstones).toBeUndefined();
  });

  it("finishes an interrupted compaction exactly once, whatever step it stopped after", async () => {
    // Stopped after the write-ahead entry: the next catalog holder writes the tombstone.
    {
      const { store, dir } = await fixture();
      const record = await admit(store, 1);
      const before = await readCatalog(dir);
      const pointer = JSON.parse(await readFile(join(dir, "admission-retries", `${record.operationId}.json`), "utf8"));
      await writeFile(catalogPath(dir), JSON.stringify({ ...before, compacting: pointer }));
      await admit(store, 2);
      const after = await readCatalog(dir);
      expect(after.compacting).toBeUndefined();
      expect(after.tombstones.total).toBe(1);
      expect(Object.values(after.principals)).toEqual([1]);
      await expect(replay(store, 1)).rejects.toBeInstanceOf(CompactedRetryClaim);
    }
    // Stopped after the pointer swap, before the catalog publication: counts move once.
    {
      const { store, dir } = await fixture();
      const record = await admit(store, 1);
      const before = await readCatalog(dir);
      const pointer = JSON.parse(await readFile(join(dir, "admission-retries", `${record.operationId}.json`), "utf8"));
      await store.compact(record.operationId, always);
      const finished = await readCatalog(dir);
      await writeFile(catalogPath(dir), JSON.stringify({ ...before, compacting: pointer }));
      await store.batch();
      expect(await readCatalog(dir)).toEqual(finished);
      await store.batch();
      expect(await readCatalog(dir)).toEqual(finished);
    }
    // A write-ahead entry whose claim has moved on is cleared without touching the claim.
    {
      const { store, dir } = await fixture();
      const record = await admit(store, 1);
      const before = await readCatalog(dir);
      await writeFile(
        catalogPath(dir),
        JSON.stringify({
          ...before,
          compacting: { operationId: record.operationId, ref: "00000000-0000-4000-8000-000000000000" },
        }),
      );
      await store.batch();
      expect(await readCatalog(dir)).toEqual(before);
      expect(await store.read(record.operationId)).toEqual(record);
    }
  });

  it("skips compacted claims in the recovery batch", async () => {
    const { store } = await fixture();
    const one = await admit(store, 1);
    const two = await admit(store, 2);
    await store.compact(one.operationId, always);
    expect(await store.batch()).toEqual([two.operationId]);
  });

  it("keeps a claim whose check refuses, and skips a busy one", async () => {
    const { store, options } = await fixture();
    const record = await admit(store, 1);
    expect(await store.compact(record.operationId, { check: async () => false })).toBe("kept");
    const busy = new FileRetryClaimStore({ ...options, lockTimeoutMs: 50 });
    let release!: () => void;
    const held = store.lock(record.operationId, () => new Promise<void>((resolve) => (release = resolve)));
    await vi.waitFor(async () =>
      expect(await readdir(join(options.storeDir, "admission-retries"))).toContain(`${record.operationId}.lock`),
    );
    expect(await busy.compactOld(always)).toMatchObject({ examined: 1, compacted: 0, skipped: 1 });
    release();
    await held;
    expect(await store.read(record.operationId)).toEqual(record);
  });
});

describe("compaction on Windows", () => {
  it("refuses until a replaced pointer is proven durable there (#947)", async () => {
    const { store } = await fixture();
    await expect(store.compactOld({ ...always, platform: "win32" })).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(
      store.compact("retry_00000000-0000-4000-8000-000000000000", { ...always, platform: "win32" }),
    ).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
  });
});
