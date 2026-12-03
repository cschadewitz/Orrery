/**
 * How the CLI words winding a reviewed step's files back (#1139): what was restored, what was
 * not and why, and the calls no checkpoint covers; and, in the recovery preview, that a review
 * winds Claude's edits back first.
 */
import { describe, expect, it } from "vitest";
import type { RecoveryAssessment, RecoveryStep } from "@orca/core";
import { filesRewoundLines, formatRecovery } from "../src/commands/recovery.js";

const CHECKPOINT = { id: "6f1c2a3b-4d5e-4f60-8a71-92b3c4d5e6f7", session: "0a1b2c3d-4e5f-4a6b-8c7d-8e9f0a1b2c3d" };
const AT = "2026-12-03T06:00:00.000Z";

describe("filesRewoundLines (#1139)", () => {
  it("lists the restored files, the line counts and the calls no checkpoint covers", () => {
    expect(
      filesRewoundLines({
        outcome: "restored",
        checkpoint: CHECKPOINT,
        files: ["/w/a.ts", "/w/b.ts"],
        insertions: 3,
        deletions: 1,
        skippedLinks: 1,
        notRestored: [{ toolCallId: "t2", title: "Bash", command: "make" }, { title: "mcp__db__migrate" }],
        at: AT,
      }),
    ).toEqual([
      "Claude's edits in this step were wound back: 2 file(s) restored (+3 -1).",
      "  restored /w/a.ts",
      "  restored /w/b.ts",
      "  1 file(s) left alone: a link stood at the path.",
      "Not restored: 2 call(s) no checkpoint covers; check what they changed:",
      "  Bash: make",
      "  mcp__db__migrate",
    ]);
  });

  it("says when there was nothing to wind back, and when winding back failed", () => {
    expect(
      filesRewoundLines({ outcome: "unchanged", checkpoint: CHECKPOINT, files: [], notRestored: [], at: AT }),
    ).toEqual(["Claude's edit tools changed no file in this step: nothing to wind back."]);
    expect(
      filesRewoundLines({
        outcome: "failed",
        checkpoint: CHECKPOINT,
        files: [],
        notRestored: [],
        reason: "No file checkpoint found for this message.",
        at: AT,
      }),
    ).toEqual(["Claude's edits in this step were NOT wound back: No file checkpoint found for this message."]);
    expect(
      filesRewoundLines({ outcome: "failed", checkpoint: CHECKPOINT, files: [], notRestored: [], at: AT })[0],
    ).toBe("Claude's edits in this step were NOT wound back: the rewind failed.");
    expect(
      filesRewoundLines({
        outcome: "restored",
        checkpoint: CHECKPOINT,
        files: ["/w/a.ts"],
        notRestored: [],
        at: AT,
      })[0],
    ).toBe("Claude's edits in this step were wound back: 1 file(s) restored.");
  });
});

describe("the recovery preview (#1139)", () => {
  const step = (over: Partial<RecoveryStep>): RecoveryStep => ({
    runId: "r",
    stepRunId: "s",
    nodeId: "work",
    nodeType: "agent",
    attempt: 1,
    status: "running",
    effect: "uncertain",
    asksAgain: false,
    answerCarried: false,
    artifactIds: [],
    missingArtifactIds: [],
    ...over,
  });
  const assessment = (uncertain: RecoveryStep[]) =>
    ({
      runId: "r",
      workflowId: "w",
      workflowVersion: "1",
      status: "running",
      options: [],
      uncertain,
      checkpoints: [],
    }) as unknown as RecoveryAssessment;

  it("says a review winds Claude's edits back first, and what one did", () => {
    const text = formatRecovery(
      assessment([
        step({ fileCheckpoint: true }),
        step({ fileCheckpoint: true, filesRewound: { outcome: "restored", files: 2, notRestored: 1 } }),
        step({ fileCheckpoint: true, filesRewound: { outcome: "unchanged", files: 0, notRestored: 0 } }),
        step({ fileCheckpoint: true, filesRewound: { outcome: "failed", files: 0, notRestored: 0 } }),
        step({}),
      ]),
    ).join("\n");
    expect(text).toContain("a review winds Claude's edits back first (shell commands' changes stay)");
    expect(text).toContain("Claude's edits were wound back (2 file(s)), 1 other call(s) not restored");
    expect(text).toContain("Claude's edits were wound back (0 file(s))");
    expect(text).toContain("Claude's edits were not wound back");
  });
});
