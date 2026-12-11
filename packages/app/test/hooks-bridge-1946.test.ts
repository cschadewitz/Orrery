/**
 * Hooks on the app bridge (#1946, incubating flag `hooks`): `DaemonClient` sends each method with
 * its params as given and parses the answer with the protocol's strict schemas, so a view that
 * carries a program, an address or output is refused before it reaches the renderer; the preload
 * sends each on its own channel; the main process handles each.
 */
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { describe, expect, it, vi } from "vitest";
import {
  HOOKS_DELIVERIES_RETRY_METHOD,
  HOOKS_LIST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TRUST_METHOD,
} from "@orrery/protocol";
import type { OrreryBridge } from "../src/bridge.js";
import { DaemonClient } from "../src/client/daemon-client.js";

const asOf = "2026-12-10T09:00:00.000Z";
const view = {
  hookRef: "daemon/guard",
  hookId: "guard",
  scope: "daemon",
  source: "daemon",
  events: ["tool.pre"],
  handler: "command",
  enabled: true,
  counted: true,
  trust: { state: "trusted" },
};
const review = { hookRef: "daemon/guard", definitionDigest: `sha256:${"a".repeat(64)}` };
const delivery = {
  deliveryId: "hd_1",
  hookRef: "daemon/guard",
  hookId: "guard",
  event: "tool.pre",
  source: "run",
  state: "pending",
  attempts: 2,
  openedAt: asOf,
  updatedAt: asOf,
};

describe("the hook methods on DaemonClient", () => {
  it("send each with its params as given, parsed against the protocol's schema", async () => {
    const client = new DaemonClient("ws://127.0.0.1:1");
    const answers: Record<string, unknown> = {
      [HOOKS_LIST_METHOD]: { hooks: [view], asOf },
      [HOOKS_TRUST_METHOD]: { trusted: false, review, asOf },
      [HOOKS_REVOKE_METHOD]: { hookRef: "daemon/guard", revoked: true, asOf },
      [HOOKS_DELIVERIES_RETRY_METHOD]: { delivery, asOf },
    };
    const seen: { method: string; params: unknown }[] = [];
    const call = vi
      .spyOn(client, "call")
      .mockImplementation((method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
        seen.push({ method, params });
        return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
      });
    expect((await client.hooksList()).hooks.map((h) => h.hookRef)).toEqual(["daemon/guard"]);
    expect(await client.hooksTrust({ hookRef: "daemon/guard" })).toEqual({ trusted: false, review, asOf });
    expect((await client.hooksRevoke({ hookRef: "daemon/guard" })).revoked).toBe(true);
    expect((await client.hooksRetryDelivery({ deliveryId: "hd_1" })).delivery.state).toBe("pending");
    expect(seen).toEqual([
      { method: HOOKS_LIST_METHOD, params: {} },
      { method: HOOKS_TRUST_METHOD, params: { hookRef: "daemon/guard" } },
      { method: HOOKS_REVOKE_METHOD, params: { hookRef: "daemon/guard" } },
      { method: HOOKS_DELIVERIES_RETRY_METHOD, params: { deliveryId: "hd_1" } },
    ]);
    // A view that carries a program is refused by the strict schema, not handed on.
    answers[HOOKS_LIST_METHOD] = { hooks: [{ ...view, command: "/bin/leak" }], asOf };
    await expect(client.hooksList()).rejects.toThrow();
    call.mockRestore();
  });
});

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

it("sends each hook method on its own channel, with the params unchanged", async () => {
  const { bridge, invoke } = preload();
  const hooks = bridge.hooks!;
  invoke.mockResolvedValue({ ok: true, result: {} });
  await hooks.list();
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:hooks.list", {}]);
  const reviewed = { hookRef: "daemon/guard", reviewed: { definitionDigest: review.definitionDigest } };
  await hooks.trust(reviewed);
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:hooks.trust", reviewed]);
  await hooks.revoke({ hookRef: "daemon/guard" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:hooks.revoke", { hookRef: "daemon/guard" }]);
  await hooks.retryDelivery({ deliveryId: "hd_1" });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:hooks.deliveries.retry", { deliveryId: "hd_1" }]);
});

it("is handled by the main process, and not admitted during a reserved update drain", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  for (const [channel, call] of [
    ["hooks\\.list", "hooksList"],
    ["hooks\\.trust", "hooksTrust"],
    ["hooks\\.revoke", "hooksRevoke"],
    ["hooks\\.deliveries\\.retry", "hooksRetryDelivery"],
  ])
    expect(main).toMatch(new RegExp(`handle\\("orrery:${channel}",[^;]*client\\(\\)\\.${call}\\(params\\)`));
  const drain = /const drainCompletionChannels = new Set\(\[([\s\S]*?)\]\);/.exec(main)?.[1] ?? "";
  expect(drain).not.toContain("orrery:hooks.");
});
