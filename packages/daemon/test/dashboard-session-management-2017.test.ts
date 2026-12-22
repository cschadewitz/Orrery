/**
 * #2017: the owner's dashboard methods, `dashboard.status`, `dashboard.sessions.list` and
 * `dashboard.sessions.revoke` (protocol 2.98), on a real daemon in-process over 127.0.0.1.
 *
 * Synthetic data only. A client address other than the runner's own is simulated by setting
 * `remoteAddress` on the accepted socket (the #2011 pattern), so nothing depends on the runner's
 * network. Expiry runs on a faked `Date`, never on waiting.
 */
import { createHash } from "node:crypto";
import { request, type IncomingHttpHeaders, type IncomingMessage } from "node:http";
import { chmod, mkdtemp, rm } from "node:fs/promises";
import { Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import {
  DASHBOARD_OWNER_METHODS,
  DashboardSessionsListResultSchema,
  DashboardStatusResultSchema,
  PROTOCOL_VERSION,
  type DashboardSessionRow,
} from "@orrery/protocol";
import { startDaemon, type DaemonHandle } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, type ResourceResolver } from "../src/auth/index.js";
import { DASHBOARD_METHODS } from "../src/dashboard/methods.js";
import { DashboardSessions } from "../src/dashboard/sessions.js";
import { dashboardMount } from "../src/dashboard/options.js";
import { createDaemonIdentity } from "../src/daemon-identity.js";
import { harness, type Harness } from "./security-harness.js";

const linux = process.platform === "linux";
const INGRESS_ORIGIN = "https://daemon.example.ts.net";
/** A loopback address that is not the runner's own 127.0.0.1: the simulated client. */
const PEER = "127.0.0.42";
const SESSION_ID = /^ds_[A-Za-z0-9_-]{16}$/;
const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};
const assets = { get: () => undefined };

type Target = { listener: "main"; url: string } | { listener: "tailnet-ingress"; socketPath: string };

interface Reply {
  status: number;
  headers: IncomingHttpHeaders;
  text: string;
  json: { ok?: boolean; result?: unknown; error?: { code: string }; [key: string]: unknown } | undefined;
}

function pageHeaders(target: Target): Record<string, string> {
  const own =
    target.listener === "main"
      ? { origin: target.url }
      : {
          origin: INGRESS_ORIGIN,
          "x-forwarded-proto": "https",
          "x-forwarded-host": new URL(INGRESS_ORIGIN).host,
          "x-forwarded-for": "100.64.0.7",
        };
  return { ...own, "x-orrery-dashboard": "1", "content-type": "application/json", "sec-fetch-site": "same-origin" };
}

function open(target: Target, path: string, method: string, headers: Record<string, string>, body?: string) {
  return new Promise<IncomingMessage>((resolve, reject) => {
    const req =
      target.listener === "main"
        ? // A connection of its own: a pooled one would keep the address it was accepted with.
          request(new URL(path, target.url), { method, headers, agent: false }, resolve)
        : request({ socketPath: target.socketPath, path, method, headers, agent: false }, resolve);
    req.on("error", reject);
    req.end(body);
  });
}

async function send(target: Target, path: string, method = "GET", headers = pageHeaders(target), body?: string) {
  const res = await open(target, path, method, headers, body);
  const chunks: Buffer[] = [];
  for await (const chunk of res) chunks.push(chunk as Buffer);
  const text = Buffer.concat(chunks).toString("utf8");
  let json: Reply["json"];
  try {
    json = text ? (JSON.parse(text) as Reply["json"]) : undefined;
  } catch {
    json = undefined;
  }
  return { status: res.statusCode ?? 0, headers: res.headers, text, json } satisfies Reply;
}

const cookieOf = (reply: Reply): string => (reply.headers["set-cookie"]?.[0] ?? "").split(";")[0]!;
const cookieValue = (cookie: string): string => cookie.slice(cookie.indexOf("=") + 1);

const signIn = (target: Target, credential: string) =>
  send(target, "/dashboard/api/session", "POST", pageHeaders(target), JSON.stringify({ credential }));
const whoIs = (target: Target, cookie: string) =>
  send(target, "/dashboard/api/session", "GET", { ...pageHeaders(target), cookie });
const pageRpc = (target: Target, cookie: string, method: string, params: unknown = {}) =>
  send(
    target,
    "/dashboard/api/rpc",
    "POST",
    { ...pageHeaders(target), cookie },
    JSON.stringify({ kind: "request", id: 7, method, params }),
  );

