/**
 * The app relay, the app's side (#1903, part 2): `CoordinatorRelayClient` against a stand-in remote
 * daemon (its socket) and a stand-in bundled daemon. Every check the file comment of
 * `src/main/coordinator-relay.ts` promises, including the start that the person approves in the app.
 * Synthetic credentials only.
 */
import { randomUUID } from "node:crypto";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { z } from "zod";
import {
  COORDINATOR_RELAY_CALL,
  COORDINATOR_RELAY_START,
  relayIdFor,
  relayStartKey,
  type ProtocolError,
} from "@orrery/protocol";
import { DaemonClientError } from "../src/client/daemon-client.js";
import type { SocketHandlers } from "../src/client/subscription.js";
import {
  CoordinatorRelayClient,
  relayName,
  relayStartDeadline,
  RELAY_PROMPTS_MAX,
  RELAY_START_INPUTS_MAX_CHARS,
  RELAY_START_INPUTS_MAX_LINES,
  RELAY_START_WINDOW_MS,
  RELAY_REFUSED,
  RELAY_UNREACHABLE,
  type CoordinatorRelayDeps,
  type RelayLocal,
  type RelayRemote,
  relayStartSnapshot,
  type RelayStartPrompt,
  type RelayStartReview,
} from "../src/main/coordinator-relay.js";

const REMOTE = { workspaceId: "0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b", instanceId: randomUUID() };
const LOCAL = { workspaceId: "5c1d2e3f-4a5b-4c6d-8e7f-9a0b1c2d3e4f", instanceId: randomUUID() };
const RELAY = relayIdFor(LOCAL.workspaceId);
const PRINCIPAL = `coordinator-${REMOTE.workspaceId}`;
const THREAD = "thr_01JF0000000000000000000000";
const ACTION = "act_01JF0000000000000000000001";
const COMMAND = {
  workflowId: "build",
  vars: { branch: "main" },
  workflowVersion: "1",
  expectedWorkflowRevision: "rev-1",
  expectedConfigGeneration: "gen-1",
};
const RECEIPT = { operationId: "op-1", admissionId: "adm-1", state: "accepted", runId: "run-1" };

type Frame = { kind: string; id: number; method: string; params: Record<string, unknown> };

const relays: CoordinatorRelayClient[] = [];
afterEach(async () => {
  for (const relay of relays.splice(0)) await relay.close();
  vi.useRealTimers();
});

/** The remote daemon: one socket at a time; answers the offer, results and probes unless told not to. */
function remoteSide(options: { offer?: unknown; methods?: string[]; identity?: typeof REMOTE } = {}) {
  const sent: Frame[] = [];
  const state = { handlers: undefined as SocketHandlers | undefined, opened: 0, closed: 0, silent: false, open: true };
  const answer = (frame: Frame, ok: boolean, payload: unknown) =>
    state.handlers?.onMessage(
      JSON.stringify(
        ok
          ? { kind: "response", id: frame.id, ok: true, result: payload }
          : { kind: "response", id: frame.id, ok: false, error: payload },
      ),
    );
  const client: RelayRemote["client"] = {
    hello: async () =>
      ({
        identity: options.identity ?? REMOTE,
        methods: options.methods ?? ["hello", "coordinator.relay.offer", "coordinator.relay.result"],
      }) as never,
    call: async () => {
      throw new Error("nothing is called on the remote over HTTP");
    },
    openSocket: (handlers) => {
      state.handlers = handlers;
      state.opened += 1;
      queueMicrotask(() => (state.open ? handlers.onOpen() : handlers.onClose(1006)));
      return {
        send: (text) => {
          const frame = JSON.parse(text) as Frame;
          sent.push(frame);
          if (state.silent) return;
          queueMicrotask(() => {
            if (frame.method === "coordinator.relay.offer")
              return "withdraw" in frame.params
                ? answer(frame, true, { relay: null })
                : answer(frame, true, options.offer ?? { relay: { daemon: RELAY, principalId: PRINCIPAL } });
            if (frame.method === "coordinator.relay.result") return answer(frame, true, { accepted: true });
            if (frame.method === "unsubscribe")
              return answer(frame, false, { code: "PROTOCOL_MESSAGE", message: "no such subscription" });
          });
        },
        close: () => {
          state.closed += 1;
        },
      };
    },
  };
  const push = (params: unknown) =>
    state.handlers?.onMessage(JSON.stringify({ kind: "notification", method: COORDINATOR_RELAY_CALL, params }));
  const results = () => sent.filter((f) => f.method === "coordinator.relay.result").map((f) => f.params);
  return { client, sent, state, push, results };
}

