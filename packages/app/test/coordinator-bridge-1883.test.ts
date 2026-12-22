/**
 * The coordinator on the app bridge (#1883): the preload sends each method on its own channel with
 * the params unchanged, and `DaemonClient` sends each method as given and parses the answer
 * against the protocol's schema. The daemon's own methods are tested in `@orrery/daemon`.
 */
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { expect, it, vi } from "vitest";
import {
  COORDINATOR_ACTIONS_DECIDE_METHOD,
  COORDINATOR_ACTIONS_LIST_METHOD,
  COORDINATOR_CANCEL_TURN_METHOD,
  COORDINATOR_DAEMONS_LIST_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_THREADS_CLOSE_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_OPEN_METHOD,
  COORDINATOR_MANDATES_REVOKE_METHOD,
  COORDINATOR_WATCHES_CANCEL_METHOD,
} from "@orrery/protocol";
import type { OrreryBridge } from "../src/bridge.js";
import { DaemonClient } from "../src/client/daemon-client.js";

const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const AT = "2026-12-10T09:00:00.000Z";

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

it("sends each coordinator method on its own channel, with the params unchanged", async () => {
  const { bridge, invoke } = preload();
  const coordinator = bridge.coordinator!;
  invoke.mockResolvedValue({ ok: true, result: {} });
  const last = () => invoke.mock.calls.at(-1)?.slice(0, 2);
  await coordinator.list();
  expect(last()).toEqual(["orrery:coordinator.threads.list", {}]);
  await coordinator.get({ threadId: THREAD });
  expect(last()).toEqual(["orrery:coordinator.threads.get", { threadId: THREAD }]);
  await coordinator.open({ title: "Builds" });
  expect(last()).toEqual(["orrery:coordinator.threads.open", { title: "Builds" }]);
  await coordinator.close({ threadId: THREAD });
  expect(last()).toEqual(["orrery:coordinator.threads.close", { threadId: THREAD }]);
  await coordinator.send({ threadId: THREAD, text: "hi" });
  expect(last()).toEqual(["orrery:coordinator.send", { threadId: THREAD, text: "hi" }]);
  await coordinator.cancelTurn({ threadId: THREAD, turnId: "turn_1" });
  expect(last()).toEqual(["orrery:coordinator.cancelTurn", { threadId: THREAD, turnId: "turn_1" }]);
});

it("the main process handles every channel the preload sends", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  for (const channel of [
    "coordinator.threads.list",
    "coordinator.threads.get",
    "coordinator.threads.open",
    "coordinator.threads.close",
    "coordinator.send",
    "coordinator.cancelTurn",
  ])
    expect(main).toContain(`handle("orrery:${channel}"`);
});

it("DaemonClient sends each method as given and parses the answer", async () => {
  const client = new DaemonClient("ws://127.0.0.1:1");
  const view = {
    id: THREAD,
    owner: "casey",
    status: "open",
    openedAt: AT,
    updatedAt: AT,
    messageCount: 0,
    pendingActions: 0,
    lastSeq: 0,
    messages: [],
    turns: [],
    toolCalls: [],
    actions: [],
  };
  const answers: Record<string, unknown> = {
    [COORDINATOR_THREADS_LIST_METHOD]: { threads: [], total: 0, asOf: AT },
    [COORDINATOR_THREADS_GET_METHOD]: { thread: view, nextCursor: "0", complete: true, asOf: AT },
    [COORDINATOR_THREADS_OPEN_METHOD]: { thread: view, nextCursor: "0", complete: true, asOf: AT },
    [COORDINATOR_THREADS_CLOSE_METHOD]: {
      thread: { ...view, status: "closed" },
      nextCursor: "0",
      complete: true,
      asOf: AT,
    },
    [COORDINATOR_SEND_METHOD]: { threadId: THREAD, seq: 1, asOf: AT },
    [COORDINATOR_CANCEL_TURN_METHOD]: {
      threadId: THREAD,
      turnId: "turn_1",
      cancelled: false,
      reason: "ended",
      asOf: AT,
    },
  };
  const seen: { method: string; params: unknown }[] = [];
  vi.spyOn(client, "call").mockImplementation(
    (method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
      seen.push({ method, params });
      return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
    },
  );
  await client.coordinatorThreadsList({ limit: 5 });
  await client.coordinatorThreadsGet({ threadId: THREAD });
  await client.coordinatorThreadsOpen({});
  await client.coordinatorThreadsClose({ threadId: THREAD });
  expect((await client.coordinatorSend({ threadId: THREAD, text: "hi" })).seq).toBe(1);
  expect((await client.coordinatorCancelTurn({ threadId: THREAD, turnId: "turn_1" })).reason).toBe("ended");
  expect(seen.map((s) => s.method)).toEqual([
    COORDINATOR_THREADS_LIST_METHOD,
    COORDINATOR_THREADS_GET_METHOD,
    COORDINATOR_THREADS_OPEN_METHOD,
    COORDINATOR_THREADS_CLOSE_METHOD,
    COORDINATOR_SEND_METHOD,
    COORDINATOR_CANCEL_TURN_METHOD,
  ]);
  expect(seen[0]!.params).toEqual({ limit: 5 });
});

