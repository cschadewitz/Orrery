/**
 * The evidence publication reads from a finished address-feedback run (#1852, design 8 and 9.3):
 * only this run's artifacts, the latest version of each, for this batch and head; anything else
 * fails closed (no evidence, or no candidate).
 */
import { describe, expect, it } from "vitest";
import type { Artifact } from "@orrery/core";
import { FEEDBACK_REPORT_KIND, FEEDBACK_VERIFY_KIND } from "../src/triggers/address-feedback.js";
import { FEEDBACK_CANDIDATE_KIND } from "../src/triggers/address-feedback-candidate.js";
import { feedbackRunEvidence } from "../src/triggers/publish/index.js";

const head = "a".repeat(40);
const commit = "c".repeat(40);
const tree = "d".repeat(40);
const batch = { batchId: `sha256:${"b".repeat(64)}`, headSha: head };

type RunArtifact = Pick<Artifact, "id" | "name" | "kind" | "data" | "producedBy" | "version" | "createdAt">;
let ids = 0;
const artifact = (kind: string, data: Record<string, unknown>, patch: Partial<RunArtifact> = {}): RunArtifact => ({
  id: `art_${++ids}`,
  name: kind,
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
    verify: [{ index: 0, artifactId: "art_v", name: "verify-1", exitCode: 0 }],
    verifyPassed: true,
    ...patch,
  });
/** The verify step's receipt for the first vector (B10's `FeedbackVerifyCheck`, marked provisional). */
const receipt = (patch: Record<string, unknown> = {}, meta: Partial<RunArtifact> = {}) =>
  artifact(
    FEEDBACK_VERIFY_KIND,
    {
      argv: ["pnpm", "test"],
      tree,
      treeAfter: tree,
      exitCode: 0,
      assurance: "provisional",
      stdout: "",
      stderr: "",
      ...patch,
    },
    { id: "art_v", name: "verify-1", ...meta },
  );
const candidate = (patch: Record<string, unknown> = {}, meta: Partial<RunArtifact> = {}) =>
  artifact(
    FEEDBACK_CANDIDATE_KIND,
    {
      v: 2,
      batchId: batch.batchId,
      runId: "run-1",
      parent: head,
      tree,
      candidate: commit,
      assurance: "provisional",
      ...patch,
    },
    meta,
  );

describe("feedbackRunEvidence", () => {
  it("maps the report and the candidate", () => {
    expect(feedbackRunEvidence(batch, "run-1", [report(), receipt(), candidate()])).toEqual({
      verify: [{ argv: ["pnpm", "test"], tree, exitCode: 0 }],
      verifyLabels: ["verify-1"],
      items: [
        { kind: "review", nativeId: 11, status: "addressed", note: "renamed" },
        { kind: "review_comment", nativeId: 12, status: "needs-decision" },
      ],
      candidate: { commit, parent: head },
      inputsBound: false,
    });
  });

  it("never says verify inputs are bound: a provisional or unmarked candidate is read and held by the gates", () => {
    const read = (...artifacts: RunArtifact[]) => feedbackRunEvidence(batch, "run-1", artifacts);
    // B10's candidate (v2, provisional), and the earlier unmarked shape (v1, no assurance) with an
    // unmarked receipt: both are read as a candidate that is not publication authority.
    expect(read(report(), receipt(), candidate())).toMatchObject({ candidate: { commit }, inputsBound: false });
    const { assurance: _a, ...v1 } = candidate().data;
    expect(
      read(report(), receipt({ assurance: undefined }), artifact(FEEDBACK_CANDIDATE_KIND, { ...v1, v: 1 })),
    ).toMatchObject({ candidate: { commit }, inputsBound: false, verify: [{ argv: ["pnpm", "test"] }] });
    // A mark this reader does not know, a v2 without one, or a later version: no candidate at all.
    for (const patch of [{ assurance: "bound" }, { assurance: undefined }, { v: 3 }]) {
      const evidence = read(report(), receipt(), candidate(patch));
      expect(evidence).toMatchObject({ candidateReason: "no-candidate", inputsBound: false });
      expect(evidence?.candidate).toBeUndefined();
    }
    // A receipt with a mark this reader does not know proves nothing.
    expect(read(report(), receipt({ assurance: "bound" }), candidate())?.verify).toEqual([
      { argv: [], tree: "", exitCode: 0 },
    ]);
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

  it("maps a verify entry to a receipt only from this run's own verify artifact for that vector", () => {
    const verifyOf = (...artifacts: RunArtifact[]) =>
      feedbackRunEvidence(batch, "run-1", [...artifacts, candidate()])?.verify;
    const unproven = [{ argv: [], tree: "", exitCode: 0 }];
    expect(verifyOf(report(), receipt())).toEqual([{ argv: ["pnpm", "test"], tree, exitCode: 0 }]);
    // No receipt, or one that is not the verify step's record of this vector in this run.
    expect(verifyOf(report())).toEqual(unproven);
    expect(verifyOf(report(), receipt({}, { kind: "feedback-prepare" }))).toEqual(unproven);
    expect(verifyOf(report(), receipt({}, { name: "verify-2" }))).toEqual(unproven);
    expect(verifyOf(report(), receipt({}, { producedBy: { runId: "run-0" } }))).toEqual(unproven);
    expect(
      verifyOf(report({ verify: [{ index: 1, artifactId: "art_v", name: "verify-2", exitCode: 0 }] }), receipt()),
    ).toEqual(unproven);
    // A receipt that does not say what ran, on what, or that disagrees with the report.
    expect(verifyOf(report(), receipt({ argv: [] }))).toEqual(unproven);
    expect(verifyOf(report(), receipt({ tree: "not-a-tree" }))).toEqual(unproven);
    expect(verifyOf(report(), receipt({ exitCode: 1 }))).toEqual(unproven);
    // The checkout changed while the command ran, or could not be read after it.
    expect(verifyOf(report(), receipt({ treeAfter: "e".repeat(40) }))).toEqual(unproven);
    expect(verifyOf(report(), receipt({ treeAfter: null }))).toEqual(unproven);
  });
});