/** The bundled daemon: the app's own client, and the relay credential's. */
function localSide(
  options: { methods?: string[]; admitFields?: string[]; find?: unknown; admit?: (params: unknown) => unknown } = {},
) {
  const calls: { method: string; params: unknown }[] = [];
  const forwarded: { token: string; method: string; params: unknown }[] = [];
  const forward = { fail: undefined as Error | undefined };
  const client: RelayLocal["client"] = {
    hello: async () =>
      ({
        identity: LOCAL,
        methods: options.methods ?? ["coordinator.relay.credential", "runs.admit", "admissions.find"],
        admitFields: options.admitFields ?? ["coordinator"],
      }) as never,
    call: async <R>(method: string, params: unknown, schema: z.ZodType<R>): Promise<R> => {
      calls.push({ method, params });
      const answer = (() => {
        if (method === "coordinator.relay.credential")
          return "revoke" in (params as object)
            ? { revoked: true }
            : {
                issued: {
                  token: "relay-token",
                  credentialId: "cred-relay",
                  principalId: PRINCIPAL,
                  expiresAt: new Date(Date.now() + 3600_000).toISOString(),
                },
              };
        if (method === "admissions.find") return options.find ?? { state: "absent" };
        if (method === "runs.admit") return options.admit ? options.admit(params) : RECEIPT;
        throw new Error(`unexpected ${method}`);
      })();
      return schema.parse(answer);
    },
  };
  const local: RelayLocal = {
    url: "http://127.0.0.1:7000",
    client,
    withToken: (token) => ({
      hello: async () => {
        throw new Error("never");
      },
      call: async <R>(method: string, params: unknown, schema: z.ZodType<R>): Promise<R> => {
        forwarded.push({ token, method, params });
        if (forward.fail) throw forward.fail;
        return schema.parse({ rows: [] });
      },
    }),
  };
  return { local, calls, forwarded, forward };
}

function relayFor(
  r: ReturnType<typeof remoteSide>,
  l: ReturnType<typeof localSide>,
  overrides: Partial<CoordinatorRelayDeps> & {
    on?: { value: boolean };
    /** A boolean is the person's Start (approving what was shown) or Deny. */
    confirm?: (p: RelayStartPrompt, s: AbortSignal) => Promise<boolean | RelayStartReview>;
    window?: { live: boolean };
  } = {},
) {
  const window = overrides.window ?? { live: true };
  const on = overrides.on ?? { value: true };
  const world = { epoch: 1, local: l.local as RelayLocal | undefined, remote: true };
  const dropped: string[] = [];
  const prompts: RelayStartPrompt[] = [];
  const relay = new CoordinatorRelayClient({
    remote: () =>
      world.remote ? { epoch: world.epoch, identity: REMOTE, name: "build-box", client: r.client } : undefined,
    local: () => world.local,
    isOn: (workspaceId) => on.value && workspaceId === REMOTE.workspaceId,
    computerName: "Casey's <b>laptop</b>",
    canAsk: () => window.live,
    confirmStart: async (prompt, signal) => {
      prompts.push(prompt);
      const answer = overrides.confirm ? await overrides.confirm(prompt, signal) : true;
      if (typeof answer !== "boolean") return answer;
      return answer ? { decision: "approved", snapshot: prompt.snapshot } : { decision: "denied" };
    },
    dropped: (message) => dropped.push(message),
    retryMs: 60_000,
    ...overrides,
  });
  relays.push(relay);
  return { relay, world, on, dropped, prompts, window };
}

async function live(r: ReturnType<typeof remoteSide>, l: ReturnType<typeof localSide>, overrides = {}) {
  const t = relayFor(r, l, overrides);
  t.relay.refresh();
  await vi.waitFor(() => expect(t.relay.state.state).toBe("live"));
  return t;
}

function startCall(overrides: Record<string, unknown> = {}) {
  return {
    relay: RELAY,
    call: randomUUID(),
    method: COORDINATOR_RELAY_START,
    params: {
      coordinator: { workspaceId: REMOTE.workspaceId, threadId: THREAD, actionId: ACTION },
      target: LOCAL,
      command: COMMAND,
      expiresAt: new Date(Date.now() + 60_000).toISOString(),
      ...overrides,
    },
  };
}

describe("the relay's name", () => {
  it("is plain words the remote's coordinator accepts as a label", () => {
    expect(relayName("Casey's <b>laptop</b>")).toBe("Casey-s -b-laptop-b-");
    expect(relayName("studio-mac 2")).toBe("studio-mac 2");
    expect(relayName("<<>>")).toBe("This computer");
    expect(relayName("x".repeat(100))).toHaveLength(64);
  });
});

