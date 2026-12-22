/**
 * #2018: approve-in-app sign-in (protocol 2.99), on a real daemon in-process over 127.0.0.1 and,
 * on Linux, the tailnet ingress socket.
 *
 * Synthetic data only. A client address other than the runner's own is simulated by setting
 * `remoteAddress` on the accepted socket (the #2011 pattern), so nothing depends on the runner's
 * network. Time runs on a faked `Date`, never on waiting: each test starts six minutes after the
 * last, so earlier requests have ended and the limiters' windows have passed.
 */
import { request, type IncomingHttpHeaders, type IncomingMessage } from "node:http";
import { chmod, mkdtemp, readFile, rm } from "node:fs/promises";
import { Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import {
  DASHBOARD_SIGNIN_CODE_ALPHABET,
  DASHBOARD_SIGNIN_LIMITS,
  DASHBOARD_SIGNIN_METHODS,
  DashboardSignInApproveResultSchema,
  DashboardSignInPendingResultSchema,
  DashboardSignInStartSchema,
  DashboardSignInWaitSchema,
  DashboardSessionsListResultSchema,
  PROTOCOL_VERSION,
  type DashboardSignInApproveResult,
} from "@orrery/protocol";
import { startDaemon, type DaemonHandle } from "@orrery/daemon";
import { withFileLock } from "@orrery/store";
import {
  CredentialStore,
  MemoryAuditSink,
  writePrivateFile,
  type CredentialRecord,
  OwnershipStore,
  PRESETS,
  type Permission,
  type Principal,
  type ResourceResolver,
  type ResourceScope,
} from "../src/auth/index.js";
import { dashboardSignInApprove, signInIssuer, type DashboardOwnerSource } from "../src/dashboard/owner.js";
import { DASHBOARD_METHODS } from "../src/dashboard/methods.js";
import { DashboardSignIns } from "../src/dashboard/signin.js";
import { harness, type Harness } from "./security-harness.js";

const linux = process.platform === "linux";
const INGRESS_ORIGIN = "https://daemon.example.ts.net";
const START = Date.parse("2026-12-11T00:00:00.000Z");
const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};
const assets = { get: () => undefined };
const CODE = new RegExp(`^[${DASHBOARD_SIGNIN_CODE_ALPHABET}]{4}-[${DASHBOARD_SIGNIN_CODE_ALPHABET}]{4}$`);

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

/** Run `fn` with every connection accepted meanwhile reporting `peer` as its address. */
async function fromPeer<T>(peer: string | undefined, fn: () => Promise<T>): Promise<T> {
  if (!peer) return fn();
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
    return await fn();
  } finally {
    spy.mockRestore();
  }
}

const cookies = (reply: Reply): string[] => (reply.headers["set-cookie"] ?? []).map((c) => c.split(";")[0]!);
const named = (reply: Reply, name: string): string | undefined =>
  cookies(reply).find((c) => c.startsWith(`${name}=`) || c.startsWith(`__Host-${name}=`));
const pendingName = "orrery-dash-pending";
const sessionName = "orrery-dash";

const ask = (target: Target, peer?: string, cookie?: string) =>
  fromPeer(peer, () =>
    send(target, "/dashboard/api/signin", "POST", { ...pageHeaders(target), ...(cookie ? { cookie } : {}) }, "{}"),
  );
const wait = (target: Target, cookie?: string) =>
  send(target, "/dashboard/api/signin/wait", "POST", { ...pageHeaders(target), ...(cookie ? { cookie } : {}) }, "{}");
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

/** A browser that asked: its pre-session cookie and the code it shows. */
async function asked(target: Target, peer?: string): Promise<{ cookie: string; code: string; reply: Reply }> {
  const reply = await ask(target, peer);
  expect(reply.status, reply.text).toBe(200);
  const start = DashboardSignInStartSchema.parse(reply.json);
  const cookie = named(reply, pendingName);
  expect(cookie).toBeDefined();
  return { cookie: cookie!, code: start.code, reply };
}

afterEach(() => {
  vi.unstubAllEnvs();
});

