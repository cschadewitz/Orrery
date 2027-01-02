/**
 * The memory benchmark's learning arm (#1400): `orrery-learning`, Orrery's memory alone with
 * what Orrery learns for itself. After each request Orrery consolidates the request's record into
 * proposed notes (#1402), and the scripted person accepts every one (admission `ask`, #1403), so
 * the promotion ladder's thresholds have notes to act on.
 *
 * What is held here: the arm's configuration; the review, against a daemon's answers written
 * out (it waits for every consolidation to end, accepts what waits, and says so; a consolidation
 * that never starts or never ends is an error, never nothing learned); and a real run end to end
 * with the stand-in agent and model, in which a real `orrery serve` consolidates each request
 * with Orrery's own workflow and prompt.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { childBundle } from "@orrery/testing/child-bundle";
import {
  ARMS,
  CONSOLIDATE_FILES,
  CONSOLIDATE_WORKFLOW,
  LEARNING_PHASES,
  ORRERY_MEMORY_CONFIG,
  ORRERY_PHASES,
  learnAndReview,
  orreryLearning,
  orreryMemory,
} from "../benchmarks/memory/arms.js";
import { BENCHMARK_DIR, loadDefinitions } from "../benchmarks/memory/definitions.js";
import { runBenchmark } from "../benchmarks/memory/harness.js";
import { validateReport } from "../benchmarks/memory/report.js";

const here = dirname(fileURLToPath(import.meta.url));
const scratch = await mkdtemp(join(tmpdir(), "orrery-memory-learning-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

const RUN_TIMEOUT = 300_000;

/** A daemon's answers, one list of runs per `runs.list`, and the notes waiting for the person. */
function daemon({ lists, waiting = [] }) {
  const calls = [];
  let listed = 0;
  const call = async (method, params) => {
    calls.push([method, params]);
    if (method === "runs.list") return { runs: lists[Math.min(listed++, lists.length - 1)], total: 0 };
    if (method === "memory.digest") return { admitted: [], waiting, since: "", until: "", asOf: "" };
    if (method === "memory.accept") return { entry: { id: params.id } };
    throw new Error(`unexpected ${method}`);
  };
  return { call, calls };
}
const SINCE = "2027-01-02T10:00:00.000Z";
const noWait = { every: 0, sleep: async () => {} };