describe("offering the relay (#1903)", () => {
  it("does nothing while the switch is off, or without a remote or this computer's daemon", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = relayFor(r, l, { on: { value: false } });
    t.relay.refresh();
    t.world.remote = false;
    t.on.value = true;
    t.relay.refresh();
    t.world.remote = true;
    t.world.local = undefined;
    t.relay.refresh();
    await Promise.resolve();
    expect(r.state.opened).toBe(0);
    expect(l.calls).toEqual([]);
    expect(t.relay.state).toEqual({ state: "off" });
  });

  it("issues the relay's credential for the remote's verified workspace, then offers this store", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l);
    expect(l.calls[0]).toEqual({ method: "coordinator.relay.credential", params: { coordinator: REMOTE.workspaceId } });
    expect(r.sent[0]).toMatchObject({
      method: "coordinator.relay.offer",
      params: { target: LOCAL, name: "Casey-s -b-laptop-b-" },
    });
    expect(t.relay.state).toEqual({ state: "live", remote: "build-box", relay: RELAY });
  });

  it.each([
    ["the remote answers as another workspace", { identity: { ...REMOTE, instanceId: randomUUID() } }, {}],
    ["the remote does not offer the relay", { methods: ["hello"] }, {}],
    ["the bundled daemon does not issue relay credentials", {}, { methods: [] }],
    ["the offer names another principal", { offer: { relay: { daemon: RELAY, principalId: "coordinator-x" } } }, {}],
    ["the offer names another relay", { offer: { relay: { daemon: "app-000000000000", principalId: PRINCIPAL } } }, {}],
    ["the offer is refused", { offer: { relay: null } }, {}],
  ])("fails closed when %s, and lets go of what it made", async (_why, remote, local) => {
    const r = remoteSide(remote);
    const l = localSide(local);
    const t = relayFor(r, l);
    t.relay.refresh();
    await vi.waitFor(() => expect(t.relay.state.state).toBe("failed"));
    expect(r.state.closed).toBe(r.state.opened);
    const issued = l.calls.filter((c) => c.method === "coordinator.relay.credential");
    // Every credential issued is revoked again.
    expect(issued.filter((c) => "revoke" in (c.params as object)).length).toBe(
      issued.filter((c) => "coordinator" in (c.params as object)).length,
    );
    expect(t.dropped).toEqual([]);
  });

  it("fails when the connection does not open, and when the bundled daemon has no identity", async () => {
    const r = remoteSide();
    r.state.open = false;
    const t = relayFor(r, localSide());
    t.relay.refresh();
    await vi.waitFor(() => expect(t.relay.state).toMatchObject({ state: "failed" }));
    const l = localSide();
    l.local.client.hello = async () => ({ methods: ["coordinator.relay.credential"] }) as never;
    const u = relayFor(remoteSide(), l);
    u.relay.refresh();
    await vi.waitFor(() => expect(u.relay.state).toMatchObject({ state: "failed" }));
    const m = localSide();
    m.local.client.call = async () => {
      throw new DaemonClientError({ code: "AUTH_FORBIDDEN", message: "no" });
    };
    const v = relayFor(remoteSide(), m);
    v.relay.refresh();
    await vi.waitFor(() =>
      expect(v.relay.state).toMatchObject({ state: "failed", problem: "it answered AUTH_FORBIDDEN" }),
    );
  });

  it("fails when the connection neither opens nor closes in time", async () => {
    const r = remoteSide();
    r.client.openSocket = () => ({ send: () => {}, close: () => {} });
    const l = localSide();
    const t = relayFor(r, l, { answerMs: 20 });
    t.relay.refresh();
    await vi.waitFor(() =>
      expect(t.relay.state).toMatchObject({
        state: "failed",
        problem: "the remote daemon's connection did not open in time",
      }),
    );
    await vi.waitFor(() => expect(l.calls.at(-1)?.params).toEqual({ revoke: "cred-relay" }));
  });

  it("withdraws, closes and revokes when the switch goes off, focus moves, or the app closes", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l);
    t.on.value = false;
    t.relay.refresh();
    expect(r.sent.at(-1)).toMatchObject({ method: "coordinator.relay.offer", params: { withdraw: true } });
    expect(r.state.closed).toBe(1);
    await vi.waitFor(() =>
      expect(l.calls.at(-1)).toEqual({ method: "coordinator.relay.credential", params: { revoke: "cred-relay" } }),
    );
    expect(t.relay.state).toEqual({ state: "off" });
    expect(t.dropped).toEqual([]);
    // On again, then focus moves: the old relay ends and a new one starts for the new epoch.
    t.on.value = true;
    t.relay.refresh();
    await vi.waitFor(() => expect(t.relay.state.state).toBe("live"));
    t.world.epoch = 2;
    t.relay.refresh();
    await vi.waitFor(() => expect(r.state.opened).toBe(3));
    await vi.waitFor(() => expect(t.relay.state.state).toBe("live"));
    await t.relay.close();
    expect(r.state.closed).toBe(3);
    t.relay.refresh();
    expect(r.state.opened).toBe(3);
  });
});

