/**
 * Settings › Dashboard's calls are bound to the daemon and grant the row was drawn for (#2018,
 * review of #2195). Two fake daemons and a switchable target: a focus switch, or a new grant on
 * the same daemon, between render and dispatch refuses the call before any client is chosen and
 * sends no RPC; a matching call goes to the bound client exactly once, and a read whose connection
 * moves while it is in flight is refused on its reply. Driven through the Electron-free module
 * `main/index.ts` dispatches through.
 */
import { describe, expect, it, vi } from "vitest";
import type { CoordinatorActionsBinding } from "../src/bridge.js";
import { DaemonClientError } from "../src/client/daemon-client.js";
import type { BindingSource } from "../src/main/coordinator-actions-binding.js";
import {
  DASHBOARD_BINDING_STALE,
  DASHBOARD_STALE_MESSAGE,
  dashboardBindingHandlers,
  type DashboardClient,
} from "../src/main/dashboard-binding.js";

const A = { workspaceId: "11111111-1111-4111-8111-111111111111", instanceId: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa" };
const B = { workspaceId: "22222222-2222-4222-8222-222222222222", instanceId: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb" };

/** A fake daemon that records every RPC it is sent. */
function daemon() {
  const sent: { method: string; params?: unknown }[] = [];
  let hold: Promise<void> | undefined;
  const record =
    <R>(method: string, answer: R) =>
    async (params?: unknown): Promise<R> => {
      sent.push(params === undefined ? { method } : { method, params });
      await hold;
      return answer;
    };
  const client: DashboardClient = {
    dashboardStatus: record("status", {
      served: true,
      listeners: [],
      role: "standalone" as const,
      sessions: { open: 0, max: 16 },
      members: [],
    }),
    dashboardSessionsList: record("sessions", { sessions: [] }),
    dashboardSignInPending: record("pending", { requests: [] }),
    dashboardSessionsRevoke: record("revoke", { id: "ds_AAAAAAAAAAAAAAAA", revoked: true }),
    dashboardSignInApprove: record("approve", {
      approved: true as const,
      credentialId: "QnJvd3NlckNy",
      principal: "browser-main-zyxwvuts",
      preset: "dashboard" as const,
      expiresAt: "2026-12-19T09:00:00.000Z",
    }),
    dashboardSignInDeny: record("deny", { denied: true }),
  };
  return {
    client,
    sent,
    holdUntil() {
      let release = (): void => {};
      hold = new Promise((resolve) => (release = resolve));
      return () => release();
    },
  };
}

/** The app's focus: which daemon, its epoch and the app's grant on it, switchable mid-test. */
function world() {
  const a = daemon();
  const b = daemon();
  const state = { focused: a, epoch: 1, grant: 10 as number | undefined, identity: A as typeof A | undefined };
  const source: BindingSource = {
    epoch: () => state.epoch,
    grant: () => state.grant,
    identity: () => state.identity,
  };
  const client = vi.fn(() => state.focused.client);
  const handlers = dashboardBindingHandlers(source, client);
  const drawn = (): CoordinatorActionsBinding => ({ epoch: state.epoch, grant: state.grant!, ...state.identity });
  const focusB = () => Object.assign(state, { focused: b, epoch: state.epoch + 1, grant: 20, identity: B });
  const newGrant = () => Object.assign(state, { grant: state.grant! + 1 });
  return { a, b, state, client, handlers, drawn, focusB, newGrant };
}

const stale = { code: DASHBOARD_BINDING_STALE, message: DASHBOARD_STALE_MESSAGE };
const refusedStale = async (call: Promise<unknown>) => {
  const error = await call.then(
    () => undefined,
    (e: unknown) => e,
  );
  expect(error).toBeInstanceOf(DaemonClientError);
  expect((error as DaemonClientError).error).toEqual(stale);
};

type Handlers = ReturnType<typeof world>["handlers"];
const ACTS: [string, (h: Handlers, expected: unknown) => Promise<unknown>][] = [
  ["approve", (h, expected) => h.approve({ code: "K7QM-4XRT", preset: "viewer", expected } as never)],
  ["deny", (h, expected) => h.deny({ code: "K7QM-4XRT", expected } as never)],
  ["revoke", (h, expected) => h.revokeSession({ id: "ds_AAAAAAAAAAAAAAAA", expected } as never)],
  ["status", (h, expected) => h.status({ expected })],
  ["sessions", (h, expected) => h.sessions({ expected })],
  ["pending", (h, expected) => h.pending({ expected })],
];

describe("#2018 Dashboard calls bound to the connection they were drawn for", () => {
  describe.each(ACTS)("%s", (method, run) => {
    it("a focus switch between render and dispatch is refused, and no daemon is sent anything", async () => {
      const w = world();
      const expected = w.drawn();
      w.focusB();
      await refusedStale(run(w.handlers, expected));
      expect(w.client).not.toHaveBeenCalled();
      expect(w.a.sent).toEqual([]);
      expect(w.b.sent).toEqual([]);
    });

    it("a new grant on the same daemon is refused, and nothing is sent", async () => {
      const w = world();
      const expected = w.drawn();
      w.newGrant();
      await refusedStale(run(w.handlers, expected));
      expect(w.client).not.toHaveBeenCalled();
      expect(w.a.sent).toEqual([]);
    });

    it("a matching call reaches the bound daemon exactly once, without its binding", async () => {
      const w = world();
      await run(w.handlers, w.drawn());
      expect(w.client).toHaveBeenCalledTimes(1);
      expect(w.a.sent.map((entry) => entry.method)).toEqual([method]);
      expect(JSON.stringify(w.a.sent)).not.toMatch(/expected/);
      expect(w.b.sent).toEqual([]);
    });

    it("no grant, or a missing or malformed binding, is refused", async () => {
      const w = world();
      for (const expected of [undefined, null, "x", [], { epoch: 1 }, { ...w.drawn(), extra: 1 }])
        await refusedStale(run(w.handlers, expected));
      const expected = w.drawn();
      w.state.grant = undefined;
      await refusedStale(run(w.handlers, expected));
      expect(w.client).not.toHaveBeenCalled();
      expect(w.a.sent).toEqual([]);
    });
  });

  it("strips only the binding from an act's params", async () => {
    const w = world();
    await w.handlers.approve({
      code: "K7QM-4XRT",
      preset: "viewer",
      expiresAt: "2026-12-13T09:00:00.000Z",
      expected: w.drawn(),
    });
    await w.handlers.deny({ code: "ABCD-EFGH", expected: w.drawn() });
    await w.handlers.revokeSession({ id: "ds_AAAAAAAAAAAAAAAA", expected: w.drawn() });
    expect(w.a.sent).toEqual([
      { method: "approve", params: { code: "K7QM-4XRT", preset: "viewer", expiresAt: "2026-12-13T09:00:00.000Z" } },
      { method: "deny", params: { code: "ABCD-EFGH" } },
      { method: "revoke", params: { id: "ds_AAAAAAAAAAAAAAAA" } },
    ]);
  });

  it("keeps the one bound client for a call in flight, though focus moves before it answers", async () => {
    const w = world();
    const release = w.a.holdUntil();
    const answer = w.handlers.approve({ code: "K7QM-4XRT", expected: w.drawn() });
    w.focusB();
    release();
    await expect(answer).resolves.toMatchObject({ approved: true });
    expect(w.client).toHaveBeenCalledTimes(1);
    expect(w.a.sent.map((entry) => entry.method)).toEqual(["approve"]);
    expect(w.b.sent).toEqual([]);
  });

  it("refuses a read whose connection moved while it was in flight, so it is never drawn under the old row", async () => {
    const w = world();
    const release = w.a.holdUntil();
    const status = w.handlers.status({ expected: w.drawn() });
    w.newGrant();
    release();
    await refusedStale(status);
    expect(w.a.sent.map((entry) => entry.method)).toEqual(["status"]);
    expect(w.b.sent).toEqual([]);
  });

  it("binds a daemon without a verified identity by epoch and grant", async () => {
    const w = world();
    w.state.identity = undefined;
    await expect(w.handlers.pending({ expected: { epoch: 1, grant: 10 } })).resolves.toEqual({ requests: [] });
    await refusedStale(w.handlers.pending({ expected: { epoch: 1, grant: 10, ...A } }));
    expect(w.a.sent.map((entry) => entry.method)).toEqual(["pending"]);
  });
});