describe("approve-in-app sign-in on a daemon that carries the dashboard and writes", () => {
  let h: Harness;
  let storeDir: string;
  let main: Target;
  let targets: Target[];
  let dashboardToken: string;
  let now = START;

  beforeAll(async () => {
    vi.useFakeTimers({ toFake: ["Date"], now: START });
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    storeDir = await mkdtemp(join(tmpdir(), "orrery-dash-2018-"));
    await chmod(storeDir, 0o700);
    h = await harness({}, undefined, {
      dashboard: { assets, listeners: linux ? ["main", "tailnet-ingress"] : ["main"], ingressOrigin: INGRESS_ORIGIN },
      ...(linux ? { tailnetIngress: { socketPath: join(storeDir, "ingress.sock") } } : {}),
    });
    vi.unstubAllEnvs();
    main = { listener: "main", url: h.daemon.url };
    targets = [main, ...(linux ? [{ listener: "tailnet-ingress", socketPath: h.daemon.ingressSocket! } as const] : [])];
    dashboardToken = (await h.credentials.issue({ principal: "panel", preset: "dashboard" })).token;
  });
  beforeEach(() => {
    // Six minutes on: every earlier request has ended, and every limiter's window has passed.
    now += DASHBOARD_SIGNIN_LIMITS.ttlMs + 60_000;
    vi.setSystemTime(now);
  });
  afterAll(async () => {
    vi.useRealTimers();
    await h?.close();
    await rm(storeDir, { recursive: true, force: true });
  });

  const result = async <T>(token: string, method: string, params: unknown = {}): Promise<T> => {
    const reply = await h.rpc(token, method, params);
    expect(reply.body.ok, `${method}: ${JSON.stringify(reply.body.error)}`).toBe(true);
    return reply.body.result as T;
  };
  const pending = async () =>
    DashboardSignInPendingResultSchema.parse(await result(h.tokens.owner, "dashboard.signin.pending")).requests;
  const approve = async (code: string, extra: Record<string, unknown> = {}) =>
    DashboardSignInApproveResultSchema.parse(
      await result(h.tokens.owner, "dashboard.signin.approve", { code, ...extra }),
    );

  it("lists the three in hello for the owner, and none is a browser session's", async () => {
    const hello = await result<{ methods: string[] }>(h.tokens.owner, "hello", {
      client: "test",
      protocol: PROTOCOL_VERSION,
    });
    for (const method of DASHBOARD_SIGNIN_METHODS) {
      expect(hello.methods).toContain(method);
      expect(DASHBOARD_METHODS as readonly string[]).not.toContain(method);
    }
  });

  it("signs in exactly the browser that asked, with a fresh credential nobody sees the token of", async () => {
    for (const target of targets) {
      const peer = target.listener === "main" ? "127.0.0.42" : undefined;
      const before = h.audit.records.length;
      const browser = await asked(target, peer);
      expect(browser.code).toMatch(CODE);
      // The cookie is HttpOnly, SameSite=Strict and lives as long as the request; Secure and
      // __Host- on https.
      const set = browser.reply.headers["set-cookie"]![0]!;
      expect(set).toContain("HttpOnly");
      expect(set).toContain("SameSite=Strict");
      expect(set).toContain(`Max-Age=${DASHBOARD_SIGNIN_LIMITS.ttlMs / 1000}`);
      if (target.listener !== "main") expect(set).toMatch(/^__Host-orrery-dash-pending=.*; Secure/);
      // The code is in no URL, header or cookie: the answer's body only.
      expect(JSON.stringify(browser.reply.headers)).not.toContain(browser.code);

      // The owner sees it with its listener and client address.
      const [row] = (await pending()).filter((r) => r.code === browser.code);
      expect(row).toMatchObject({
        listener: target.listener,
        remote: target.listener === "main" ? "127.0.0.42" : "100.64.0.7",
      });

      // Waiting says waiting and when it ends, and nothing else.
      const waiting = await wait(target, browser.cookie);
      expect(waiting.status).toBe(200);
      expect(DashboardSignInWaitSchema.parse(waiting.json)).toEqual({ state: "waiting", expiresAt: row!.expiresAt });
      expect(waiting.headers["set-cookie"]).toBeUndefined();

      // Another browser that learned the code: one with no cookie, one with its own request.
      const other = await asked(target);
      const approved = await approve(browser.code.toLowerCase());
      expect(approved).toMatchObject({ approved: true, preset: "dashboard" });
      const { credentialId, principal, expiresAt } = approved as Extract<
        DashboardSignInApproveResult,
        { approved: true }
      >;
      expect(principal).toMatch(new RegExp(`^browser-${target.listener}-[A-Za-z0-9]{8}$`));
      expect(Date.parse(expiresAt)).toBe(Date.now() + 7 * 24 * 3_600_000);
      expect((await wait(target)).status).toBe(401);
      expect(DashboardSignInWaitSchema.parse((await wait(target, other.cookie)).json)).toMatchObject({
        state: "waiting",
      });
      // No longer listed as waiting once approved.
      expect((await pending()).map((r) => r.code)).not.toContain(browser.code);

      // The browser that asked gets the session, once, and its pre-session cookie is cleared.
      const claimed = await wait(target, browser.cookie);
      expect(claimed.status, claimed.text).toBe(200);
      const answer = DashboardSignInWaitSchema.parse(claimed.json);
      expect(answer).toMatchObject({
        state: "approved",
        session: { principal, credentialId, listener: target.listener },
      });
      const session = named(claimed, sessionName)!;
      expect(session).toBeDefined();
      expect(claimed.headers["set-cookie"]!.some((c) => /pending=; .*Max-Age=0/.test(c))).toBe(true);
      const who = await whoIs(target, session);
      expect(who.status, who.text).toBe(200);
      expect(who.json).toMatchObject({ principal, credentialId, mode: "read-only" });
      expect((await wait(target, browser.cookie)).status).toBe(401);

      // The credential is an ordinary one: listed, read-only, expiring, never the owner's grants.
      const listed = h.credentials.list().find((c) => c.id === credentialId)!;
      expect(listed).toMatchObject({ principal, expiresAt });
      expect(listed.permissions).not.toContain("config.write");
      expect(listed.label).toContain(target.listener);

      // Nothing the daemon answered or audited carries the token's secret; the audit names the
      // credential and never the code.
      const records = h.audit.records.slice(before);
      expect(records).toContainEqual(
        expect.objectContaining({
          event: "operation",
          operation: "dashboard.signin.approve",
          outcome: "succeeded",
          target: { credentialId },
          actor: expect.objectContaining({ principal: "owner" }),
        }),
      );
      expect(records).toContainEqual(
        expect.objectContaining({
          event: "session.opened",
          reason: "approved",
          actor: expect.objectContaining({ principal, credential: credentialId }),
        }),
      );
      expect(records).toContainEqual(
        expect.objectContaining({ event: "signin.requested", target: { listener: target.listener } }),
      );
      const audited = JSON.stringify(records);
      for (const code of [browser.code, browser.code.replace("-", "")]) expect(audited).not.toContain(code);
      expect(audited).not.toContain(browser.cookie.split("=")[1]!);
      for (const text of [JSON.stringify(approved), claimed.text, waiting.text, browser.reply.text])
        expect(text).not.toMatch(/orca1\./);
      await send(target, "/dashboard/api/session", "DELETE", { ...pageHeaders(target), cookie: session });
    }
  });

  it("makes a session indistinguishable from a pasted credential's: listed, revocable by id and by credential", async () => {
    const browser = await asked(main);
    const approved = (await approve(browser.code, { preset: "viewer" })) as Extract<
      DashboardSignInApproveResult,
      { approved: true }
    >;
    expect(approved.preset).toBe("viewer");
    const session = named(await wait(main, browser.cookie), sessionName)!;
    const rows = DashboardSessionsListResultSchema.parse(
      await result(h.tokens.owner, "dashboard.sessions.list"),
    ).sessions;
    const row = rows.find((r) => r.credentialId === approved.credentialId)!;
    expect(row).toMatchObject({ principal: approved.principal, listener: "main" });
    // Revoked by its public id: the session ends, the credential is untouched.
    expect(await result(h.tokens.owner, "dashboard.sessions.revoke", { id: row.id })).toEqual({
      id: row.id,
      revoked: true,
    });
    expect((await pageRpc(main, session, "dashboard.session")).status).toBe(401);
    expect(h.credentials.current(approved.credentialId).ok).toBe(true);

    // Another approval, then the credential revoked: that session ends too.
    const again = await asked(main);
    const second = (await approve(again.code)) as Extract<DashboardSignInApproveResult, { approved: true }>;
    const cookie = named(await wait(main, again.cookie), sessionName)!;
    expect((await whoIs(main, cookie)).status).toBe(200);
    await h.credentials.revoke(second.credentialId);
    expect((await pageRpc(main, cookie, "dashboard.session")).status).toBe(401);
  });

  it("refuses a request the owner denied, and voids one after three wrong codes", async () => {
    const denied = await asked(main);
    expect(await result(h.tokens.owner, "dashboard.signin.deny", { code: denied.code })).toEqual({ denied: true });
    const refused = await wait(main, denied.cookie);
    expect(refused.status).toBe(401);
    expect(refused.json?.error?.code).toBe("AUTH_INVALID");
    expect(refused.headers["set-cookie"]!.some((c) => /pending=; .*Max-Age=0/.test(c))).toBe(true);
    expect((await approve(denied.code)).approved).toBe(false);

    const browser = await asked(main, "127.0.0.43");
    const wrong = browser.code.startsWith("2222") ? "3333-3333" : "2222-2222";
    for (let i = 0; i < DASHBOARD_SIGNIN_LIMITS.maxWrongAnswers - 1; i++)
      expect((await approve(wrong)).approved).toBe(false);
    // Two wrong answers: it still waits.
    expect((await pending()).map((r) => r.code)).toContain(browser.code);
    expect(await result(h.tokens.owner, "dashboard.signin.deny", { code: wrong })).toEqual({ denied: false });
    // The third wrong answer (a deny counts too) voids it: the right code then signs in nobody.
    expect(await pending()).toEqual([]);
    expect((await approve(browser.code)).approved).toBe(false);
    expect((await wait(main, browser.cookie)).status).toBe(401);
    expect(h.audit.records).toContainEqual(
      expect.objectContaining({ event: "signin.ended", reason: "voided", remote: "127.0.0.43" }),
    );
    // A malformed code is refused before it is compared, and is no wrong answer.
    for (const code of ["", "ABCD-EFG", "ABCD-EFGO", "ABCD-EFGH-J", "abcdefgh1"])
      expect((await h.rpc(h.tokens.owner, "dashboard.signin.approve", { code })).body.error?.code, code).toBe(
        "PROTOCOL_MESSAGE",
      );
  });

  it("expires a request after five minutes, and revokes an approval nobody claimed", async () => {
    const lapsed = await asked(main);
    vi.setSystemTime((now += DASHBOARD_SIGNIN_LIMITS.ttlMs));
    expect((await wait(main, lapsed.cookie)).status).toBe(401);
    expect((await approve(lapsed.code)).approved).toBe(false);

    vi.setSystemTime((now += 60_000));
    const unclaimed = await asked(main);
    const approved = (await approve(unclaimed.code)) as Extract<DashboardSignInApproveResult, { approved: true }>;
    expect(h.credentials.current(approved.credentialId).ok).toBe(true);
    vi.setSystemTime((now += DASHBOARD_SIGNIN_LIMITS.ttlMs));
    expect(await pending()).toEqual([]);
    await vi.waitFor(() => expect(h.credentials.current(approved.credentialId).ok).toBe(false));
    expect((await wait(main, unclaimed.cookie)).status).toBe(401);
    expect(h.audit.records).toContainEqual(
      expect.objectContaining({ event: "signin.ended", reason: "expired-unclaimed" }),
    );
  });

  it("checks the approval's end, before the code, so a mistyped date is no wrong answer", async () => {
    const browser = await asked(main);
    for (const expiresAt of [
      new Date(Date.now() + 30_000).toISOString(),
      new Date(Date.now() + 31 * 24 * 3_600_000).toISOString(),
    ]) {
      const reply = await h.rpc(h.tokens.owner, "dashboard.signin.approve", { code: browser.code, expiresAt });
      expect(reply.body.error?.code).toBe("PROTOCOL_MESSAGE");
    }
    expect((await pending()).map((r) => r.code)).toEqual([browser.code]);
    const end = new Date(Date.now() + 3_600_000).toISOString();
    expect(await approve(browser.code, { expiresAt: end })).toMatchObject({ approved: true, expiresAt: end });
    const claimed = DashboardSignInWaitSchema.parse((await wait(main, browser.cookie)).json);
    // The session ends no later than its credential.
    expect(claimed.state === "approved" && claimed.session.expiresAt).toBe(end);
  });

  it("limits asking per address before any work, and holds at most five requests", async () => {
    // Three a minute from one address; the fourth is refused and nothing is made.
    for (let i = 0; i < DASHBOARD_SIGNIN_LIMITS.startsPerAddress; i++) await asked(main, "127.0.0.50");
    const limited = await ask(main, "127.0.0.50");
    expect(limited.status).toBe(429);
    expect(limited.headers["retry-after"]).toMatch(/^\d+$/);
    expect(limited.headers["set-cookie"]).toBeUndefined();
    expect(await pending()).toHaveLength(3);
    expect(h.audit.records.at(-1)).toMatchObject({ reason: "dashboard-signin-rate-limited", remote: "127.0.0.50" });
    // Five at most wait on the daemon, whoever asks.
    await asked(main, "127.0.0.51");
    await asked(main, "127.0.0.52");
    const full = await ask(main, "127.0.0.53");
    expect(full.status).toBe(429);
    expect(h.audit.records.at(-1)).toMatchObject({ reason: "dashboard-signin-full" });
    expect(await pending()).toHaveLength(DASHBOARD_SIGNIN_LIMITS.maxWaiting);
  });

  it("takes requests that arrive together against the same limit", async () => {
    const replies = await fromPeer("127.0.0.60", () =>
      Promise.all(
        Array.from({ length: 6 }, () => send(main, "/dashboard/api/signin", "POST", pageHeaders(main), "{}")),
      ),
    );
    expect(replies.filter((r) => r.status === 200)).toHaveLength(DASHBOARD_SIGNIN_LIMITS.startsPerAddress);
    expect(replies.filter((r) => r.status === 429)).toHaveLength(6 - DASHBOARD_SIGNIN_LIMITS.startsPerAddress);
  });

  it("replaces a browser's own earlier request when it asks again", async () => {
    const first = await asked(main);
    const second = await ask(main, undefined, first.cookie);
    const code = DashboardSignInStartSchema.parse(second.json).code;
    expect((await pending()).map((r) => r.code)).toEqual([code]);
    expect((await wait(main, first.cookie)).status).toBe(401);
  });

  it("refuses a cross-site request, and takes a pre-session cookie for no session", async () => {
    const { origin: _origin, ...noOrigin } = pageHeaders(main);
    expect((await send(main, "/dashboard/api/signin", "POST", noOrigin, "{}")).status).toBe(403);
    const { "x-orrery-dashboard": _h, ...noHeader } = pageHeaders(main);
    expect((await send(main, "/dashboard/api/signin", "POST", noHeader, "{}")).status).toBe(403);
    expect(
      (
        await send(
          main,
          "/dashboard/api/signin",
          "POST",
          { ...pageHeaders(main), origin: "https://elsewhere.example" },
          "{}",
        )
      ).status,
    ).toBe(403);
    expect(await pending()).toEqual([]);
    const browser = await asked(main);
    // A pre-session cookie, even renamed as a session cookie, is no session.
    const value = browser.cookie.split("=")[1]!;
    expect((await pageRpc(main, `${sessionName}=${value}`, "dashboard.session")).status).toBe(401);
    expect((await pageRpc(main, browser.cookie, "dashboard.session")).status).toBe(401);
    // A wait on the other listener with this listener's cookie is nothing.
    if (linux) {
      const ingress = targets[1]!;
      expect((await wait(ingress, `__Host-${pendingName}=${value}`)).status).toBe(401);
    }
  });

  it("refuses viewer and dashboard credentials, and a browser session made from the owner's", async () => {
    for (const token of [h.tokens.viewer, dashboardToken, h.tokens.alice])
      for (const method of DASHBOARD_SIGNIN_METHODS) {
        const params = method === "dashboard.signin.pending" ? {} : { code: "ABCD-EFGH" };
        expect((await h.rpc(token, method, params)).body.error?.code, method).toBe("AUTH_FORBIDDEN");
      }
    const signedIn = await send(
      main,
      "/dashboard/api/session",
      "POST",
      pageHeaders(main),
      JSON.stringify({ credential: h.tokens.owner }),
    );
    const cookie = named(signedIn, sessionName)!;
    const browser = await asked(main);
    for (const method of DASHBOARD_SIGNIN_METHODS) {
      const params = method === "dashboard.signin.pending" ? {} : { code: browser.code };
      const reply = await pageRpc(main, cookie, method, params);
      expect(reply.json?.error?.code, method).toBe("AUTH_FORBIDDEN");
    }
    expect(h.audit.records.at(-1)).toMatchObject({ event: "authz.denied", reason: "not-a-dashboard-method" });
    // The browser's request was never approved by any of that.
    expect(DashboardSignInWaitSchema.parse((await wait(main, browser.cookie)).json).state).toBe("waiting");
    await send(main, "/dashboard/api/session", "DELETE", { ...pageHeaders(main), cookie });
  });

  it("refuses a config writer that may not issue, minting nothing and leaving the request waiting", async () => {
    const issue = async (principal: string, permissions: Permission[]) =>
      (await h.credentials.issue({ principal, permissions, scope: { workflows: "*", runs: "all" } })).token;
    const dashboardGrants = [...PRESETS.dashboard.permissions];
    // The zero-touch setup's credential: config.read and config.write, nothing else.
    const setup = await issue("setup", ["config.read", "config.write"]);
    // Every grant the issued credential would hold, and config.write, but not permissions.grant.
    const writer = await issue("writer", ["config.read", "config.write", ...dashboardGrants]);
    // permissions.grant and config.write, but not host.telemetry.read, which `dashboard` grants.
    const granter = await issue("granter", [
      "permissions.grant",
      "config.read",
      "config.write",
      ...dashboardGrants.filter((p) => p !== "host.telemetry.read"),
    ]);
    const browser = await asked(main);
    const before = h.credentials.list().length;
    const audited = h.audit.records.length;
    for (const [token, who] of [
      [setup, "setup"],
      [writer, "writer"],
      [granter, "granter"],
    ] as const) {
      const reply = await h.rpc(token, "dashboard.signin.approve", { code: browser.code });
      expect(reply.body.error?.code, who).toBe("AUTH_FORBIDDEN");
    }
    // The first two fail the guard; the third the issuance rule, before the code is looked at.
    const records = h.audit.records.slice(audited);
    expect(records).toContainEqual(
      expect.objectContaining({
        event: "authz.denied",
        operation: "dashboard.signin.approve",
        reason: "missing-permission:permissions.grant",
        actor: expect.objectContaining({ principal: "setup" }),
      }),
    );
    expect(records).toContainEqual(
      expect.objectContaining({
        operation: "dashboard.signin.approve",
        outcome: "failed",
        actor: expect.objectContaining({ principal: "granter" }),
      }),
    );
    // Nothing was minted, and the request still waits: no refusal counted as a wrong answer.
    expect(h.credentials.list().length).toBe(before);
    expect((await pending()).map((r) => r.code)).toContain(browser.code);
    expect(DashboardSignInWaitSchema.parse((await wait(main, browser.cookie)).json).state).toBe("waiting");
    // The granter may hand out what it holds itself: a `viewer` credential.
    const viewer = DashboardSignInApproveResultSchema.parse(
      await result(granter, "dashboard.signin.approve", { code: browser.code, preset: "viewer" }),
    );
    expect(viewer).toMatchObject({ approved: true, preset: "viewer" });
    // The owner's approval of another browser succeeds, with the dashboard preset.
    const other = await asked(main);
    const approved = await approve(other.code);
    expect(approved).toMatchObject({ approved: true, preset: "dashboard" });
    expect(h.credentials.list().length).toBe(before + 2);
  });

  it("never issues a credential that outlives the approver's own", async () => {
    const end = new Date(Date.now() + 2 * 24 * 3_600_000);
    const brief = (await h.credentials.issue({ principal: "brief-owner", preset: "owner", expiresAt: end })).token;
    const browser = await asked(main);
    const approved = DashboardSignInApproveResultSchema.parse(
      await result(brief, "dashboard.signin.approve", { code: browser.code }),
    );
    expect(approved).toMatchObject({ approved: true, expiresAt: end.toISOString() });
  });
});

