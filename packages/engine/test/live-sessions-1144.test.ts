/**
 * Live controls are step-scoped (#1181, Cal on PR 1639). A pooled session passes from step A
 * to step B. A control under A is bound to A through its mutation: when A begins to let go while
 * the control is still reading (its model list paused), it changes nothing. A switch that did
 * take effect under A is put back before B is handed the session, and the log says so. B's first
 * turn runs on the settings the session had before A's switches. A diagnostics answer that
 * arrives after A let go is dropped.
 */
import { describe, expect, it } from "vitest";
import { OrreryError } from "@orrery/core";
import type {
  AgentSession,
  LiveControlScope,
  LiveSessionControl,
  LiveSessionDiagnostics,
  LiveSettingRestored,
} from "@orrery/agents";
import { LiveSessions } from "../src/live-sessions.js";

const DIAGNOSTICS: LiveSessionDiagnostics = {
  permissionModes: [],
  turnRunning: false,
  models: [],
  commands: [],
  mcpServers: [],
  tasks: [],
  unavailable: [],
};

/** A gate a test opens by hand, standing in for a paused answer from the agent. */
function gate() {
  let open!: () => void;
  const opened = new Promise<void>((r) => (open = r));
  return { opened, open };
}

/**
 * One pooled session with a model and a permission mode, as a Claude SDK session keeps them: a switch
 * reads first (paused when the test says), then checks its step still holds the session, then
 * changes the setting. `turn` is what the next turn would run on.
 */
function pooled() {
  let settings = { model: "claude-sonnet", mode: "default" };
  let paused: Promise<void> | undefined;
  const session = {
    id: "sess_pooled",
    agentId: "claude-code",
    liveControls: {
      kinds: ["model", "permission-mode"],
      diagnostics: async () => {
        if (paused) await paused;
        return { ...DIAGNOSTICS, model: settings.model, permissionMode: settings.mode };
      },
      apply: async (control: LiveSessionControl, scope?: LiveControlScope) => {
        if (paused) await paused;
        if (scope && !scope.held()) throw new OrreryError("RUN_STATE", "the step let go of the session");
        if (control.kind === "model") settings = { ...settings, model: control.model };
        else if (control.kind === "permission-mode") settings = { ...settings, mode: control.mode };
        else throw new OrreryError("NOT_SUPPORTED", "not in this fixture");
        // A refusal that changed the setting all the same, as an unanswered mode change may.
        if (control.kind === "model" && control.model === "half-switched")
          throw new OrreryError("AGENT_PROTOCOL", "the agent did not answer");
        return { record: `${control.kind} switched` };
      },
      checkpoint: () => {
        const before = settings;
        return {
          restore: (): LiveSettingRestored[] => {
            const out: LiveSettingRestored[] = [];
            if (settings.model !== before.model)
              out.push({ kind: "model", record: `model put back to ${before.model}` });
            if (settings.mode !== before.mode)
              out.push({ kind: "permission-mode", record: `permission mode put back to ${before.mode}` });
            settings = before;
            return out;
          },
        };
      },
    },
  } as unknown as AgentSession;
  return {
    session,
    turn: () => ({ ...settings }),
    pause: (p: Promise<void> | undefined): void => {
      paused = p;
    },
  };
}

function registry(s: ReturnType<typeof pooled>) {
  const live = new LiveSessions();
  const events: { step: string; control: string; record: string; actor?: unknown }[] = [];
  const holdFor = (stepRunId: string) =>
    live.hold({
      runId: "run_1",
      stepRunId,
      session: s.session,
      emit: async (e) => {
        const p = e.payload as { control: string; record: string; actor?: unknown };
        events.push({ step: stepRunId, control: p.control, record: p.record, ...(p.actor ? { actor: p.actor } : {}) });
      },
    });
  const control = (step: string, c: LiveSessionControl) =>
    live.control("run_1", step, "sess_pooled", c, { principalId: "prn_casey", credentialId: "cred" });
  return { live, events, holdFor, control };
}

