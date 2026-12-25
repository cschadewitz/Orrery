/** "Restart daemon now" after a change that needs a restart (#1368): the offer, the confirmation and the restart. */
import { describe, expect, it, vi } from "vitest";
import {
  InputsListParamsSchema,
  RunsListParamsSchema,
  type InputsListResult,
  type RunsListResult,
} from "@orrery/protocol";
import {
  DaemonRestart,
  IncompleteRestartWork,
  RESTART_RUN_PAGES,
  readRestartWork,
  restartServer,
  restartWork,
  type DaemonRestartTarget,
} from "../src/main/daemon-restart.js";
import { UpdatePreflightRefusal, type UpdateGuards } from "../src/main/updates.js";
import type { RemoteCommandExit } from "@orrery/protocol/remote-access";
import { restartInvocation, type RestartOutcome } from "@orrery/protocol/server-setup";
import type { DaemonRestartState, DaemonRestartWork } from "../src/daemon-restart-contract.js";

const OWNED: DaemonRestartTarget = { kind: "owned", key: "1:ws:inst-a" };
const RUN: DaemonRestartWork = { id: "run-1", kind: "run", label: "Fix the login page" };
const ASK: DaemonRestartWork = { id: "ask-1", kind: "ask", label: "Fix the login page: Allow npm test?", live: true };