describe("memory benchmark: the learning arm", () => {
  const agents = new Map([
    ["claude-code", loadDefinitions().agents.get("claude-code")],
    ["stand-in", loadDefinitions().agents.get("stand-in")],
  ]);

  it("is Orrery's memory alone, with consolidation on, admission asked, and Orrery's own workflow added", async () => {
    const armed = await orreryLearning.prepare({ agents });
    const alone = await orreryMemory.prepare({ agents });
    expect(ARMS.get("orrery-learning")).toBe(orreryLearning);
    expect(orreryLearning.carries).toEqual(["orrery-memory"]);
    expect(orreryLearning.phases).toEqual([...ORRERY_PHASES, "consolidate", "review"]);
    expect(LEARNING_PHASES).toEqual(orreryLearning.phases);
    expect(armed.daemon).toEqual(alone.daemon);
    expect(armed.config).toEqual({
      memory: { ...ORRERY_MEMORY_CONFIG, admission: "ask", consolidate: { enabled: true, agent: "claude-code" } },
    });
    // The agents are as under `orrery-memory`, and the record says which one consolidates.
    expect(armed.agents["claude-code"]).toEqual({
      ...alone.agents["claude-code"],
      record: { ...alone.agents["claude-code"].record, consolidates: true },
    });
    expect(armed.agents["stand-in"].record.consolidates).toBe(false);
    expect(orreryLearning.betweenRequests).toBe(orreryMemory.betweenRequests);
    // The workflow and its prompt are Orrery's own, from this repository.
    expect(armed.roles).toEqual({ reviewer: "claude-code" });
    expect(armed.workflows).toEqual(CONSOLIDATE_FILES.workflows);
    expect(existsSync(CONSOLIDATE_FILES.workflows[0])).toBe(true);
    expect(existsSync(join(dirname(CONSOLIDATE_FILES.templates[0]), "consolidate.md"))).toBe(true);
    // The arms that do not learn have no review.
    for (const [id, arm] of ARMS)
      expect([id, typeof arm.learn]).toEqual([id, id === "orrery-learning" ? "function" : "undefined"]);
  });

  it("waits for every consolidation since the request to end, then accepts every note waiting", async () => {
    const running = [{ runId: "c1", status: "running" }];
    const ended = [
      { runId: "c1", status: "succeeded" },
      { runId: "c2", status: "failed" },
    ];
    const at = daemon({ lists: [[], running, ended], waiting: [{ id: "mem_a" }, { id: "mem_b" }] });
    const learned = await learnAndReview({}, { call: at.call, since: SINCE, ...noWait });
    expect(learned).toEqual({ consolidations: 2, failed: 1, proposed: 2, accepted: 2 });
    expect(at.calls).toEqual([
      ["runs.list", { workflowId: CONSOLIDATE_WORKFLOW, createdFrom: SINCE, roots: true }],
      ["runs.list", { workflowId: CONSOLIDATE_WORKFLOW, createdFrom: SINCE, roots: true }],
      ["runs.list", { workflowId: CONSOLIDATE_WORKFLOW, createdFrom: SINCE, roots: true }],
      ["memory.digest", { since: SINCE }],
      ["memory.accept", { id: "mem_a" }],
      ["memory.accept", { id: "mem_b" }],
    ]);
    // Nothing proposed is nothing to accept, and says so.
    const quiet = daemon({ lists: [[{ runId: "c1", status: "succeeded" }]] });
    expect(await learnAndReview({}, { call: quiet.call, since: SINCE, ...noWait })).toEqual({
      consolidations: 1,
      failed: 0,
      proposed: 0,
      accepted: 0,
    });
  });

  it("takes a consolidation that never starts or never ends for an error, not for nothing learned", async () => {
    const never = daemon({ lists: [[]] });
    await expect(learnAndReview({}, { call: never.call, since: SINCE, timeoutMs: 0, ...noWait })).rejects.toThrow(
      "Orrery did not start a consolidation of the request",
    );
    const stuck = daemon({ lists: [[{ runId: "c1", status: "running" }]] });
    await expect(learnAndReview({}, { call: stuck.call, since: SINCE, timeoutMs: 0, ...noWait })).rejects.toThrow(
      "Orrery's consolidation of the request did not end in time",
    );
    expect(stuck.calls.map(([method]) => method)).not.toContain("memory.accept");
  });

  describe("a real run", () => {
    let cli;
    beforeAll(() => {
      const built = childBundle("memory-benchmark-daemon", {
        entries: { main: join(here, "fixtures/memory-benchmark/daemon-entry.js") },
      });
      if (!built?.main) throw new Error("the Orrery CLI could not be bundled for this run");
      cli = built.main;
    });

    it(
      "consolidates every request with Orrery's own workflow, and reports what the person reviewed",
      async () => {
        const report = await runBenchmark({
          definitionDirs: [BENCHMARK_DIR],
          tasks: ["smoke"],
          configurations: ["stand-in"],
          arms: ["orrery-memory", "orrery-learning"],
          seeds: [1],
          scratch: join(scratch, "runs"),
          orrery: { command: [process.execPath, cli], commit: "0".repeat(40), dirty: false },
        });
        expect(validateReport(report)).toEqual([]);
        const [alone, learning] = report.runs;
        for (const each of report.runs)
          expect([each.key.arm, each.status, each.failure]).toEqual([each.key.arm, "complete", null]);
        expect(learning.arm.phases).toEqual(LEARNING_PHASES);
        for (const request of alone.requests) expect(request.learned).toBeNull();
        // One consolidation per request, each ended well. The stand-in model proposes nothing,
        // which is the answer Orrery's prompt allows when a request teaches nothing new.
        for (const request of learning.requests)
          expect(request.learned).toEqual({ consolidations: 1, failed: 0, proposed: 0, accepted: 0 });
        // The consolidation's calls are the request's: more model calls than the same request without it.
        for (const [index, request] of learning.requests.entries())
          expect(request.modelCalls).toBeGreaterThan(alone.requests[index].modelCalls);
      },
      RUN_TIMEOUT,
    );
  });
});