describe("relayed reads (#1903)", () => {
  it("forwards an allowlisted read with the relay's credential only, and answers with its result", async () => {
    const r = remoteSide();
    const l = localSide();
    await live(r, l);
    const call = randomUUID();
    r.push({ relay: RELAY, call, method: "operator.page", params: { target: LOCAL, collection: "runs" } });
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(l.forwarded).toEqual([
      { token: "relay-token", method: "operator.page", params: { target: LOCAL, collection: "runs" } },
    ]);
    expect(r.results()[0]).toEqual({ relay: RELAY, call, outcome: "ok", result: { rows: [] } });
  });

  it("refuses, in the app, another method, another target, another relay, and a call it cannot read", async () => {
    const r = remoteSide();
    const l = localSide();
    await live(r, l);
    r.push({ relay: RELAY, call: randomUUID(), method: "runs.start", params: { workflowId: "x" } });
    r.push({
      relay: RELAY,
      call: randomUUID(),
      method: "operator.page",
      params: { target: { ...LOCAL, instanceId: randomUUID() } },
    });
    r.push({ relay: "app-000000000000", call: randomUUID(), method: "operator.page", params: {} });
    r.push({ relay: RELAY, call: randomUUID(), method: COORDINATOR_RELAY_START, params: { workflowId: "x" } });
    r.push({ nothing: true });
    r.state.handlers?.onMessage("not json");
    r.state.handlers?.onMessage(JSON.stringify({ kind: "notification", method: "run.changed", params: {} }));
    r.state.handlers?.onMessage(JSON.stringify({ kind: "response", id: 999, ok: true, result: {} }));
    await vi.waitFor(() => expect(r.results()).toHaveLength(4));
    for (const result of r.results())
      expect(result).toMatchObject({ outcome: "error", error: { code: RELAY_REFUSED } });
    expect(l.forwarded).toEqual([]);
  });

  it("answers the bundled daemon's refusal by its code, and a daemon that does not answer as unreachable", async () => {
    const r = remoteSide();
    const l = localSide();
    await live(r, l);
    l.forward.fail = new DaemonClientError({ code: "AUTH_INVALID", message: "revoked" });
    r.push({ relay: RELAY, call: randomUUID(), method: "hello", params: {} });
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    l.forward.fail = new Error("ECONNREFUSED");
    r.push({ relay: RELAY, call: randomUUID(), method: "hello", params: {} });
    await vi.waitFor(() => expect(r.results()).toHaveLength(2));
    expect(r.results().map((x) => (x.error as ProtocolError).code)).toEqual(["AUTH_INVALID", RELAY_UNREACHABLE]);
  });

  it("answers unreachable when this computer's daemon is not running, then drops and says so", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l);
    t.world.local = undefined;
    r.push({ relay: RELAY, call: randomUUID(), method: "hello", params: {} });
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]).toMatchObject({ outcome: "error", error: { code: RELAY_UNREACHABLE } });
    expect(l.forwarded).toEqual([]);
    t.relay.refresh();
    expect(t.dropped).toEqual(["The coordinator relay to build-box dropped: this computer's daemon stopped."]);
    // Nothing to relay to now; it starts again when this computer's daemon is back.
    expect(t.relay.state).toEqual({ state: "off" });
    t.world.local = l.local;
    t.relay.refresh();
    await vi.waitFor(() => expect(t.relay.state.state).toBe("live"));
  });

  it("refuses while the switch is off, before the relay was withdrawn", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l);
    t.on.value = false;
    r.push({ relay: RELAY, call: randomUUID(), method: "hello", params: {} });
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]).toMatchObject({ outcome: "error", error: { code: RELAY_REFUSED } });
    expect(l.forwarded).toEqual([]);
  });
});

describe("a relay that drops (#1903)", () => {
  it("says so once when its connection closes, and tries again", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l);
    r.state.handlers?.onClose(1006);
    expect(t.dropped).toEqual([
      "The coordinator relay to build-box dropped: the connection to the remote daemon closed.",
    ]);
    await vi.waitFor(() => expect(l.calls.at(-1)?.params).toEqual({ revoke: "cred-relay" }));
    await vi.advanceTimersByTimeAsync(60_000);
    await vi.waitFor(() => expect(t.relay.state.state).toBe("live"));
    expect(r.state.opened).toBe(2);
  });

  it("drops a connection that stops answering", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l, { idleMs: 1000, answerMs: 1000 });
    // An answered probe keeps it.
    await vi.advanceTimersByTimeAsync(1500);
    expect(t.dropped).toEqual([]);
    r.state.silent = true;
    await vi.advanceTimersByTimeAsync(5000);
    expect(t.dropped).toEqual(["The coordinator relay to build-box dropped: the remote daemon stopped answering."]);
  });
});

