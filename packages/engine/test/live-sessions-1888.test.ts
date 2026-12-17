/**
 * `message_agent` through the shared live delivery (#1888; incubating `coordinator`). A step outside
 * any collaboration group carries an operator live delivery (#1854's module), and a `steer` on its
 * held session goes only through it: `steered` as `steered` (or `unknown` when the route could not
 * confirm), `queued-for-checkpoint` as `next-prompt`, `refused` as a refusal with nothing written to
 * the run's log. A session with no live controls of its own (ACP) is held for `steer` alone, its
 * words wait for the step's next prompt, and what is still held when the step lets go is dropped
 * and logged, never carried into the next step. Never a second prompt.
 */
import { describe, expect, it, vi } from "vitest";
import { OrreryError } from "@orrery/core";
import type {
  AgentSession,
  LiveSessionControl,
  LiveSessionDiagnostics,
  SteerOptions,
  SteerResult,
} from "@orrery/agents";
import { LiveSessions, type LiveSessionEntry } from "../src/live-sessions.js";
import { createLiveDelivery, type LiveAuditEntry } from "../src/peers/live-delivery.js";

const DIAGNOSTICS: LiveSessionDiagnostics = {
  permissionModes: [],
  turnRunning: true,
  models: [],
  commands: [],
  mcpServers: [],
  tasks: [],
  unavailable: [],
};

const ACTOR = { principalId: "casey", via: { coordinator: "thr_1", action: "act_1" } };

interface Fixture {
  session: AgentSession;
  prompt: ReturnType<typeof vi.fn>;
  steers: Array<{ text: string; options: SteerOptions | undefined }>;
  applied: LiveSessionControl[];
}

/**
 * A step's session. `steer`: the route's native steer, answering `answer` (or throwing it; a list
 * answers in turn); omitted for an ACP session. `controls`: its own live controls (Codex-like), omitted for ACP.
 */
function sessionOf(opts: {
  steer?: SteerResult | Error | SteerResult[];
  controls?: LiveSessionControl["kind"][];
  turn?: string;
}) {
  const steers: Fixture["steers"] = [];
  const applied: LiveSessionControl[] = [];
  const prompt = vi.fn();
  const session = {
    id: "sess_1",
    agentId: "worker",
    prompt,
    activeTurnId: () => opts.turn,
    ...(opts.steer
      ? {
          steer: async (text: string, options?: SteerOptions): Promise<SteerResult> => {
            steers.push({ text, options });
            if (opts.steer instanceof Error) throw opts.steer;
            if (Array.isArray(opts.steer)) return opts.steer.shift() ?? { outcome: "steered" };
            return opts.steer!;
          },
        }
      : {}),
    ...(opts.controls
      ? {
          liveControls: {
            kinds: opts.controls,
            diagnostics: async () => DIAGNOSTICS,
            apply: async (control: LiveSessionControl) => {
              applied.push(control);
              return { record: `${control.kind} applied`, delivery: "steered" as const };
            },
          },
        }
      : {}),
  } as unknown as AgentSession;
  return { session, prompt, steers, applied } satisfies Fixture;
}

/** A held step with an operator live delivery whose turn is running (`turn: false`: between turns). */
function held(fx: Fixture, opts: { turn?: boolean; limits?: { steersPerStep: number; steersPerMinute: number } } = {}) {
  const audit: LiveAuditEntry[] = [];
  const live = createLiveDelivery(
    { stepRunId: "step_1", nodeId: "work", steer: true },
    { limits: opts.limits ?? { steersPerStep: 10, steersPerMinute: 10 }, audit: (e) => audit.push(e) },
  );
  const endTurn = opts.turn === false ? undefined : live.turn(fx.session, "turn_1");
  const events: Array<{ type: string; payload: Record<string, unknown> }> = [];
  const sessions = new LiveSessions();
  const entry: LiveSessionEntry = {
    runId: "run_1",
    stepRunId: "step_1",
    session: fx.session,
    emit: async (event) => void events.push(event),
    live,
  };
  const letGo = sessions.hold(entry);
  const steer = (text: string, route: "operator" | "coordinator" | undefined = "coordinator") =>
    sessions.control("run_1", "step_1", "sess_1", { kind: "steer", text }, ACTOR, route);
  return { sessions, live, events, audit, letGo, endTurn, steer };
}