it("sends the action gate's two methods on their own channels, and main handles both (#1886)", async () => {
  const { bridge, invoke } = preload();
  const coordinator = bridge.coordinator!;
  invoke.mockResolvedValue({ ok: true, result: {} });
  const last = () => invoke.mock.calls.at(-1)?.slice(0, 2);
  const list = { status: ["proposed" as const], expected: { epoch: 1, grant: 1 } };
  await coordinator.actionsList(list);
  expect(last()).toEqual(["orrery:coordinator.actions.list", list]);
  const decide = {
    threadId: THREAD,
    actionId: "act_1",
    decision: "approve" as const,
    argsDigest: `sha256:${"a".repeat(64)}`,
    binding: { epoch: 1, grant: 1 },
  };
  await coordinator.actionsDecide(decide);
  expect(last()).toEqual(["orrery:coordinator.actions.decide", decide]);
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  expect(main).toContain(`handle("orrery:coordinator.actions.list"`);
  expect(main).toContain(`handle("orrery:coordinator.actions.decide"`);
});

it("DaemonClient sends the action gate's two methods as given and parses the answers (#1886)", async () => {
  const client = new DaemonClient("ws://127.0.0.1:1");
  const digest = `sha256:${"b".repeat(64)}`;
  const action = {
    id: "act_1",
    changedSeq: 3,
    callId: "call_1",
    tool: "start_run",
    effect: "run",
    argsDigest: digest,
    expiresAt: AT,
    status: "proposed",
    proposedAt: AT,
    threadId: THREAD,
    args: { workflow: "build" },
  };
  const answers: Record<string, unknown> = {
    [COORDINATOR_ACTIONS_LIST_METHOD]: { actions: [action], total: 1, asOf: AT },
    [COORDINATOR_ACTIONS_DECIDE_METHOD]: {
      action: { ...action, status: "approved", decidedAt: AT, decidedBy: "casey" },
      asOf: AT,
    },
  };
  const seen: { method: string; params: unknown }[] = [];
  vi.spyOn(client, "call").mockImplementation(
    (method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
      seen.push({ method, params });
      return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
    },
  );
  // No params: the daemon's defaults (every thread, every state), sent as an empty object.
  const all = await client.coordinatorActionsList();
  expect(all.total).toBe(1);
  // The arguments come through as the agent wrote them, for the card to show inert.
  expect(all.actions[0]!.args).toEqual({ workflow: "build" });
  await client.coordinatorActionsList({ threadId: THREAD, status: ["proposed"] });
  const decided = await client.coordinatorActionsDecide({
    threadId: THREAD,
    actionId: "act_1",
    decision: "approve",
    argsDigest: digest,
  });
  expect(decided.action.status).toBe("approved");
  expect(seen).toEqual([
    { method: COORDINATOR_ACTIONS_LIST_METHOD, params: {} },
    { method: COORDINATOR_ACTIONS_LIST_METHOD, params: { threadId: THREAD, status: ["proposed"] } },
    {
      method: COORDINATOR_ACTIONS_DECIDE_METHOD,
      params: { threadId: THREAD, actionId: "act_1", decision: "approve", argsDigest: digest },
    },
  ]);
  // An answer that is not the protocol's is refused, not passed on to the card.
  answers[COORDINATOR_ACTIONS_DECIDE_METHOD] = { action: { ...action, effect: "teleport" }, asOf: AT };
  await expect(
    client.coordinatorActionsDecide({ threadId: THREAD, actionId: "act_1", decision: "deny" }),
  ).rejects.toThrow();
});