describe("a relayed start (#1903, part 2: the app starts it with its own key)", () => {
  it("asks the person with every detail, then admits it with the app's own credential, the action's key and who asked", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l);
    const start = startCall();
    r.push(start);
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(t.prompts).toEqual([
      {
        remote: { name: "build-box", workspaceId: REMOTE.workspaceId },
        thread: THREAD,
        action: ACTION,
        workflowId: "build",
        workflowVersion: "1",
        revision: "rev-1",
        configGeneration: "gen-1",
        inputs: JSON.stringify({ branch: "main" }, null, 2),
        expiresAt: start.params.expiresAt,
        snapshot: expect.stringMatching(/^[0-9a-f]{64}$/),
      },
    ]);
    const key = relayStartKey(RELAY, ACTION);
    expect(l.calls.filter((c) => c.method !== "coordinator.relay.credential")).toEqual([
      { method: "admissions.find", params: { idempotencyKey: key } },
      {
        method: "runs.admit",
        params: {
          ...COMMAND,
          idempotencyKey: key,
          coordinator: { workspaceId: REMOTE.workspaceId, threadId: THREAD, actionId: ACTION },
        },
      },
    ]);
    // Never with the relay's credential.
    expect(l.forwarded).toEqual([]);
    expect(r.results()[0]).toEqual({
      relay: RELAY,
      call: start.call,
      outcome: "ok",
      result: { decision: "started", replayed: false, admission: RECEIPT },
    });
  });

  it("names a linked Request and work item in the prompt", async () => {
    const r = remoteSide();
    const t = await live(r, localSide());
    r.push(startCall({ command: { ...COMMAND, requestId: "req-1", workItemId: "wi-1" } }));
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(t.prompts[0]).toMatchObject({ requestId: "req-1", workItemId: "wi-1" });
  });

  it("starts nothing when the person denies it, or the prompt fails", async () => {
    const r = remoteSide();
    const l = localSide();
    const answers = [false, "throw"];
    await live(r, l, {
      confirm: async () => {
        const next = answers.shift();
        if (next === "throw") throw new Error("dialog failed");
        return next as boolean;
      },
    });
    r.push(startCall());
    r.push(startCall());
    await vi.waitFor(() => expect(r.results()).toHaveLength(2));
    expect(r.results().map((x) => x.result)).toEqual([{ decision: "denied" }, { decision: "denied" }]);
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });

  it("answers expired when nobody decides in time, and closes the prompt", async () => {
    const r = remoteSide();
    const l = localSide();
    let aborted = false;
    // The relay's clock stands still, so a slow runner cannot use up the 50 ms before it asks.
    const now = Date.now();
    await live(r, l, {
      now: () => now,
      confirm: (_p: RelayStartPrompt, signal: AbortSignal) =>
        new Promise<boolean>((resolve) =>
          signal.addEventListener("abort", () => {
            aborted = true;
            resolve(true);
          }),
        ),
    });
    r.push(startCall({ expiresAt: new Date(now + 50).toISOString() }));
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    // The answer and the prompt's close have a timer each, due together.
    await vi.waitFor(() => expect(aborted).toBe(true));
    expect(r.results()[0]!.result).toEqual({ decision: "expired" });
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
    // Already past: never asked.
    r.push(startCall({ expiresAt: new Date(now - 1).toISOString() }));
    await vi.waitFor(() => expect(r.results()).toHaveLength(2));
    expect(r.results()[1]!.result).toEqual({ decision: "expired" });
  });

  it("answers expired when the deadline passes while the person decides", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l, {
      confirm: () => new Promise<boolean>((resolve) => setTimeout(() => resolve(true), 80)),
    });
    let now = Date.now();
    t.relay["deps"].now = () => now;
    r.push(startCall({ expiresAt: new Date(now + 60_000).toISOString() }));
    now += 120_000;
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]!.result).toEqual({ decision: "expired" });
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });

  it.each([
    [
      "another coordinator",
      { coordinator: { workspaceId: randomUUID(), threadId: THREAD, actionId: ACTION } },
      {},
      "another-coordinator",
    ],
    ["another store", { target: { ...LOCAL, instanceId: randomUUID() } }, {}, "another-store"],
    ["a daemon that records no coordinator", {}, { admitFields: [] }, "attribution-unsupported"],
  ])("refuses a start for %s without asking", async (_why, overrides, local, code) => {
    const r = remoteSide();
    const l = localSide(local);
    const t = await live(r, l);
    r.push(startCall(overrides));
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]!.result).toEqual({ decision: "refused", code });
    expect(t.prompts).toEqual([]);
  });

  it("refuses a start when the switch went off, or this computer's daemon stopped, while the person decided", async () => {
    const r = remoteSide();
    const l = localSide();
    let switchOff: () => void = () => undefined;
    const t = await live(r, l, {
      confirm: async () => {
        switchOff();
        return true;
      },
    });
    switchOff = () => (t.on.value = false);
    r.push(startCall());
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]!.result).toEqual({ decision: "refused", code: "relay-switched-off" });
    t.on.value = true;
    switchOff = () => (t.world.local = undefined);
    r.push(startCall());
    await vi.waitFor(() => expect(r.results()).toHaveLength(2));
    expect(r.results()[1]!.result).toEqual({ decision: "refused", code: "computer-daemon-stopped" });
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });

  it("answers what the action's key already admitted without asking, and unknown while it is in progress", async () => {
    const r = remoteSide();
    const done = localSide({
      find: {
        state: "resolved",
        operationId: "op-1",
        replayed: true,
        result: { state: "accepted", admissionId: "adm-1", runId: "run-1" },
      },
    });
    const t = await live(r, done);
    r.push(startCall());
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]!.result).toEqual({ decision: "started", replayed: true, admission: RECEIPT });
    expect(t.prompts).toEqual([]);
    for (const find of [
      { state: "in-progress", operationId: "op-1", recovery: "inspect-or-retry" },
      { state: "resolved", operationId: "op-1", replayed: true, result: { state: "fenced" } },
    ]) {
      const s = remoteSide();
      await live(s, localSide({ find }));
      s.push(startCall());
      await vi.waitFor(() => expect(s.results()).toHaveLength(1));
      expect(s.results()[0]!.result).toEqual({ decision: "unknown" });
    }
    const unreadable = localSide();
    const call = unreadable.local.client.call.bind(unreadable.local.client);
    unreadable.local.client.call = async (method, params, schema) => {
      if (method === "admissions.find") throw new Error("down");
      return call(method, params, schema);
    };
    const u = remoteSide();
    await live(u, unreadable);
    u.push(startCall());
    await vi.waitFor(() => expect(u.results()).toHaveLength(1));
    expect(u.results()[0]!.result).toEqual({ decision: "refused", code: "computer-daemon-unreadable" });
  });

  it("answers the bundled daemon's refusal of the admission, and unknown when its answer is lost", async () => {
    const r = remoteSide();
    await live(
      r,
      localSide({
        admit: () => {
          throw new DaemonClientError({ code: "WORKFLOW_NOT_FOUND", message: "no build" });
        },
      }),
    );
    r.push(startCall());
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]).toMatchObject({ outcome: "error", error: { code: "WORKFLOW_NOT_FOUND" } });
    const s = remoteSide();
    await live(
      s,
      localSide({
        admit: () => {
          throw new Error("socket hang up");
        },
      }),
    );
    s.push(startCall());
    await vi.waitFor(() => expect(s.results()).toHaveLength(1));
    expect(s.results()[0]!.result).toEqual({ decision: "unknown" });
  });

  it("asks one at a time, and refuses more than a few waiting", async () => {
    const r = remoteSide();
    const l = localSide();
    const gates: (() => void)[] = [];
    let open = 0;
    let most = 0;
    await live(r, l, {
      confirm: () =>
        new Promise<boolean>((resolve) => {
          open += 1;
          most = Math.max(most, open);
          gates.push(() => {
            open -= 1;
            resolve(false);
          });
        }),
    });
    for (let i = 0; i < RELAY_PROMPTS_MAX + 1; i++) r.push(startCall());
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]!.result).toEqual({ decision: "refused", code: "too-many-waiting" });
    while (r.results().length < RELAY_PROMPTS_MAX + 1) {
      await vi.waitFor(() => expect(gates.length).toBeGreaterThan(0));
      gates.shift()!();
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    expect(most).toBe(1);
  });

  it("closes an open prompt when the relay ends, and starts nothing", async () => {
    const r = remoteSide();
    const l = localSide();
    let aborted = false;
    const t = await live(r, l, {
      confirm: (_p: RelayStartPrompt, signal: AbortSignal) =>
        new Promise<boolean>((resolve) =>
          signal.addEventListener("abort", () => {
            aborted = true;
            resolve(true);
          }),
        ),
    });
    r.push(startCall());
    await vi.waitFor(() => expect(t.prompts).toHaveLength(1));
    t.on.value = false;
    t.relay.refresh();
    await vi.waitFor(() => expect(aborted).toBe(true));
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });
});