/** Sign in on the main listener from {@link PEER}, as the accepted socket reports it. */
async function signInFrom(target: Target, credential: string, peer = PEER): Promise<Reply> {
  const emit = Reflect.get(Server.prototype, "emit") as (
    this: Server,
    event: string | symbol,
    ...args: unknown[]
  ) => boolean;
  const spy = vi.spyOn(Server.prototype, "emit").mockImplementation(function (
    this: Server,
    event: string | symbol,
    ...args: unknown[]
  ) {
    if (event === "connection") Object.defineProperty(args[0] as Socket, "remoteAddress", { get: () => peer });
    return emit.call(this, event, ...args);
  });
  try {
    // A fresh connection, so the spoofed peer is the one this request arrives on.
    return await send(target, "/dashboard/api/session", "POST", pageHeaders(target), JSON.stringify({ credential }));
  } finally {
    spy.mockRestore();
  }
}

/** An event stream held open: resolves once the daemon has begun it. */
async function stream(target: Target, cookie: string) {
  const res = await open(target, "/dashboard/api/events", "GET", { ...pageHeaders(target), cookie });
  expect(res.statusCode).toBe(200);
  const ended = new Promise<void>((resolve) => {
    res.on("end", resolve);
    res.on("close", resolve);
  });
  res.resume();
  return { ended, destroy: () => res.destroy() };
}

afterEach(() => {
  vi.unstubAllEnvs();
  vi.useRealTimers();
});

