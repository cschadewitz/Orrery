/**
 * #2018 (protocol 2.106): `dashboard.signin.changed`, the push that tells an owner's client the
 * waiting approve-in-app sign-ins changed, so it re-reads `dashboard.signin.pending` instead of
 * asking on a timer.
 *
 * - The table (`DashboardSignIns`) says when its waiting list moved, and nothing about which
 *   request: made, approved, denied, voided, replaced, or ended (by its own timer, not only at the
 *   next sweep).
 * - A subscription forwards it store-wide only; the socket's gate passes it only to a subscriber
 *   holding `config.read`, what `pending` needs.
 * - Over a real daemon: the frame names no code, listener or address; a viewer or dashboard
 *   credential hears nothing; with the flag off or `--read-only` nobody does.
 *
 * Synthetic credentials and addresses only.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import {
  DASHBOARD_SIGNIN_CHANGED,
  DashboardSignInStartSchema,
  type NotificationMessage,
  type SubscribeParams,
} from "@orrery/protocol";
import { startDaemon } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { DASHBOARD_METHODS, DASHBOARD_SESSION_COLLECTIONS } from "../src/dashboard/methods.js";
import { DashboardSignIns } from "../src/dashboard/signin.js";
import { Subscription, type SubscriptionSource } from "../src/subscriptions.js";
import { emptyFixture } from "./fixture.js";

const limits = { ttlMs: 1_000, maxWaiting: 3, maxWrongAnswers: 3 };

describe("DashboardSignIns tells its listeners when the waiting list moved", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("on a request made, approved, failed back to waiting, denied, voided or replaced, and not otherwise", () => {
    let now = 0;
    const table = new DashboardSignIns(limits, () => now);
    const heard: string[] = [];
    const off = table.onChange((change) => heard.push(change.at));
    const count = () => heard.splice(0).length;

    const a = table.start("main", "192.0.2.10", undefined);
    if (!a.ok) throw new Error("not made");
    expect(heard).toEqual(["1970-01-01T00:00:00.000Z"]);
    count();

    // Asking again from the same browser replaces its request: one change for the swap.
    const again = table.start("main", "192.0.2.10", a.value);
    if (!again.ok) throw new Error("not made");
    expect(count()).toBe(1);

    // A wrong code that voids nothing changes nothing `pending` shows.
    expect(table.answer("2222-2222", true)).toBeUndefined();
    expect(count()).toBe(0);

    // Approving takes it off the waiting list; a failed issue puts it back.
    const approving = table.answer(again.request.code, true)!;
    expect(count()).toBe(1);
    table.failed(approving);
    expect(count()).toBe(1);
    table.failed(approving);
    expect(count()).toBe(0);

    // Approved, then claimed: the claim moves nothing that was waiting.
    table.answer(again.request.code, true);
    expect(table.approved(approving, "AAAAAAAAAAAA")).toBe(true);
    count();
    expect(table.claim(again.value, "main")).toBe(approving);
    expect(count()).toBe(0);

    const b = table.start("main", undefined, undefined);
    if (!b.ok) throw new Error("not made");
    count();
    expect(table.answer(b.request.code, false)).toBe(b.request);
    expect(count()).toBe(1);

    // The third wrong answer voids the one waiting: that is a change.
    const c = table.start("main", undefined, undefined);
    if (!c.ok) throw new Error("not made");
    count();
    table.answer("2222-2222", true);
    table.answer("2222-2222", true);
    expect(count()).toBe(0);
    table.answer("2222-2222", true);
    expect(count()).toBe(1);

    // An ended request found by its cookie is a change too.
    const d = table.start("main", undefined, undefined);
    if (!d.ok) throw new Error("not made");
    count();
    now = 1_000;
    expect(table.lookup(d.value, "main")).toEqual({ ok: false, reason: "expired" });
    expect(count()).toBe(1);

    off();
    expect(table.start("main", undefined, undefined).ok).toBe(true);
    expect(heard).toEqual([]);
    table.close();
  });

  it("hears an expiry when it happens, by its own timer, and stops with close", () => {
    vi.useFakeTimers({ now: 0 });
    const ended: string[] = [];
    const table = new DashboardSignIns(limits, Date.now, (_request, why) => ended.push(why));
    const heard: string[] = [];
    table.onChange((change) => heard.push(change.at));
    table.start("main", undefined, undefined);
    vi.advanceTimersByTime(400);
    table.start("main", undefined, undefined);
    heard.length = 0;
    vi.advanceTimersByTime(599);
    expect(heard).toEqual([]);
    vi.advanceTimersByTime(1);
    expect(ended).toEqual(["expired"]);
    expect(heard).toEqual(["1970-01-01T00:00:01.000Z"]);
    // The timer moved on to the second request's end.
    vi.advanceTimersByTime(400);
    expect(ended).toEqual(["expired", "expired"]);
    expect(heard).toHaveLength(2);
    expect(vi.getTimerCount()).toBe(0);

    table.start("main", undefined, undefined);
    expect(vi.getTimerCount()).toBe(1);
    table.close();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("keeps telling the rest when one listener throws", () => {
    const table = new DashboardSignIns(limits, () => 0);
    const heard: number[] = [];
    table.onChange(() => {
      throw new Error("listener");
    });
    table.onChange(() => heard.push(1));
    expect(table.start("main", undefined, undefined).ok).toBe(true);
    expect(heard).toEqual([1]);
    table.close();
  });
});

describe("a subscription forwards dashboard.signin.changed", () => {
  const source: SubscriptionSource = { subscribe: () => () => {}, eventsRange: async () => [] };

  function subscribe(params: SubscribeParams) {
    const table = new DashboardSignIns(limits, () => 0);
    const sent: NotificationMessage[] = [];
    const subscription = new Subscription({
      id: "sub-1",
      params,
      source,
      send: (message) => sent.push(message),
      dashboardSignIns: table,
    });
    return { table, sent, subscription };
  }

  it("store-wide, with its id and when, and stops when the subscription does", async () => {
    const { table, sent, subscription } = subscribe({});
    await subscription.start();
    table.start("main", "192.0.2.10", undefined);
    expect(sent).toEqual([
      {
        kind: "notification",
        method: DASHBOARD_SIGNIN_CHANGED,
        params: { subscriptionId: "sub-1", at: "1970-01-01T00:00:00.000Z" },
      },
    ]);
    subscription.stop();
    table.start("main", undefined, undefined);
    expect(sent).toHaveLength(1);
    table.close();
  });

  it("not to a run's subscription, nor one that asked for other methods", async () => {
    for (const params of [{ runId: "run-1" }, { methods: ["run.changed" as const] }]) {
      const { table, sent, subscription } = subscribe(params);
      await subscription.start();
      table.start("main", undefined, undefined);
      expect(sent, JSON.stringify(params)).toEqual([]);
      subscription.stop();
      table.close();
    }
  });

  it("is no browser session's: not a read it may call, nor a collection its stream names", () => {
    expect(DASHBOARD_METHODS as readonly string[]).not.toContain(DASHBOARD_SIGNIN_CHANGED);
    expect(DASHBOARD_SESSION_COLLECTIONS as readonly string[]).not.toContain(DASHBOARD_SIGNIN_CHANGED);
  });
});

describe("dashboard.signin.changed over a real daemon", () => {
  const closers: (() => Promise<void> | void)[] = [];
  afterEach(async () => {
    for (const close of closers.splice(0).reverse()) await close();
    vi.unstubAllEnvs();
  });

  async function setup(options: { flag: boolean; control: boolean }) {
    vi.stubEnv("ORRERY_EXPERIMENTAL", options.flag ? "daemon-dashboard" : "");
    const { orchestrator: orc } = emptyFixture();
    const credentials = new CredentialStore();
    const issue = async (principal: string, preset: "owner" | "viewer" | "dashboard") =>
      (await credentials.issue({ principal, preset })).token;
    const tokens = {
      owner: await issue("owner", "owner"),
      viewer: await issue("viewer", "viewer"),
      dashboard: await issue("panel", "dashboard"),
      configReader: (
        await credentials.issue({
          principal: "config-reader",
          permissions: ["config.read"],
          scope: { workflows: "*", runs: "all" },
        })
      ).token,
    };
    const daemon = await startDaemon({
      capabilities: ["runs.read"],
      orreryVersion: "test",
      source: orc,
      auth: {
        mode: "token",
        credentials,
        ownership: new OwnershipStore(),
        resolver: orchestratorResolver(orc),
        audit: new MemoryAuditSink(),
      },
      dashboard: { assets: { get: () => undefined }, listeners: ["main"] },
      ...(options.control ? { control: {} as never } : {}),
    });
    closers.push(() => daemon.close());

    /** A store-wide subscription for `token`; every frame it is sent after the answer, as it arrives. */
    const listen = async (token: string) => {
      const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], {
        headers: { authorization: `Bearer ${token}` },
      });
      await new Promise<void>((resolve, reject) => {
        socket.once("open", resolve);
        socket.once("error", reject);
      });
      closers.push(() => socket.close());
      const frames: { method?: string; params?: Record<string, unknown>; raw: string }[] = [];
      let answered: ((ok: boolean) => void) | undefined;
      socket.on("message", (bytes: Buffer) => {
        const raw = bytes.toString("utf8");
        const frame = JSON.parse(raw) as { kind: string; id?: number; ok?: boolean; method?: string };
        if (frame.kind === "response" && frame.id === 1) answered?.(frame.ok === true);
        else if (frame.kind === "notification") frames.push({ ...(frame as object), raw });
      });
      const ok = await new Promise<boolean>((resolve) => {
        answered = resolve;
        socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params: {} }));
      });
      expect(ok).toBe(true);
      return frames;
    };

    /** A browser asking to sign in, as the page does. */
    const ask = async () => {
      const res = await fetch(`${daemon.url}/dashboard/api/signin`, {
        method: "POST",
        headers: {
          origin: daemon.url,
          "x-orrery-dashboard": "1",
          "content-type": "application/json",
          "sec-fetch-site": "same-origin",
        },
        body: "{}",
      });
      return { status: res.status, text: await res.text() };
    };

    const rpc = async (method: string, params: unknown) => {
      const res = await fetch(`${daemon.url}/rpc`, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: `Bearer ${tokens.owner}` },
        body: JSON.stringify({ kind: "request", id: 2, method, params }),
      });
      return (await res.json()) as { ok: boolean; result?: unknown };
    };
    return { tokens, listen, ask, rpc };
  }

  /** Settle: a frame the daemon would send is out by the time a fresh request answers. */
  const settle = () => new Promise((resolve) => setTimeout(resolve, 50));

  it("reaches a subscriber holding config.read with no code in it, and nobody else", async () => {
    const { tokens, listen, ask, rpc } = await setup({ flag: true, control: true });
    const owner = await listen(tokens.owner);
    const reader = await listen(tokens.configReader);
    const viewer = await listen(tokens.viewer);
    const panel = await listen(tokens.dashboard);

    const asked = await ask();
    expect(asked.status, asked.text).toBe(200);
    const { code } = DashboardSignInStartSchema.parse(JSON.parse(asked.text));
    await vi.waitFor(() => expect(owner.filter((f) => f.method === DASHBOARD_SIGNIN_CHANGED)).toHaveLength(1));
    await vi.waitFor(() => expect(reader.filter((f) => f.method === DASHBOARD_SIGNIN_CHANGED)).toHaveLength(1));
    const [frame] = owner.filter((f) => f.method === DASHBOARD_SIGNIN_CHANGED);
    expect(Object.keys(frame!.params!).sort()).toEqual(["at", "subscriptionId"]);
    for (const secret of [code, code.replace("-", ""), "127.0.0.1", "main"]) expect(frame!.raw).not.toContain(secret);

    // Denying it is a change too.
    expect((await rpc("dashboard.signin.deny", { code })).result).toEqual({ denied: true });
    await vi.waitFor(() => expect(owner.filter((f) => f.method === DASHBOARD_SIGNIN_CHANGED)).toHaveLength(2));
    await settle();
    expect(viewer.filter((f) => f.method === DASHBOARD_SIGNIN_CHANGED)).toEqual([]);
    expect(panel.filter((f) => f.method === DASHBOARD_SIGNIN_CHANGED)).toEqual([]);
  });

  for (const [name, options] of [
    ["the flag off", { flag: false, control: true }],
    ["--read-only", { flag: true, control: false }],
  ] as const)
    it(`is never sent with ${name}`, async () => {
      const { tokens, listen, ask } = await setup(options);
      const owner = await listen(tokens.owner);
      expect((await ask()).status).toBe(404);
      await settle();
      expect(owner.filter((f) => f.method === DASHBOARD_SIGNIN_CHANGED)).toEqual([]);
    });
});
