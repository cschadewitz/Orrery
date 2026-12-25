/**
 * Feedback triggers on the app bridge (#1852): the preload sends each method on its own channel
 * with the params unchanged, the main process handles each, and `DaemonClient` parses each answer
 * against the protocol's schema. Executes the real preload with synthetic IPC, the way
 * `memory-review-preload.test.ts` does.
 */
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { describe, expect, it, vi } from "vitest";
import { TRIGGERS_GET_METHOD, TRIGGERS_LIST_METHOD, TRIGGERS_SET_ENABLED_METHOD } from "@orrery/protocol";
import type { OrreryBridge } from "../src/bridge.js";
import type {
  IntakeGetResult,
  IntakeListResult,
  TriggersGetResult,
  TriggersListResult,
  TriggersSetEnabledResult,
  TriggersSettleEffectResult,
} from "@orrery/protocol";
import { DaemonClient, DaemonClientError } from "../src/client/daemon-client.js";
import { TRIGGERS_BINDING_STALE, triggersBindingHandlers } from "../src/main/triggers-binding.js";

function preload() {
  let bridge: OrreryBridge | undefined;
  const invoke = vi.fn<(channel: string, params?: unknown) => Promise<unknown>>();
  const electron = {
    contextBridge: {
      exposeInMainWorld: (_name: string, value: OrreryBridge) => {
        bridge = value;
      },
    },
    ipcRenderer: { sendSync: () => ({ epoch: 0 }), send: vi.fn(), invoke, on: vi.fn(), off: vi.fn() },
  };
  const source = readFileSync(new URL("../src/preload/index.cts", import.meta.url), "utf8");
  const compiled = transformSync(source, { loader: "ts", format: "cjs" }).code;
  runInNewContext(compiled, {
    require: () => electron,
    exports: {},
    process: { platform: "linux" },
    ArrayBuffer,
    Uint8Array,
    Promise,
  });
  if (!bridge) throw new Error("preload exposed nothing");
  return { bridge, invoke };
}

it("sends each triggers method on its own channel, with the params unchanged", async () => {
  const { bridge, invoke } = preload();
  const triggers = bridge.triggers!;
  invoke.mockResolvedValue({ ok: true, result: {} });
  await triggers.list();
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:triggers.list", {}]);
  await triggers.list({ cursor: "fbd_1" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:triggers.list", { cursor: "fbd_1" }]);
  await triggers.get({ bindingId: "fbd_1", binding: "opaque" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:triggers.get",
    { bindingId: "fbd_1", binding: "opaque" },
  ]);
  await triggers.setEnabled({ bindingId: "fbd_1", revision: 2, enabled: false, binding: "opaque" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:triggers.setEnabled",
    { bindingId: "fbd_1", revision: 2, enabled: false, binding: "opaque" },
  ]);
  await triggers.settleEffect({
    bindingId: "fbd_1",
    effectId: "push-1",
    reason: "effect-uncertain",
    binding: "opaque",
  });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:triggers.settleEffect",
    { bindingId: "fbd_1", effectId: "push-1", reason: "effect-uncertain", binding: "opaque" },
  ]);
  await triggers.intakeList({ bindingId: "fbd_1", after: 7, binding: "opaque" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:triggers.intakeList",
    { bindingId: "fbd_1", after: 7, binding: "opaque" },
  ]);
  await triggers.intakeGet({ bindingId: "fbd_1", eventId: "fev_1", payload: true, binding: "opaque" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:triggers.intakeGet",
    { bindingId: "fbd_1", eventId: "fev_1", payload: true, binding: "opaque" },
  ]);
});

