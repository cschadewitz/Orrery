/**
 * Hooks on the app bridge (#1946, experimental flag `hooks`): `DaemonClient` sends each method with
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
import type { HooksDeliveriesRetryResult, HooksListResult } from "@orrery/protocol";
import type { OrreryBridge } from "../src/bridge.js";
import { DaemonClient, DaemonClientError } from "../src/client/daemon-client.js";
import { HOOKS_BINDING_STALE, hooksBindingHandlers } from "../src/main/hooks-binding.js";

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

it("sends each hook method on its own channel, with the params (and the binding) unchanged", async () => {
  const { bridge, invoke } = preload();
  const hooks = bridge.hooks!;
  invoke.mockResolvedValue({ ok: true, result: {} });
  await hooks.list();
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:hooks.list", {}]);
  const binding = "opaque";
  const reviewed = { hookRef: "daemon/guard", reviewed: { definitionDigest: review.definitionDigest }, binding };
  await hooks.trust(reviewed);
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:hooks.trust", reviewed]);
  await hooks.revoke({ hookRef: "daemon/guard", binding });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual(["orrery:hooks.revoke", { hookRef: "daemon/guard", binding }]);
  await hooks.retryDelivery({ deliveryId: "hd_1", binding });
  expect(invoke.mock.calls.at(-1)?.slice(0, 2)).toEqual([
    "orrery:hooks.deliveries.retry",
    { deliveryId: "hd_1", binding },
  ]);
});

it("is handled by the main process through the binding check, and not admitted during a reserved update drain", () => {
  const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
  for (const [channel, call] of [
    ["hooks\\.list", "list"],
    ["hooks\\.trust", "trust"],
    ["hooks\\.revoke", "revoke"],
    ["hooks\\.deliveries\\.retry", "retryDelivery"],
  ])
    expect(main).toMatch(new RegExp(`handle\\("orrery:${channel}",[^;]*hooksBound\\.${call}\\(params\\)`));
  // No hooks act reaches the client except through the bound handlers.
  expect(main).not.toMatch(/client\(\)\.hooks(Trust|Revoke|RetryDelivery)\(/);
  const drain = /const drainCompletionChannels = new Set\(\[([\s\S]*?)\]\);/.exec(main)?.[1] ?? "";
  expect(drain).not.toContain("orrery:hooks.");
});

/**
 * The dispatch boundary (#1946 review): an act carries the binding its row or review was read
 * under, and is refused before any client is touched once the connection has moved, whether to
 * another daemon or to a new grant on the same one. A deferred switch fixture: two fake daemons,
 * the connection moved between the read and the act. No hook runs.
 */
describe("hooks acts bound to the connection they were shown under", () => {
  const A = { workspaceId: "ws-a", instanceId: "in-a" };
  const B = { workspaceId: "ws-b", instanceId: "in-b" };

  function fakeDaemon() {
    const list = vi.fn(() => Promise.resolve({ hooks: [view], asOf } as HooksListResult));
    const mutations = {
      hooksTrust: vi.fn(() => Promise.resolve({ trusted: false as const, review, asOf })),
      hooksRevoke: vi.fn(() => Promise.resolve({ hookRef: "daemon/guard", revoked: true, asOf })),
      hooksRetryDelivery: vi.fn(() => Promise.resolve({ delivery, asOf } as HooksDeliveriesRetryResult)),
    };
    return { hooksList: list, ...mutations, mutations };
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
    const handlers = hooksBindingHandlers({
      connection: () => ({ epoch: now.epoch, authority: now.authority, identity: now.identity }),
      client: () => now.client,
    });
    const mutated = () =>
      [a, b].flatMap((d) => Object.values(d.mutations)).reduce((n, fn) => n + fn.mock.calls.length, 0);
    return { a, b, now, handlers, mutated };
  }

  async function staleActs(handlers: ReturnType<typeof hooksBindingHandlers>, binding: string) {
    const outcomes = await Promise.allSettled([
      handlers.trust({ hookRef: "daemon/guard", binding }),
      handlers.trust({ hookRef: "daemon/guard", reviewed: { definitionDigest: review.definitionDigest }, binding }),
      handlers.revoke({ hookRef: "daemon/guard", binding }),
      handlers.retryDelivery({ deliveryId: "hd_1", binding }),
    ]);
    for (const outcome of outcomes) {
      expect(outcome.status).toBe("rejected");
      const reason = (outcome as PromiseRejectedResult).reason as DaemonClientError;
      expect(reason).toBeInstanceOf(DaemonClientError);
      expect(reason.error.code).toBe(HOOKS_BINDING_STALE);
    }
  }

  it("refuses Trust, Revoke and Retry shown under daemon A once the app is on daemon B; neither daemon is mutated", async () => {
    const { a, b, now, handlers, mutated } = fixture();
    const shown = await handlers.list();
    expect(a.hooksList).toHaveBeenCalledTimes(1);
    // The deferred switch: rows stay on screen while the connection moves to another daemon.
    Object.assign(now, { epoch: 2, authority: 1, identity: B, client: b });
    await staleActs(handlers, shown.binding);
    expect(mutated()).toBe(0);
  });

  it("refuses them after a new grant on the same daemon, too", async () => {
    const { now, handlers, mutated } = fixture();
    const shown = await handlers.list();
    now.authority = 2;
    await staleActs(handlers, shown.binding);
    // And while there is no grant at all.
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
    let release!: (value: HooksListResult) => void;
    a.hooksList.mockImplementationOnce(() => new Promise((resolve) => (release = resolve)));
    const read = handlers.list();
    Object.assign(now, { epoch: 2, identity: B, client: b });
    release({ hooks: [view], asOf } as HooksListResult);
    await expect(read).rejects.toMatchObject({ error: { code: HOOKS_BINDING_STALE } });
    expect(mutated()).toBe(0);
  });

  it("lets an act shown under the current connection through, to that daemon only, without the binding", async () => {
    const { a, b, now, handlers } = fixture();
    Object.assign(now, { epoch: 2, identity: B, client: b });
    const shown = await handlers.list();
    expect(shown.hooks.map((h) => h.hookRef)).toEqual(["daemon/guard"]);
    await handlers.trust({ hookRef: "daemon/guard", binding: shown.binding });
    await handlers.revoke({ hookRef: "daemon/guard", binding: shown.binding });
    await handlers.retryDelivery({ deliveryId: "hd_1", binding: shown.binding });
    expect(b.hooksTrust).toHaveBeenCalledWith({ hookRef: "daemon/guard" });
    expect(b.hooksRevoke).toHaveBeenCalledWith({ hookRef: "daemon/guard" });
    expect(b.hooksRetryDelivery).toHaveBeenCalledWith({ deliveryId: "hd_1" });
    for (const fn of Object.values(a.mutations)) expect(fn).not.toHaveBeenCalled();
  });
});
