/**
 * #399: measuring the admission retry journal before any retention policy exists. The report is
 * read-only (no lock, no repair, no salt, no cursor move) and splits sealed snapshots into the
 * ones pointers name and the earlier phases nothing reads again.
 */
import { mkdtemp, readdir, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { OrreryError } from "@orrery/core";
import type { RetryRecord, RetryScope } from "../../core/src/model/admission-retry.js";
import { FileRetryClaimStore } from "../src/admission-retry-store.js";
import { FileExecutionStore } from "../src/execution-store.js";

const directories: string[] = [];
afterEach(async () => {
  for (const dir of directories.splice(0)) await rm(dir, { recursive: true, force: true });
});
const faults = {
  conflict: () => new OrreryError("RETRY_CONFLICT", "Conflict"),
  limit: () => new OrreryError("RETRY_LIMIT", "Limit"),
};
const scope: RetryScope = { principalId: "alice", workspaceId: "workspace", kind: "run.admit" };

async function fixture() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-retry-retention-"));
  directories.push(dir);
  const store = new FileRetryClaimStore({
    storeDir: dir,
    execution: new FileExecutionStore(dir),
    faults,
    lockTimeoutMs: 2_000,
  });
  return { dir, store };
}

/** A run.admit command of a realistic size: a workflow, a handful of vars, a git ref. */
const command = (i: number) => ({
  workflowId: "review-and-fix",
  vars: { issue: `#${1000 + i}`, branch: `fix/issue-${1000 + i}`, notes: "x".repeat(400) },
  gitRef: "main",
});

/** Drive one keyed claim through claimed -> bound -> accepted, as the engine does. */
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

async function listing(dir: string) {
  const out: Record<string, number> = {};
  for (const sub of ["admission-retries", "private-execution"])
    for (const name of await readdir(join(dir, sub)).catch(() => []))
      out[`${sub}/${name}`] = (await stat(join(dir, sub, name))).mtimeMs;
  return out;
}

describe("retry journal retention report", () => {
  it("is empty, and creates nothing, for a store with no journal", async () => {
    const { dir, store } = await fixture();
    const report = await store.retention();
    expect(report).toMatchObject({
      catalog: { total: 0, pending: false },
      claims: { total: 0, byPhase: { claimed: 0, bound: 0, accepted: 0 } },
      snapshots: { current: { count: 0 }, superseded: { count: 0 } },
      keyMappings: { count: 0 },
      quota: { maxClaimsPerWorkspace: 100_000, maxClaimsPerPrincipal: 10_000, fullestWorkspace: 0 },
    });
    expect(await readdir(dir)).toEqual([]);
  });

  it("counts claims by phase and receipt, and splits current from superseded snapshots", async () => {
    const { dir, store } = await fixture();
    for (let i = 0; i < 20; i++) await admit(store, i);
    await admit(store, 20, "bound");
    await admit(store, 21, "claimed");
    const before = await listing(dir);
    const report = await store.retention();
    // Read-only: no file was created, moved or rewritten.
    expect(await listing(dir)).toEqual(before);

    expect(report.catalog).toEqual({ total: 22, pending: false, compacting: false, tombstones: 0 });
    expect(report.claims).toEqual({
      total: 22,
      compacted: 0,
      byPhase: { claimed: 1, bound: 1, accepted: 20 },
      byKind: { "run.admit": 22 },
      byReceipt: { accepted: 20 },
    });
    // One current snapshot per claim; every earlier phase is superseded: 2 per accepted, 1 per bound.
    expect(report.snapshots.current.count).toBe(22);
    expect(report.snapshots.superseded.count).toBe(20 * 2 + 1);
    expect(report.keyMappings.count).toBe(22);
    expect(report.quota).toMatchObject({ fullestWorkspace: 22, fullestPrincipal: 22 });

    // Representative cost (#399 measurement): the superseded snapshots are most of the bytes.
    const sealed = report.snapshots.current.bytes + report.snapshots.superseded.bytes;
    expect(report.snapshots.superseded.bytes / sealed).toBeGreaterThan(0.6);
  });

  it("reports an unreadable pointer instead of failing", async () => {
    const { dir, store } = await fixture();
    await admit(store, 0);
    const pointer = (await readdir(join(dir, "admission-retries"))).find((n) => n.startsWith("retry_"))!;
    await writeFile(join(dir, "admission-retries", pointer), "{");
    const report = await store.retention();
    expect(report.claims.byReceipt).toEqual({ unreadable: 1 });
  });
});