describe("live controls are the step's own (#1181)", () => {
  it("a switch still reading when A lets go changes nothing, and B's first turn runs on the session's settings", async () => {
    const s = pooled();
    const { live, events, holdFor, control } = registry(s);
    const letGoA = holdFor("step_a");
    const paused = gate();
    s.pause(paused.opened);
    const switched = control("step_a", { kind: "model", model: "claude-opus" });
    const diagnostics = live.view("run_1", "step_a");

    let released = false;
    const release = letGoA().then(() => (released = true));
    await new Promise((r) => setTimeout(r, 20));
    // The release waits for the switch, and nothing more is taken under A.
    expect(released).toBe(false);
    await expect(control("step_a", { kind: "permission-mode", mode: "plan" })).rejects.toMatchObject({
      code: "RUN_STATE",
    });
    expect(await live.view("run_1", "step_a")).toBeUndefined();

    paused.open();
    await expect(switched).rejects.toMatchObject({ code: "RUN_STATE" });
    await release;
    expect(await diagnostics).toBeUndefined();

    s.pause(undefined);
    const letGoB = holdFor("step_b");
    expect(s.turn()).toEqual({ model: "claude-sonnet", mode: "default" });
    expect(events).toEqual([]);
    await letGoB();
  });

  it("a switch that took effect under A is put back before B, recorded without an actor, and B's first turn runs on the old settings", async () => {
    const s = pooled();
    const { events, holdFor, control } = registry(s);
    const letGoA = holdFor("step_a");
    await control("step_a", { kind: "model", model: "claude-opus" });
    await control("step_a", { kind: "permission-mode", mode: "plan" });
    // A's own next turn runs on its switches.
    expect(s.turn()).toEqual({ model: "claude-opus", mode: "plan" });
    await letGoA();

    const letGoB = holdFor("step_b");
    expect(s.turn()).toEqual({ model: "claude-sonnet", mode: "default" });
    expect(events).toEqual([
      { step: "step_a", control: "model", record: "model switched", actor: { principalId: "prn_casey" } },
      {
        step: "step_a",
        control: "permission-mode",
        record: "permission-mode switched",
        actor: { principalId: "prn_casey" },
      },
      { step: "step_a", control: "model", record: "model put back to claude-sonnet" },
      { step: "step_a", control: "permission-mode", record: "permission mode put back to default" },
    ]);
    // A's ids reach nothing now; B's switch is B's, and ends with B.
    await expect(control("step_a", { kind: "model", model: "claude-opus" })).rejects.toMatchObject({
      code: "RUN_STATE",
    });
    await control("step_b", { kind: "permission-mode", mode: "plan" });
    expect(s.turn()).toEqual({ model: "claude-sonnet", mode: "plan" });
    await letGoB();
    expect(s.turn()).toEqual({ model: "claude-sonnet", mode: "default" });
  });

  it("puts back a setting a refused control changed all the same (#1144 review)", async () => {
    const s = pooled();
    const { events, holdFor, control } = registry(s);
    const letGo = holdFor("a");
    await expect(control("a", { kind: "model", model: "half-switched" })).rejects.toMatchObject({
      code: "AGENT_PROTOCOL",
    });
    await letGo();
    expect(s.turn()).toEqual({ model: "claude-sonnet", mode: "default" });
    expect(events).toEqual([{ step: "a", control: "model", record: "model put back to claude-sonnet" }]);
  });

  it("puts nothing back for a step whose controls all failed", async () => {
    const s = pooled();
    const { events, holdFor, control } = registry(s);
    const letGo = holdFor("a");
    await expect(control("a", { kind: "mcp-reconnect", server: "m" } as never)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    await letGo();
    expect(events).toEqual([]);
    expect(s.turn()).toEqual({ model: "claude-sonnet", mode: "default" });
  });
});