describe("a relayed start the person cannot see whole (#1903, review: never cut, refused)", () => {
  it.each([
    ["inputs longer than the prompt shows", { vars: { notes: "x".repeat(RELAY_START_INPUTS_MAX_CHARS) } }],
    [
      "inputs on more lines than the prompt shows",
      { vars: Object.fromEntries(Array.from({ length: RELAY_START_INPUTS_MAX_LINES }, (_, i) => [`v${i}`, i])) },
    ],
    ["inputs that reorder what is shown", { vars: { branch: "main\u202e;tsil-ot-hsup" } }],
    ["a workflow id longer than a line", { workflowId: "w".repeat(201) }],
    ["a revision on two lines", { expectedWorkflowRevision: "rev-1\nInputs: {}" }],
  ])("refuses %s before asking, and it never reaches admission", async (_why, change) => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l);
    r.push(startCall({ command: { ...COMMAND, ...change } }));
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]!.result).toEqual({ decision: "refused", code: "too-large-to-review" });
    expect(t.prompts).toEqual([]);
    // Nothing looked up and nothing admitted, with any credential.
    expect(l.calls.map((c) => c.method).filter((m) => m !== "coordinator.relay.credential")).toEqual([]);
    expect(l.forwarded).toEqual([]);
  });

  it("asks for inputs that just fit, and shows them whole", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l);
    const vars = { notes: "y".repeat(RELAY_START_INPUTS_MAX_CHARS - 20) };
    r.push(startCall({ command: { ...COMMAND, vars } }));
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(t.prompts[0]!.inputs).toBe(JSON.stringify(vars, null, 2));
    expect(r.results()[0]!.result).toMatchObject({ decision: "started" });
    expect(l.calls.find((c) => c.method === "runs.admit")!.params).toMatchObject({ vars });
  });
});