describe("where approve-in-app sign-in exists", () => {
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
    const target = { listener: "main", url: daemon.url } as const;
    return { call, methods, target };
  }

  for (const [name, options] of [
    ["the flag off", { flag: false, dashboard: true, control: true }],
    ["--read-only", { flag: true, dashboard: true }],
  ] as const)
    it(`has neither the methods nor the routes with ${name}`, async () => {
      const { call, methods, target } = await start(options);
      for (const method of DASHBOARD_SIGNIN_METHODS) {
        expect(methods).not.toContain(method);
        expect((await call(method, method.endsWith("pending") ? {} : { code: "ABCD-EFGH" })).ok).toBe(false);
      }
      for (const path of ["/dashboard/api/signin", "/dashboard/api/signin/wait"])
        expect((await send(target, path, "POST", pageHeaders(target), "{}")).status, path).toBe(404);
    });

  it("lists the methods with no listener carrying the dashboard, and nothing waits", async () => {
    const { call, methods } = await start({ flag: true, control: true });
    for (const method of DASHBOARD_SIGNIN_METHODS) expect(methods).toContain(method);
    expect((await call("dashboard.signin.pending")).result).toEqual({ requests: [] });
    expect((await call("dashboard.signin.approve", { code: "ABCD-EFGH" })).result).toEqual({ approved: false });
    expect((await call("dashboard.signin.deny", { code: "ABCD-EFGH" })).result).toEqual({ denied: false });
  });
});

