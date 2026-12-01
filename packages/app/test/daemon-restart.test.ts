/** "Restart daemon now" after a change that needs a restart (#1368): the offer, the confirmation and the restart. */
import { describe, expect, it, vi } from "vitest";
import type { InputsListResult, RunsListResult } from "@orca/protocol";
import { DaemonRestart, restartWork, type DaemonRestartTarget } from "../src/main/daemon-restart.js";
import { UpdatePreflightRefusal, type UpdateGuards } from "../src/main/updates.js";
import type { DaemonRestartState, DaemonRestartWork } from "../src/daemon-restart-contract.js";

const RUN: DaemonRestartWork = { id: "run-1", kind: "run", label: "Fix the login page" };
const ASK: DaemonRestartWork = { id: "ask-1", kind: "ask", label: "Fix the login page: Allow npm test?", live: true };

function rig(
  options: {
    target?: DaemonRestartTarget;
    work?: DaemonRestartWork[] | (() => Promise<DaemonRestartWork[]>);
    guards?: Partial<UpdateGuards>;
  } = {},
) {
  const calls: string[] = [];
  const guards: UpdateGuards = {
    prepareDrafts: vi.fn(async () => void calls.push("prepareDrafts")),
    prepareDaemon: vi.fn(async () => void calls.push("prepareDaemon")),
    stopDaemon: vi.fn(async () => void calls.push("stopDaemon")),
    resume: vi.fn(async () => void calls.push("resume")),
    releaseDrafts: vi.fn(() => void calls.push("releaseDrafts")),
    ...options.guards,
  };
  let target: DaemonRestartTarget = "target" in options ? options.target : { kind: "owned" };
  const work = options.work ?? [];
  const states: DaemonRestartState[] = [];
  const restart = new DaemonRestart({
    guards,
    target: () => target,
    activity: typeof work === "function" ? work : async () => work,
    changed: (state) => states.push(state),
  });
  restart.refresh();
  return { restart, calls, guards, states, setTarget: (next: DaemonRestartTarget) => (target = next) };
}

