/**
 * #1402: a memory consolidation run carries the record of the request it consolidates (people's
 * answers and review notes, in its vars, its log and the consolidator's deliverable), so the
 * daemon shows it only to who may read that request's program run: its audience. Not by its own
 * workflow, and not to an operator who may see ordinary runs but not that one.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { MEMORY_CONSOLIDATION_VAR, MEMORY_RECORD_VAR } from "@orrery/engine";
import { harness, putArtifact, type Harness } from "./security-harness.js";

const EVIDENCE = "Use pnpm, not npm. (alice's own review note)";

let h: Harness;
let operator: string;
let consolidation: string;

beforeEach(async () => {
  h = await harness();
  // May read every run of the `other` workflow, and so this daemon's ordinary run status; the
  // request being consolidated (alice's `gated` run) is not one of them.
  operator = (
    await h.credentials.issue({
      principal: "operator",
      permissions: ["runs.read", "artifacts.read"],
      scope: { workflows: ["other"], runs: "all" },
    })
  ).token;
  // As the daemon starts one: no actor, no parent, the request's program run named in its vars.
  // Parked at its gate, so there is something to answer, resume or cancel.
  consolidation = (
    await h.orchestrator.startAndRun({
      workflowId: "other",
      vars: { [MEMORY_CONSOLIDATION_VAR]: { requestId: "req-alice", runId: h.runs.alice } },
    })
  ).run.id;
  await h.append({
    type: "vars.set",
    runId: consolidation,
    payload: { vars: { [MEMORY_RECORD_VAR]: { requestId: "req-alice", evidence: EVIDENCE } } },
  });
  await putArtifact(h.stores, "art-candidates", consolidation, `candidates quoting: ${EVIDENCE}\n`);
});
afterEach(async () => {
  await h.close();
});

const listed = async (token: string) =>
  ((await h.rpc(token, "runs.list", { limit: 500 })).body.result as { runs: { id: string }[] }).runs.map((r) => r.id);

describe("a consolidation run's audience (#1402)", () => {
  it("is the request's own readers: the requester sees it, and so does the owner", async () => {
    for (const token of [h.tokens.alice, h.tokens.owner]) {
      expect(await listed(token)).toContain(consolidation);
      const got = await h.rpc(token, "runs.get", { runId: consolidation });
      expect(got.body.ok).toBe(true);
      const events = await h.rpc(token, "runs.events", { runId: consolidation });
      expect(JSON.stringify(events.body.result)).toContain(EVIDENCE);
      const artifact = await h.rpc(token, "artifacts.get", { artifactId: "art-candidates" });
      expect((artifact.body.result as { text: string }).text).toContain(EVIDENCE);
    }
  });

  it("hides it from an operator who sees ordinary runs but not the request, and from other people", async () => {
    // Ordinary run status is still the operator's to see.
    expect(await listed(operator)).toContain(h.runs.legacy);
    expect((await h.rpc(operator, "runs.get", { runId: h.runs.legacy })).body.ok).toBe(true);
    // The request itself is not, and nor is its consolidation, though its workflow is `other`.
    expect((await h.rpc(operator, "runs.get", { runId: h.runs.alice })).body.ok).toBe(false);
    for (const token of [operator, h.tokens.bob]) {
      expect(await listed(token)).not.toContain(consolidation);
      for (const method of ["runs.get", "runs.events"]) {
        const r = await h.rpc(token, method, { runId: consolidation });
        expect(r.body.ok, `${method}`).toBe(false);
        expect(JSON.stringify(r.body)).not.toContain(EVIDENCE);
      }
      for (const params of [{ artifactId: "art-candidates" }, { runId: consolidation, name: "spec" }]) {
        const r = await h.rpc(token, "artifacts.get", params);
        expect(r.body.ok).toBe(false);
        expect(JSON.stringify(r.body)).not.toContain(EVIDENCE);
      }
      const artifacts = await h.rpc(token, "artifacts.list", {});
      expect(JSON.stringify(artifacts.body)).not.toContain("art-candidates");
    }
  });

  it("is never borrowed from a run that names an audience itself, nor by a run someone started", async () => {
    // A daemon-started run naming the consolidation as its audience grants nobody but the owner.
    const chained = await h.orchestrator.startRun({
      workflowId: "other",
      vars: { [MEMORY_CONSOLIDATION_VAR]: { requestId: "req-alice", runId: consolidation } },
    });
    expect((await h.rpc(h.tokens.alice, "runs.get", { runId: chained })).body.ok).toBe(false);
    expect((await h.rpc(operator, "runs.get", { runId: chained })).body.ok).toBe(false);
    // A run bob starts that names alice's run is bob's, and stays out of alice's sight.
    const started = await h.rpc(h.tokens.bob, "runs.start", {
      workflowId: "gated",
      vars: { [MEMORY_CONSOLIDATION_VAR]: { requestId: "req-alice", runId: h.runs.alice } },
    });
    const bobs = (started.body.result as { runId: string }).runId;
    expect((await h.rpc(h.tokens.bob, "runs.get", { runId: bobs })).body.ok).toBe(true);
    expect((await h.rpc(h.tokens.alice, "runs.get", { runId: bobs })).body.ok).toBe(false);
  });

  it("lends reading only: the request's readers cannot cancel, resume or answer it", async () => {
    // Scoped to the request's own workflow, with control and answering: it may read the
    // consolidation through the request, and that is all.
    const controller = (
      await h.credentials.issue({
        principal: "controller",
        permissions: ["runs.read", "artifacts.read", "runs.control", "inputs.answer"],
        scope: { workflows: ["gated"], runs: "all" },
      })
    ).token;
    const gate = (await h.orchestrator.pendingInputs(consolidation))[0]!.id;
    for (const token of [controller, h.tokens.alice]) {
      expect((await h.rpc(token, "runs.get", { runId: consolidation })).body.ok).toBe(true);
      for (const method of ["runs.cancel", "runs.resume"]) {
        const r = await h.rpc(token, method, { runId: consolidation });
        expect(r.body.ok, method).toBe(false);
      }
      for (const params of [
        { requestId: gate, choice: "ship" },
        { requestId: gate, runId: consolidation, choice: "ship" },
      ]) {
        const r = await h.rpc(token, "inputs.answer", params);
        expect(r.body.ok, JSON.stringify(params)).toBe(false);
      }
      expect((await h.orchestrator.pendingInputs(consolidation)).map((i) => i.id)).toEqual([gate]);
    }
    expect((await h.orchestrator.getState(consolidation)).run.status).not.toBe("cancelled");
    // The owner, unrestricted, may act on it as on any run nobody owns.
    expect((await h.rpc(h.tokens.owner, "runs.cancel", { runId: consolidation })).body.ok).toBe(true);
  });
});