describe("LiveSessions steers through the step's live delivery (#1888)", () => {
  it("maps steered to steered, recording the approver and route but never the words", async () => {
    const fx = sessionOf({ steer: { outcome: "steered" }, controls: ["model", "steer"] });
    const h = held(fx);
    const out = await h.steer("use the staging database");
    expect(out).toEqual({ record: "guidance sent into the running turn", delivery: "steered" });
    // Through the route's native steer, framed as from a person: never its own controls, never a prompt.
    expect(fx.steers).toEqual([{ text: "use the staging database", options: { from: "person" } }]);
    expect(fx.applied).toEqual([]);
    expect(fx.prompt).not.toHaveBeenCalled();
    expect(h.events).toEqual([
      {
        type: "agent.session.controlled",
        payload: {
          stepRunId: "step_1",
          sessionId: "sess_1",
          control: "steer",
          record: "guidance sent into the running turn",
          actor: { principalId: "casey", via: { coordinator: "thr_1", action: "act_1" } },
          route: "coordinator",
        },
      },
    ]);
    expect(JSON.stringify(h.events)).not.toContain("staging");
    // The shared module audited it as an operator's, by principal and size, never the text.
    expect(h.audit).toEqual([
      expect.objectContaining({ source: "operator", principalId: "casey", outcome: "steered", bytes: 24 }),
    ]);
    expect(JSON.stringify(h.audit)).not.toContain("staging");
  });

  it("maps a steer the route could not confirm to unknown, never steered", async () => {
    const fx = sessionOf({ steer: { outcome: "unknown", reason: "the hook gives no receipt" } });
    const h = held(fx);
    expect(await h.steer("check the logs")).toEqual({
      record: "guidance sent, but the agent did not confirm the running turn took it",
      delivery: "unknown",
    });
    expect(h.events).toHaveLength(1);
  });

  it("maps the route holding it for its next prompt to next-prompt", async () => {
    const fx = sessionOf({ steer: { outcome: "next-prompt" }, controls: ["steer"] });
    const h = held(fx);
    expect(await h.steer("after this, stop")).toEqual({
      record: "guidance held for the step's next prompt",
      delivery: "next-prompt",
    });
    // The route holds it itself: nothing queued in the delivery.
    expect(h.live.takeQueued()).toEqual([]);
  });

  it("holds an ACP session for steer alone and gives its words to the step's next prompt, marked as from a person", async () => {
    const fx = sessionOf({ turn: "turn_1" });
    const h = held(fx);
    const view = await h.sessions.view("run_1", "step_1");
    expect(view).toMatchObject({
      sessionId: "sess_1",
      kinds: ["steer"],
      diagnostics: { turnRunning: true, unavailable: ["commands", "context", "mcpServers", "models", "hooks"] },
    });
    expect(await h.steer("prefer the small fix")).toEqual({
      record: "guidance held for the step's next prompt",
      delivery: "next-prompt",
    });
    // Only `steer`: the session takes no setting.
    await expect(
      h.sessions.control("run_1", "step_1", "sess_1", { kind: "model", model: "x" }, ACTOR, "coordinator"),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    // The step's next prompt takes it, once; nothing was sent as a prompt meanwhile.
    expect(fx.prompt).not.toHaveBeenCalled();
    expect(h.live.takeQueued().map((g) => g.text)).toEqual([
      "A person sent you this guidance while you work: prefer the small fix",
    ]);
    expect(h.live.takeQueued()).toEqual([]);
    await h.letGo();
    // Taken by a prompt: nothing to drop.
    expect(h.events.map((e) => e.payload.record)).toEqual(["guidance held for the step's next prompt"]);
  });

  it("drops what no prompt of the step took when it lets go, and says so: nothing carries into the next step", async () => {
    const fx = sessionOf({});
    const h = held(fx, { turn: false });
    expect((await h.sessions.view("run_1", "step_1"))?.diagnostics.turnRunning).toBe(false);
    expect((await h.steer("one more thing")).delivery).toBe("next-prompt");
    await h.letGo();
    expect(h.events.map((e) => e.payload.record)).toEqual([
      "guidance held for the step's next prompt",
      "guidance held for the step's next prompt was dropped unsent: the step let go of its session",
    ]);
    expect(h.live.takeQueued()).toEqual([]);
    // Let go: the next control finds no session here.
    expect(await h.sessions.view("run_1", "step_1")).toBeUndefined();
    await expect(h.steer("too late")).rejects.toMatchObject({ code: "RUN_STATE" });
  });

  it("logs each held message's fate with its own approver: held on the steer, dropped at let-go (2.162)", async () => {
    const fx = sessionOf({});
    const h = held(fx, { turn: false });
    const other = { principalId: "casey", via: { coordinator: "thr_1", action: "act_2" } };
    await h.steer("first");
    await h.sessions.control("run_1", "step_1", "sess_1", { kind: "steer", text: "second" }, other, "coordinator");
    await h.letGo();
    expect(h.events.map((e) => [e.payload.guidance, e.payload.actor, e.payload.route])).toEqual([
      ["held", ACTOR, "coordinator"],
      ["held", other, "coordinator"],
      ["dropped", ACTOR, "coordinator"],
      ["dropped", other, "coordinator"],
    ]);
    expect(JSON.stringify(h.events)).not.toMatch(/first|second/);
  });

  it("marks nothing held when the route keeps the words itself: Orrery cannot follow them", async () => {
    const fx = sessionOf({ steer: { outcome: "next-prompt" }, controls: ["steer"] });
    const h = held(fx);
    await h.steer("later");
    await h.letGo();
    expect(h.events).toHaveLength(1);
    expect(h.events[0]!.payload.guidance).toBeUndefined();
  });

  it("drops at let-go what a prompt took and put back unsent (a prompt.pre block)", async () => {
    const fx = sessionOf({ turn: "turn_1" });
    const h = held(fx);
    await h.steer("one");
    const taken = h.live.takeQueued();
    expect(taken).toEqual([expect.objectContaining({ actor: ACTOR, route: "coordinator" })]);
    h.live.requeue(taken);
    await h.letGo();
    expect(h.events.map((e) => e.payload.guidance)).toEqual(["held", "dropped"]);
  });

  it("refuses over the step's bounds: nothing sent, nothing logged", async () => {
    const fx = sessionOf({ steer: { outcome: "steered" } });
    const h = held(fx, { limits: { steersPerStep: 1, steersPerMinute: 10 } });
    expect((await h.steer("first")).delivery).toBe("steered");
    const out = await h.steer("second");
    expect(out.delivery).toBeUndefined();
    expect(out.refused).toEqual({ code: "PEER_LIMIT", reason: expect.stringContaining("steersPerStep") });
    expect(fx.steers).toHaveLength(1);
    expect(h.events).toHaveLength(1);
    expect(h.audit.map((a) => a.outcome)).toEqual(["steered", "refused"]);
  });

  it("bounds an ACP step's next-prompt guidance by the step's bounds: the one over is refused, unheld", async () => {
    const fx = sessionOf({ turn: "turn_1" });
    const h = held(fx, { limits: { steersPerStep: 2, steersPerMinute: 10 } });
    expect((await h.steer("one")).delivery).toBe("next-prompt");
    expect((await h.steer("two")).delivery).toBe("next-prompt");
    const out = await h.steer("three");
    expect(out.delivery).toBeUndefined();
    expect(out.refused).toEqual({ code: "PEER_LIMIT", reason: expect.stringContaining("steersPerStep") });
    // Only the two admitted wait for the next prompt; the refusal wrote nothing to the run's log.
    expect(h.live.takeQueued()).toHaveLength(2);
    expect(h.events).toHaveLength(2);
    // Taking them into the prompt does not reopen the visit's budget.
    expect((await h.steer("four")).refused).toMatchObject({ code: "PEER_LIMIT" });
  });

  it("counts steered and next-prompt outcomes of a native route together against the bounds", async () => {
    const fx = sessionOf({ steer: [{ outcome: "next-prompt" }, { outcome: "steered" }, { outcome: "unknown" }] });
    const h = held(fx, { limits: { steersPerStep: 3, steersPerMinute: 10 } });
    expect((await h.steer("a")).delivery).toBe("next-prompt");
    expect((await h.steer("b")).delivery).toBe("steered");
    expect((await h.steer("c")).delivery).toBe("unknown");
    expect((await h.steer("d")).refused).toMatchObject({ code: "PEER_LIMIT" });
    expect(fx.steers).toHaveLength(3);
    expect(h.audit.map((a) => a.outcome)).toEqual(["queued-for-checkpoint", "steered", "steered", "refused"]);
  });

  it("refuses when the route says the session can no longer take it (RUN_STATE)", async () => {
    const fx = sessionOf({ steer: new OrreryError("RUN_STATE", "the session is closed", { promptSent: false }) });
    const h = held(fx);
    const out = await h.steer("are you there");
    expect(out.refused).toMatchObject({ code: "RUN_STATE" });
    expect(h.events).toEqual([]);
  });

  it("refuses words that are only whitespace before reaching the route", async () => {
    const fx = sessionOf({ steer: { outcome: "steered" } });
    const h = held(fx);
    expect((await h.steer("   ")).refused).toMatchObject({ code: "NOT_SUPPORTED" });
    expect(fx.steers).toEqual([]);
  });

  it("passes a route failure that is not a refusal on as an error, as any control's", async () => {
    const fx = sessionOf({ steer: new OrreryError("AGENT_PROTOCOL", "no answer") });
    const h = held(fx);
    await expect(h.steer("hello")).rejects.toMatchObject({ code: "AGENT_PROTOCOL" });
    expect(h.events).toEqual([]);
  });

  it("names an unattributed principal when the control has no actor", async () => {
    const fx = sessionOf({ steer: { outcome: "steered" } });
    const h = held(fx);
    await h.sessions.control("run_1", "step_1", "sess_1", { kind: "steer", text: "go" }, undefined);
    expect(h.audit[0]).toMatchObject({ principalId: "unattributed" });
  });

  it("keeps a session's own controls for everything but steer", async () => {
    const fx = sessionOf({ steer: { outcome: "steered" }, controls: ["model", "steer"] });
    const h = held(fx);
    expect(
      await h.sessions.control("run_1", "step_1", "sess_1", { kind: "model", model: "gpt-5" }, ACTOR, "operator"),
    ).toEqual({ record: "model applied" });
    expect(fx.applied).toEqual([{ kind: "model", model: "gpt-5" }]);
  });

  it("holds nothing for a session with no controls and no live delivery", async () => {
    const fx = sessionOf({});
    const sessions = new LiveSessions();
    const letGo = sessions.hold({
      runId: "run_1",
      stepRunId: "step_1",
      session: fx.session,
      emit: async () => undefined,
    });
    expect(await sessions.view("run_1", "step_1")).toBeUndefined();
    await letGo();
  });
});
