/**
 * Project memory's review on the app bridge (#1403): the preload sends each method on its own
 * channel with the params unchanged, and the main process handles each. Executes the real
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
  await memory.digest();
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:memory.digest", {}]);
  await memory.accept({ id: "mem_1", text: "Always use pnpm." });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:memory.accept",
    { id: "mem_1", text: "Always use pnpm." },
  ]);
  await memory.reject({ id: "mem_2" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:memory.reject", { id: "mem_2" }]);
  await memory.undo({ id: "mem_3" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:memory.undo", { id: "mem_3" }]);
  // A pin suggestion's answers (#1404).
  await memory.pin({ id: "mem_4", reason: "pinned from a suggestion" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:memory.pin",
    { id: "mem_4", reason: "pinned from a suggestion" },
  ]);
  await memory.declinePin({ id: "mem_5" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:memory.declinePin", { id: "mem_5" }]);
  // The Memory surface (#1407).
  await memory.list();
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:memory.list", {}]);
  for (const [method, params] of [
    ["list", { status: ["active"] }],
    ["add", { kind: "convention", text: "Run lint first." }],
    ["supersede", { id: "mem_6", kind: "convention", text: "Run lint and types first." }],
    ["unpin", { id: "mem_7" }],
    ["forget", { id: "mem_8" }],
  ] as const) {
    await (memory[method] as (params: unknown) => Promise<unknown>)(params);
    expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([`orrery:memory.${method}`, params]);
  }
});

it("is handled by the main process, and not admitted during a reserved update drain", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  for (const [method, call] of [
    ["digest", "memoryDigest"],
    ["accept", "memoryAccept"],
    ["reject", "memoryReject"],
    ["undo", "memoryUndo"],
    ["pin", "memoryPin"],
    ["declinePin", "memoryDeclinePin"],
    ["list", "memoryList"],
    ["add", "memoryAdd"],
    ["supersede", "memorySupersede"],
    ["unpin", "memoryUnpin"],
    ["forget", "memoryForget"],
  ])
    expect(main).toMatch(new RegExp(`handle\\("orrery:memory\\.${method}",[^;]*client\\(\\)\\.${call}\\(params\\)`));
  const drain = /const drainCompletionChannels = new Set\(\[([\s\S]*?)\]\);/.exec(main)?.[1] ?? "";
  expect(drain).not.toContain("orrery:memory.");
});
