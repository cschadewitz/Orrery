/**
 * Peer collaboration's reads on the app bridge (#377): the preload sends each method on its own
 * channel with the params unchanged. Executes the real preload with synthetic IPC, the same way
 * `memory-review-preload.test.ts` does.
 */
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { expect, it, vi } from "vitest";
import type { OrreryBridge } from "../src/bridge.js";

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

it("sends each peer read on its own channel, with the params unchanged", async () => {
  const { bridge, invoke } = preload();
  const peers = bridge.peers!;
  invoke.mockResolvedValue({ ok: true, result: {} });
  await peers.participants({ runId: "run_1" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:peers.participants", { runId: "run_1" }]);
  await peers.messages({ runId: "run_1", state: "pending", limit: 20 });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:peers.messages",
    { runId: "run_1", state: "pending", limit: 20 },
  ]);
  await peers.message({ runId: "run_1", messageId: "msg_1" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:peers.message",
    { runId: "run_1", messageId: "msg_1" },
  ]);
  await peers.cancel({ runId: "run_1", messageId: "msg_1" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:peers.cancel",
    { runId: "run_1", messageId: "msg_1" },
  ]);
});
