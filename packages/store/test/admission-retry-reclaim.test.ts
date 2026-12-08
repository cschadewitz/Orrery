/**
 * #399 part 2: reclaiming retry record snapshots no pointer names, and readers outside the
 * writer locks that follow a moved pointer when the snapshot they were about to read is gone.
 * Reclaiming changes no answer the journal gives.
 */
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { OrreryError } from "@orrery/core";
import type { RetryRecord, RetryScope } from "../../core/src/model/admission-retry.js";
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

async function fixture(lockTimeoutMs = 2_000) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-retry-reclaim-"));
  directories.push(dir);
  const execution = new FileExecutionStore(dir);
  const options = { storeDir: dir, execution, faults, lockTimeoutMs };
  return { dir, execution, options, store: new FileRetryClaimStore(options) };
}
const command = (i: number) => ({ workflowId: "review-and-fix", vars: { issue: `#${i}` } });

async function admit(store: FileRetryClaimStore, i: number, phase: RetryRecord["phase"] = "accepted") {
  const value = command(i);
  const { record } = await store.claim(scope, `key-${i}`, value, JSON.stringify(value));
  if (phase === "claimed") return record;
  const bound: RetryRecord = { ...record, phase: "bound", binding: { admissionId: `adm_${i}`, runId: `run_${i}` } };
  await store.lock(record.operationId, () => store.write(bound));
  if (phase === "bound") return bound;
  const accepted: RetryRecord = {
    ...bound,
    phase: "accepted",
    result: { state: "accepted", admissionId: `adm_${i}`, runId: `run_${i}` },
  };
  await store.lock(record.operationId, () => store.write(accepted));
  return accepted;
}

const SNAPSHOT = /^admission-retry-([0-9a-f-]{36})\.generation\.json$/;
/** Every sealed snapshot of one claim, by phase. */
async function snapshotsOf(dir: string, execution: FileExecutionStore, operationId: string) {
  const out: Partial<Record<RetryRecord["phase"], string>> = {};
  for (const name of await readdir(join(dir, "private-execution"))) {
    const ref = SNAPSHOT.exec(name)?.[1];
    if (!ref) continue;
    const record = (await execution.getGeneration(`admission-retry-${ref}`)) as RetryRecord;
    if (record.operationId === operationId) out[record.phase] = ref;
  }
  return out;
}
const pointerPath = (dir: string, operationId: string) => join(dir, "admission-retries", `${operationId}.json`);

// A replaced pointer is not proven durable on Windows yet, so reclaim refuses there (below).
const windows = process.platform === "win32";