describe("the app's own deadline for a relayed start (#1903, review)", () => {
  it("is the remote's, capped at the protocol's window from receipt; unreadable is none", () => {
    const at = Date.parse("2026-12-12T10:00:00.000Z");
    expect(relayStartDeadline("2026-12-12T10:01:00.000Z", at)).toBe(at + 60_000);
    expect(relayStartDeadline("2099-01-01T00:00:00.000Z", at)).toBe(at + RELAY_START_WINDOW_MS);
    expect(relayStartDeadline("2026-12-12T09:00:00.000Z", at)).toBe(at - 3600_000);
    expect(relayStartDeadline("not a time", at)).toBeUndefined();
  });

  it("shows a far-future expiry as the app's own, and closes the prompt then: no start", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const r = remoteSide();
    const l = localSide();
    let abortedAt: number | undefined;
    const t = await live(r, l, {
      // A prompt that answers Start late, whatever it is told.
      confirm: (_p: RelayStartPrompt, signal: AbortSignal) =>
        new Promise<boolean>((resolve) => {
          signal.addEventListener("abort", () => (abortedAt = Date.now()));
          setTimeout(() => resolve(true), RELAY_START_WINDOW_MS + 5_000);
        }),
    });
    const receivedAt = Date.now();
    r.push(startCall({ expiresAt: "2099-01-01T00:00:00.000Z" }));
    await vi.waitFor(() => expect(t.prompts).toHaveLength(1));
    const shown = Date.parse(t.prompts[0]!.expiresAt);
    expect(shown).toBeGreaterThanOrEqual(receivedAt + RELAY_START_WINDOW_MS);
    expect(shown).toBeLessThan(receivedAt + RELAY_START_WINDOW_MS + 1_000);
    await vi.advanceTimersByTimeAsync(RELAY_START_WINDOW_MS + 1_000);
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(abortedAt).toBeDefined();
    expect(abortedAt!).toBeLessThanOrEqual(shown + 50);
    expect(r.results()[0]!.result).toEqual({ decision: "expired" });
    await vi.advanceTimersByTimeAsync(10_000);
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });

  it("never admits an approval that comes after the app's deadline, even with the remote's far ahead", async () => {
    const r = remoteSide();
    const l = localSide();
    let now = Date.now();
    const t = await live(r, l, {
      confirm: async () => {
        // The person approves just after the app's window: the remote's expiry is still a day away.
        now += RELAY_START_WINDOW_MS + 1;
        return true;
      },
    });
    t.relay["deps"].now = () => now;
    r.push(startCall({ expiresAt: new Date(now + 86_400_000).toISOString() }));
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(t.prompts).toHaveLength(1);
    expect(r.results()[0]!.result).toEqual({ decision: "expired" });
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });

  it("answers a past expiry expired without asking, and refuses a malformed one unread", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l);
    r.push(startCall({ expiresAt: "2000-01-01T00:00:00.000Z" }));
    r.push(startCall({ expiresAt: "tomorrow" }));
    r.push(startCall({ expiresAt: 4102444800000 }));
    await vi.waitFor(() => expect(r.results()).toHaveLength(3));
    expect(r.results()[0]!.result).toEqual({ decision: "expired" });
    for (const malformed of r.results().slice(1))
      expect(malformed).toMatchObject({ outcome: "error", error: { code: RELAY_REFUSED } });
    expect(t.prompts).toEqual([]);
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });

  it("answers a request still waiting its turn expired at its deadline, and never shows it", async () => {
    const r = remoteSide();
    const l = localSide();
    let release: (() => void) | undefined;
    const t = await live(r, l, {
      confirm: () => new Promise<boolean>((resolve) => (release = () => resolve(false))),
    });
    r.push(startCall());
    await vi.waitFor(() => expect(t.prompts).toHaveLength(1));
    r.push(startCall({ expiresAt: new Date(Date.now() + 50).toISOString() }));
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]!.result).toEqual({ decision: "expired" });
    release!();
    await vi.waitFor(() => expect(r.results()).toHaveLength(2));
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(t.prompts).toHaveLength(1);
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });
});