it("sends coordinator.daemons.list on its own channel, main handles it, and the client parses it (#1901)", async () => {
  const { bridge, invoke } = preload();
  invoke.mockResolvedValue({ ok: true, result: { daemons: [], asOf: AT } });
  await bridge.coordinator!.daemons!();
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:coordinator.daemons.list", {}]);
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  expect(main).toContain(`handle("orrery:coordinator.daemons.list"`);

  const client = new DaemonClient("ws://127.0.0.1:1");
  const answer = {
    daemons: [
      { id: "here", name: "here", link: "here", reachable: true, lastHeardAt: AT, tools: [] },
      {
        id: "box",
        name: "Box",
        link: "dial",
        reachable: false,
        checkedAt: AT,
        tools: [],
        problem: { reason: "not-enrolled", message: "Remote box is not enrolled for the coordinator." },
      },
    ],
    asOf: AT,
  };
  const seen: { method: string; params: unknown }[] = [];
  vi.spyOn(client, "call").mockImplementation(
    (method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
      seen.push({ method, params });
      return Promise.resolve().then(() => (schema ? schema.parse(answer) : answer));
    },
  );
  const result = await client.coordinatorDaemonsList();
  expect(seen).toEqual([{ method: COORDINATOR_DAEMONS_LIST_METHOD, params: {} }]);
  expect(result.daemons[1]!.problem!.reason).toBe("not-enrolled");
});

it("sends a watch's cancel on its own channel, main handles it, and DaemonClient parses the answer (#1895)", async () => {
  const { bridge, invoke } = preload();
  invoke.mockResolvedValue({ ok: true, result: {} });
  const params = { threadId: THREAD, watchId: "wch_1" };
  await bridge.coordinator!.watchesCancel!(params);
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:coordinator.watches.cancel", params]);
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  expect(main).toContain(`handle("orrery:coordinator.watches.cancel"`);

  const client = new DaemonClient("ws://127.0.0.1:1");
  const watch = {
    id: "wch_1",
    runId: "run_1",
    until: ["finished"],
    setAt: AT,
    expiresAt: AT,
    state: "cancelled",
    endedAt: AT,
    endReason: "cancelled",
    maxFires: 50,
    fireCount: 0,
    fires: [],
  };
  const seen: { method: string; params: unknown }[] = [];
  vi.spyOn(client, "call").mockImplementation(
    (method: string, sent: unknown, schema?: { parse: (v: unknown) => unknown }) => {
      seen.push({ method, params: sent });
      const answer = { watch, cancelled: true, asOf: AT };
      return Promise.resolve().then(() => (schema ? schema.parse(answer) : answer));
    },
  );
  const answer = await client.coordinatorWatchesCancel(params);
  expect(answer).toMatchObject({ cancelled: true, watch: { state: "cancelled" } });
  expect(seen).toEqual([{ method: COORDINATOR_WATCHES_CANCEL_METHOD, params }]);
});

it("sends a mandate's end on its own channel, main handles it, and DaemonClient parses the answer (#2348)", async () => {
  const { bridge, invoke } = preload();
  invoke.mockResolvedValue({ ok: true, result: {} });
  const params = { threadId: THREAD, mandateId: "mnd_1" };
  await bridge.coordinator!.mandatesRevoke!(params);
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:coordinator.mandates.revoke", params]);
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  expect(main).toContain(`handle("orrery:coordinator.mandates.revoke"`);

  const client = new DaemonClient("ws://127.0.0.1:1");
  const mandate = {
    id: "mnd_1",
    threadId: THREAD,
    actionId: "act_1",
    approver: "casey",
    summary: "Restart the nightlies",
    scope: { tools: ["cancel_run"], runs: ["run_1"] },
    startedRuns: [],
    maxActions: 5,
    used: 3,
    remaining: 0,
    grantedAt: AT,
    expiresAt: AT,
    state: "revoked",
    endedAt: AT,
    actions: [],
  };
  const seen: { method: string; params: unknown }[] = [];
  vi.spyOn(client, "call").mockImplementation(
    (method: string, sent: unknown, schema?: { parse: (v: unknown) => unknown }) => {
      seen.push({ method, params: sent });
      const answer = { mandate, revoked: true, asOf: AT };
      return Promise.resolve().then(() => (schema ? schema.parse(answer) : answer));
    },
  );
  const answer = await client.coordinatorMandatesRevoke(params);
  expect(answer).toMatchObject({ revoked: true, mandate: { state: "revoked" } });
  expect(seen).toEqual([{ method: COORDINATOR_MANDATES_REVOKE_METHOD, params }]);
});