describe("who may approve a sign-in", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  /** A store that answers `principal` for every credential id. */
  const holding = (principal: Partial<Principal>) =>
    ({
      credentials: {
        current: (credentialId: string) => ({
          ok: true,
          principal: {
            id: "approver",
            kind: "credential",
            credentialId,
            permissions: new Set(PRESETS.owner.permissions),
            scope: { workflows: "*", runs: "all" },
            ...principal,
          },
        }),
      },
    }) as unknown as Pick<DashboardOwnerSource, "credentials">;
  const approver = { principalId: "approver", credentialId: "c1" };

  it("is the owner's grants: permissions.grant, config.write, an unrestricted scope and all it issues", () => {
    expect(signInIssuer(holding({}), approver, "dashboard")).toEqual({});
    const without = (p: Permission) => new Set(PRESETS.owner.permissions.filter((q) => q !== p));
    for (const missing of ["permissions.grant", "config.write", "host.telemetry.read", "runs.read"] as const)
      expect(() => signInIssuer(holding({ permissions: without(missing) }), approver, "dashboard"), missing).toThrow(
        expect.objectContaining({ code: "AUTH_FORBIDDEN" }),
      );
    // host.telemetry.read is the dashboard preset's, not the viewer's.
    expect(signInIssuer(holding({ permissions: without("host.telemetry.read") }), approver, "viewer")).toEqual({});
    // A restricted scope holds no workspace grant, whatever its record says.
    const restricted: ResourceScope[] = [
      { workflows: ["one"], runs: "all" },
      { workflows: "*", runs: "owned" },
      { workflows: "*", runs: "all", plans: ["p"] },
    ];
    for (const scope of restricted)
      expect(() => signInIssuer(holding({ scope }), approver, "viewer")).toThrow(
        expect.objectContaining({ code: "AUTH_FORBIDDEN" }),
      );
    // Another principal's credential is not the approver's.
    expect(() => signInIssuer(holding({ id: "someone-else" }), approver, "viewer")).toThrow(
      expect.objectContaining({ code: "AUTH_FORBIDDEN" }),
    );
    expect(signInIssuer(holding({ expiresAt: "2027-01-01T00:00:00.000Z" }), approver, "viewer")).toEqual({
      approverEnd: Date.parse("2027-01-01T00:00:00.000Z"),
    });
  });

  it("is checked before the code is looked at, from the credential as it is then", async () => {
    const credentials = new CredentialStore();
    const owner = (await credentials.issue({ principal: "owner", preset: "owner" })).credential;
    const table = new DashboardSignIns();
    const started = table.start("main", undefined, undefined);
    if (!started.ok) throw new Error("no request");
    const source = { credentials, signIns: () => table } as unknown as DashboardOwnerSource;
    const by = { principalId: "owner", credentialId: owner.id };
    const issue = vi.spyOn(credentials, "issue");

    // Revoked: refused before the code is looked at.
    const answer = vi.spyOn(table, "answer");
    await credentials.revoke(owner.id);
    issue.mockClear();
    await expect(dashboardSignInApprove(source, { code: started.request.code }, by)).rejects.toMatchObject({
      code: "AUTH_INVALID",
    });
    expect(answer).not.toHaveBeenCalled();
    expect(issue).not.toHaveBeenCalled();

    // An owner credential approves it.
    const next = (await credentials.issue({ principal: "owner", preset: "owner" })).credential;
    issue.mockClear();
    const approved = await dashboardSignInApprove(
      source,
      { code: started.request.code },
      { principalId: "owner", credentialId: next.id },
    );
    expect(approved).toMatchObject({ approved: true, preset: "dashboard" });
    expect(issue).toHaveBeenCalledTimes(1);
  });

  describe("withdrawn while the issue waits for the credentials lock", () => {
    let dir: string;
    beforeEach(async () => {
      dir = await mkdtemp(join(tmpdir(), "orrery-signin-issue-"));
    });
    afterEach(async () => {
      await rm(dir, { recursive: true, force: true });
    });

    /**
     * Approve with an owner credential while this test holds the store's lock, so the issue's
     * transaction cannot start; change the owner's record in the file meanwhile, as another
     * writer holding the lock would; then let the transaction run. Both checks outside the
     * transaction have passed by then, against the record as it was.
     */
    async function approveWhile(change: (r: CredentialRecord) => CredentialRecord, ownerEnd?: Date) {
      const file = join(dir, "credentials.json");
      const credentials = new CredentialStore({ file });
      const owner = (await credentials.issue({ principal: "owner", preset: "owner", expiresAt: ownerEnd })).credential;
      const table = new DashboardSignIns();
      const started = table.start("main", undefined, undefined);
      if (!started.ok) throw new Error("no request");
      const source = { credentials, signIns: () => table } as unknown as DashboardOwnerSource;
      let approving: Promise<DashboardSignInApproveResult> | undefined;
      await withFileLock(`${file}.lock`, async () => {
        approving = dashboardSignInApprove(
          source,
          { code: started.request.code },
          { principalId: "owner", credentialId: owner.id },
        );
        approving.catch(() => undefined);
        // The code matched and the request is being approved: it is no longer waiting.
        expect(table.waiting()).toEqual([]);
        const parsed = JSON.parse(await readFile(file, "utf8")) as { version: 1; credentials: CredentialRecord[] };
        parsed.credentials = parsed.credentials.map((r) => (r.id === owner.id ? change(r) : r));
        writePrivateFile(file, JSON.stringify(parsed, null, 2));
      });
      const minted = () => new CredentialStore({ file }).list().filter((c) => c.principal !== "owner");
      return { approving: approving!, table, request: started.request, minted };
    }

    const refusals: [string, (r: CredentialRecord) => CredentialRecord, string][] = [
      ["revoked", (r) => ({ ...r, revokedAt: new Date().toISOString() }), "AUTH_INVALID"],
      ["expired", (r) => ({ ...r, expiresAt: new Date(Date.now() - 1_000).toISOString() }), "AUTH_INVALID"],
      [
        "narrowed to config.write without permissions.grant",
        (r) => ({ ...r, permissions: r.permissions.filter((p) => p !== "permissions.grant") }),
        "AUTH_FORBIDDEN",
      ],
      [
        "narrowed to a restricted scope",
        (r) => ({ ...r, scope: { workflows: ["one"], runs: "all" } }),
        "AUTH_FORBIDDEN",
      ],
    ];
    for (const [why, change, code] of refusals)
      it(`mints nothing for an approver ${why}, and the request waits again`, async () => {
        const { approving, table, request, minted } = await approveWhile(change);
        await expect(approving).rejects.toMatchObject({ code });
        expect(minted()).toEqual([]);
        expect(table.waiting()).toEqual([request]);
        expect(request).toMatchObject({ state: "waiting", wrong: 0 });
      });

    it("ends the issued credential with an approver's end shortened meanwhile", async () => {
      const near = new Date(Date.now() + 2 * 3_600_000);
      const { approving, minted } = await approveWhile(
        (r) => ({ ...r, expiresAt: near.toISOString() }),
        new Date(Date.now() + 20 * 86_400_000),
      );
      expect(await approving).toMatchObject({ approved: true, expiresAt: near.toISOString() });
      expect(minted().map((c) => c.expiresAt)).toEqual([near.toISOString()]);
    });
  });
});