describe("the owner's dashboard methods on a daemon that carries the dashboard", () => {
  let h: Harness;
  let storeDir: string;
  let main: Target;
  let targets: Target[];
  let dashboardToken: string;

  beforeAll(async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    storeDir = await mkdtemp(join(tmpdir(), "orrery-dash-2017-"));
    await chmod(storeDir, 0o700);
    h = await harness({}, undefined, {
      identity: createDaemonIdentity("22222222-2222-4222-8222-222222222222"),
      dashboard: { assets, listeners: linux ? ["main", "tailnet-ingress"] : ["main"], ingressOrigin: INGRESS_ORIGIN },
      ...(linux ? { tailnetIngress: { socketPath: join(storeDir, "ingress.sock") } } : {}),
    });
    vi.unstubAllEnvs();
    main = { listener: "main", url: h.daemon.url };
    targets = [main, ...(linux ? [{ listener: "tailnet-ingress", socketPath: h.daemon.ingressSocket! } as const] : [])];
    dashboardToken = (await h.credentials.issue({ principal: "panel", preset: "dashboard" })).token;
  });
  afterAll(async () => {
    await h?.close();
    await rm(storeDir, { recursive: true, force: true });
  });

  const result = async <T>(token: string, method: string, params: unknown = {}): Promise<T> => {
    const reply = await h.rpc(token, method, params);
    expect(reply.body.ok, `${method}: ${JSON.stringify(reply.body.error)}`).toBe(true);
    return reply.body.result as T;
  };
  const list = async (): Promise<DashboardSessionRow[]> =>
    DashboardSessionsListResultSchema.parse(await result(h.tokens.owner, "dashboard.sessions.list")).sessions;

  it("lists all three in hello for the owner, and none is a browser session's", async () => {
    const hello = await result<{ methods: string[] }>(h.tokens.owner, "hello", {
      client: "test",
      protocol: PROTOCOL_VERSION,
    });
    for (const method of DASHBOARD_OWNER_METHODS) expect(hello.methods).toContain(method);
    for (const method of DASHBOARD_OWNER_METHODS) expect(DASHBOARD_METHODS as readonly string[]).not.toContain(method);
  });

  it("says where the dashboard is served, its role and how many sessions are open", async () => {
    const status = DashboardStatusResultSchema.parse(await result(h.tokens.owner, "dashboard.status"));
    expect(status).toMatchObject({ served: true, role: "standalone", members: [], sessions: { max: 32 } });
    expect(status.listeners).toEqual([
      { name: "main", url: `${h.daemon.url}/dashboard/` },
      ...(linux ? [{ name: "tailnet-ingress", url: `${INGRESS_ORIGIN}/dashboard/` }] : []),
    ]);
  });

  it("refuses a viewer and a dashboard credential, and a browser session made from the owner's", async () => {
    for (const token of [h.tokens.viewer, dashboardToken, h.tokens.alice])
      for (const method of DASHBOARD_OWNER_METHODS) {
        const params = method === "dashboard.sessions.revoke" ? { id: "ds_AAAAAAAAAAAAAAAA" } : {};
        expect((await h.rpc(token, method, params)).body.error?.code, method).toBe("AUTH_FORBIDDEN");
      }
    for (const target of targets) {
      const cookie = cookieOf(await signIn(target, h.tokens.owner));
      for (const method of DASHBOARD_OWNER_METHODS) {
        const params = method === "dashboard.sessions.revoke" ? { id: "ds_AAAAAAAAAAAAAAAA" } : {};
        const reply = await pageRpc(target, cookie, method, params);
        expect(reply.json?.error?.code, `${target.listener} ${method}`).toBe("AUTH_FORBIDDEN");
      }
      expect(h.audit.records.at(-1)).toMatchObject({ event: "authz.denied", reason: "not-a-dashboard-method" });
      await send(target, "/dashboard/api/session", "DELETE", { ...pageHeaders(target), cookie });
    }
  });

  it("lists a session by a public id, with its client address, and never its cookie or a token", async () => {
    const reply = await signInFrom(main, h.tokens.viewer);
    expect(reply.status).toBe(200);
    const cookie = cookieOf(reply);
    const value = cookieValue(cookie);
    const rows = await list();
    const mine = rows.filter((row) => row.credentialId === h.ids.viewer);
    expect(mine).toHaveLength(1);
    const row = mine[0]!;
    expect(row).toMatchObject({ principal: "viewer", listener: "main", remote: PEER, streams: 0 });
    expect(row.id).toMatch(SESSION_ID);
    expect(Date.parse(row.idleExpiresAt)).toBeLessThanOrEqual(Date.parse(row.expiresAt));
    // Nothing in the answer is the cookie, its hash, or any part of a token.
    const listed = JSON.stringify(rows);
    expect(listed).not.toContain(value);
    expect(listed).not.toContain(createHash("sha256").update(value, "utf8").digest("hex"));
    expect(listed).not.toContain(createHash("sha256").update(value, "utf8").digest("base64url"));
    for (const token of Object.values(h.tokens)) expect(listed).not.toContain(token.split(".")[2]!);
    // The audit record of the sign-in names the same public id, and the simulated peer.
    expect(h.audit.records).toContainEqual(
      expect.objectContaining({ event: "session.opened", target: { listener: "main", session: row.id }, remote: PEER }),
    );
    const status = DashboardStatusResultSchema.parse(await result(h.tokens.owner, "dashboard.status"));
    expect(status.sessions.open).toBe(rows.length);
    await send(main, "/dashboard/api/session", "DELETE", { ...pageHeaders(main), cookie });
    expect((await list()).some((listedRow) => listedRow.id === row.id)).toBe(false);
  });

  it("revokes one session: its next request is refused and its streams end, and the credential still signs in", async () => {
    for (const target of targets) {
      const cookie = cookieOf(await signIn(target, h.tokens.viewer));
      const other = cookieOf(await signIn(target, h.tokens.viewer));
      const held = await stream(target, cookie);
      const row = (await list()).find((r) => r.listener === target.listener && r.streams === 1)!;
      expect(row).toBeDefined();
      const before = h.audit.records.length;

      const revoked = await result<{ id: string; revoked: boolean }>(h.tokens.owner, "dashboard.sessions.revoke", {
        id: row.id,
      });
      expect(revoked).toEqual({ id: row.id, revoked: true });
      // The stream ends now, not at the next revalidation.
      await held.ended;
      const refused = await whoIs(target, cookie);
      expect(refused.status).toBe(401);
      expect(refused.json?.error?.code).toBe("AUTH_INVALID");
      expect((await pageRpc(target, cookie, "dashboard.session")).status).toBe(401);
      // Only that session: the other one made from the same credential still answers.
      expect((await whoIs(target, other)).status).toBe(200);
      // The credential is untouched.
      const again = await signIn(target, h.tokens.viewer);
      expect(again.status).toBe(200);

      const records = h.audit.records.slice(before);
      expect(records).toContainEqual(
        expect.objectContaining({
          event: "operation",
          operation: "dashboard.sessions.revoke",
          outcome: "succeeded",
          target: { id: row.id },
          actor: expect.objectContaining({ principal: "owner" }),
        }),
      );
      expect(records).toContainEqual(
        expect.objectContaining({
          event: "session.closed",
          reason: "revoked",
          target: { listener: target.listener, session: row.id },
          actor: expect.objectContaining({ principal: "viewer", credential: h.ids.viewer }),
        }),
      );
      const audited = JSON.stringify(records);
      expect(audited).not.toContain(cookieValue(cookie));
      expect(audited).not.toContain(h.tokens.viewer.split(".")[2]!);

      // Asking twice is safe, and an id nobody holds is no session.
      expect(await result(h.tokens.owner, "dashboard.sessions.revoke", { id: row.id })).toEqual({
        id: row.id,
        revoked: false,
      });
      for (const c of [other, cookieOf(again)])
        await send(target, "/dashboard/api/session", "DELETE", { ...pageHeaders(target), cookie: c });
    }
  });

  it("refuses an id that is not a public id, and never takes a cookie value for one", async () => {
    const cookie = cookieOf(await signIn(main, h.tokens.viewer));
    for (const id of [cookieValue(cookie), "ds_short", "AAAAAAAAAAAAAAAAAAA", ""])
      expect((await h.rpc(h.tokens.owner, "dashboard.sessions.revoke", { id })).body.error?.code).toBe(
        "PROTOCOL_MESSAGE",
      );
    expect((await whoIs(main, cookie)).status).toBe(200);
    await send(main, "/dashboard/api/session", "DELETE", { ...pageHeaders(main), cookie });
  });

  it("ends a session whose credential was revoked as it lists, and says so in the audit log", async () => {
    const issued = await h.credentials.issue({ principal: "short", preset: "viewer" });
    const cookie = cookieOf(await signIn(main, issued.token));
    const row = (await list()).find((r) => r.credentialId === issued.credential.id)!;
    expect(row).toBeDefined();
    await h.credentials.revoke(issued.credential.id);
    expect((await list()).some((r) => r.id === row.id)).toBe(false);
    expect(h.audit.records).toContainEqual(
      expect.objectContaining({
        event: "session.closed",
        reason: "credential-revoked",
        target: { listener: "main", session: row.id },
      }),
    );
    expect((await whoIs(main, cookie)).status).toBe(401);
  });
});

