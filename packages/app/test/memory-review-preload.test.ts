/**
 * Project memory's review on the app bridge (#1403): the preload sends each method on its own
 * channel with the params unchanged, the connection they name among them. That the main process answers each
 * behind its fence is `memory-binding.test.ts`'s. Executes the real
 * preload with synthetic IPC, the same way `agents-ping-preload.test.ts` does.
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

it("sends the digest and each answer on its own channel, with the params unchanged", async () => {
  const { bridge, invoke } = preload();
  const memory = bridge.memory!;
  invoke.mockResolvedValue({ ok: true, result: {} });
  await memory.digest({ expected: "on" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:memory.digest", { expected: "on" }]);
  await memory.accept({ id: "mem_1", text: "Always use pnpm.", binding: "on" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:memory.accept",
    { id: "mem_1", text: "Always use pnpm.", binding: "on" },
  ]);
  await memory.reject({ id: "mem_2", binding: "on" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:memory.reject", { id: "mem_2", binding: "on" }]);
  await memory.undo({ id: "mem_3", binding: "on" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:memory.undo", { id: "mem_3", binding: "on" }]);
  // A pin suggestion's answers (#1404).
  await memory.pin({ id: "mem_4", reason: "pinned from a suggestion", binding: "on" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:memory.pin",
    { id: "mem_4", reason: "pinned from a suggestion", binding: "on" },
  ]);
  await memory.declinePin({ id: "mem_5", binding: "on" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:memory.declinePin", { id: "mem_5", binding: "on" }]);
  // The Memory surface (#1407).
  await memory.list({ expected: "on" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:memory.list", { expected: "on" }]);
  for (const [method, params] of [
    ["list", { status: ["active"], expected: "on" }],
    ["history", { id: "mem_6", expected: "on" }],
    ["add", { kind: "convention", text: "Run lint first.", binding: "on" }],
    ["supersede", { id: "mem_6", kind: "convention", text: "Run lint and types first.", binding: "on" }],
    ["unpin", { id: "mem_7", binding: "on" }],
    ["forget", { id: "mem_8", binding: "on" }],
  ] as const) {
    await (memory[method] as (params: unknown) => Promise<unknown>)(params);
    expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([`orrery:memory.${method}`, params]);
  }
});

it("is not admitted during a reserved update drain", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  const drain = /const drainCompletionChannels = new Set\(\[([\s\S]*?)\]\);/.exec(main)?.[1] ?? "";
  expect(drain).not.toContain("orrery:memory.");
});
