/**
 * How the CLI words restoring an interrupted step's files (#1139): what was restored, what was
 * not confirmed and why, what stopped a restore, and the calls no checkpoint covers; and, in the
 * recovery preview, that the files can be restored or what a restore did.
 */
import { describe, expect, it } from "vitest";
import type { RecoveryAssessment, RecoveryStep } from "@orrery/core";
import { fileRestoreLines, formatRecovery } from "../src/commands/recovery.js";

const CHECKPOINT = { id: "6f1c2a3b-4d5e-4f60-8a71-92b3c4d5e6f7", session: "0a1b2c3d-4e5f-4a6b-8c7d-8e9f0a1b2c3d" };

describe("fileRestoreLines (#1139)", () => {
  it("lists the restored files, links left alone and the calls no checkpoint covers", () => {
    expect(
      fileRestoreLines({
        outcome: "restored",
        checkpoint: CHECKPOINT,
        files: [
          { path: "/w/a.ts", status: "restored" },
          { path: "/w/b.ts", status: "restored" },
        ],
        skippedLinks: 1,
        notRestored: [{ toolCallId: "t2", title: "Bash", command: "make" }, { title: "mcp__db__migrate" }],
      }),
    ).toEqual([
      "Restored 2 file(s) Claude edited to what they held before the step.",
      "  restored: /w/a.ts",
      "  restored: /w/b.ts",
      "  Claude Code left 1 file(s) alone: a link stood at the path.",
      "Not restored: 2 call(s) no checkpoint covers; check what they changed:",
      "  Bash: make",
      "  mcp__db__migrate",
    ]);
  });

  it("says which file stopped a refused restore, and that nothing was written", () => {
    expect(
      fileRestoreLines({
        outcome: "refused",
        checkpoint: CHECKPOINT,
        files: [
          { path: "/w/a.ts", status: "changed" },
          { path: "/w/b.ts", status: "ours" },
          { path: "/w/c.ts", status: "unobserved" },
        ],
        notRestored: [],
        reason: "2 of the files Claude Code would put back are not as Claude's last edit left them.",
      }),
    ).toEqual([
      "Nothing was restored: 2 of the files Claude Code would put back are not as Claude's last edit left them.",
      "  changed since Claude's last edit (or its result was never seen): /w/a.ts",
      "  as Claude left it: /w/b.ts",
      "  Claude Code would put it back, but Orrery saw no edit of it: /w/c.ts",
    ]);
  });

  it("tells an unknown outcome, a refused rewind and a partial one apart", () => {
    const base = { checkpoint: CHECKPOINT, notRestored: [] };
    expect(
      fileRestoreLines({
        ...base,
        outcome: "uncertain",
        files: [{ path: "/w/a.ts", status: "unconfirmed" }],
        reason: "Claude Code exited",
      }),
    ).toEqual([
      "Claude Code's answer to the restore was lost or it failed: Claude Code exited; check these files, it will not be asked again.",
      "  NOT confirmed restored: /w/a.ts",
    ]);
    expect(fileRestoreLines({ ...base, outcome: "failed", files: [], reason: "Rewind failed." })[0]).toBe(
      "Claude Code refused to restore the files: Rewind failed; they were checked and are as Claude left them.",
    );
    expect(
      fileRestoreLines({
        ...base,
        outcome: "withdrawn",
        files: [{ path: "/w/a.ts", status: "changed" }],
        reason:
          "changed after the restore started: 1 of the files Claude Code would put back is not as Claude's last edit left it.",
      })[0],
    ).toBe(
      "Nothing was restored: changed after the restore started: 1 of the files Claude Code would put back is not as Claude's last edit left it. Claude Code was not asked; you may restore again once the files are as Claude left them.",
    );
    expect(
      fileRestoreLines({
        ...base,
        outcome: "partial",
        files: [
          { path: "/w/a.ts", status: "restored" },
          { path: "/w/b.ts", status: "unconfirmed" },
        ],
      }),
    ).toEqual([
      "Some files Claude edited could not be confirmed restored; check them.",
      "  restored: /w/a.ts",
      "  NOT confirmed restored: /w/b.ts",
    ]);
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

  it("says the files can be restored, and what a restore did", () => {
    const text = formatRecovery(
      assessment([
        step({ fileCheckpoint: true }),
        step({
          fileCheckpoint: true,
          filesRestore: { state: "restored", restored: 2, unconfirmed: 0, notRestored: 1 },
        }),
        step({ fileCheckpoint: true, filesRestore: { state: "started", restored: 0, unconfirmed: 0, notRestored: 0 } }),
        step({}),
      ]),
    ).join("\n");
    expect(text).toContain("'orrery recovery restore-files' can restore Claude's edits (shell commands' changes stay)");
    expect(text).toContain("Claude's edits were restored (2 restored, 0 unconfirmed, 1 other call(s) not covered)");
    expect(text).toContain("a restore of Claude's edits started and its outcome is unknown");
  });
});
