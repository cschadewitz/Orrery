/**
 * #1945 review: a daemon named with `--host`, `--port` or `ORRERY_DAEMON_URL` is the only target of
 * `orrery hooks`. When it does not answer, refuses the handshake or lacks the hook methods, every
 * subcommand (trust and revoke included) fails and this workspace's store is never opened; only
 * `--local` acts on the store. The default address keeps its offline fallback. Synthetic: a fake
 * transport and a fake store factory that records each time it is opened.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  HOOKS_DELIVERIES_LIST_METHOD,
  HOOKS_DELIVERIES_RETRY_METHOD,
  HOOKS_GET_METHOD,
  HOOKS_LIST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TEST_METHOD,
  HOOKS_TRUST_METHOD,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import type { CommandContext } from "../src/commands/index.js";
import { hooksCommand, type HooksDeps } from "../src/commands/hooks.js";
import type { DaemonHello, DaemonTransport, HooksBackend } from "../src/commands/hooks-client.js";

const URL_ = "http://203.0.113.7:6722";
const D = (c: string) => `sha256:${c.repeat(64)}`;
const ALL = [
  "hello",
  HOOKS_LIST_METHOD,
  HOOKS_GET_METHOD,
  HOOKS_TRUST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TEST_METHOD,
  HOOKS_DELIVERIES_LIST_METHOD,
  HOOKS_DELIVERIES_RETRY_METHOD,
];
const asOf = "2026-12-11T00:00:00.000Z";

beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
});
afterEach(() => {
  vi.unstubAllEnvs();
});

function ctx(positionals: string[], flags: CommandContext["flags"] = {}) {
  const out: string[] = [];
  const err: string[] = [];
  const context: CommandContext = {
    cwd: "/nonexistent-orrery-workspace",
    flags,
    positionals,
    out: (line) => out.push(line),
    err: (line) => err.push(line),
  };
  return { context, out, err };
}

/** A daemon whose handshake is `hello` (`null`: nothing answers); every call is recorded and fails. */
function daemon(hello: DaemonHello | null) {
  const calls: string[] = [];
  const transport: DaemonTransport = {
    url: URL_,
    hello: async () => hello ?? undefined,
    async call(method) {
      calls.push(method);
      throw new Error(`unexpected daemon call ${method}`);
    },
  };
  return { transport, calls };
}

/** A store side that counts how often it was opened and answers list and revoke. */
function fakeStore() {
  const opened: number[] = [];
  const calls: string[] = [];
  const openStore = async (): Promise<HooksBackend> => {
    opened.push(1);
    return {
      kind: "store",
      where: "this workspace's store",
      async call(method) {
        calls.push(method);
        if (method === HOOKS_LIST_METHOD) return { hooks: [], asOf };
        if (method === HOOKS_REVOKE_METHOD) return { hookRef: "daemon/notify", revoked: true, asOf };
        throw new Error(`unexpected store call ${method}`);
      },
    };
  };
  return { openStore, opened, calls };
}

const deps = (
  transport: DaemonTransport,
  openStore: NonNullable<HooksDeps["openStore"]>,
  explicit: boolean,
): HooksDeps => ({
  url: URL_,
  transport,
  confirm: null,
  explicit,
  openStore,
});

const failures: [string, DaemonHello | null][] = [
  ["does not answer", null],
  ["refuses the handshake", { methods: [], refused: true }],
  ["has hooks off (methods missing)", { methods: ["hello"], protocol: PROTOCOL_VERSION }],
  ["speaks a protocol older than the hook methods", { methods: ["hello"], protocol: { major: 2, minor: 100 } }],
  [
    "has hooks but leaves trust and revoke out",
    {
      methods: ["hello", HOOKS_LIST_METHOD, HOOKS_GET_METHOD, HOOKS_DELIVERIES_LIST_METHOD],
      protocol: PROTOCOL_VERSION,
    },
  ],
];

const commands: [string, string[], CommandContext["flags"]][] = [
  ["list", ["list"], {}],
  ["show", ["show", "daemon/notify"], {}],
  ["pending", ["pending"], {}],
  ["trust (review)", ["trust", "daemon/notify"], {}],
  ["trust (with digests)", ["trust", "daemon/notify"], { definition: D("a"), program: D("b") }],
  ["revoke", ["revoke", "daemon/notify"], {}],
  ["logs", ["logs"], {}],
];

describe("orrery hooks against a named daemon never switches to the local store (#1945)", () => {
  for (const [what, hello] of failures)
    for (const [name, positionals, flags] of commands) {
      // A daemon with hooks on serves list, show and logs; only the methods it lacks are refused.
      const served = hello?.methods.includes(HOOKS_LIST_METHOD) === true && ["list", "show", "logs"].includes(name);
      it.skipIf(served)(`${name}: refuses when the named daemon ${what}, and never opens the store`, async () => {
        const { transport, calls } = daemon(hello);
        const store = fakeStore();
        const c = ctx(positionals, flags);
        await expect(hooksCommand(c.context, deps(transport, store.openStore, true))).rejects.toMatchObject({
          code: "NOT_SUPPORTED",
          message: expect.stringContaining("--local acts on this workspace's store directly"),
        });
        expect(store.opened).toEqual([]);
        expect(store.calls).toEqual([]);
        expect(calls).toEqual([]);
        expect(c.out).toEqual([]);
        expect(c.err.join("\n")).not.toContain("acting on this workspace's store");
      });
    }

  it("names the daemon and why for a refused handshake", async () => {
    const store = fakeStore();
    await expect(
      hooksCommand(
        ctx(["revoke", "daemon/notify"]).context,
        deps(daemon({ methods: [], refused: true }).transport, store.openStore, true),
      ),
    ).rejects.toMatchObject({
      message: expect.stringMatching(
        new RegExp(
          `daemon at ${URL_.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")} refused this client's handshake.*it was named`,
        ),
      ),
    });
    expect(store.opened).toEqual([]);
  });

  it("--local still acts on the store, without asking the named daemon", async () => {
    const { transport, calls } = daemon({ methods: ALL, protocol: PROTOCOL_VERSION });
    const store = fakeStore();
    const c = ctx(["revoke", "daemon/notify"], { local: true });
    expect(await hooksCommand(c.context, deps(transport, store.openStore, true))).toBe(0);
    expect(store.opened).toEqual([1]);
    expect(store.calls).toEqual([HOOKS_REVOKE_METHOD]);
    expect(calls).toEqual([]);
    expect(c.out).toEqual(["revoked daemon/notify"]);
  });

  it("the default address keeps its offline fallback to the store", async () => {
    const store = fakeStore();
    const c = ctx(["list"], { json: true });
    expect(await hooksCommand(c.context, deps(daemon(null).transport, store.openStore, false))).toBe(0);
    expect(store.opened).toEqual([1]);
    expect(JSON.parse(c.out.join("\n"))).toEqual({ hooks: [], asOf });

    const off = fakeStore();
    const r = ctx(["revoke", "daemon/notify"]);
    const hooksOff = daemon({ methods: [], refused: true });
    expect(await hooksCommand(r.context, deps(hooksOff.transport, off.openStore, false))).toBe(0);
    expect(off.opened).toEqual([1]);
    expect(r.err).toEqual([
      `note: the daemon at ${URL_} refused this client's handshake (an older release?); acting on this workspace's store directly`,
    ]);
  });
});