describe("a relayed start with no live window to ask in (#1903, review round 2)", () => {
  it("is refused no-window before anything is shown, and never admitted", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l, { window: { live: false } });
    r.push(startCall());
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]!.result).toEqual({ decision: "refused", code: "no-window" });
    expect(t.prompts).toEqual([]);
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });

  it("is refused no-window when the window goes while the request waits its turn: never shown", async () => {
    const r = remoteSide();
    const l = localSide();
    let release: (() => void) | undefined;
    const t = await live(r, l, {
      confirm: () => new Promise<boolean>((resolve) => (release = () => resolve(false))),
    });
    r.push(startCall());
    await vi.waitFor(() => expect(t.prompts).toHaveLength(1));
    r.push(startCall());
    await new Promise((resolve) => setTimeout(resolve, 10));
    // The window closes under the first prompt (which the review then answers denied).
    t.window.live = false;
    release!();
    await vi.waitFor(() => expect(r.results()).toHaveLength(2));
    expect(r.results().map((x) => x.result)).toEqual([
      { decision: "denied" },
      { decision: "refused", code: "no-window" },
    ]);
    expect(t.prompts).toHaveLength(1);
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });

  it("is refused no-window when the review itself finds no window", async () => {
    const r = remoteSide();
    const l = localSide();
    await live(r, l, { confirm: async () => ({ decision: "no-window" }) });
    r.push(startCall());
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]!.result).toEqual({ decision: "refused", code: "no-window" });
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });
});

describe("an approval is bound to the snapshot it showed (#1903, review round 2)", () => {
  it("names a hash of what is shown and of the exact admission sent", async () => {
    const r = remoteSide();
    const l = localSide();
    const t = await live(r, l);
    r.push(startCall());
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    const { snapshot, ...shown } = t.prompts[0]!;
    const admitted = l.calls.find((c) => c.method === "runs.admit")!.params;
    expect(snapshot).toMatch(/^[0-9a-f]{64}$/);
    expect(relayStartSnapshot(shown, JSON.stringify(admitted))).toBe(snapshot);
    // Anything else shown, or admitted, is another snapshot.
    expect(relayStartSnapshot({ ...shown, inputs: "{}" }, JSON.stringify(admitted))).not.toBe(snapshot);
    expect(relayStartSnapshot(shown, JSON.stringify({ ...(admitted as object), vars: {} }))).not.toBe(snapshot);
    expect(r.results()[0]!.result).toMatchObject({ decision: "started" });
  });

  it.each([
    ["another request's snapshot", { decision: "approved", snapshot: "0".repeat(64) }],
    ["no snapshot", { decision: "approved" }],
  ])("refuses an approval naming %s, and admits nothing", async (_why, review) => {
    const r = remoteSide();
    const l = localSide();
    await live(r, l, { confirm: async () => review as RelayStartReview });
    r.push(startCall());
    await vi.waitFor(() => expect(r.results()).toHaveLength(1));
    expect(r.results()[0]!.result).toEqual({ decision: "refused", code: "not-what-was-shown" });
    expect(l.calls.map((c) => c.method)).not.toContain("runs.admit");
  });
});
