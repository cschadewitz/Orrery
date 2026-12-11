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
  COORDINATOR_CANCEL_TURN_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_THREADS_CLOSE_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_OPEN_METHOD,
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