describe("DaemonRestart", () => {
  it("offers the button only for the app's own daemon, and a command for any other", () => {
    expect(rig().restart.state).toEqual({ phase: "ready" });
    expect(rig({ target: undefined }).restart.state).toEqual({ phase: "unavailable" });
    expect(rig({ target: { kind: "external", command: "Restart orca serve." } }).restart.state).toEqual({
      phase: "external",
      command: "Restart orca serve.",
    });
  });

  it("restarts an idle daemon through the update guards in order, and reports it reconnected", async () => {
    const f = rig();
    const state = await f.restart.restart();
    expect(state.phase).toBe("restarted");
    expect(state.message).toMatch(/reconnected/);
    // resume after the exact stop is what starts the workspace again from its saved setup.
    expect(f.calls).toEqual(["prepareDrafts", "prepareDaemon", "stopDaemon", "resume", "releaseDrafts"]);
    expect(vi.mocked(f.guards.prepareDaemon).mock.calls[0]![1]).toBeUndefined();
    const token = vi.mocked(f.guards.prepareDaemon).mock.calls[0]![0];
    expect(vi.mocked(f.guards.stopDaemon).mock.calls[0]![0]).toBe(token);
    expect(vi.mocked(f.guards.resume).mock.calls[0]![0]).toBe(token);
    // The outcome stays until the next restart or a different daemon.
    f.restart.refresh();
    expect(f.restart.state.phase).toBe("restarted");
    f.setTarget({ kind: "external", command: "x" });
    f.restart.refresh();
    expect(f.restart.state.phase).toBe("external");
  });

  it("does not start a restart over running work until that exact work is confirmed", async () => {
    let work = [RUN, ASK];
    const f = rig({ work: async () => work });
    const asked = await f.restart.restart();
    expect(asked).toEqual({ phase: "confirm", work: [RUN, ASK] });
    expect(f.calls).toEqual([]);
    // Confirming only part of it is not a confirmation.
    expect((await f.restart.restart([RUN.id])).phase).toBe("confirm");
    expect(f.calls).toEqual([]);
    // Work that appeared after the confirmation is asked about again.
    const late: DaemonRestartWork = { id: "run-2", kind: "run", label: "Second run" };
    work = [RUN, ASK, late];
    expect(await f.restart.restart([RUN.id, ASK.id])).toEqual({ phase: "confirm", work: [RUN, ASK, late] });
    expect(f.calls).toEqual([]);
    // Work that finished meanwhile needs no new confirmation.
    work = [RUN];
    expect((await f.restart.restart([RUN.id, ASK.id, late.id])).phase).toBe("restarted");
    expect(f.calls).toContain("stopDaemon");
  });

  it("keeps a pending confirmation across a refresh and withdraws it on dismiss", async () => {
    const f = rig({ work: [RUN] });
    await f.restart.restart();
    f.restart.refresh();
    expect(f.restart.state.phase).toBe("confirm");
    expect(f.restart.dismiss()).toEqual({ phase: "ready" });
    expect(f.calls).toEqual([]);
    expect((await f.restart.restart([RUN.id])).phase).toBe("restarted");
    expect(f.restart.dismiss()).toEqual({ phase: "ready" });
  });

  it("restarts nothing when running work cannot be read", async () => {
    const f = rig({
      work: async () => {
        throw new Error("offline");
      },
    });
    const state = await f.restart.restart();
    expect(state.phase).toBe("error");
    expect(state.message).toMatch(/not restarted/);
    expect(f.calls).toEqual([]);
  });

  it("reopens admission and releases drafts when the daemon refuses before the stop", async () => {
    const f = rig({
      guards: {
        prepareDaemon: vi.fn(async (token: string) => {
          throw new UpdatePreflightRefusal(token, "Workspace is busy");
        }),
      },
    });
    const state = await f.restart.restart();
    expect(state).toMatchObject({ phase: "error", message: expect.stringMatching(/busy.*Nothing was changed/) });
    // A refused preflight claimed nothing, so there is nothing to resume.
    expect(f.calls).toEqual(["prepareDrafts", "releaseDrafts"]);
    // And it can be tried again.
    f.restart.refresh();
    expect(f.restart.state.phase).toBe("error");
    vi.mocked(f.guards.prepareDaemon).mockImplementation(async () => void f.calls.push("prepareDaemon"));
    expect((await f.restart.restart()).phase).toBe("restarted");
  });

  it("resumes a claimed daemon that turned out busy, and says so", async () => {
    const f = rig({
      guards: {
        prepareDaemon: vi.fn(async () => {
          f.calls.push("prepareDaemon");
          throw new Error("Bundled daemon busy: runs.start");
        }),
      },
    });
    const state = await f.restart.restart();
    expect(state.message).toMatch(/busy/);
    expect(f.calls).toEqual(["prepareDrafts", "prepareDaemon", "resume", "releaseDrafts"]);
  });

  it("says the daemon did not come back, and points at quitting and reopening, when it is not started again", async () => {
    const f = rig({
      guards: {
        resume: vi.fn(async () => {
          f.calls.push("resume");
          throw new Error("first-run recovery refused");
        }),
      },
    });
    const state = await f.restart.restart();
    expect(state).toEqual({
      phase: "error",
      held: true,
      message:
        "The daemon stopped but did not come back. Quit and reopen ORCA to start it again; your saved configuration is kept.",
    });
    expect(f.calls).toEqual(["prepareDrafts", "prepareDaemon", "stopDaemon", "resume", "releaseDrafts"]);
    // Held: no second attempt, and nothing a refresh can undo.
    f.restart.refresh();
    expect(f.restart.state).toBe(state);
    expect(await f.restart.restart()).toBe(state);
    expect(f.restart.dismiss()).toBe(state);
    expect(f.guards.prepareDrafts).toHaveBeenCalledOnce();
  });

  it("treats a failed stop as a daemon that did not come back", async () => {
    const f = rig({
      guards: {
        stopDaemon: vi.fn(async () => {
          throw new Error("Exact child termination is uncertain");
        }),
      },
    });
    expect((await f.restart.restart()).message).toMatch(/did not come back/);
    expect(f.guards.resume).not.toHaveBeenCalled();
  });

  it("does nothing for a daemon it did not start", async () => {
    const f = rig({ target: { kind: "external", command: "x" } });
    expect((await f.restart.restart()).phase).toBe("external");
    expect(f.calls).toEqual([]);
  });

  it("runs one restart at a time", async () => {
    let release!: () => void;
    const f = rig({
      guards: {
        prepareDrafts: vi.fn(
          () =>
            new Promise<void>((resolve) => {
              release = resolve;
            }),
        ),
      },
    });
    const first = f.restart.restart();
    await vi.waitFor(() => expect(f.guards.prepareDrafts).toHaveBeenCalled());
    expect((await f.restart.restart()).phase).toBe("restarting");
    release();
    expect((await first).phase).toBe("restarted");
    expect(f.guards.prepareDrafts).toHaveBeenCalledOnce();
  });
});

describe("restartWork", () => {
  it("names running runs and open asks, and marks the asks a restart cancels", () => {
    const runs = {
      runs: [{ id: "r1", name: "Fix   the\nlogin page" }],
      total: 1,
      asOf: "2026-12-01T00:00:00Z",
    } as unknown as RunsListResult;
    const inputs = {
      inputs: [
        { id: "i1", kind: "permission", runName: "Fix the login page", question: "Allow npm test?" },
        { id: "i2", kind: "decision", runName: "Release", question: "Ship it?" },
        { id: "i3", kind: "question", runName: "Plan", question: "x".repeat(300), live: { expiresAt: "" } },
      ],
      waiting: 3,
      asOf: "2026-12-01T00:00:00Z",
    } as unknown as InputsListResult;
    const work = restartWork(runs, inputs);
    expect(work.slice(0, 3)).toEqual([
      { id: "r1", kind: "run", label: "Fix the login page" },
      { id: "i1", kind: "ask", label: "Fix the login page: Allow npm test?", live: true },
      { id: "i2", kind: "ask", label: "Release: Ship it?" },
    ]);
    expect(work[3]).toMatchObject({ id: "i3", live: true });
    expect(work[3]!.label.length).toBe(120);
    expect(work[3]!.label.endsWith("…")).toBe(true);
  });
});
