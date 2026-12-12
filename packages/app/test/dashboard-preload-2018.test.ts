/**
 * The daemon dashboard's owner methods on the app bridge (#2018): the preload sends each on its
 * own channel with the params unchanged, the main process hands each to the focused daemon's
 * client, and `DaemonClient` parses each answer against the protocol's schema. Executes the real
 * preload with synthetic IPC, the way `triggers-preload-1852.test.ts` does.
 */
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { expect, it, vi } from "vitest";
import {
  DASHBOARD_SESSIONS_LIST_METHOD,
  DASHBOARD_SESSIONS_REVOKE_METHOD,
  DASHBOARD_SIGNIN_APPROVE_METHOD,
  DASHBOARD_SIGNIN_DENY_METHOD,
  DASHBOARD_SIGNIN_PENDING_METHOD,
  DASHBOARD_STATUS_METHOD,
} from "@orrery/protocol";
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

it("sends each dashboard method on its own channel, with the params unchanged", async () => {
  const { bridge, invoke } = preload();
  const dashboard = bridge.dashboard!;
  invoke.mockResolvedValue({ ok: true, result: {} });
  const last = () => invoke.mock.calls.at(-1)?.slice(0, 2);
  const expected = { epoch: 3, grant: 7 };
  await dashboard.status({ expected });
  expect(last()).toEqual(["orrery:dashboard.status", { expected }]);
  await dashboard.sessions({ expected });
  expect(last()).toEqual(["orrery:dashboard.sessions.list", { expected }]);
  await dashboard.revokeSession({ id: "ds_AAAAAAAAAAAAAAAA", expected });
  expect(last()).toEqual(["orrery:dashboard.sessions.revoke", { id: "ds_AAAAAAAAAAAAAAAA", expected }]);
  await dashboard.pending({ expected });
  expect(last()).toEqual(["orrery:dashboard.signin.pending", { expected }]);
  await dashboard.approve({ code: "K7QM-4XRT", preset: "viewer", expected });
  expect(last()).toEqual(["orrery:dashboard.signin.approve", { code: "K7QM-4XRT", preset: "viewer", expected }]);
  await dashboard.deny({ code: "K7QM-4XRT", expected });
  expect(last()).toEqual(["orrery:dashboard.signin.deny", { code: "K7QM-4XRT", expected }]);
});

it("is handled by the main process through the bound dashboard handlers", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  expect(main).toMatch(/const dashboardBound = dashboardBindingHandlers\(actionsBinding, client\);/);
  const escapeRegExp = (text: string): string => text.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");
  for (const [channel, handler] of [
    ["dashboard.status", "status"],
    ["dashboard.sessions.list", "sessions"],
    ["dashboard.sessions.revoke", "revokeSession"],
    ["dashboard.signin.pending", "pending"],
    ["dashboard.signin.approve", "approve"],
    ["dashboard.signin.deny", "deny"],
  ] as const)
    expect(main).toMatch(
      new RegExp(`handle\\("orrery:${escapeRegExp(channel)}",[^;]*dashboardBound\\.${handler}\\(params\\)`),
    );
  // No dashboard channel reaches the focused client directly.
  expect(main).not.toMatch(/client\(\)\.dashboard/);
});

it("sends the params as given and refuses an answer the schema does not accept", async () => {
  const client = new DaemonClient("ws://127.0.0.1:1");
  const answers: Record<string, unknown> = {
    [DASHBOARD_STATUS_METHOD]: {
      served: false,
      listeners: [],
      role: "standalone",
      sessions: { open: 0, max: 16 },
      members: [],
    },
    [DASHBOARD_SESSIONS_LIST_METHOD]: { sessions: [] },
    [DASHBOARD_SESSIONS_REVOKE_METHOD]: { id: "ds_AAAAAAAAAAAAAAAA", revoked: false },
    [DASHBOARD_SIGNIN_PENDING_METHOD]: { requests: [] },
    // A token is never part of an approval's answer: one that carries it is refused.
    [DASHBOARD_SIGNIN_APPROVE_METHOD]: { approved: false, token: "orca1.x.y" },
    [DASHBOARD_SIGNIN_DENY_METHOD]: { denied: true },
  };
  const seen: { method: string; params: unknown }[] = [];
  const call = vi
    .spyOn(client, "call")
    .mockImplementation((method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
      seen.push({ method, params });
      return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
    });
  expect((await client.dashboardStatus()).served).toBe(false);
  expect(await client.dashboardSessionsList()).toEqual({ sessions: [] });
  expect((await client.dashboardSessionsRevoke({ id: "ds_AAAAAAAAAAAAAAAA" })).revoked).toBe(false);
  expect(await client.dashboardSignInPending()).toEqual({ requests: [] });
  expect(await client.dashboardSignInDeny({ code: "K7QM-4XRT" })).toEqual({ denied: true });
  await expect(client.dashboardSignInApprove({ code: "K7QM-4XRT" })).rejects.toThrow();
  expect(seen.map((entry) => entry.method)).toEqual([
    DASHBOARD_STATUS_METHOD,
    DASHBOARD_SESSIONS_LIST_METHOD,
    DASHBOARD_SESSIONS_REVOKE_METHOD,
    DASHBOARD_SIGNIN_PENDING_METHOD,
    DASHBOARD_SIGNIN_DENY_METHOD,
    DASHBOARD_SIGNIN_APPROVE_METHOD,
  ]);
  expect(seen.at(-1)!.params).toEqual({ code: "K7QM-4XRT" });
  call.mockRestore();
});