function rig(
  options: {
    target?: DaemonRestartTarget;
    work?: DaemonRestartWork[] | (() => Promise<DaemonRestartWork[]>);
    guards?: Partial<UpdateGuards>;
    server?: () => Promise<RestartOutcome>;
    /** The profile a `server` target's key belongs to, by its first part (the connection epoch). */
    places?: Readonly<Record<string, string>>;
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
  let target: DaemonRestartTarget = "target" in options ? options.target : OWNED;
  const work = options.work ?? [];
  const states: DaemonRestartState[] = [];
  const restart = new DaemonRestart({
    guards,
    target: () => target,
    connected: () => (target?.kind === "owned" || target?.kind === "server" ? target.key : undefined),
    ...(options.server ? { restartServer: options.server } : {}),
    server: () => {
      if (target?.kind !== "server") return undefined;
      const [epoch, workspace, instance] = target.key.split(":");
      return { place: `${options.places?.[epoch!] ?? "lab"}:${workspace}`, instance: instance! };
    },
    reconnect: { attempts: 3, delayMs: 1 },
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
    expect(rig({ target: { kind: "external", command: "Restart orrery serve." } }).restart.state).toEqual({
      phase: "external",
      command: "Restart orrery serve.",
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

  it("does not start a restart over running work until main's own confirmation of that work comes back", async () => {
    let work = [RUN, ASK];
    const f = rig({ work: async () => work });
    const asked = await f.restart.restart();
    expect(asked).toMatchObject({ phase: "confirm", work: [RUN, ASK], confirmation: expect.any(String) });
    expect(f.calls).toEqual([]);
    // A token main never issued touches nothing, and leaves no confirmation behind.
    const forged = await f.restart.restart("forged");
    expect(forged).toMatchObject({ phase: "error", message: expect.stringMatching(/no longer matches/) });
    expect(f.calls).toEqual([]);
    expect((await f.restart.restart(asked.confirmation)).phase).toBe("error");
    // A new explicit request asks again, and the old token stays retired.
    const again = await f.restart.restart();
    expect(again.phase).toBe("confirm");
    expect(again.confirmation).not.toBe(asked.confirmation);
    expect((await f.restart.restart(asked.confirmation)).phase).toBe("error");
    expect(f.calls).toEqual([]);
    await f.restart.restart();
    // Work that appeared after the confirmation is asked about again.
    const late: DaemonRestartWork = { id: "run-2", kind: "run", label: "Second run" };
    const current = f.restart.state.confirmation;
    work = [RUN, ASK, late];
    const third = await f.restart.restart(current);
    expect(third).toMatchObject({ phase: "confirm", work: [RUN, ASK, late] });
    expect(f.calls).toEqual([]);
    // Work that finished meanwhile needs no new confirmation.
    work = [RUN];
    expect((await f.restart.restart(third.confirmation)).phase).toBe("restarted");
    expect(f.calls).toContain("stopDaemon");
  });

  it("never lets a confirmation from one daemon restart another, even an idle one", async () => {
    let work: DaemonRestartWork[] = [RUN];
    const f = rig({ work: async () => work });
    const asked = await f.restart.restart();
    // Daemon B, with nothing running.
    f.setTarget({ kind: "owned", key: "2:ws:inst-b" });
    work = [];
    f.restart.refresh();
    expect(f.restart.state).toEqual({ phase: "ready" });
    expect((await f.restart.restart(asked.confirmation)).phase).toBe("error");
    expect(f.calls).toEqual([]);
    // Without a refresh in between too.
    f.setTarget({ kind: "owned", key: "1:ws:inst-a" });
    work = [RUN];
    const onA = await f.restart.restart();
    f.setTarget({ kind: "owned", key: "3:ws:inst-c" });
    work = [];
    expect((await f.restart.restart(onA.confirmation)).phase).toBe("error");
    expect(f.calls).toEqual([]);
    // A new explicit request on B restarts it.
    expect((await f.restart.restart()).phase).toBe("restarted");
  });

  it("refuses at the stop when the daemon changed after admission closed, and reopens admission", async () => {
    const f = rig();
    vi.mocked(f.guards.prepareDaemon).mockImplementation(async () => {
      f.calls.push("prepareDaemon");
      f.setTarget({ kind: "owned", key: "9:ws:other" });
    });
    const state = await f.restart.restart();
    expect(state.message).toMatch(/daemon changed/);
    expect(f.calls).toEqual(["prepareDrafts", "prepareDaemon", "resume", "releaseDrafts"]);
  });

  it("asks again when work appears while drafts are prepared, before closing admission", async () => {
    let work: DaemonRestartWork[] = [];
    const f = rig({ work: async () => work });
    vi.mocked(f.guards.prepareDrafts).mockImplementation(async () => {
      f.calls.push("prepareDrafts");
      work = [RUN];
    });
    const state = await f.restart.restart();
    expect(state).toMatchObject({ phase: "confirm", work: [RUN] });
    expect(f.calls).toEqual(["prepareDrafts", "releaseDrafts"]);
    expect((await f.restart.restart(state.confirmation)).phase).toBe("restarted");
  });

  it("keeps a pending confirmation across a refresh and withdraws it on dismiss", async () => {
    const f = rig({ work: [RUN] });
    const asked = await f.restart.restart();
    f.restart.refresh();
    expect(f.restart.state.phase).toBe("confirm");
    expect(f.restart.dismiss()).toEqual({ phase: "ready" });
    expect(f.calls).toEqual([]);
    // Dismissed is retired.
    expect((await f.restart.restart(asked.confirmation)).phase).toBe("error");
    expect(f.calls).toEqual([]);
    const fresh = await f.restart.restart();
    expect(fresh.phase).toBe("confirm");
    expect((await f.restart.restart(fresh.confirmation)).phase).toBe("restarted");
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
        "The daemon stopped but did not come back. Quit and reopen Orrery to start it again; your saved configuration is kept.",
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

describe("readRestartWork", () => {
  const page = (ids: string[], total: number, nextCursor?: string) =>
    ({
      runs: ids.map((id) => ({ id, name: id })),
      total,
      asOf: "",
      ...(nextCursor ? { nextCursor } : {}),
    }) as unknown as RunsListResult;
  const noAsks = { inputs: [], waiting: 0, asOf: "" } as unknown as InputsListResult;

  it("reads every page of running runs by cursor, then the asks", async () => {
    const runsList = vi
      .fn()
      .mockResolvedValueOnce(page(["a", "b"], 3, "c1"))
      .mockResolvedValueOnce(page(["c"], 3));
    const inputsList = vi.fn(async () => noAsks);
    const work = await readRestartWork({ runsList, inputsList });
    // A restart stops eval trials too (#2465), so neither read may leave them out.
    expect(runsList.mock.calls[0]![0]).toMatchObject({ evalTrials: "include" });
    expect(inputsList).toHaveBeenCalledWith({ evalTrials: "include" });
    expect(work.map((w) => w.id)).toEqual(["a", "b", "c"]);
    expect(runsList.mock.calls[0]![0]).toMatchObject({ status: ["running"], dryRuns: "include" });
    expect(runsList.mock.calls[0]![0]).not.toHaveProperty("cursor");
    expect(runsList.mock.calls[1]![0]).toMatchObject({ cursor: "c1" });
  });

  it("reads the same work from a daemon older than eval trials, which drops the filter (#2465)", async () => {
    // What a daemon before 2.173 makes of the call: its schemas lack the field, and are not strict.
    const seen: unknown[] = [];
    const runs = RunsListParamsSchema.omit({ evalTrials: true });
    const inputs = InputsListParamsSchema.omit({ evalTrials: true });
    const ask = { id: "ask-a", runId: "a", kind: "gate", question: "Ship it?" };
    const work = await readRestartWork({
      runsList: async (params) => {
        seen.push(runs.parse(params));
        return page(["a", "b"], 2);
      },
      inputsList: async (params) => {
        seen.push(inputs.parse(params));
        return { inputs: [ask], waiting: 1, asOf: "" } as unknown as InputsListResult;
      },
    });
    expect(seen).toEqual([{ status: ["running"], dryRuns: "include", limit: 500, offset: 0 }, {}]);
    expect(work.map((w) => w.id)).toEqual(expect.arrayContaining(["a", "b"]));
  });

  it("refuses an inventory it cannot show complete", async () => {
    const endless = vi.fn(async (params: { cursor?: string }) => page(["x"], 1, `${params.cursor ?? ""}n`));
    await expect(readRestartWork({ runsList: endless, inputsList: async () => noAsks })).rejects.toBeInstanceOf(
      IncompleteRestartWork,
    );
    expect(endless).toHaveBeenCalledTimes(RESTART_RUN_PAGES);
    // A page that ends short of its own total, or a cursor that does not move.
    await expect(
      readRestartWork({ runsList: async () => page(["a"], 2), inputsList: async () => noAsks }),
    ).rejects.toBeInstanceOf(IncompleteRestartWork);
    await expect(
      readRestartWork({
        runsList: vi
          .fn()
          .mockResolvedValueOnce(page(["a"], 2, "same"))
          .mockResolvedValue(page(["b"], 2, "same")),
        inputsList: async () => noAsks,
      }),
    ).rejects.toBeInstanceOf(IncompleteRestartWork);
    // An ask list that disagrees with its own count.
    await expect(
      readRestartWork({
        runsList: async () => page([], 0),
        inputsList: async () => ({ ...noAsks, waiting: 1 }),
      }),
    ).rejects.toBeInstanceOf(IncompleteRestartWork);
  });

  it("refuses a restart on an incomplete inventory", async () => {
    const f = rig({
      work: async () => {
        throw new IncompleteRestartWork("short");
      },
    });
    expect((await f.restart.restart()).message).toMatch(/could not be listed completely/);
    expect(f.calls).toEqual([]);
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
    const work = restartWork(runs.runs, inputs.inputs);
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

describe("restarting a managed server's daemon (#2448)", () => {
  const SERVER: DaemonRestartTarget = { kind: "server", key: "1:ws:inst-a" };

  it("asks about running work, then restarts it there and waits for the new daemon", async () => {
    const server = vi.fn(async (): Promise<RestartOutcome> => {
      f.setTarget({ kind: "server", key: "2:ws:inst-b" });
      return { kind: "restarted", version: "0.11.0" };
    });
    const f = rig({ target: SERVER, work: [RUN], server });
    expect(f.restart.state).toEqual({ phase: "ready", admitting: true });
    const asked = await f.restart.restart();
    expect(asked).toMatchObject({ phase: "confirm", admitting: true });
    expect(server).not.toHaveBeenCalled();
    const done = await f.restart.restart(asked.confirmation);
    expect(done).toMatchObject({ phase: "restarted", message: expect.stringMatching(/restarted and reconnected/) });
    // Never through the guards that stop and start a daemon of the app's own.
    expect(f.calls).toEqual(["prepareDrafts", "releaseDrafts"]);
    expect(server).toHaveBeenCalledTimes(1);
  });

  it("says what the server refused, and touches nothing else", async () => {
    const f = rig({ target: SERVER, server: async () => ({ kind: "refused", detail: "An update is running." }) });
    expect(await f.restart.restart()).toEqual({ phase: "error", message: "An update is running." });
    expect(f.calls).toEqual(["prepareDrafts", "releaseDrafts"]);
  });

  it("says when the daemon did not come back, is still reconnecting, or nobody knows", async () => {
    const failed = rig({ target: SERVER, server: async () => ({ kind: "failed", detail: "connection refused" }) });
    expect((await failed.restart.restart()).message).toMatch(/did not come back healthy: connection refused/);
    const slow = rig({ target: SERVER, server: async () => ({ kind: "restarted", version: "0.11.0" }) });
    expect(await slow.restart.restart()).toMatchObject({ phase: "restarted", message: expect.stringMatching(/still/) });
    const lost = rig({ target: SERVER, server: () => Promise.reject(new Error("gone")) });
    expect(await lost.restart.restart()).toMatchObject({
      phase: "error",
      message: expect.stringMatching(/ended before/),
    });
    // It can be tried again: the app holds nothing stopped.
    expect(lost.restart.state.held).toBeUndefined();
  });

  it("takes only another instance on the same server for the restarted daemon", async () => {
    const after = async (outcome: RestartOutcome, next: DaemonRestartTarget, places?: Record<string, string>) => {
      const f = rig({
        target: SERVER,
        ...(places ? { places } : {}),
        server: async () => {
          f.setTarget(next);
          return outcome;
        },
      });
      return f.restart.restart();
    };
    const unknown: RestartOutcome = { kind: "unknown" };
    const restarted: RestartOutcome = { kind: "restarted", version: "0.11.0" };
    const at = (key: string): DaemonRestartTarget => ({ kind: "server", key });
    const lost = { phase: "error", message: expect.stringMatching(/ended before the server said/) };

    // The tunnel came back to the same process.
    expect(await after(unknown, at("2:ws:inst-a"))).toMatchObject(lost);
    expect((await after(restarted, at("2:ws:inst-a"))).message).toMatch(/still reconnecting/);
    // Another profile, another workspace there, or the app's own daemon.
    expect(await after(unknown, at("2:ws:inst-b"), { "2": "other" })).toMatchObject(lost);
    expect(await after(unknown, at("2:other:inst-b"))).toMatchObject(lost);
    expect(await after(unknown, OWNED)).toMatchObject(lost);
    expect((await after(restarted, at("2:ws:inst-b"), { "2": "other" })).message).toMatch(
      /connected to another daemon/,
    );
    // A new process on the same server, even when the server's own answer was lost.
    expect(await after(unknown, at("2:ws:inst-b"))).toMatchObject({
      phase: "restarted",
      message: expect.stringMatching(/restarted and reconnected/),
    });
  });

  it("sends the setup's own restart and reads only its lines", async () => {
    const root = "/home/me/.local/share/orrery-server";
    const invocation = restartInvocation(new URL("../../../tools/deploy", import.meta.url).pathname, root);
    expect(invocation.command).toEqual(["python3", "-", "--restart", "--root", root]);
    expect(invocation.input).not.toContain("EMBEDDED_ADAPTER =");
    const end = (exit: RemoteCommandExit, ...lines: string[]) =>
      restartServer(invocation, root, (_command, onLine) => {
        for (const line of lines) onLine("stdout", line);
        return { command: { exit: Promise.resolve(exit), kill: () => undefined } };
      });
    const done = (at: string) => `orrery-setup: ${JSON.stringify({ restarted: true, root: at, version: "0.11.0" })}`;
    const refused = `orrery-setup: ${JSON.stringify({ step: "fence", result: "refused", detail: "An update is running." })}`;
    expect(await end({ kind: "exited", code: 0 }, "hello", done(root))).toEqual({
      kind: "restarted",
      version: "0.11.0",
    });
    expect(await end({ kind: "exited", code: 0 }, done("/elsewhere"))).toEqual({ kind: "unknown" });
    expect(await end({ kind: "exited", code: 2 }, refused)).toEqual({
      kind: "refused",
      detail: "An update is running.",
    });
    expect(await end({ kind: "exited", code: 127 })).toMatchObject({ kind: "refused" });
    expect(await restartServer(invocation, root, () => undefined)).toMatchObject({ kind: "refused" });
  });
});