describe("DashboardSignIns", () => {
  const limits = { ttlMs: 1_000, maxWaiting: 3, maxWrongAnswers: 3 };

  it("draws codes from the alphabet, compares every waiting code, and counts wrong answers against each", () => {
    const now = 0;
    const ended: string[] = [];
    const table = new DashboardSignIns(
      limits,
      () => now,
      (request, why) => ended.push(`${request.code} ${why}`),
    );
    const a = table.start("main", "127.0.0.9", undefined);
    const b = table.start("main", undefined, undefined);
    if (!a.ok || !b.ok) throw new Error("not made");
    expect(a.request.code).toMatch(new RegExp(`^[${DASHBOARD_SIGNIN_CODE_ALPHABET}]{8}$`));
    expect(a.request.code).not.toBe(b.request.code);
    expect(table.answer("not a code", true)).toBeUndefined();
    expect(a.request.wrong).toBe(1);
    expect(b.request.wrong).toBe(1);
    const typed = `${b.request.code.slice(0, 4).toLowerCase()} ${b.request.code.slice(4)}`;
    expect(table.answer(typed, true)).toBe(b.request);
    expect(b.request.state).toBe("approving");
    // Approving is not waiting: a second approval of the same code finds nothing.
    expect(table.answer(b.request.code, true)).toBeUndefined();
    expect(table.approved(b.request, "AAAAAAAAAAAA")).toBe(true);
    expect(table.claim(a.value, "main")).toBeUndefined();
    expect(table.claim(b.value, "tailnet-ingress")).toBeUndefined();
    expect(table.claim(b.value, "main")).toBe(b.request);
    expect(table.claim(b.value, "main")).toBeUndefined();
    expect(table.answer("2222-2222", false)).toBeUndefined();
    expect(ended).toEqual([`${a.request.code} voided`]);
  });

  it("holds at most maxWaiting, and an approval that outlived its request is refused", () => {
    let now = 0;
    const ended: string[] = [];
    const table = new DashboardSignIns(
      limits,
      () => now,
      (_request, why) => ended.push(why),
    );
    const made = [table.start("main", undefined, undefined), table.start("main", undefined, undefined)];
    const third = table.start("main", undefined, undefined);
    expect(table.start("main", undefined, undefined)).toEqual({ ok: false, reason: "full" });
    if (!third.ok || !made[0]!.ok) throw new Error("not made");
    const approving = table.answer(third.request.code, true)!;
    now = 1_000;
    expect(table.approved(approving, "AAAAAAAAAAAA")).toBe(false);
    expect(table.lookup(made[0]!.value, "main")).toEqual({ ok: false, reason: "unknown" });
    expect(ended).toEqual(["expired", "expired", "expired"]);
    expect(table.size).toBe(0);
    expect(table.lookup("x".repeat(43), "main")).toEqual({ ok: false, reason: "unknown" });
    expect(table.lookup("short", "main")).toEqual({ ok: false, reason: "malformed" });
  });
});