describe("where the owner's methods exist", () => {
  let daemon: DaemonHandle | undefined;
  afterEach(async () => {
    await daemon?.close();
    daemon = undefined;
  });

  async function start(extra: { flag: boolean; dashboard?: boolean; control?: boolean }) {
    vi.stubEnv("ORRERY_EXPERIMENTAL", extra.flag ? "daemon-dashboard" : "");
    const credentials = new CredentialStore();
    const owner = await credentials.issue({ principal: "owner", preset: "owner" });
    daemon = await startDaemon({
      orreryVersion: "0",
      capabilities: [],
      auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver, audit: new MemoryAuditSink() },
      ...(extra.dashboard ? { dashboard: { assets, listeners: ["main"] } } : {}),
      ...(extra.control ? { control: {} as never } : {}),
    });
    const call = async (method: string, params: unknown = {}) => {
      const res = await fetch(`${daemon!.url}/rpc`, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: `Bearer ${owner.token}` },
        body: JSON.stringify({ kind: "request", id: 1, method, params }),
      });
      return (await res.json()) as { ok: boolean; result?: { methods?: string[] }; error?: { code: string } };
    };
    const methods = (await call("hello", { client: "test", protocol: PROTOCOL_VERSION })).result?.methods ?? [];
    return { call, methods, credentials };
  }

  it("lists none of them with the flag off, and answers none", async () => {
    const { call, methods } = await start({ flag: false, dashboard: true, control: true });
    for (const method of DASHBOARD_OWNER_METHODS) {
      expect(methods).not.toContain(method);
      expect((await call(method, method.endsWith("revoke") ? { id: "ds_AAAAAAAAAAAAAAAA" } : {})).ok).toBe(false);
    }
  });

  it("has no revoke on a daemon that does not write (--read-only)", async () => {
    const { call, methods } = await start({ flag: true, dashboard: true });
    expect(methods).toContain("dashboard.status");
    expect(methods).toContain("dashboard.sessions.list");
    expect(methods).not.toContain("dashboard.sessions.revoke");
    expect((await call("dashboard.sessions.revoke", { id: "ds_AAAAAAAAAAAAAAAA" })).ok).toBe(false);
  });

  it("says the dashboard is not served when no listener carries it", async () => {
    const { call, methods } = await start({ flag: true, control: true });
    expect(methods).toContain("dashboard.sessions.revoke");
    const status = DashboardStatusResultSchema.parse((await call("dashboard.status")).result);
    expect(status).toEqual({
      served: false,
      listeners: [],
      role: "standalone",
      sessions: { open: 0, max: 32 },
      members: [],
    });
    expect((await call("dashboard.sessions.list")).result).toEqual({ sessions: [] });
    expect((await call("dashboard.sessions.revoke", { id: "ds_AAAAAAAAAAAAAAAA" })).result).toEqual({
      id: "ds_AAAAAAAAAAAAAAAA",
      revoked: false,
    });
  });

  it("drops an idle session from the list on a faked clock, and never lists one past its end", async () => {
    vi.useFakeTimers({ toFake: ["Date"], now: Date.parse("2026-12-11T00:00:00.000Z") });
    const { call, credentials } = await start({ flag: true, dashboard: true, control: true });
    const viewer = await credentials.issue({ principal: "viewer", preset: "viewer" });
    const target = { listener: "main", url: daemon!.url } as const;
    const cookie = cookieOf(await signIn(target, viewer.token));
    const listed = async () =>
      DashboardSessionsListResultSchema.parse((await call("dashboard.sessions.list")).result).sessions;
    const [row] = await listed();
    expect(row).toMatchObject({
      createdAt: "2026-12-11T00:00:00.000Z",
      idleExpiresAt: "2026-12-11T12:00:00.000Z",
      expiresAt: "2026-12-18T00:00:00.000Z",
    });
    // Used an hour later: its idle end moves, its end does not.
    vi.setSystemTime(Date.parse("2026-12-11T01:00:00.000Z"));
    expect((await whoIs(target, cookie)).status).toBe(200);
    expect((await listed())[0]).toMatchObject({
      lastSeenAt: "2026-12-11T01:00:00.000Z",
      idleExpiresAt: "2026-12-11T13:00:00.000Z",
    });
    // Twelve idle hours later it is gone from the list, and its cookie is no session.
    vi.setSystemTime(Date.parse("2026-12-11T13:00:00.000Z"));
    expect(await listed()).toEqual([]);
    expect((await whoIs(target, cookie)).status).toBe(401);
  });
});

