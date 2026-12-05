/**
 * #367: a restricted principal's list reads are filtered inside the read model, before any
 * hidden run's log is read, so they cost what the caller can see rather than the store.
 *
 * The store here holds many runs nobody restricted owns, and a few that alice does. Every
 * read of a run's log is counted, apart from the one `run.created` line the visibility index
 * reads to learn a run's root and workflow. The answers are checked against the owner's view
 * of the same store, filtered the way #328 defines visibility, so the rows, totals and pages
 * are the ones the filter-afterwards path gave.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { z } from "zod";
import type { OrreryEvent } from "@orrery/core";
import type { MethodTable } from "@orrery/daemon";
import {
  Authorizer,
  OwnershipStore,
  PRESETS,
  bindPrincipal,
  type Principal,
  type ResourceResolver,
} from "../src/auth/index.js";
import { harness, putArtifact, type Harness, type Rpc } from "./security-harness.js";

const HIDDEN_RUNS = 120;

interface Row {
  id: string;
}

/** Counts reads of whole logs by run, leaving out the one-line `run.created` lookups. */
function countLogReads(h: Harness) {
  const events = h.stores.events as unknown as {
    read(runId: string): Promise<OrreryEvent[]>;
    readTypes(runId: string, types: readonly string[]): Promise<OrreryEvent[]>;
    readRange(runId: string, range?: { limit?: number; before?: number }): Promise<OrreryEvent[]>;
  };
  const full = new Map<string, number>();
  let headers = 0;
  let inHeader = 0;
  const read = events.read.bind(events);
  const readTypes = events.readTypes.bind(events);
  const readRange = events.readRange.bind(events);
  const count = (runId: string) => {
    if (inHeader === 0) full.set(runId, (full.get(runId) ?? 0) + 1);
  };
  events.read = async (runId) => {
    count(runId);
    return read(runId);
  };
  events.readTypes = async (runId, types) => {
    // The memory store answers `readTypes` through `read`; count the outer call once.
    inHeader++;
    try {
      const out = await readTypes(runId, types);
      inHeader--;
      count(runId);
      return out;
    } catch (e) {
      inHeader--;
      throw e;
    }
  };
  events.readRange = async (runId, range) => {
    // The index's lookup is the log's first line; a page taken from the tail is a real read.
    const first = range?.limit === 1 && Object.keys(range).length === 1;
    if (!first) {
      count(runId);
      inHeader++;
      try {
        return await readRange(runId, range);
      } finally {
        inHeader--;
      }
    }
    headers++;
    inHeader++;
    try {
      return await readRange(runId, range);
    } finally {
      inHeader--;
    }
  };
  return {
    reset() {
      full.clear();
      headers = 0;
    },
    /** The runs whose logs were read past their first line. */
    get runs(): string[] {
      return [...full.keys()].sort();
    },
    get headers(): number {
      return headers;
    },
  };
}

function result<T>(r: Rpc): T {
  if (!r.body.ok) throw new Error(JSON.stringify(r.body.error));
  return r.body.result as T;
}

