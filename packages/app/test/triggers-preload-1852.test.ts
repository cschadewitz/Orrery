/**
 * Feedback triggers on the app bridge (#1852): the preload sends each method on its own channel
 * with the params unchanged, the main process handles each, and `DaemonClient` parses each answer
 * against the protocol's schema. Executes the real preload with synthetic IPC, the way
 * `memory-review-preload.test.ts` does.
 */
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { expect, it, vi } from "vitest";
import { TRIGGERS_GET_METHOD, TRIGGERS_LIST_METHOD, TRIGGERS_SET_ENABLED_METHOD } from "@orrery/protocol";
import type { OrreryBridge } from "../src/bridge.js";
import { DaemonClient } from "../src/client/daemon-client.js";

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
  await triggers.get({ bindingId: "fbd_1" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:triggers.get", { bindingId: "fbd_1" }]);
  await triggers.setEnabled({ bindingId: "fbd_1", revision: 2, enabled: false });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:triggers.setEnabled",
    { bindingId: "fbd_1", revision: 2, enabled: false },
  ]);
});

it("is handled by the main process, and not admitted during a reserved update drain", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  for (const [method, call] of [
    ["list", "triggersList"],
    ["get", "triggersGet"],
    ["setEnabled", "triggersSetEnabled"],
  ])
    expect(main).toMatch(new RegExp(`handle\\("orrery:triggers\\.${method}",[^;]*client\\(\\)\\.${call}\\(params\\)`));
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
