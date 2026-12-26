// The daemon side of feedback publication (#453, #454; experimental `feedback-triggers`, #1852):
// how a run ended and what it recorded, read from the run; unreadable is never "nothing to publish".
import { describe, expect, it } from "vitest";
import type { Artifact, FeedbackDispatchIntent, RunState, RunSummary, StepRun } from "@orrery/core";
import { FEEDBACK_CANDIDATE_KIND, FEEDBACK_REPORT_KIND, FEEDBACK_VERIFY_KIND } from "@orrery/engine";
import { triggerPublicationRuns } from "../src/index.js";

const head = "a".repeat(40);
const commit = "c".repeat(40);
const batch = { batchId: `sha256:${"b".repeat(64)}`, headSha: head } as Parameters<
  ReturnType<typeof triggerPublicationRuns>["evidence"]
>[1];
const intent = (runId?: string) =>
  ({ receipt: runId ? { operationId: "op_1", runId } : undefined }) as FeedbackDispatchIntent;
const tree = "d".repeat(40);
const artifact = (id: string, kind: string, data: Record<string, unknown>, name: string = kind) =>
  ({
    id,
    name,
    kind,
    data,
    producedBy: { runId: "run_1" },
    version: 1,
    createdAt: "2026-12-10T00:00:00Z",
  }) as unknown as Artifact;

function runs(statuses: Record<string, string>, artifacts: Artifact[] = [], steps: StepRun[] = []) {
  return triggerPublicationRuns({
    getSummary: async (runId: string) => {
      if (!(runId in statuses)) throw new Error("not found");
      return { status: statuses[runId] } as RunSummary;
    },
    getState: async (runId: string) => {
      if (!(runId in statuses)) throw new Error("not found");
      return {
        artifacts: Object.fromEntries(artifacts.map((a) => [a.id, a])),
        steps: Object.fromEntries(steps.map((s) => [s.id, s])),
      } as unknown as RunState;
    },
  });
}

describe("triggerPublicationRuns", () => {
  it("reads a terminal run's end, and anything else as unknown", async () => {
    const r = runs({ a: "completed", b: "failed", c: "cancelled", d: "running", e: "waiting" });
    expect(await Promise.all(["a", "b", "c", "d", "e", "gone"].map((id) => r.runEnd(intent(id))))).toEqual([
      "completed",
      "failed",
      "cancelled",
      "unknown",
      "unknown",
      "unknown",
    ]);
    expect(await r.runEnd(intent())).toBe("unknown");
  });

  it("maps the run's artifacts, and throws when the run cannot be read", async () => {
    const r = runs({ run_1: "completed" }, [
      artifact("art_r", FEEDBACK_REPORT_KIND, {
        v: 1,
        batchId: batch.batchId,
        headSha: head,
        items: [{ eventId: "fev_1", kind: "review", nativeId: 1, status: "addressed", note: "" }],
        verify: [{ index: 0, artifactId: "art_v", name: "verify-1", exitCode: 0 }],
        verifyPassed: true,
      }),
      artifact(
        "art_v",
        FEEDBACK_VERIFY_KIND,
        { argv: ["pnpm", "test"], tree, treeAfter: tree, exitCode: 0, stdout: "", stderr: "" },
        "verify-1",
      ),
      artifact("art_c", FEEDBACK_CANDIDATE_KIND, {
        v: 1,
        batchId: batch.batchId,
        runId: "run_1",
        parent: head,
        candidate: commit,
      }),
    ]);
    expect(await r.evidence("run_1", batch)).toMatchObject({
      verify: [{ argv: ["pnpm", "test"], tree, exitCode: 0 }],
      candidate: { commit, parent: head },
      // An unmarked (v1) candidate is no more bound than a provisional one: the gates hold it.
      inputsBound: false,
    });
    await expect(r.evidence("gone", batch)).rejects.toThrow("not found");
  });
});