describe("restricted list reads cost the visible runs (#367)", () => {
  let h: Harness;
  let childOfAlice: string;
  let dryOfAlice: string;

  beforeEach(async () => {
    h = await harness();
    const payload = {
      workflowId: "gated",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/tmp" },
      vars: {},
    };
    childOfAlice = "run-child-of-alice";
    await h.append({ type: "run.created", runId: childOfAlice, payload: { ...payload, parentRunId: h.runs.alice } });
    dryOfAlice = "run-dry-of-alice";
    await h.append({
      type: "run.created",
      runId: dryOfAlice,
      payload: {
        ...payload,
        dryRun: { definitionRevision: "rev-1", fixtures: "fixtures-1", capabilities: "capabilities-1" },
      },
    });
    h.ownership.record(dryOfAlice, "alice");
    await h.ownership.flush(dryOfAlice);
    for (let i = 0; i < HIDDEN_RUNS; i++)
      await h.append({
        type: "run.created",
        runId: `run-hidden-${String(i).padStart(3, "0")}`,
        payload: { ...payload, workflowId: i % 2 ? "other" : "gated" },
      });
    await putArtifact(h.stores, "art-alice", h.runs.alice);
    await putArtifact(h.stores, "art-child", childOfAlice);
    await putArtifact(h.stores, "art-dry", dryOfAlice);
    await putArtifact(h.stores, "art-bob", h.runs.bob);
    for (let i = 0; i < 10; i++) await putArtifact(h.stores, `art-hidden-${i}`, `run-hidden-00${i}`);
  });

  afterEach(async () => {
    await h.close();
  });

  it("answers runs.list with the rows, totals and pages the owner's view filtered to alice gives", async () => {
    const everything = result<{ runs: Row[] }>(
      await h.rpc(h.tokens.owner, "runs.list", { limit: 500, dryRuns: "include" }),
    );
    const theirs = new Set([h.runs.alice, childOfAlice, dryOfAlice]);
    for (const dryRuns of ["exclude", "include", "only"] as const) {
      const owner = result<{ runs: Row[] }>(await h.rpc(h.tokens.owner, "runs.list", { limit: 500, dryRuns }));
      const expected = owner.runs.filter((r) => theirs.has(r.id)).map((r) => r.id);
      const all = result<{ runs: Row[]; total: number }>(
        await h.rpc(h.tokens.alice, "runs.list", { limit: 500, dryRuns }),
      );
      expect(all.runs.map((r) => r.id)).toEqual(expected);
      expect(all.total).toBe(expected.length);
      // Offset paging and cursor paging walk the same visible rows.
      const byOffset: string[] = [];
      for (let offset = 0; offset < expected.length; offset++) {
        const page = result<{ runs: Row[]; total: number }>(
          await h.rpc(h.tokens.alice, "runs.list", { limit: 1, offset, dryRuns }),
        );
        expect(page.total).toBe(expected.length);
        byOffset.push(...page.runs.map((r) => r.id));
      }
      expect(byOffset).toEqual(expected);
      const byCursor: string[] = [];
      let cursor: string | undefined;
      for (let i = 0; i <= expected.length; i++) {
        const page = result<{ runs: Row[]; nextCursor?: string }>(
          await h.rpc(h.tokens.alice, "runs.list", { limit: 1, dryRuns, ...(cursor ? { cursor } : {}) }),
        );
        byCursor.push(...page.runs.map((r) => r.id));
        cursor = page.nextCursor;
        if (!cursor) break;
      }
      expect(byCursor).toEqual(expected);
    }
    expect(everything.runs.length).toBeGreaterThan(HIDDEN_RUNS);
  });

  it("reads the logs of visible runs only, once the index knows the store's runs", async () => {
    const reads = countLogReads(h);
    // Alice's dry run is hers too: its log is read to learn it is one, and then it is left out.
    const visible = [h.runs.alice, childOfAlice, dryOfAlice].sort();

    // Cold: the index learns each run from its first line; no hidden log is read past it.
    const cold = result<{ runs: Row[] }>(await h.rpc(h.tokens.alice, "runs.list", { limit: 500 }));
    expect(cold.runs.map((r) => r.id).sort()).toEqual([h.runs.alice, childOfAlice].sort());
    expect(reads.runs).toEqual(visible);
    expect(reads.headers).toBeLessThanOrEqual((await h.stores.events.listRuns()).length);

    // Warm: nothing but the visible runs is read at all.
    reads.reset();
    const warm = result<{ runs: Row[]; total: number }>(
      await h.rpc(h.tokens.alice, "runs.list", { limit: 1, operations: true }),
    );
    expect(warm.total).toBe(2);
    expect(reads.headers).toBe(0);
    expect(reads.runs.every((id) => visible.includes(id))).toBe(true);

    // The same for a store-wide gate list and claim list.
    reads.reset();
    const inputs = result<{ inputs: { runId: string }[]; waiting: number }>(await h.rpc(h.tokens.alice, "inputs.list"));
    expect(inputs.inputs.map((i) => i.runId)).toEqual([h.runs.alice]);
    expect(inputs.waiting).toBe(1);
    expect(reads.headers).toBe(0);
    expect(reads.runs.every((id) => visible.includes(id))).toBe(true);

    reads.reset();
    result(await h.rpc(h.tokens.alice, "claims.list"));
    expect(reads.headers).toBe(0);
    expect(reads.runs.every((id) => visible.includes(id))).toBe(true);
  });

  it("filters a store-wide artifacts.list by producing run before paging, without reading logs", async () => {
    const reads = countLogReads(h);
    const listed = result<{ artifacts: Row[]; total: number }>(
      await h.rpc(h.tokens.alice, "artifacts.list", { limit: 500 }),
    );
    // A dry run's artifacts stay out of a store-wide listing, as they did when it was rebuilt
    // from a default runs.list; asked for by run, they are there.
    expect(listed.artifacts.map((a) => a.id)).toEqual(["art-alice", "art-child"]);
    expect(listed.total).toBe(2);
    expect(reads.runs).toEqual([]);
    const page = result<{ artifacts: Row[]; total: number }>(
      await h.rpc(h.tokens.alice, "artifacts.list", { limit: 1, offset: 1 }),
    );
    expect(page).toMatchObject({ artifacts: [{ id: "art-child" }], total: 2 });
    const dry = result<{ artifacts: Row[] }>(await h.rpc(h.tokens.alice, "artifacts.list", { runId: dryOfAlice }));
    expect(dry.artifacts.map((a) => a.id)).toEqual(["art-dry"]);
    expect(result(await h.rpc(h.tokens.bob, "artifacts.list", { runId: h.runs.alice }))).toMatchObject({
      artifacts: [],
      total: 0,
    });
  });

  it("judges visible runs again after the read, so an ownership correction in flight discloses nothing", async () => {
    const events = h.stores.events as unknown as {
      readTypes(runId: string, types: readonly string[]): Promise<OrreryEvent[]>;
    };
    const readTypes = events.readTypes.bind(events);
    // The correction lands while the list is building alice's row, after the scope let it through.
    const correctDuring = () => {
      let done = false;
      events.readTypes = async (runId, types) => {
        const out = await readTypes(runId, types);
        if (!done && runId === h.runs.alice) {
          done = true;
          h.ownership.forget(h.runs.alice, "alice");
        }
        return out;
      };
    };
    correctDuring();
    const runs = result<{ runs: Row[]; total: number; nextCursor?: string }>(
      await h.rpc(h.tokens.alice, "runs.list", { limit: 1 }),
    );
    expect(runs).toMatchObject({ runs: [], total: 0 });
    expect(runs.nextCursor).toBeUndefined();

    h.ownership.record(h.runs.alice, "alice");
    expect(result<{ total: number }>(await h.rpc(h.tokens.alice, "runs.list")).total).toBe(2);
    const getState = h.orchestrator.getState.bind(h.orchestrator);
    let corrected = false;
    h.orchestrator.getState = async (runId: string) => {
      const state = await getState(runId);
      if (!corrected && runId === h.runs.alice) {
        corrected = true;
        h.ownership.forget(h.runs.alice, "alice");
      }
      return state;
    };
    expect(result(await h.rpc(h.tokens.alice, "inputs.list"))).toMatchObject({ inputs: [], waiting: 0 });
    // A named run the caller cannot see is not read for its gates at all.
    const reads = countLogReads(h);
    expect(result(await h.rpc(h.tokens.alice, "inputs.list", { runId: h.runs.bob }))).toMatchObject({
      inputs: [],
      waiting: 0,
    });
    expect(reads.runs).toEqual([]);
  });

  it("fails closed, with nothing it read, when visibility keeps moving under every attempt", async () => {
    // Every recheck sees alice owning nothing, while every scoped read still sees her runs.
    const ownerView = h.ownership.ownerView.bind(h.ownership);
    h.ownership.ownerView = () => {
      const view = ownerView();
      return (rootRunId) => (view(rootRunId) === "alice" ? undefined : view(rootRunId));
    };
    const audited = h.audit.records.length;
    for (const [method, params] of [
      ["runs.list", { limit: 1 }],
      ["inputs.list", {}],
      ["artifacts.list", {}],
    ] as const) {
      const r = await h.rpc(h.tokens.alice, method, params);
      expect(r.body.ok).toBe(false);
      expect(r.body.error).toEqual({
        code: "RUN_STATE",
        message: "run visibility changed while this list was read; try again",
      });
      expect(r.body.result).toBeUndefined();
    }
    expect(h.audit.records.slice(audited).filter((record) => record.reason === "list-visibility-changed")).toHaveLength(
      3,
    );
    // Nothing to recheck is nothing to refuse: bob's lists are answered.
    expect(result<{ total: number }>(await h.rpc(h.tokens.bob, "runs.list")).total).toBe(1);
  });

  it("leaves an unrestricted principal's lists as they were", async () => {
    const reads = countLogReads(h);
    const runs = result<{ total: number }>(await h.rpc(h.tokens.owner, "runs.list", { limit: 1 }));
    expect(runs.total).toBe(HIDDEN_RUNS + 4);
    // The owner's list never consults the visibility index.
    expect(reads.headers).toBe(0);
    const artifacts = result<{ total: number }>(await h.rpc(h.tokens.owner, "artifacts.list", { limit: 500 }));
    expect(artifacts.total).toBe(14);
  });
});

