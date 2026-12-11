/**
 * The evidence publication reads from a finished address-feedback run (#1852, design 8 and 9.3):
 * only this run's artifacts, the latest version of each, for this batch and head; anything else
 * fails closed (no evidence, or no candidate).
 */
import { describe, expect, it } from "vitest";
import type { Artifact } from "@orrery/core";
import { FEEDBACK_REPORT_KIND } from "../src/triggers/address-feedback.js";
import { FEEDBACK_CANDIDATE_KIND } from "../src/triggers/address-feedback-candidate.js";
import { feedbackRunEvidence } from "../src/triggers/publish/index.js";

const head = "a".repeat(40);
const commit = "c".repeat(40);
const batch = { batchId: `sha256:${"b".repeat(64)}`, headSha: head };

type RunArtifact = Pick<Artifact, "kind" | "data" | "producedBy" | "version" | "createdAt">;
const artifact = (kind: string, data: Record<string, unknown>, patch: Partial<RunArtifact> = {}): RunArtifact => ({
  kind,
  data,
  producedBy: { runId: "run-1" },
  version: 1,
  createdAt: "2026-12-10T00:00:00Z",
  ...patch,
});
const report = (patch: Record<string, unknown> = {}) =>
  artifact(FEEDBACK_REPORT_KIND, {
    v: 1,
    batchId: batch.batchId,
    bindingId: "fb_1",
    repositoryId: 42,
    prNumber: 7,
    headSha: head,
    items: [
      { eventId: "fev_1", kind: "review", nativeId: 11, status: "addressed", note: "renamed" },
      { eventId: "fev_2", kind: "review_comment", nativeId: 12, status: "needs-decision", note: "" },
    ],
    verify: [{ artifactId: "art_v", name: "test", exitCode: 0 }],
    verifyPassed: true,
    ...patch,
  });
const candidate = (patch: Record<string, unknown> = {}, meta: Partial<RunArtifact> = {}) =>
  artifact(
    FEEDBACK_CANDIDATE_KIND,
    { v: 1, batchId: batch.batchId, runId: "run-1", parent: head, candidate: commit, ...patch },
    meta,
  );

describe("feedbackRunEvidence", () => {
  it("maps the report and the candidate", () => {
    expect(feedbackRunEvidence(batch, "run-1", [report(), candidate()])).toEqual({
      // The report names no argv or tree for its check: a receipt no gate accepts.
      verify: [{ argv: [], tree: "", exitCode: 0 }],
      verifyLabels: ["test"],
      items: [
        { kind: "review", nativeId: 11, status: "addressed", note: "renamed" },
        { kind: "review_comment", nativeId: 12, status: "needs-decision" },
      ],
      candidate: { commit, parent: head },
    });
  });

  it("has no evidence without this run's report for this batch and head", () => {
    expect(feedbackRunEvidence(batch, "run-1", [candidate()])).toBeUndefined();
    expect(feedbackRunEvidence(batch, "run-2", [report(), candidate()])).toBeUndefined();
    expect(feedbackRunEvidence(batch, "run-1", [report({ batchId: `sha256:${"e".repeat(64)}` })])).toBeUndefined();
    expect(feedbackRunEvidence(batch, "run-1", [report({ headSha: "f".repeat(40) })])).toBeUndefined();
    expect(feedbackRunEvidence(batch, "run-1", [report({ items: "everything" })])).toBeUndefined();
  });

  it("has no candidate unless verification passed and the candidate is this run's, on the batch's head", () => {
    const reasonOf = (...artifacts: RunArtifact[]) => {
      const evidence = feedbackRunEvidence(batch, "run-1", artifacts);
      expect(evidence?.candidate).toBeUndefined();
      return evidence?.candidateReason;
    };
    expect(reasonOf(report({ verifyPassed: false }), candidate())).toBe("verify-failed");
    expect(reasonOf(report())).toBe("no-candidate");
    expect(reasonOf(report(), candidate({ runId: "run-0" }))).toBe("no-candidate");
    expect(reasonOf(report(), candidate({ parent: "f".repeat(40) }))).toBe("no-candidate");
    expect(reasonOf(report(), candidate({ batchId: `sha256:${"e".repeat(64)}` }))).toBe("no-candidate");
    expect(reasonOf(report(), candidate({}, { producedBy: { runId: "run-0" } }))).toBe("no-candidate");
    expect(reasonOf(report(), candidate({ candidate: "--upload-pack=x" }))).toBe("no-candidate");
    expect(reasonOf(report(), candidate({ candidate: null, reason: "candidate-mismatch" }))).toBe("candidate-mismatch");
  });

  it("reads the latest version of a step that ran again", () => {
    const evidence = feedbackRunEvidence(batch, "run-1", [
      report(),
      candidate({ candidate: null, reason: "no-candidate" }, { version: 2 }),
      candidate(),
    ]);
    expect(evidence).toMatchObject({ candidateReason: "no-candidate" });
    expect(evidence?.candidate).toBeUndefined();
  });

  it("maps a verify entry's recorded argv and tree to its receipt", () => {
    const tree = "d".repeat(40);
    const withReceipt = report({
      verify: [{ artifactId: "art_v", name: "test", exitCode: 0, argv: ["pnpm", "test"], tree }],
    });
    expect(feedbackRunEvidence(batch, "run-1", [withReceipt, candidate()])?.verify).toEqual([
      { argv: ["pnpm", "test"], tree, exitCode: 0 },
    ]);
  });
});