describe("DashboardSessions' public ids", () => {
  const limits = { idleMs: 1_000, absoluteMs: 5_000, maxSessions: 3, maxStreamsPerSession: 4 };
  const who = { id: "viewer", credentialId: "AAAAAAAAAAAA" };

  it("draws a public id apart from the cookie, lists without touching, and revokes by it", () => {
    let now = 0;
    const ended: string[] = [];
    const sessions = new DashboardSessions(
      limits,
      () => now,
      (session, why) => ended.push(`${session.id} ${why}`),
    );
    const a = sessions.open(who, "main", "127.0.0.9");
    const b = sessions.open(who, "main");
    expect(a.session.id).toMatch(SESSION_ID);
    expect(a.session.id).not.toBe(b.session.id);
    expect(a.session.id).not.toContain(a.value.slice(0, 16));
    expect(a.session.remote).toBe("127.0.0.9");
    expect(b.session.remote).toBeUndefined();
    now = 500;
    expect(sessions.resolve(b.value, "main").ok).toBe(true);
    // The most recently used first; listing is no use of a session.
    expect(sessions.list().map((s) => s.id)).toEqual([b.session.id, a.session.id]);
    expect(sessions.list()[1]!.lastUsedAt).toBe(0);
    expect(sessions.revoke(a.session.id)).toBe(a.session);
    expect(sessions.revoke(a.session.id)).toBeUndefined();
    expect(sessions.resolve(a.value, "main")).toMatchObject({ ok: false, reason: "unknown" });
    // An end it was asked for is the caller's to audit.
    expect(ended).toEqual([]);
    // Idle sessions leave the list, told as idle.
    now = 1_600;
    expect(sessions.list()).toEqual([]);
    expect(ended).toEqual([`${b.session.id} idle`]);
  });

  it("refuses a session limit above what one list carries", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    const bindings = { main: { host: "127.0.0.1", trustedProxies: [] }, tailnetIngress: false };
    expect(() => dashboardMount({ assets, listeners: ["main"], sessions: { maxSessions: 1025 } }, bindings)).toThrow(
      /must not exceed 1024/,
    );
    expect(
      dashboardMount({ assets, listeners: ["main"], sessions: { maxSessions: 1024 } }, bindings)?.sessions.maxSessions,
    ).toBe(1024);
  });
});
