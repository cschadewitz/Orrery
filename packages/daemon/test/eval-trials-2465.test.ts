/**
 * Eval trials over a real token daemon (#2465, protocol 2.173): out of every store-wide list, count
 * and search, for an unrestricted caller and a restricted one, and there when asked for or named.
 * A caller cannot mark a run itself.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OrreryError } from "@orrery/core";
import type { ArtifactsListResult, InputsListResult, RunsListResult, SearchResult } from "@orrery/protocol";
import { RunSummaryViewSchema } from "@orrery/protocol";
import { operatorMobileSource } from "../src/mobile-facade.js";
import { operatorEventCollections } from "../src/operator-read-model.js";
import { ReadModel } from "../src/read-model.js";
import type { Principal } from "../src/auth/principal.js";
import { harness, putArtifact, type Harness } from "./security-harness.js";

const TRIAL = { experimentId: "exp_1", trialId: "trial_1", caseId: "null-check", variantId: "baseline", repeat: 1 };
let h: Harness;
let trial: string;
/** The same trial tried again: a trial id is not unique among runs. */
let failed: string;

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "evals");
  h = await harness();
  const start = async () => {
    const runId = await h.orchestrator.startRun({
      workflowId: "gated",
      evalTrial: TRIAL,
    });
    // Alice's, so a restricted caller would see it were it an ordinary run.
    h.ownership.record(runId, "alice");
    await h.orchestrator.run(runId);
    return runId;
  };
  trial = await start();
  failed = await start();
  await h.append({ type: "run.failed", runId: failed, payload: { error: { code: "X", message: "trial broke" } } });
  await putArtifact(h.stores, "art-trial", trial, "# needle in a trial\n");
  await putArtifact(h.stores, "art-real", h.runs.alice, "# needle in real work\n");
});
afterEach(async () => {
  await h.close();
  vi.unstubAllEnvs();
});

async function ask<T>(token: string, method: string, params: unknown = {}): Promise<T> {
  const { body } = await h.rpc(token, method, params);
  expect(body, `${method}: ${JSON.stringify(body.error)}`).toMatchObject({ ok: true });
  return body.result as T;
}
const ids = (r: RunsListResult) => r.runs.map((run) => run.id).sort();