it("is handled by the main process through the binding check, and not admitted during a reserved update drain", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  for (const method of ["list", "get", "setEnabled", "settleEffect", "intakeList", "intakeGet"])
    expect(main).toMatch(
      new RegExp(`handle\\("orrery:triggers\\.${method}",[^;]*triggersBound\\.${method}\\(params\\)`),
    );
  // No pause, resume or cancel reaches the client except through the bound handler.
  expect(main).not.toMatch(/client\(\)\.triggersSetEnabled\(/);
  expect(main).not.toMatch(/client\(\)\.triggersSettleEffect\(/);
  expect(main).not.toMatch(/client\(\)\.intake(List|Get)\(/);
  const drain = /const drainCompletionChannels = new Set\(\[([\s\S]*?)\]\);/.exec(main)?.[1] ?? "";
  expect(drain).not.toContain("orrery:triggers.");
});

it("sends the params as given and refuses an answer the schema does not accept", async () => {
  const client = new DaemonClient("ws://127.0.0.1:1");
  const asOf = "2026-12-10T09:00:00.000Z";
  const answers: Record<string, unknown> = {
    [TRIGGERS_LIST_METHOD]: { triggers: [], asOf },
    [TRIGGERS_GET_METHOD]: { trigger: "not a trigger", asOf },
    [TRIGGERS_SET_ENABLED_METHOD]: {
      bindingId: "fbd_1",
      revision: 3,
      state: "disabled",
      reason: "binding-disabled",
      cancelled: [],
      notCancelled: [],
    },
  };
  const seen: { method: string; params: unknown }[] = [];
  const call = vi
    .spyOn(client, "call")
    .mockImplementation((method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
      seen.push({ method, params });
      return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
    });
  expect(await client.triggersList()).toEqual({ triggers: [], asOf });
  expect((await client.triggersSetEnabled({ bindingId: "fbd_1", revision: 2, enabled: false })).state).toBe("disabled");
  // A malformed answer is refused by the schema, not handed to the renderer.
  await expect(client.triggersGet({ bindingId: "fbd_1" })).rejects.toThrow();
  expect(seen).toEqual([
    { method: TRIGGERS_LIST_METHOD, params: {} },
    { method: TRIGGERS_SET_ENABLED_METHOD, params: { bindingId: "fbd_1", revision: 2, enabled: false } },
    { method: TRIGGERS_GET_METHOD, params: { bindingId: "fbd_1" } },
  ]);
  call.mockRestore();
});

/**
 * The dispatch boundary (#1852 review): pause, resume and pause-and-cancel carry the binding the
 * row was read under, and are refused before any client is touched once the connection has moved,
 * whether to another daemon or to a new grant on the same one. A synthetic switch: two fake
 * daemons, the connection moved between the read and the act.
 */
describe("trigger acts bound to the connection they were shown under", () => {
  const asOf = "2026-12-10T09:00:00.000Z";
  const A = { workspaceId: "ws-a", instanceId: "in-a" };
  const B = { workspaceId: "ws-b", instanceId: "in-b" };
  const answer: TriggersSetEnabledResult = {
    bindingId: "fbd_1",
    revision: 3,
    state: "disabled",
    reason: "binding-disabled",
    cancelled: [],
    notCancelled: [],
  };

  const detail = { trigger: { bindingId: "fbd_1" }, asOf } as unknown as TriggersGetResult;

  const seen: IntakeListResult = { events: [], asOf };
  const item = { event: { eventId: "fev_1" }, asOf } as unknown as IntakeGetResult;

  const stopped: TriggersSettleEffectResult = {
    bindingId: "fbd_1",
    effectId: "push-1",
    settledBy: "person",
    kind: "push",
    outcome: "failed",
    reason: "settled-by-person",
  };

  function fakeDaemon() {
    return {
      triggersList: vi.fn(() => Promise.resolve({ triggers: [], asOf } as TriggersListResult)),
      triggersGet: vi.fn(() => Promise.resolve(detail)),
      triggersSetEnabled: vi.fn(() => Promise.resolve(answer)),
      triggersSettleEffect: vi.fn(() => Promise.resolve(stopped)),
      intakeList: vi.fn(() => Promise.resolve(seen)),
      intakeGet: vi.fn(() => Promise.resolve(item)),
    };
  }

  function fixture() {
    const a = fakeDaemon();
    const b = fakeDaemon();
    const now: { epoch: number; authority: number | undefined; identity: typeof A; client: typeof a } = {
      epoch: 1,
      authority: 1,
      identity: A,
      client: a,
    };
    const handlers = triggersBindingHandlers({
      connection: () => ({ epoch: now.epoch, authority: now.authority, identity: now.identity }),
      client: () => now.client,
    });
    const mutated = () => a.triggersSetEnabled.mock.calls.length + b.triggersSetEnabled.mock.calls.length;
    return { a, b, now, handlers, mutated };
  }

  async function staleActs(handlers: ReturnType<typeof triggersBindingHandlers>, binding: string) {
    const outcomes = await Promise.allSettled([
      handlers.setEnabled({ bindingId: "fbd_1", revision: 2, enabled: false, binding }),
      handlers.setEnabled({ bindingId: "fbd_1", revision: 2, enabled: false, cancel: true, binding }),
      handlers.setEnabled({ bindingId: "fbd_1", revision: 2, enabled: true, binding }),
    ]);
    for (const outcome of outcomes) {
      expect(outcome.status).toBe("rejected");
      const reason = (outcome as PromiseRejectedResult).reason as DaemonClientError;
      expect(reason).toBeInstanceOf(DaemonClientError);
      expect(reason.error.code).toBe(TRIGGERS_BINDING_STALE);
    }
  }

  it("refuses pause, pause-and-cancel and resume shown under daemon A once the app is on daemon B; neither is mutated", async () => {
    const { a, b, now, handlers, mutated } = fixture();
    const shown = await handlers.list();
    expect(a.triggersList).toHaveBeenCalledTimes(1);
    Object.assign(now, { epoch: 2, identity: B, client: b });
    await staleActs(handlers, shown.binding);
    expect(mutated()).toBe(0);
  });

  it("refuses them after a new grant on the same daemon, and with no grant at all", async () => {
    const { now, handlers, mutated } = fixture();
    const shown = await handlers.list();
    now.authority = 2;
    await staleActs(handlers, shown.binding);
    now.authority = undefined;
    await staleActs(handlers, shown.binding);
    expect(mutated()).toBe(0);
  });

  it("refuses an act with no binding or a forged one", async () => {
    const { handlers, mutated } = fixture();
    await handlers.list();
    await staleActs(handlers, "");
    await staleActs(handlers, undefined as unknown as string);
    await staleActs(handlers, JSON.stringify([1, 1, "ws-b", "in-b"]));
    expect(mutated()).toBe(0);
  });

  it("does not hand out a binding for a read answered across a switch", async () => {
    const { a, b, now, handlers, mutated } = fixture();
    let release!: (value: TriggersListResult) => void;
    a.triggersList.mockImplementationOnce(() => new Promise((resolve) => (release = resolve)));
    const read = handlers.list();
    Object.assign(now, { epoch: 2, identity: B, client: b });
    release({ triggers: [], asOf });
    await expect(read).rejects.toMatchObject({ error: { code: TRIGGERS_BINDING_STALE } });
    expect(mutated()).toBe(0);
  });

  it("lets an act shown under the current connection through, to that daemon only, without the binding", async () => {
    const { a, b, now, handlers } = fixture();
    Object.assign(now, { epoch: 2, identity: B, client: b });
    const shown = await handlers.list();
    expect(
      await handlers.setEnabled({
        bindingId: "fbd_1",
        revision: 2,
        enabled: false,
        cancel: true,
        binding: shown.binding,
      }),
    ).toEqual(answer);
    expect(b.triggersSetEnabled).toHaveBeenCalledWith({
      bindingId: "fbd_1",
      revision: 2,
      enabled: false,
      cancel: true,
    });
    expect(a.triggersSetEnabled).not.toHaveBeenCalled();
  });
  it("refuses a detail read with the list's binding once the connection moved between the list and the detail", async () => {
    const { a, b, now, handlers } = fixture();
    const shown = await handlers.list();
    // Another daemon, then a new grant on the same one: the detail is refused before a client is chosen.
    Object.assign(now, { epoch: 2, identity: B, client: b });
    await expect(handlers.get({ bindingId: "fbd_1", binding: shown.binding })).rejects.toMatchObject({
      error: { code: TRIGGERS_BINDING_STALE },
    });
    Object.assign(now, { epoch: 1, identity: A, client: a, authority: 2 });
    await expect(handlers.get({ bindingId: "fbd_1", binding: shown.binding })).rejects.toMatchObject({
      error: { code: TRIGGERS_BINDING_STALE },
    });
    await expect(handlers.get({ bindingId: "fbd_1", binding: "" })).rejects.toMatchObject({
      error: { code: TRIGGERS_BINDING_STALE },
    });
    expect(a.triggersGet).not.toHaveBeenCalled();
    expect(b.triggersGet).not.toHaveBeenCalled();
  });

  it("refuses a delayed detail answered after the connection moved, and passes one that was not", async () => {
    const { a, b, now, handlers } = fixture();
    const shown = await handlers.list();
    let release!: (value: TriggersGetResult) => void;
    a.triggersGet.mockImplementationOnce(() => new Promise((resolve) => (release = resolve)));
    const read = handlers.get({ bindingId: "fbd_1", laneStates: ["held"], binding: shown.binding });
    Object.assign(now, { epoch: 2, identity: B, client: b });
    release(detail);
    await expect(read).rejects.toMatchObject({ error: { code: TRIGGERS_BINDING_STALE } });
    expect(a.triggersGet).toHaveBeenCalledWith({ bindingId: "fbd_1", laneStates: ["held"] });
    // Under the current connection, a detail reaches only that daemon, without the binding.
    const again = await handlers.list();
    expect(await handlers.get({ bindingId: "fbd_1", binding: again.binding })).toEqual(detail);
    expect(b.triggersGet).toHaveBeenCalledWith({ bindingId: "fbd_1" });
    expect(a.triggersGet).toHaveBeenCalledTimes(1);
  });

  it("refuses a stop from another connection before any client is touched, and sends one without the binding", async () => {
    const { a, b, now, handlers } = fixture();
    const { binding } = await handlers.list();
    const request = { bindingId: "fbd_1", effectId: "push-1", reason: "effect-uncertain" };
    expect(await handlers.settleEffect({ ...request, binding })).toEqual(stopped);
    expect(a.triggersSettleEffect).toHaveBeenCalledWith(request);
    Object.assign(now, { epoch: 2, identity: B, client: b });
    await expect(handlers.settleEffect({ ...request, binding })).rejects.toMatchObject({
      error: { code: TRIGGERS_BINDING_STALE },
    });
    expect(a.triggersSettleEffect).toHaveBeenCalledTimes(1);
    expect(b.triggersSettleEffect).not.toHaveBeenCalled();
  });

  it("binds the feedback reads the same way: before dispatch and again on the reply", async () => {
    const { a, b, now, handlers } = fixture();
    const { binding } = await handlers.list();
    expect(await handlers.intakeList({ bindingId: "fbd_1", limit: 5, binding })).toEqual(seen);
    expect(a.intakeList).toHaveBeenCalledWith({ bindingId: "fbd_1", limit: 5 });
    expect(await handlers.intakeGet({ bindingId: "fbd_1", eventId: "fev_1", payload: true, binding })).toEqual(item);
    expect(a.intakeGet).toHaveBeenCalledWith({ bindingId: "fbd_1", eventId: "fev_1", payload: true });

    // A text answered after the connection moved is not this connection's to show.
    let release!: (value: IntakeGetResult) => void;
    a.intakeGet.mockImplementationOnce(() => new Promise((resolve) => (release = resolve)));
    const late = handlers.intakeGet({ bindingId: "fbd_1", eventId: "fev_1", binding });
    Object.assign(now, { epoch: 2, identity: B, client: b });
    release(item);
    await expect(late).rejects.toMatchObject({ error: { code: TRIGGERS_BINDING_STALE } });
    await expect(handlers.intakeList({ bindingId: "fbd_1", binding })).rejects.toMatchObject({
      error: { code: TRIGGERS_BINDING_STALE },
    });
    expect(b.intakeList).not.toHaveBeenCalled();
    expect(b.intakeGet).not.toHaveBeenCalled();
  });
});