describe.skipIf(windows)("reclaiming superseded retry snapshots", () => {
  it("removes every snapshot no pointer names and changes no answer", async () => {
    const { store } = await fixture();
    const records: RetryRecord[] = [];
    for (let i = 0; i < 10; i++) records.push(await admit(store, i));
    records.push(await admit(store, 10, "bound"), await admit(store, 11, "claimed"));
    const before = await store.retention();
    expect(before.snapshots.superseded.count).toBe(10 * 2 + 1);

    expect(await store.reclaim()).toEqual({ examined: 33, removed: 21, kept: 12, skipped: 0, remaining: false });

    const after = await store.retention();
    expect(after.snapshots).toMatchObject({ current: { count: 12 }, superseded: { count: 0 } });
    expect(after.claims).toEqual(before.claims);
    for (const [i, record] of records.entries()) {
      expect(await store.read(record.operationId)).toEqual(record);
      expect(await store.find(scope, `key-${i}`)).toEqual(record);
    }
    // A replayed claim still finds its record and never makes a new one.
    const { record, fresh } = await store.claim(scope, "key-3", command(3), JSON.stringify(command(3)));
    expect({ fresh, record }).toEqual({ fresh: false, record: records[3] });
    // Again: nothing left to do.
    expect(await store.reclaim()).toMatchObject({ removed: 0, kept: 12 });
  });

  it("stops at its limit and continues after it with next", async () => {
    const { store } = await fixture();
    for (let i = 0; i < 4; i++) await admit(store, i);
    const first = await store.reclaim({ limit: 5 });
    expect(first).toMatchObject({ examined: 5, remaining: true, next: expect.any(String) });
    let removed = first.removed;
    let examined = first.examined;
    let after = first.next;
    while (after) {
      const page = await store.reclaim({ limit: 5, after });
      removed += page.removed;
      examined += page.examined;
      after = page.next;
    }
    // Every snapshot was looked at exactly once.
    expect({ examined, removed }).toEqual({ examined: 12, removed: 8 });
    expect((await store.retention()).snapshots.superseded.count).toBe(0);
    await expect(store.reclaim({ limit: 0 })).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(store.reclaim({ after: "../catalog" })).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("a first page that removes nothing does not starve the reclaimable page after it", async () => {
    const { execution, store } = await fixture();
    const records: RetryRecord[] = [];
    for (let i = 0; i < 3; i++) records.push(await admit(store, i));
    await store.reclaim();
    // Two earlier-phase snapshots of claim 0, whose refs sort after every current snapshot: its
    // pointer has moved past both, so they are reclaimable, but only on a later page.
    for (const ref of ["ffffffff-ffff-4fff-8fff-fffffffffff0", "ffffffff-ffff-4fff-8fff-fffffffffff1"])
      await execution.putGeneration(`admission-retry-${ref}`, {
        ...records[0]!,
        phase: "claimed",
        binding: undefined,
        result: undefined,
      });
    const first = await store.reclaim({ limit: 3 });
    expect(first).toMatchObject({ examined: 3, removed: 0, kept: 3, remaining: true });
    // The same call again sees the same full page; continuing after it reaches the tail.
    expect(await store.reclaim({ limit: 3 })).toMatchObject({ removed: 0, kept: 3 });
    expect(await store.reclaim({ limit: 3, after: first.next! })).toMatchObject({
      examined: 2,
      removed: 2,
      remaining: false,
    });
    expect(await store.read(records[0]!.operationId)).toEqual(records[0]);
  });

  it.each([
    ["missing", async (path: string) => rm(path)],
    ["unreadable", async (path: string) => writeFile(path, "{")],
  ])("keeps the earlier snapshots when the pointer's replacement is %s", async (_name, damage) => {
    const { dir, execution, store } = await fixture();
    const record = await admit(store, 0);
    const refs = await snapshotsOf(dir, execution, record.operationId);
    await damage(join(dir, "private-execution", `admission-retry-${refs.accepted}.generation.json`));
    const pointer = await readFile(pointerPath(dir, record.operationId), "utf8");
    expect(await store.reclaim()).toMatchObject({ removed: 0 });
    for (const ref of [refs.claimed, refs.bound])
      expect(await execution.getGeneration(`admission-retry-${ref!}`)).toBeDefined();
    // Read-only check: the pointer is neither repaired nor rolled back.
    expect(await readFile(pointerPath(dir, record.operationId), "utf8")).toBe(pointer);
  });

  it("keeps the earlier snapshots when the pointer's replacement belongs to another claim", async () => {
    const { dir, execution, store } = await fixture();
    const record = await admit(store, 0);
    const other = await admit(store, 1);
    const refs = await snapshotsOf(dir, execution, record.operationId);
    const otherRefs = await snapshotsOf(dir, execution, other.operationId);
    // Damage: claim 0's pointer names claim 1's current snapshot.
    await writeFile(
      pointerPath(dir, record.operationId),
      JSON.stringify({ operationId: record.operationId, ref: otherRefs.accepted }),
    );
    await store.reclaim();
    for (const ref of [refs.claimed, refs.bound, refs.accepted])
      expect(await execution.getGeneration(`admission-retry-${ref!}`)).toBeDefined();
  });

  it("keeps the snapshot of a published claim whose pointer is missing", async () => {
    const { dir, execution, store } = await fixture();
    const record = await admit(store, 0);
    const refs = await snapshotsOf(dir, execution, record.operationId);
    // Damage: the pointer is gone, but the catalog's entry still says this claim was published.
    await rm(pointerPath(dir, record.operationId));
    expect(await store.reclaim()).toMatchObject({ removed: 0, skipped: 3 });
    expect(await snapshotsOf(dir, execution, record.operationId)).toEqual(refs);
  });

  it("never removes a pointerless snapshot, and keeps the pending one", async () => {
    const { dir, execution, store } = await fixture();
    const kept = await admit(store, 0);
    // Sealed, never pointed at: a claim that crashed before its pending entry.
    const orphan = "11111111-1111-4111-8111-111111111111";
    await execution.putGeneration(`admission-retry-${orphan}`, {
      ...kept,
      operationId: "retry_22222222-2222-4222-8222-222222222222",
      phase: "claimed",
      binding: undefined,
      result: undefined,
    });
    // Sealed and named by the catalog's pending entry: the next claim will publish it.
    const pending = "33333333-3333-4333-8333-333333333333";
    const pendingId = "retry_44444444-4444-4444-8444-444444444444";
    await execution.putGeneration(`admission-retry-${pending}`, {
      ...kept,
      operationId: pendingId,
      phase: "claimed",
      binding: undefined,
      result: undefined,
    });
    const catalogPath = join(dir, "admission-retries", "catalog.json");
    const catalog = JSON.parse(await readFile(catalogPath, "utf8")) as Record<string, unknown>;
    await writeFile(
      catalogPath,
      JSON.stringify({ ...catalog, total: 2, pending: { operationId: pendingId, ref: pending, ordinal: 2 } }),
    );

    expect(await store.reclaim()).toMatchObject({ removed: 2, kept: 2, skipped: 1 });
    // A crashed claim's snapshot is left for a later change with a positive publication proof.
    expect(await execution.getGeneration(`admission-retry-${orphan}`)).toBeDefined();
    expect(await execution.getGeneration(`admission-retry-${pending}`)).toMatchObject({ operationId: pendingId });
    expect(await store.read(kept.operationId)).toEqual(kept);
  });

  it("skips a claim whose operation mutex is held, and removes nothing of it", async () => {
    const { dir, execution, options, store } = await fixture();
    const record = await admit(store, 0);
    const refs = await snapshotsOf(dir, execution, record.operationId);
    const impatient = new FileRetryClaimStore({ ...options, lockTimeoutMs: 30 });
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    let entered!: () => void;
    const holding = new Promise<void>((r) => (entered = r));
    const writer = store.lock(record.operationId, async () => {
      entered();
      await held;
    });
    await holding;
    try {
      expect(await impatient.reclaim()).toMatchObject({ removed: 0, kept: 0, skipped: 3 });
    } finally {
      release();
      await writer;
    }
    expect(await snapshotsOf(dir, execution, record.operationId)).toEqual(refs);
  });
});

describe("a reader without the operation mutex", () => {
  it("follows a pointer that moved after the snapshot it named was reclaimed", async () => {
    const { dir, execution, store } = await fixture();
    const record = await admit(store, 0);
    const refs = await snapshotsOf(dir, execution, record.operationId);
    const current = await readFile(pointerPath(dir, record.operationId), "utf8");
    // The reader read the pointer while it still named the bound snapshot...
    await writeFile(
      pointerPath(dir, record.operationId),
      JSON.stringify({ operationId: record.operationId, ref: refs.bound }),
    );
    const original = execution.getGeneration.bind(execution);
    vi.spyOn(execution, "getGeneration").mockImplementation(async (id: string) => {
      if (id === `admission-retry-${refs.bound}`) {
        // ...the writer published the accepted pointer and reclaim removed the bound snapshot.
        await writeFile(pointerPath(dir, record.operationId), current);
        return undefined;
      }
      return original(id);
    });
    expect(await store.read(record.operationId)).toEqual(record);
  });

  it("refuses, never reads as absent, when the pointer stays on a missing snapshot", async () => {
    const { dir, execution, store } = await fixture();
    const record = await admit(store, 0);
    const refs = await snapshotsOf(dir, execution, record.operationId);
    await rm(join(dir, "private-execution", `admission-retry-${refs.accepted}.generation.json`));
    await expect(store.read(record.operationId)).rejects.toMatchObject({ code: "RUN_STATE" });
    await expect(store.find(scope, "key-0")).rejects.toMatchObject({ code: "RUN_STATE" });
    // A replay is refused too: it never becomes a new claim.
    await expect(store.claim(scope, "key-0", command(0), JSON.stringify(command(0)))).rejects.toMatchObject({
      code: "RUN_STATE",
    });
  });

  it("refuses after following a pointer that never settles", async () => {
    const { dir, execution, store } = await fixture();
    const record = await admit(store, 0);
    let n = 0;
    vi.spyOn(execution, "getGeneration").mockImplementation(async () => {
      // Every read finds its snapshot gone and the pointer moved to yet another one.
      await writeFile(
        pointerPath(dir, record.operationId),
        JSON.stringify({
          operationId: record.operationId,
          ref: `00000000-0000-4000-8000-${String(n++).padStart(12, "0")}`,
        }),
      );
      return undefined;
    });
    await expect(store.read(record.operationId)).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(n).toBe(5);
  });
});

describe("reclaiming on Windows", () => {
  it("refuses: a replaced pointer is not proven durable there", async () => {
    const { store } = await fixture();
    await admit(store, 0);
    await expect(store.reclaim({ platform: "win32" })).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    expect((await store.retention()).snapshots.superseded.count).toBe(2);
  });
});