describe("lists and counts", () => {
  it("leaves trials out of runs.list and its total unless asked for or named", async () => {
    for (const token of [h.tokens.owner, h.tokens.alice]) {
      const plain = await ask<RunsListResult>(token, "runs.list");
      expect(ids(plain)).toContain(h.runs.alice);
      expect(ids(plain)).not.toContain(trial);
      expect(plain.total).toBe(plain.runs.length);
      expect((await ask<RunsListResult>(token, "runs.list", { status: ["failed"] })).total).toBe(0);

      const only = await ask<RunsListResult>(token, "runs.list", { evalTrials: "only" });
      expect(ids(only)).toEqual([trial, failed].sort());
      expect(RunSummaryViewSchema.parse(only.runs[0]).evalTrial).toEqual(TRIAL);
      const all = await ask<RunsListResult>(token, "runs.list", { evalTrials: "include" });
      expect(all.total).toBe(plain.total + 2);
      expect(ids(await ask(token, "runs.list", { runIds: [trial] }))).toEqual([trial]);
      expect(await ask(token, "runs.get", { runId: trial })).toMatchObject({ run: { evalTrial: TRIAL } });
    }
    // An ordinary row is what it was.
    const plain = await ask<RunsListResult>(h.tokens.owner, "runs.list");
    for (const run of plain.runs) expect(run).not.toHaveProperty("evalTrial");
  });

  it("neither lists nor counts what a trial asks", async () => {
    for (const token of [h.tokens.owner, h.tokens.alice]) {
      const plain = await ask<InputsListResult>(token, "inputs.list");
      expect(plain.inputs.map((i) => i.runId)).toContain(h.runs.alice);
      expect(plain.inputs.map((i) => i.runId)).not.toContain(trial);
      expect(plain.waiting).toBe(plain.inputs.length);
      expect((await ask<InputsListResult>(token, "inputs.list", { runId: trial })).waiting).toBe(1);
      expect((await ask<InputsListResult>(token, "inputs.list", { runId: trial, evalTrials: "exclude" })).waiting).toBe(
        0,
      );
      const only = await ask<InputsListResult>(token, "inputs.list", { evalTrials: "only" });
      expect(only.inputs.map((i) => i.runId)).toEqual([trial]);
    }
  });

  it("keeps trials out of store-wide search and artifacts, and answers for a named one", async () => {
    const owner = h.tokens.owner;
    const found = await ask<SearchResult>(owner, "search", { query: "needle" });
    expect(found.hits.map((hit) => hit.runId)).toEqual([h.runs.alice]);
    expect((await ask<SearchResult>(owner, "search", { query: "trial broke" })).hits).toEqual([]);
    expect((await ask<SearchResult>(owner, "search", { query: "needle", runId: trial })).hits).toHaveLength(1);

    const reads = new ReadModel({ orchestrator: h.orchestrator });
    for (const list of [
      (params: object) => ask<ArtifactsListResult>(owner, "artifacts.list", params),
      (params: object) => ask<ArtifactsListResult>(h.tokens.alice, "artifacts.list", params),
      (params: object) => reads.artifactsList({ limit: 200, offset: 0, ...params }),
    ]) {
      const all = await list({});
      expect(all.artifacts.map((a) => a.id)).toEqual(["art-real"]);
      expect(all.total).toBe(1);
      expect((await list({ runId: trial })).artifacts.map((a) => a.id)).toEqual(["art-trial"]);
    }
  });

  it("still lists the store when it refuses to open one run's log", async () => {
    const readRange = h.stores.events.readRange.bind(h.stores.events);
    vi.spyOn(h.stores.events, "readRange").mockImplementation(async (runId, range) => {
      if (runId === h.runs.bob && range?.limit === 1) throw new OrreryError("RUN_STATE", "needs migration");
      return readRange(runId, range);
    });
    const reads = new ReadModel({ orchestrator: h.orchestrator });
    expect((await reads.inputsList({})).inputs.map((i) => i.runId).sort()).toEqual(Object.values(h.runs).sort());
    const found = await reads.search({ query: "needle", limit: 50 });
    expect(found.hits.map((hit) => hit.runId)).toEqual([h.runs.alice]);
  });

  it("keeps them off the phone and out of the operator collections, except by name", async () => {
    const principal = {
      id: "owner",
      kind: "credential",
      scope: { runs: "all", workflows: "*" },
      permissions: new Set(["runs.read"]),
    } as unknown as Principal;
    const reads = new ReadModel({ orchestrator: h.orchestrator });
    const target = {
      workspaceId: "a05d4634-3cb0-451c-b0ba-6255ac03bf89",
      instanceId: "030ed95f-f03c-49c0-a3ae-8c932c508311",
    };
    const phone = operatorMobileSource({
      target,
      events: h.stores.events,
      leases: h.stores.leases,
      allowsRun: async () => true,
      inputs: (scope) => reads.inputsList({}, scope),
    });
    const listed = (await phone.runs.list(principal)).map((run) => run.runId);
    expect(listed.sort()).toEqual(Object.values(h.runs).sort());
    expect(await phone.runs.list(principal, trial)).toHaveLength(1);
    const waits = await Promise.all(phone.attention.map((source) => source.read(principal)));
    const about = waits.flatMap((w) => w.items.map((item) => item.runId));
    expect(about.sort()).toEqual(Object.values(h.runs).sort());
    expect(waits.reduce((sum, w) => sum + w.waiting, 0)).toBe(3);

    const collections = operatorEventCollections({ events: h.stores.events, allowsRun: async () => true });
    const rows = async (runId?: string) => {
      const page = { target, collection: "inputs" as const, limit: 50, ...(runId ? { runId } : {}) };
      const snapshot = await collections.inputs!(page, principal);
      const out: string[] = [];
      for await (const row of snapshot.rows) out.push(row.runId!);
      return out.sort();
    };
    expect(await rows()).toEqual(Object.values(h.runs).sort());
    expect(await rows(trial)).toEqual([trial]);
  });
});

describe("who may mark a run", () => {
  it("refuses a launch that carries the mark, and starts nothing", async () => {
    const before = await h.orchestrator.listRuns();
    for (const method of ["runs.start", "runs.admit"]) {
      const { body } = await h.rpc(h.tokens.owner, method, { workflowId: "gated", evalTrial: TRIAL });
      expect(body.ok, method).toBe(false);
    }
    const { body } = await h.rpc(h.tokens.owner, "runs.start", { workflowId: "gated", evalTrial: TRIAL });
    expect(JSON.stringify(body.error)).toContain("cannot mark a run as an eval trial");
    expect(await h.orchestrator.listRuns()).toEqual(before);
  });
});
