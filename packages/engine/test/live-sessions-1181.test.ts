/**
 * The live-session registry's binding to a step's hold (#1181, Cal on PR 1639). A pooled
 * session passes from step A to step B. A control asked under A, whose agent is still reading
 * (its model list paused), is bound to A through its mutation: A's release waits for it, so B
 * never holds the session while A's control is running, and nothing asked under A runs once A
 * has begun to let go. A diagnostics answer that arrives after A let go is dropped.
 */
import { describe, expect, it } from "vitest";
import type { AgentSession, LiveSessionControl, LiveSessionDiagnostics } from "@orca/agents";
import { LiveSessions } from "../src/live-sessions.js";

const DIAGNOSTICS: LiveSessionDiagnostics = {
  model: "gpt-5.5",
  permissionModes: [],
  turnRunning: false,
  models: [],
  commands: [],
  mcpServers: [],
  tasks: [],
  unavailable: [],
};

/** A gate a test opens by hand, standing in for Codex's paused `model/list` answer. */
function gate() {
  let open!: () => void;
  const opened = new Promise<void>((r) => (open = r));
  return { opened, open };
}

/** One pooled session whose controls and diagnostics wait on `paused` when it is set. */
function pooled() {
  const log: string[] = [];
  let model = "gpt-5.5";
  let paused: Promise<void> | undefined;
  const session = {
    id: "sess_pooled",
    agentId: "codex",
    liveControls: {
      kinds: ["model", "effort"],
      diagnostics: async () => {
        if (paused) await paused;
        return { ...DIAGNOSTICS, model };
      },
      apply: async (control: LiveSessionControl) => {
        if (paused) await paused;
        if (control.kind !== "model") throw new Error("not in this fixture");
        model = control.model;
        log.push(`model -> ${control.model}`);
        return { record: `model switched to ${control.model}` };
      },
    },
  } as unknown as AgentSession;
  return {
    session,
    log,
    model: () => model,
    pause: (p: Promise<void> | undefined): void => {
      paused = p;
    },
  };
}

describe("live controls are bound to the step that holds the session (#1181)", () => {
  it("lets a paused control under A finish before B can hold the session, and refuses one asked after A let go", async () => {
    const live = new LiveSessions();
    const s = pooled();
    const events: { step: string; record: string }[] = [];
    const holdFor = (stepRunId: string) =>
      live.hold({
        runId: "run_1",
        stepRunId,
        session: s.session,
        emit: async (e) => {
          events.push({ step: stepRunId, record: (e.payload as { record: string }).record });
        },
      });

    const letGoA = holdFor("step_a");
    const paused = gate();
    s.pause(paused.opened);
    const control = live.control("run_1", "step_a", "sess_pooled", { kind: "model", model: "gpt-5" }, undefined);
    const diagnostics = live.view("run_1", "step_a");

    // A lets go while its control is paused: the release waits on it, and the session is not handed on.
    let released = false;
    const release = letGoA().then(() => {
      released = true;
      s.log.push("A released");
    });
    await new Promise((r) => setTimeout(r, 20));
    expect(released).toBe(false);
    // Nothing more is taken under A once it began to let go.
    await expect(
      live.control("run_1", "step_a", "sess_pooled", { kind: "model", model: "gpt-4" }, undefined),
    ).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(await live.view("run_1", "step_a")).toBeUndefined();

    paused.open();
    await expect(control).resolves.toEqual({ record: "model switched to gpt-5" });
    await release;
    // The diagnostics read began under A and answered after A let go: dropped.
    expect(await diagnostics).toBeUndefined();

    // Only now does B hold the session; nothing of A's runs from here on.
    s.pause(undefined);
    s.log.push("B holds");
    const letGoB = holdFor("step_b");
    expect(s.log).toEqual(["model -> gpt-5", "A released", "B holds"]);
    expect(events).toEqual([{ step: "step_a", record: "model switched to gpt-5" }]);
    // B's own control is B's, and A's ids reach nothing.
    await expect(
      live.control("run_1", "step_a", "sess_pooled", { kind: "model", model: "gpt-4" }, undefined),
    ).rejects.toMatchObject({ code: "RUN_STATE" });
    await live.control("run_1", "step_b", "sess_pooled", { kind: "model", model: "gpt-5.5" }, undefined);
    expect(s.model()).toBe("gpt-5.5");
    expect(events.at(-1)).toEqual({ step: "step_b", record: "model switched to gpt-5.5" });
    await letGoB();
  });

  it("a release waits out a control that fails, and the failure is not recorded", async () => {
    const live = new LiveSessions();
    const s = pooled();
    const events: unknown[] = [];
    const letGo = live.hold({
      runId: "r",
      stepRunId: "a",
      session: s.session,
      emit: async (e) => void events.push(e),
    });
    const paused = gate();
    s.pause(paused.opened);
    const control = live.control("r", "a", "sess_pooled", { kind: "effort", effort: "high" }, undefined);
    const release = letGo();
    paused.open();
    await expect(control).rejects.toThrow(/not in this fixture/);
    await release;
    expect(events).toEqual([]);
  });
});