describe("a table that does not apply the list scope (#367)", () => {
  it("is still filtered afterwards, rows and totals both", async () => {
    const resolver: ResourceResolver = {
      run: async (runId) => ({ workflowId: "gated", ...(runId === "run-child" ? { parentRunId: "run-mine" } : {}) }),
      inputRun: async () => undefined,
      artifactRun: async () => undefined,
      claimRun: async () => undefined,
      workflowExists: () => true,
    };
    const ownership = new OwnershipStore();
    ownership.record("run-mine", "alice");
    ownership.record("run-theirs", "bob");
    const rows = ["run-theirs", "run-mine", "run-child"].map((id, i) => ({
      id,
      workflowId: "gated",
      createdAt: new Date(Date.UTC(2026, 0, 1, 0, 0, i)).toISOString(),
      ...(id === "run-child" ? { parentRunId: "run-mine" } : {}),
    }));
    // Ignores `ctx.listScope`, as a test's table or a method no read model answers yet would.
    const table: MethodTable = {
      "runs.list": {
        params: z.object({}).passthrough(),
        handle: (p) => {
          const { offset = 0, limit = 50 } = p as { offset?: number; limit?: number };
          return { runs: rows.slice(offset, offset + limit), total: rows.length, asOf: "2026-01-01T00:00:00.000Z" };
        },
      },
      "claims.list": {
        params: z.object({}).passthrough(),
        handle: () => ({
          claims: rows.map((r) => ({ workItemId: `wi-${r.id}`, owner: { runId: r.id } })),
          asOf: "2026-01-01T00:00:00.000Z",
        }),
      },
    };
    const guarded = new Authorizer({ resolver, ownership }).guard(table);
    const alice: Principal = {
      id: "alice",
      kind: "credential",
      credentialId: "cred-alice",
      permissions: new Set(PRESETS.client.permissions),
      scope: { workflows: "*", runs: "owned" },
    };
    const ctx = bindPrincipal({ orreryVersion: "0.0.0", capabilities: [] }, alice, {
      transport: "http",
    });
    const listed = (await guarded["runs.list"]!.handle({ offset: 0, limit: 50 }, ctx)) as {
      runs: { id: string }[];
      total: number;
    };
    expect(listed.runs.map((r) => r.id).sort()).toEqual(["run-child", "run-mine"]);
    expect(listed.total).toBe(2);
    const claims = (await guarded["claims.list"]!.handle({}, ctx)) as { claims: { owner: { runId: string } }[] };
    expect(claims.claims.map((c) => c.owner.runId).sort()).toEqual(["run-child", "run-mine"]);
  });
});
