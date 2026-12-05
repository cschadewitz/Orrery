// @vitest-environment happy-dom
/**
 * The run summary's recovery section (#357) against the fake preload bridge: what it shows,
 * when it is offered at all, and the two writes — a side-effect review and a checkpoint
 * attempt, whose idempotency key is kept across a lost answer and dropped after a refusal.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { RecoveryAssessment, RecoveryCheckpoint, RecoveryStep, RunsGetResult } from "@orrery/protocol";
import { StepDetail } from "../src/step/step-detail.js";
import { filesRestoreCaption, filesRestoredSentence } from "../src/step/run-recovery.js";
import { AS_OF, HELLO, RUN_DETAILS } from "./fixtures.js";
import { harness } from "./harness.js";
import { fakeBridge, type FakeBridge } from "./fake-bridge.js";

const RECOVERY_METHODS = ["runs.recovery", "runs.reviewEffect", "runs.recover", "runs.restoreFiles"];

const FAILED: RunsGetResult = {
  ...RUN_DETAILS["run-parent"]!,
  run: { ...RUN_DETAILS["run-parent"]!.run, status: "failed" },
};

const step = (over: Partial<RecoveryStep>): RecoveryStep => ({
  runId: "run-parent",
  stepRunId: "s-deploy-1",
  nodeId: "deploy",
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

const checkpoint = (over: Partial<RecoveryCheckpoint> = {}): RecoveryCheckpoint => ({
  stepRunId: "s-build-2",
  nodeId: "build",
  attempt: 2,
  readiness: "available",
  blockers: [],
  unverified: [],
  reused: [step({ stepRunId: "s-build-2", nodeId: "build", effect: "reused", status: "completed" })],
  ranAfter: [],
  ...over,
});

const assessment = (over: Partial<RecoveryAssessment> = {}): RecoveryAssessment => ({
  runId: "run-parent",
  workflowId: "ai-sdlc",
  workflowVersion: "1",
  status: "failed",
  options: [
    { kind: "resume", readiness: "blocked", blockers: ["terminal"], unverified: [], runsAgain: [] },
    { kind: "new-run", readiness: "available", blockers: [], unverified: [], runsAgain: [] },
    {
      kind: "checkpoint-attempt",
      readiness: "available",
      blockers: [],
      unverified: [],
      checkpointStepRunId: "s-build-2",
      runsAgain: [],
    },
  ],
  checkpoints: [checkpoint()],
  uncertain: [],
  ...over,
});

let fake: FakeBridge;
const teardown: (() => void)[] = [];

afterEach(() => {
  cleanup();
  for (const undo of teardown.splice(0)) undo();
});

function mount(
  options: { methods?: readonly string[]; detail?: RunsGetResult; onOpenRun?: (id: string) => void } = {},
) {
  fake = fakeBridge({
    connection: {
      state: "live",
      since: AS_OF,
      orreryVersion: HELLO.orreryVersion,
      capabilities: HELLO.capabilities,
      methods: [...(HELLO.methods ?? []), ...(options.methods ?? RECOVERY_METHODS)],
    },
  });
  teardown.push(fake.install());
  const h = harness();
  teardown.push(h.dispose);
  const { Providers } = h;
  render(
    <Providers>
      <StepDetail detail={options.detail ?? FAILED} connection="live" onOpenRun={options.onOpenRun} />
    </Providers>,
  );
}

const section = (): HTMLElement => screen.getByRole("region", { name: "Recovery" });
const calls = (method: string) => fake.calls.filter((c) => c.method === method);

describe("the recovery section", () => {
  it("is not offered by a daemon that does not list runs.recovery", () => {
    mount({ methods: [] });
    expect(screen.queryByRole("region", { name: "Recovery" })).toBeNull();
    expect(calls("runs.recovery")).toHaveLength(0);
  });

  it("is not offered for a run that succeeded", () => {
    mount({ detail: { ...FAILED, run: { ...FAILED.run, status: "succeeded" } } });
    expect(screen.queryByRole("region", { name: "Recovery" })).toBeNull();
  });

  it("shows each option with the daemon's own reason", async () => {
    mount();
    fake.script({ "runs.recovery": () => ({ ok: true, result: { assessment: assessment(), asOf: AS_OF } }) });
    await screen.findByText("Resume: not available");
    expect(within(section()).getByText(/The run has ended\. Resume only continues/)).toBeTruthy();
    expect(within(section()).getByText("Checkpoint attempt: available")).toBeTruthy();
    expect(calls("runs.recovery")[0]!.params).toEqual({ runId: "run-parent" });
  });

  it("records a review and reads the assessment again", async () => {
    let reviewed = false;
    mount();
    fake.script({
      "runs.recovery": () => ({
        ok: true,
        result: {
          assessment: assessment({
            uncertain: [step(reviewed ? { review: "run-again", effect: "reviewed" } : {})],
          }),
          asOf: AS_OF,
        },
      }),
      "runs.reviewEffect": () => {
        reviewed = true;
        return { ok: true, result: { run: FAILED.run, asOf: AS_OF } };
      },
    });
    fireEvent.click(await screen.findByRole("button", { name: "Mark to run again" }));
    await screen.findByText("Marked to run again.");
    expect(calls("runs.reviewEffect")[0]!.params).toEqual({
      runId: "run-parent",
      stepRunId: "s-deploy-1",
      decision: "run-again",
    });
  });

  it("says a review leaves Claude's edits, and restores them only when asked and confirmed (#1139)", async () => {
    let restored = false;
    mount();
    fake.script({
      "runs.recovery": () => ({
        ok: true,
        result: {
          assessment: assessment({
            uncertain: [
              step(
                restored
                  ? {
                      fileCheckpoint: true,
                      filesRestore: { state: "restored", restored: 2, unconfirmed: 0, notRestored: 1 },
                    }
                  : { fileCheckpoint: true },
              ),
            ],
          }),
          asOf: AS_OF,
        },
      }),
      "runs.restoreFiles": () => {
        restored = true;
        return {
          ok: true,
          result: {
            run: FAILED.run,
            asOf: AS_OF,
            restore: {
              outcome: "restored",
              files: [
                { path: "/w/a.ts", status: "restored" },
                { path: "/w/b.ts", status: "restored" },
              ],
              notRestored: 1,
            },
          },
        };
      },
    });
    await screen.findByText(/Reviewing leaves the files as they are\. Restoring puts back the files Claude edited/);
    fireEvent.click(await screen.findByRole("button", { name: "Restore Claude's edits" }));
    expect(calls("runs.restoreFiles")).toHaveLength(0);
    fireEvent.click(await screen.findByRole("button", { name: "Nobody else is editing these files — restore" }));
    await screen.findByText(
      "deploy: 2 files Claude edited were put back as they were before the step. 1 other tool call (shell commands and the like) may have changed files that were not put back.",
    );
    expect(calls("runs.restoreFiles")[0]!.params).toEqual({
      runId: "run-parent",
      stepRunId: "s-deploy-1",
      exclusive: true,
    });
    await screen.findByText("Claude's edits were restored (2 files restored). 1 other tool call not covered.");
    expect(screen.queryByRole("button", { name: "Restore Claude's edits" })).toBeNull();
  });

  it("says plainly when nothing was restored because someone changed a file (#1139)", async () => {
    mount();
    fake.script({
      "runs.recovery": () => ({
        ok: true,
        result: { assessment: assessment({ uncertain: [step({ fileCheckpoint: true })] }), asOf: AS_OF },
      }),
      "runs.restoreFiles": () => ({
        ok: true,
        result: {
          run: FAILED.run,
          asOf: AS_OF,
          restore: {
            outcome: "refused",
            files: [{ path: "/w/a.ts", status: "changed" }],
            notRestored: 0,
            reason: "1 of the files Claude Code would put back is not as Claude's last edit left it.",
          },
        },
      }),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Restore Claude's edits" }));
    fireEvent.click(await screen.findByRole("button", { name: "Nobody else is editing these files — restore" }));
    await screen.findByText(
      "deploy: Nothing was restored: 1 of the files Claude Code would put back is not as Claude's last edit left it.",
    );
  });

  it("offers no restore to a daemon that does not list runs.restoreFiles (#1139)", async () => {
    mount({ methods: ["runs.recovery", "runs.reviewEffect"] });
    fake.script({
      "runs.recovery": () => ({
        ok: true,
        result: { assessment: assessment({ uncertain: [step({ fileCheckpoint: true })] }), asOf: AS_OF },
      }),
    });
    await screen.findByRole("button", { name: "Mark to run again" });
    expect(screen.queryByRole("button", { name: "Restore Claude's edits" })).toBeNull();
  });

  it("arms abandoning before it sends it", async () => {
    mount();
    fake.script({
      "runs.recovery": () => ({ ok: true, result: { assessment: assessment({ uncertain: [step({})] }), asOf: AS_OF } }),
      "runs.reviewEffect": () => ({ ok: true, result: { run: FAILED.run, asOf: AS_OF } }),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Abandon the run" }));
    expect(calls("runs.reviewEffect")).toHaveLength(0);
    fireEvent.click(screen.getByRole("button", { name: "Abandon the run at deploy — confirm" }));
    await waitFor(() => expect(calls("runs.reviewEffect")).toHaveLength(1));
    expect(calls("runs.reviewEffect")[0]!.params).toMatchObject({ decision: "abandon" });
  });

  it("starts through main's intent journal and opens the attempt", async () => {
    const onOpenRun = vi.fn();
    mount({ onOpenRun });
    fake.script({
      "runs.recovery": () => ({ ok: true, result: { assessment: assessment(), asOf: AS_OF } }),
      "recoveryIntents.start": () => ({
        ok: true,
        result: {
          state: "accepted",
          runId: "run-attempt",
          intent: {
            id: "i",
            sourceRunId: "run-parent",
            checkpoint: "s-build-2",
            reserved: false,
            attemptRunId: "run-attempt",
          },
        },
      }),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Start an attempt from here" }));
    await waitFor(() => expect(onOpenRun).toHaveBeenCalledWith("run-attempt"));
    expect(calls("recoveryIntents.start")[0]!.params).toEqual({ runId: "run-parent", checkpoint: "s-build-2" });
  });

  it("shows an unresolved intent main kept, across a remount, and asks again with it", async () => {
    const intent = { id: "intent-1", sourceRunId: "run-parent", checkpoint: "s-build-2", reserved: false };
    mount();
    fake.script({
      "runs.recovery": () => ({ ok: true, result: { assessment: assessment(), asOf: AS_OF } }),
      "recoveryIntents.list": () => ({ ok: true, result: [intent] }),
      "recoveryIntents.start": () => ({ ok: true, result: { state: "pending", intent } }),
    });
    await screen.findByRole("list", { name: "Recovery in progress" });
    // Leaving and coming back (a step selected, a reload) reads the same intent from main again.
    cleanup();
    render(<StepDetail detail={FAILED} connection="live" />, { wrapper: harness().Providers });
    const unresolved = await screen.findByRole("list", { name: "Recovery in progress" });
    expect(calls("recoveryIntents.list").length).toBeGreaterThanOrEqual(2);
    // No new start while one is unresolved: only its own actions.
    expect(screen.getByRole("button", { name: "Start an attempt from here" }).getAttribute("aria-disabled")).toBe(
      "true",
    );
    fireEvent.click(within(unresolved).getByRole("button", { name: "Ask again" }));
    await screen.findByText(/still admitting the attempt from build/);
    expect(calls("recoveryIntents.start").map((c) => c.params)).toEqual([
      { runId: "run-parent", checkpoint: "s-build-2" },
    ]);
  });

  it("finishes a reserved intent, never starting another", async () => {
    const onOpenRun = vi.fn();
    const intent = { id: "intent-2", sourceRunId: "run-parent", checkpoint: "s-build-2", reserved: true };
    mount({ onOpenRun });
    fake.script({
      "runs.recovery": () => ({ ok: true, result: { assessment: assessment(), asOf: AS_OF } }),
      "recoveryIntents.list": () => ({ ok: true, result: [intent] }),
      "recoveryIntents.finish": () => ({
        ok: true,
        result: {
          state: "accepted",
          runId: "run-reserved",
          intent: {
            id: "intent-2",
            sourceRunId: "run-parent",
            checkpoint: "s-build-2",
            reserved: false,
            attemptRunId: "run-reserved",
          },
        },
      }),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Finish the attempt" }));
    await waitFor(() => expect(onOpenRun).toHaveBeenCalledWith("run-reserved"));
    expect(calls("recoveryIntents.finish")[0]!.params).toEqual({ id: "intent-2" });
    expect(calls("recoveryIntents.start")).toHaveLength(0);
  });

  it("abandons an unresolved intent only through main", async () => {
    const intent = { id: "intent-3", sourceRunId: "run-parent", checkpoint: "s-build-2", reserved: true };
    mount();
    fake.script({
      "runs.recovery": () => ({ ok: true, result: { assessment: assessment(), asOf: AS_OF } }),
      "recoveryIntents.list": () => ({ ok: true, result: [intent] }),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Abandon this recovery" }));
    await waitFor(() => expect(calls("recoveryIntents.dismiss")[0]!.params).toEqual({ id: "intent-3" }));
  });

  it("shows the attempt a recovery started, and starts a separate one only by dismissing it", async () => {
    const onOpenRun = vi.fn();
    const intent = {
      id: "intent-4",
      sourceRunId: "run-parent",
      checkpoint: "s-build-2",
      reserved: false,
      attemptRunId: "run-attempt",
    };
    mount({ onOpenRun });
    fake.script({
      "runs.recovery": () => ({ ok: true, result: { assessment: assessment(), asOf: AS_OF } }),
      "recoveryIntents.list": () => ({ ok: true, result: [intent] }),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Open the attempt" }));
    expect(onOpenRun).toHaveBeenCalledWith("run-attempt");
    expect(screen.getByRole("button", { name: "Start an attempt from here" }).getAttribute("aria-disabled")).toBe(
      "true",
    );
    fireEvent.click(screen.getByRole("button", { name: "Start a separate attempt" }));
    await waitFor(() => expect(calls("recoveryIntents.dismiss")[0]!.params).toEqual({ id: "intent-4" }));
    expect(calls("recoveryIntents.start")).toHaveLength(0);
  });

  it("does not show or open a late answer once the run's section is gone", async () => {
    const onOpenRun = vi.fn();
    mount({ onOpenRun });
    fake.script({
      "runs.recovery": () => ({ ok: true, result: { assessment: assessment(), asOf: AS_OF } }),
      "recoveryIntents.start": () => ({
        ok: true,
        result: {
          state: "accepted",
          runId: "run-late",
          intent: {
            id: "i",
            sourceRunId: "run-parent",
            checkpoint: "s-build-2",
            reserved: false,
            attemptRunId: "run-late",
          },
        },
      }),
    });
    const button = await screen.findByRole("button", { name: "Start an attempt from here" });
    const release = fake.hold("recoveryIntents.start");
    fireEvent.click(button);
    await waitFor(() => expect(calls("recoveryIntents.start")).toHaveLength(1));
    cleanup();
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(onOpenRun).not.toHaveBeenCalled();
  });

  it("offers no start for a blocked checkpoint, and says why", async () => {
    mount();
    fake.script({
      "runs.recovery": () => ({
        ok: true,
        result: {
          assessment: assessment({
            checkpoints: [checkpoint({ readiness: "blocked", blockers: ["effect-unreviewed"] })],
          }),
          asOf: AS_OF,
        },
      }),
    });
    await screen.findByText(/did not finish\. Check what it did/);
    expect(screen.queryByRole("button", { name: "Start an attempt from here" })).toBeNull();
  });

  it("draws the read but no writes for a read-only daemon", async () => {
    mount({ methods: ["runs.recovery"] });
    fake.script({
      "runs.recovery": () => ({ ok: true, result: { assessment: assessment({ uncertain: [step({})] }), asOf: AS_OF } }),
    });
    await screen.findByText("Checkpoint attempt: available");
    expect(screen.queryByRole("button", { name: "Start an attempt from here" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Mark to run again" })).toBeNull();
  });

  it("says where a checkpoint attempt and its reused steps came from", () => {
    const [first, ...rest] = FAILED.steps;
    const attempt: RunsGetResult = {
      ...FAILED,
      run: { ...FAILED.run, status: "running", checkpoint: { runId: "run-source", stepRunId: "s-build-2" } },
      steps: [
        { ...first!, reusedFrom: { runId: "run-source", stepRunId: "s-build-2" } },
        ...rest.map((s) => ({ ...s, effectReview: { decision: "run-again" as const, at: AS_OF } })),
      ],
    };
    mount({ detail: attempt });
    expect(screen.getByText(/A checkpoint attempt of/)).toBeTruthy();
    cleanup();
    render(<StepDetail detail={attempt} stepRunId={first!.id} connection="live" />, { wrapper: harness().Providers });
    expect(screen.getByText(/Reused from/)).toBeTruthy();
    cleanup();
    if (rest[0]) {
      render(<StepDetail detail={attempt} stepRunId={rest[0].id} connection="live" />, {
        wrapper: harness().Providers,
      });
      expect(screen.getByText("Effect reviewed: marked to run again.")).toBeTruthy();
    }
  });
});

describe("filesRestoredSentence and filesRestoreCaption (#1139)", () => {
  it("words each outcome", () => {
    const files = (...statuses: ("restored" | "unconfirmed")[]) =>
      statuses.map((status, i) => ({ path: `/w/${i}`, status }));
    expect(filesRestoredSentence({ outcome: "restored", files: files("restored"), notRestored: 0 })).toBe(
      "1\u00a0file Claude edited was put back as it was before the step.",
    );
    expect(filesRestoredSentence({ outcome: "partial", files: files("restored", "unconfirmed"), notRestored: 2 })).toBe(
      "Some files were put back; 1\u00a0file could not be confirmed. Check it. 2\u00a0other tool calls (shell commands and the like) may have changed files that were not put back.",
    );
    expect(
      filesRestoredSentence({
        outcome: "uncertain",
        files: files("unconfirmed"),
        notRestored: 0,
        reason: "Claude Code exited",
      }),
    ).toBe(
      "Claude Code's answer was lost: Claude Code exited. Check the files Claude edited; Orrery will not ask again.",
    );
    expect(filesRestoredSentence({ outcome: "failed", files: files("unconfirmed"), notRestored: 0 })).toBe(
      "Claude Code did not put the files back. They are as Claude left them.",
    );
    expect(filesRestoredSentence({ outcome: "withdrawn", files: [], notRestored: 0 })).toBe(
      "Nothing was restored: a file changed as the restore began, so Claude Code was not asked. You can restore again once the files are as Claude left them.",
    );
    expect(filesRestoreCaption({ state: "started", restored: 0, unconfirmed: 0, notRestored: 0 })).toBe(
      "A restore of Claude's edits started and its outcome is unknown. Check the files.",
    );
    expect(filesRestoreCaption({ state: "partial", restored: 1, unconfirmed: 1, notRestored: 0 })).toBe(
      "Claude's edits were partly restored (1\u00a0file restored, 1 not confirmed).",
    );
  });
});
