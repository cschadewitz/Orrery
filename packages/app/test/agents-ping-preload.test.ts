/**
 * `agents.ping` on the app bridge (#1361): the preload sends it on its own channel with the
 * params unchanged, and the main process handles that channel. Executes the real preload with
 * synthetic IPC, the same way `diagnostics-preload.test.ts` does.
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

it("sends a ping on its own channel with the agent id, and resolves what main answers", async () => {
  const { bridge, invoke } = preload();
  const answer = {
    ok: true,
    result: {
      agent: { id: "codex", hostId: "local", roles: [], state: "ok", consecutiveFailures: 0 },
      ok: true,
      roundTripMs: 80,
      asOf: "2026-03-01T09:00:00.000Z",
    },
  };
  invoke.mockResolvedValueOnce(answer);
  expect(bridge.agents.ping).toBeTypeOf("function");
  await expect(bridge.agents.ping!({ agentId: "codex" })).resolves.toEqual(answer);
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:agents.ping", { agentId: "codex" }]);
});

it("is handled by the main process, and not admitted during a reserved update drain", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  expect(main).toMatch(/handle\("orrery:agents\.ping",[^\n]*client\(\)\.agentsPing\(params\)\)/);
  const drain = /const drainCompletionChannels = new Set\(\[([\s\S]*?)\]\);/.exec(main)?.[1] ?? "";
  expect(drain).toContain('"orrery:agents.list"');
  expect(drain).not.toContain('"orrery:agents.ping"');
});

it("sends agents.detect on its own channel and lets main answer it, also during a drain (#1370)", async () => {
  const { bridge, invoke } = preload();
  const answer = {
    ok: true,
    result: { host: { platform: "linux", arch: "x64" }, commands: [], asOf: "2026-03-01T09:00:00.000Z" },
  };
  invoke.mockResolvedValueOnce(answer);
  await expect(bridge.agents.detect!({ presets: ["codex"] })).resolves.toEqual(answer);
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:agents.detect", { presets: ["codex"] }]);
  invoke.mockResolvedValueOnce(answer);
  await bridge.agents.detect!();
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:agents.detect", {}]);
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  expect(main).toMatch(/handle\("orrery:agents\.detect",[^\n]*client\(\)\.agentsDetect\(params\)\)/);
  const drain = /const drainCompletionChannels = new Set\(\[([\s\S]*?)\]\);/.exec(main)?.[1] ?? "";
  expect(drain).toContain('"orrery:agents.detect"');
});

it("reads host resources on their own channel with the target, also during a drain (#492)", async () => {
  const { bridge, invoke } = preload();
  const target = { workspaceId: "w", instanceId: "i" };
  invoke.mockResolvedValueOnce({ ok: false, error: { code: "AUTH_FORBIDDEN", message: "no" } });
  await bridge.hostResources!.read({ target });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:operator.hostResources", { target }]);
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  expect(main).toMatch(/handle\("orrery:operator\.hostResources",[\s\S]*?client\(\)\.operatorHostResources\(params\)/);
  const drain = /const drainCompletionChannels = new Set\(\[([\s\S]*?)\]\);/.exec(main)?.[1] ?? "";
  expect(drain).toContain('"orrery:operator.hostResources"');
});
