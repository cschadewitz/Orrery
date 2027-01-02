/**
 * #2006: browser sessions, the dashboard gate and routes, and the read-only clamp.
 *
 * A browser posts an existing credential once and gets an opaque session cookie; every later
 * request re-reads that credential. Each listener that carries the dashboard keeps its own
 * transport rules, and every data route adds the cross-site checks and the session. The rpc
 * route dispatches only `DASHBOARD_METHODS`, whatever the credential holds.
 */
import { createHash } from "node:crypto";
import { request, type IncomingHttpHeaders } from "node:http";
import { chmod, mkdtemp, readdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import WebSocket from "ws";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { sqliteStores } from "@orrery/store";
import { startDaemon, type DaemonHandle, type DashboardListener } from "@orrery/daemon";
import {
  CredentialStore,
  MemoryAuditSink,
  OPERATIONS,
  OwnershipStore,
  type ResourceResolver,
} from "../src/auth/index.js";
import { DASHBOARD_METHODS as CONTRACT_METHODS, DASHBOARD_READS_PER_MINUTE } from "@orrery/protocol";
import { assertContractSubset, DASHBOARD_METHODS, isDashboardMethod } from "../src/dashboard/methods.js";
import { DashboardSessions, SignInLimiter, SIGN_IN_LIMITS } from "../src/dashboard/sessions.js";
import { DASHBOARD_CSP } from "../src/dashboard/headers.js";
import { dashboardMount } from "../src/dashboard/options.js";
import { createDaemonIdentity } from "../src/daemon-identity.js";
import { harness, type Harness } from "./security-harness.js";
import { incubatingWithout } from "./incubating-flags.js";

const linux = process.platform === "linux";
const INGRESS_ORIGIN = "https://daemon.example.ts.net";
const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};
const SHELL = '<!doctype html><html lang="en"><head><title>Orrery dashboard</title></head><body></body></html>\n';
const assets = {
  get: (path: string) =>
    path === "assets/app.0123abcd.js"
      ? { bytes: Buffer.from("console.log(1)\n"), contentType: "text/javascript; charset=utf-8", hash: "x" }
      : path === "index.html"
        ? { bytes: Buffer.from(SHELL), contentType: "text/html; charset=utf-8", hash: "y" }
        : undefined,
};

type Target = { listener: "main"; url: string } | { listener: "tailnet-ingress"; socketPath: string };

interface Reply {
  status: number;
  headers: IncomingHttpHeaders;
  text: string;
  json: { ok?: boolean; error?: { code: string }; [key: string]: unknown } | undefined;
}

/** Every reply any test here received: none may carry a CORS header. */
const replies: Reply[] = [];

/** What a same-origin page on `target` sends with a data request. */
function pageHeaders(target: Target): Record<string, string> {
  const own =
    target.listener === "main"
      ? { origin: target.url }
      : {
          origin: INGRESS_ORIGIN,
          // What `tailscale serve` adds in front of a Unix socket backend (it sends `Host: localhost`).
          "x-forwarded-proto": "https",
          "x-forwarded-host": new URL(INGRESS_ORIGIN).host,
          "x-forwarded-for": "100.64.0.7",
        };
  return { ...own, "x-orrery-dashboard": "1", "content-type": "application/json", "sec-fetch-site": "same-origin" };
}

function send(
  target: Target,
  path: string,
  {
    method = "GET",
    headers,
    body,
  }: { method?: string; headers?: Record<string, string> | undefined; body?: string | undefined } = {},
): Promise<Reply> {
  return new Promise((resolve, reject) => {
    const all = headers ?? pageHeaders(target);
    const done = (res: import("node:http").IncomingMessage) => {
      const chunks: Buffer[] = [];
      res.on("data", (c: Buffer) => chunks.push(c));
      res.on("end", () => {
        const text = Buffer.concat(chunks).toString("utf8");
        let json: Reply["json"];
        try {
          json = text ? (JSON.parse(text) as Reply["json"]) : undefined;
        } catch {
          json = undefined;
        }
        const reply = { status: res.statusCode ?? 0, headers: res.headers, text, json };
        replies.push(reply);
        resolve(reply);
      });
    };
    const req =
      target.listener === "main"
        ? request(new URL(path, target.url), { method, headers: all }, done)
        : request({ socketPath: target.socketPath, path, method, headers: all }, done);
    req.on("error", reject);
    req.end(body);
  });
}

const cookieOf = (reply: Reply): string => {
  const set = reply.headers["set-cookie"]?.[0] ?? "";
  return set.split(";")[0]!;
};

async function signIn(target: Target, credential: string, headers?: Record<string, string>): Promise<Reply> {
  return send(target, "/dashboard/api/session", {
    method: "POST",
    headers: { ...pageHeaders(target), ...headers },
    body: JSON.stringify({ credential }),
  });
}

async function session(target: Target, cookie: string): Promise<Reply> {
  return send(target, "/dashboard/api/session", { headers: { ...pageHeaders(target), cookie } });
}

async function rpc(target: Target, cookie: string, method: string, params: unknown = {}): Promise<Reply> {
  return send(target, "/dashboard/api/rpc", {
    method: "POST",
    headers: { ...pageHeaders(target), cookie },
    body: JSON.stringify({ kind: "request", id: 9, method, params }),
  });
}

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-dash-2006-"));
  await chmod(dir, 0o700);
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});
afterAll(() => {
  for (const reply of replies) {
    const cors = Object.keys(reply.headers).filter((name) => name.startsWith("access-control-"));
    expect(cors).toEqual([]);
  }
});

describe("the browser RPC allowlist", () => {
  it("is exactly the eight dashboard reads, not whatever the protocol lists", () => {
    // A method added to the protocol's DASHBOARD_METHODS must not reach a browser session
    // without its own reviewed change to this list (#2006 opened two reads, #2009 four more,
    // #2013 the hub's fleet, #2547 the files of a run).
    expect([...DASHBOARD_METHODS].sort()).toEqual([
      "dashboard.agents",
      "dashboard.attention",
      "dashboard.files",
      "dashboard.fleet",
      "dashboard.overview",
      "dashboard.run",
      "dashboard.runs",
      "dashboard.session",
    ]);
    expect(Object.isFrozen(DASHBOARD_METHODS)).toBe(true);
  });

  it("is a subset of the protocol's dashboard contract", () => {
    for (const method of DASHBOARD_METHODS) expect(CONTRACT_METHODS).toContain(method);
  });

  it("does not follow a widened contract", () => {
    expect(isDashboardMethod("dashboard.session")).toBe(true);
    expect(isDashboardMethod("dashboard.overview")).toBe(true);
    for (const method of ["dashboard.runs", "dashboard.run", "dashboard.attention", "dashboard.agents"])
      expect(isDashboardMethod(method)).toBe(true);
    expect(isDashboardMethod("dashboard.fleet")).toBe(true);
    // Not the bearer-only watch, or the general reads the dashboard reads are built on.
    expect(isDashboardMethod("dashboard.watch")).toBe(false);
    expect(isDashboardMethod("runs.list")).toBe(false);
    expect(isDashboardMethod("agents.list")).toBe(false);
    expect(isDashboardMethod("run.start")).toBe(false);
  });

  it("refuses a list naming a method outside the contract", () => {
    expect(() => assertContractSubset(["dashboard.session"], CONTRACT_METHODS)).not.toThrow();
    expect(() => assertContractSubset(["dashboard.session", "run.start"], CONTRACT_METHODS)).toThrow(
      /run\.start is not in the protocol's DASHBOARD_METHODS/,
    );
  });
});

describe("DashboardSessions", () => {
  const limits = { idleMs: 1_000, absoluteMs: 5_000, maxSessions: 2, maxStreamsPerSession: 4 };
  const who = { id: "viewer", credentialId: "AAAAAAAAAAAA" };

  it("issues a new 256-bit id at every sign-in, keeps only its hash, and binds it to the listener", () => {
    let now = 0;
    const sessions = new DashboardSessions(limits, () => now);
    const a = sessions.open(who, "main");
    const b = sessions.open(who, "main");
    expect(a.value).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(Buffer.from(a.value, "base64url")).toHaveLength(32);
    expect(a.value).not.toBe(b.value);
    expect(JSON.stringify([...(sessions as unknown as { table: Map<string, unknown> }).table])).not.toContain(a.value);
    expect(sessions.resolve(a.value, "main").ok).toBe(true);
    expect(sessions.resolve(a.value, "tailnet-ingress")).toMatchObject({ ok: false, reason: "listener" });
    now = 1;
    expect(sessions.resolve(createHash("sha256").update(a.value).digest("base64url").slice(0, 43), "main")).toEqual({
      ok: false,
      reason: "unknown",
    });
    expect(sessions.resolve("not-a-cookie", "main")).toEqual({ ok: false, reason: "malformed" });
  });

  it("ends a session idle for 12 hours, 7 days after sign-in, and never past the credential's expiry", () => {
    let now = 0;
    const ended: string[] = [];
    const sessions = new DashboardSessions(
      limits,
      () => now,
      (_, why) => void ended.push(why),
    );
    const idle = sessions.open(who, "main");
    now = 999;
    expect(sessions.resolve(idle.value, "main").ok).toBe(true);
    now = 1_998;
    expect(sessions.resolve(idle.value, "main").ok).toBe(true);
    now = 2_998;
    expect(sessions.resolve(idle.value, "main")).toMatchObject({ ok: false, reason: "idle" });

    now = 0;
    const absolute = sessions.open(who, "main");
    for (now = 900; now < 5_000; now += 900) expect(sessions.resolve(absolute.value, "main").ok).toBe(true);
    now = 5_000;
    expect(sessions.resolve(absolute.value, "main")).toMatchObject({ ok: false, reason: "expired" });

    now = 0;
    const capped = sessions.open({ ...who, expiresAt: new Date(500).toISOString() }, "main");
    expect(capped.session.expiresAt).toBe(500);
    now = 500;
    expect(sessions.resolve(capped.value, "main")).toMatchObject({ ok: false, reason: "expired" });
    expect(ended).toEqual(["idle", "expired", "expired"]);
  });

  it("holds at most maxSessions and ends the one used least recently to make room", () => {
    let now = 0;
    const ended: string[] = [];
    const sessions = new DashboardSessions(
      limits,
      () => now,
      (s, why) => void ended.push(`${s.principal} ${why}`),
    );
    const first = sessions.open({ ...who, id: "first" }, "main");
    now = 1;
    const second = sessions.open({ ...who, id: "second" }, "main");
    now = 2;
    sessions.resolve(first.value, "main");
    sessions.open({ ...who, id: "third" }, "main");
    expect(sessions.size).toBe(2);
    expect(ended).toEqual(["second evicted"]);
    expect(sessions.resolve(second.value, "main").ok).toBe(false);
    expect(sessions.resolve(first.value, "main").ok).toBe(true);
  });
});

describe("SignInLimiter", () => {
  it("refuses the sixth failure a minute from one address and the 31st from the daemon", () => {
    let now = 0;
    const limiter = new SignInLimiter(SIGN_IN_LIMITS, () => now);
    for (let i = 0; i < 5; i++) {
      expect(limiter.retryAfter("10.0.0.1")).toBeUndefined();
      limiter.failed("10.0.0.1");
      now += 1_000;
    }
    expect(limiter.retryAfter("10.0.0.1")).toBe(55);
    expect(limiter.retryAfter("10.0.0.2")).toBeUndefined();
    now = 60_001;
    expect(limiter.retryAfter("10.0.0.1")).toBeUndefined();
    for (let i = 0; i < 30; i++) limiter.failed(`10.1.0.${i}`);
    expect(limiter.retryAfter("10.9.9.9")).toBe(60);
  });
});

describe("dashboardMount and the ingress origin", () => {
  const on = { env: { ORRERY_EXPERIMENTAL: "daemon-dashboard" } };
  const bindings = { main: { host: "127.0.0.1", trustedProxies: [] }, tailnetIngress: true };
  it("needs the tailnet HTTPS origin to carry the dashboard on the ingress, and nothing else", () => {
    const option = { assets, listeners: ["tailnet-ingress"] as DashboardListener[] };
    for (const ingressOrigin of [undefined, "http://daemon.example.ts.net", "https://daemon.example.ts.net/x", "nope"])
      expect(() => dashboardMount({ ...option, ingressOrigin }, bindings, on)).toThrow(/ingressOrigin/);
    expect(dashboardMount({ ...option, ingressOrigin: INGRESS_ORIGIN }, bindings, on)?.ingressOrigin).toBe(
      INGRESS_ORIGIN,
    );
    // `main` alone needs no ingress origin.
    expect(dashboardMount({ assets, listeners: ["main"] }, bindings, on)?.ingressOrigin).toBeUndefined();
  });

  it("refuses to start a dashboard on a daemon without token authentication", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    await expect(
      startDaemon({
        orreryVersion: "0",
        capabilities: [],
        auth: { mode: "loopback-unauthenticated" },
        dashboard: { assets, listeners: ["main"] },
      }),
    ).rejects.toThrow(/needs token authentication/);
  });
});

describe("a daemon carrying the dashboard", () => {
  let h: Harness;
  let storeDir: string;
  let targets: Target[];
  let main: Target;

  beforeAll(async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    vi.stubEnv("ORRERY_INCUBATING", incubatingWithout("remote-files"));
    storeDir = await mkdtemp(join(tmpdir(), "orrery-dash-2006-store-"));
    await chmod(storeDir, 0o700);
    // No idle checkpoint: a second after the last write it copies the log into the database file,
    // which the "changes no store file" snapshots would report as a change.
    h = await harness({}, sqliteStores(storeDir, { checkpoint: { idleMs: 0 } }), {
      // An identity, so the read facade (#2004) mounts `dashboard.session` and `dashboard.overview`.
      identity: createDaemonIdentity("22222222-2222-4222-8222-222222222222"),
      dashboard: {
        assets,
        listeners: linux ? ["main", "tailnet-ingress"] : ["main"],
        ingressOrigin: INGRESS_ORIGIN,
      },
      ...(linux ? { tailnetIngress: { socketPath: join(storeDir, "ingress.sock") } } : {}),
    });
    vi.unstubAllEnvs();
    main = { listener: "main", url: h.daemon.url };
    targets = [main, ...(linux ? [{ listener: "tailnet-ingress", socketPath: h.daemon.ingressSocket! } as const] : [])];
  });
  afterAll(async () => {
    await h.close();
    await rm(storeDir, { recursive: true, force: true });
  });
  beforeEach(() => {
    h.audit.records.length = 0;
  });

  // The static route (#2008, dashboard-static-2008.test.ts) holds the tailnet ingress to the same
  // configured ingress origin as these routes (#2010).
  it("serves the page shell and its files with the strict headers, and no session is needed", async () => {
    for (const target of targets) {
      const shell = await send(target, "/dashboard/", { headers: pageHeaders(target) });
      expect(shell.status).toBe(200);
      expect(shell.headers["content-type"]).toBe("text/html; charset=utf-8");
      expect(shell.text).toContain("Orrery dashboard");
      expect(shell.text).not.toContain("<script");
      expect(shell.headers).toMatchObject({
        "content-security-policy": DASHBOARD_CSP,
        "x-content-type-options": "nosniff",
        "referrer-policy": "no-referrer",
        "cross-origin-opener-policy": "same-origin",
        "cross-origin-resource-policy": "same-origin",
        "cache-control": "no-store",
      });
      const file = await send(target, "/dashboard/assets/app.0123abcd.js");
      expect([file.status, file.text, file.headers["cache-control"]]).toEqual([
        200,
        "console.log(1)\n",
        "public, max-age=31536000, immutable",
      ]);
      expect((await send(target, "/dashboard/assets/missing.js")).status).toBe(404);
      expect((await send(target, "/dashboard/../x")).status).toBe(404);
      expect((await send(target, "/dashboard/", { method: "POST" })).status).toBe(405);
    }
  });

  it("signs a viewer in: a session cookie with the listener's attributes, and no token in the reply or audit", async () => {
    for (const target of targets) {
      h.audit.records.length = 0;
      const reply = await signIn(target, h.tokens.viewer);
      expect(reply.status).toBe(200);
      expect(reply.json).toMatchObject({
        principal: "viewer",
        credentialId: h.ids.viewer,
        mode: "read-only",
        listener: target.listener,
      });
      expect(reply.headers["cache-control"]).toBe("no-store");
      const [set] = reply.headers["set-cookie"]!;
      const parts = set!.split("; ");
      if (target.listener === "main") {
        expect(parts[0]).toMatch(/^orrery-dash=[A-Za-z0-9_-]{43}$/);
        expect(parts.slice(1, 4)).toEqual(["HttpOnly", "SameSite=Strict", "Path=/"]);
        expect(parts).not.toContain("Secure");
      } else {
        expect(parts[0]).toMatch(/^__Host-orrery-dash=[A-Za-z0-9_-]{43}$/);
        expect(parts.slice(1, 5)).toEqual(["Secure", "HttpOnly", "SameSite=Strict", "Path=/"]);
      }
      expect(parts.some((p) => p.toLowerCase().startsWith("domain"))).toBe(false);
      expect(parts.at(-1)).toBe(`Max-Age=${7 * 24 * 60 * 60}`);
      const secret = h.tokens.viewer.split(".")[2]!;
      expect(reply.text).not.toContain(secret);
      expect(JSON.stringify(h.audit.records)).not.toContain(secret);
      expect(JSON.stringify(h.audit.records)).not.toContain(cookieOf(reply).split("=")[1]);
      expect(h.audit.records).toEqual([
        expect.objectContaining({
          event: "session.opened",
          transport: "dashboard",
          actor: { principal: "viewer", kind: "credential", credential: h.ids.viewer },
          // The session's public id (#2017), never its cookie.
          target: { listener: target.listener, session: expect.stringMatching(/^ds_[A-Za-z0-9_-]{16}$/) },
          remote: target.listener === "main" ? "127.0.0.1" : "100.64.0.7",
        }),
      ]);
      expect((await session(target, cookieOf(reply))).json).toMatchObject({ principal: "viewer" });
      // Signing out ends it, audited, and clears the cookie.
      const out = await send(target, "/dashboard/api/session", {
        method: "DELETE",
        headers: { ...pageHeaders(target), cookie: cookieOf(reply) },
      });
      expect(out.status).toBe(204);
      expect(out.headers["set-cookie"]?.[0]).toMatch(/Max-Age=0$/);
      expect(h.audit.records.at(-1)).toMatchObject({ event: "session.closed", reason: "signed-out" });
      expect((await session(target, cookieOf(reply))).json?.error?.code).toBe("AUTH_INVALID");
    }
  });

  it("gives every invalid credential one identical answer, and the sixth failure a minute gets 429", async () => {
    const bad = [
      "orca1.AAAAAAAAAAAA.BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
      h.tokens.viewer.slice(0, -1) + (h.tokens.viewer.endsWith("A") ? "B" : "A"),
      "not a token",
      "",
    ];
    const answers = new Set<string>();
    // A distinct client address per listener: on `main` every test request is 127.0.0.1.
    const target = targets.at(-1)!;
    const from = (n: number) => (target.listener === "main" ? {} : { "x-forwarded-for": `100.64.1.${n}` });
    for (const credential of bad) {
      const reply = await signIn(target, credential, from(1));
      answers.add(`${reply.status} ${reply.text}`);
      expect(reply.headers["set-cookie"]).toBeUndefined();
    }
    const noBody = await send(target, "/dashboard/api/session", {
      method: "POST",
      headers: { ...pageHeaders(target), ...from(1) },
      body: "{",
    });
    answers.add(`${noBody.status} ${noBody.text}`);
    expect([...answers]).toEqual([
      `401 ${JSON.stringify({ kind: "response", id: 0, ok: false, error: { code: "AUTH_INVALID", message: "invalid credentials" } })}`,
    ]);
    // Five failures so far from this address: the sixth attempt is refused before it is read,
    // even with a good credential.
    const limited = await signIn(target, h.tokens.viewer, from(1));
    expect(limited.status).toBe(429);
    expect(Number(limited.headers["retry-after"])).toBeGreaterThan(0);
    expect(limited.headers["set-cookie"]).toBeUndefined();
    expect(h.audit.records.at(-1)).toMatchObject({ event: "authn.denied", reason: "dashboard-sign-in-rate-limited" });
    if (target.listener === "tailnet-ingress")
      expect((await signIn(target, h.tokens.viewer, from(2))).status).toBe(200);
  });

  it("never turns a cookie value it did not issue into a session", async () => {
    for (const target of targets) {
      const name = target.listener === "main" ? "orrery-dash" : "__Host-orrery-dash";
      for (const value of ["A".repeat(43), "x", h.tokens.owner, ""]) {
        const reply = await session(target, `${name}=${value}`);
        expect(reply.status).toBe(401);
        expect(reply.json?.error?.code).toBe("AUTH_INVALID");
      }
      expect((await session(target, "")).json?.error?.code).toBe("AUTH_REQUIRED");
      // A cookie from the other listener is not a session here.
      const other = targets.find((t) => t !== target);
      if (other) {
        const there = cookieOf(await signIn(other, h.tokens.viewer));
        const value = there.split("=")[1];
        expect((await session(target, `${name}=${value}`)).status).toBe(401);
      }
    }
  });

  it("refuses a credential in the URL on every dashboard route", async () => {
    const paths = ["/dashboard/", "/dashboard/index.html", "/dashboard/api/session", "/dashboard/api/rpc"];
    for (const target of targets)
      for (const key of ["token", "access_token", "auth", "authorization", "bearer", "credential", "key", "TOKEN"])
        for (const path of paths)
          for (const method of ["GET", "POST", "DELETE"]) {
            const reply = await send(target, `${path}?${key}=${encodeURIComponent(h.tokens.viewer)}`, { method });
            expect([reply.status, reply.json?.error?.code], `${method} ${path}?${key}`).toEqual([401, "AUTH_INVALID"]);
          }
  });

  it("refuses a cross-site request: a foreign or missing Origin, no custom header, Sec-Fetch-Site cross-site", async () => {
    for (const target of targets) {
      const cookie = cookieOf(await signIn(target, h.tokens.viewer));
      const own = pageHeaders(target);
      const { origin: _o, ...noOrigin } = own;
      const { "x-orrery-dashboard": _x, ...noHeader } = own;
      const cases: [string, Record<string, string>, string][] = [
        ["foreign Origin", { ...own, origin: "https://evil.example" }, "dashboard-origin"],
        ["null Origin", { ...own, origin: "null" }, "dashboard-origin"],
        ["missing Origin", noOrigin, "dashboard-origin"],
        ["no custom header", noHeader, "dashboard-header"],
        ["wrong custom header", { ...own, "x-orrery-dashboard": "yes" }, "dashboard-header"],
        ["Sec-Fetch-Site cross-site", { ...own, "sec-fetch-site": "cross-site" }, "dashboard-fetch-site"],
        ["Sec-Fetch-Site same-site", { ...own, "sec-fetch-site": "same-site" }, "dashboard-fetch-site"],
        [
          "form content type",
          { ...own, "content-type": "application/x-www-form-urlencoded" },
          "dashboard-content-type",
        ],
        ["text content type", { ...own, "content-type": "text/plain" }, "dashboard-content-type"],
      ];
      for (const [name, headers, reason] of cases)
        for (const [method, path, body] of [
          ["POST", "/dashboard/api/session", JSON.stringify({ credential: h.tokens.viewer })],
          ["DELETE", "/dashboard/api/session", undefined],
          ["POST", "/dashboard/api/rpc", JSON.stringify({ kind: "request", id: 1, method: "hello" })],
        ] as const) {
          h.audit.records.length = 0;
          const reply = await send(target, path, { method, headers: { ...headers, cookie }, body });
          expect([reply.status, reply.json?.error?.code], `${target.listener} ${name} ${method} ${path}`).toEqual([
            403,
            "AUTH_FORBIDDEN",
          ]);
          expect(reply.headers["set-cookie"]).toBeUndefined();
          expect(h.audit.records).toEqual([expect.objectContaining({ event: "authn.denied", reason })]);
        }
      // Data GETs: no Origin is fine (a browser sends none on a same-origin GET); a foreign one,
      // a missing custom header or a cross-site fetch is not.
      expect((await session(target, cookie)).status).toBe(200);
      for (const headers of [
        { ...own, origin: "https://evil.example", cookie },
        { ...noHeader, cookie },
        { ...own, "sec-fetch-site": "cross-site", cookie },
      ])
        expect((await send(target, "/dashboard/api/session", { headers })).status).toBe(403);
      expect((await send(target, "/dashboard/api/session", { headers: { ...noOrigin, cookie } })).status).toBe(200);
      // The session survived every refusal: it was not signed out by a forged DELETE.
      expect((await session(target, cookie)).status).toBe(200);
    }
  });

  it("gives a disallowed Host 403, and a Funnel request 403, on every listener", async () => {
    for (const target of targets) {
      const own = pageHeaders(target);
      const hosts =
        target.listener === "main"
          ? [
              { ...own, host: "dashboard.example" },
              { ...own, host: "evil.example:80" },
            ]
          : [
              { ...own, "x-forwarded-host": "other.example.ts.net" },
              { ...own, "x-forwarded-host": "daemon.example.ts.net:8443" },
              (({ "x-forwarded-host": _, ...rest }) => rest)(own),
            ];
      for (const headers of hosts)
        for (const path of ["/dashboard/", "/dashboard/api/session"])
          expect((await send(target, path, { headers })).status, `${target.listener} ${JSON.stringify(headers)}`).toBe(
            403,
          );
      for (const path of ["/dashboard/", "/dashboard/api/session", "/dashboard/api/rpc"])
        for (const method of ["GET", "POST"])
          expect(
            (await send(target, path, { method, headers: { ...own, "tailscale-funnel-request": "?1" } })).status,
          ).toBe(403);
    }
  });

  it("does not take the cookie as a credential on /rpc or /socket: both answer AUTH_REQUIRED", async () => {
    const cookie = cookieOf(await signIn(main, h.tokens.owner));
    const viaRpc = await fetch(`${h.daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", cookie },
      body: JSON.stringify({ kind: "request", id: 1, method: "hello" }),
    });
    expect([viaRpc.status, ((await viaRpc.json()) as { error: { code: string } }).error.code]).toEqual([
      401,
      "AUTH_REQUIRED",
    ]);
    const refused = await new Promise<{ status: number; body: string }>((resolve, reject) => {
      const ws = new WebSocket(h.daemon.socketUrl!, ["orrery.v1"], { headers: { cookie } });
      ws.on("open", () => reject(new Error("the socket accepted a cookie")));
      ws.on("unexpected-response", (_req, res) => {
        const chunks: Buffer[] = [];
        res.on("data", (c: Buffer) => chunks.push(c));
        res.on("end", () => resolve({ status: res.statusCode ?? 0, body: Buffer.concat(chunks).toString("utf8") }));
      });
      ws.on("error", () => {});
    });
    expect(refused.status).toBe(401);
    expect(JSON.parse(refused.body)).toMatchObject({ error: { code: "AUTH_REQUIRED" } });
  });

  it("refuses every operation outside DASHBOARD_METHODS to an owner session, and changes no store file", async () => {
    const outside = Object.keys(OPERATIONS).filter((name) => !isDashboardMethod(name));
    expect(outside.length).toBeGreaterThan(50);
    const before = await snapshot(storeDir);
    for (const target of targets) {
      const cookie = cookieOf(await signIn(target, h.tokens.owner));
      h.audit.records.length = 0;
      for (const method of outside) {
        const reply = await rpc(target, cookie, method, { runId: h.runs.alice, workflowId: "gated" });
        expect([reply.status, reply.json], `${target.listener} ${method}`).toEqual([
          200,
          { kind: "response", id: 9, ok: false, error: { code: "AUTH_FORBIDDEN", message: "not permitted" } },
        ]);
      }
      expect(h.audit.records).toHaveLength(outside.length);
      for (const [i, record] of h.audit.records.entries())
        expect(record).toMatchObject({
          event: "authz.denied",
          transport: "dashboard",
          operation: outside[i],
          actor: { principal: "owner" },
          reason: "not-a-dashboard-method",
        });
    }
    expect(await snapshot(storeDir)).toEqual(before);
    // Nothing moved in the engine either: both parked runs still wait on their gates.
    expect((await h.orchestrator.pendingInputs(h.runs.alice)).map((r) => r.id)).toEqual([h.gates.alice]);
    expect((await h.orchestrator.pendingInputs(h.runs.bob)).map((r) => r.id)).toEqual([h.gates.bob]);
  });

  it("answers the dashboard contract's own reads (#2004) for a session, as its principal", async () => {
    for (const target of targets) {
      const cookie = cookieOf(await signIn(target, h.tokens.viewer));
      for (const method of DASHBOARD_METHODS) {
        // Only a hub answers the fleet; this daemon reads no members (dashboard-browser-fleet-2013).
        // And only one with `remote-files` on answers the files of a run (dashboard-files-2547).
        if (method === "dashboard.fleet" || method === "dashboard.files") continue;
        const reply = await rpc(target, cookie, method, method === "dashboard.run" ? { runId: h.runs.alice } : {});
        expect([reply.status, reply.json?.ok], `${target.listener} ${method}`).toEqual([200, true]);
        const packet = (reply.json as { result: { kind: string; context: { principalId: string } } }).result;
        expect(packet.kind).toBe(method.slice("dashboard.".length));
        expect(packet.context.principalId).toBe("viewer");
      }
    }
  });

  it("holds the reads opened for the screens (#2009) to the same read limit as the rest", async () => {
    const issued = await h.credentials.issue({ principal: "limited-reader", preset: "viewer" });
    const target = targets[0]!;
    const cookie = cookieOf(await signIn(target, issued.token));
    const reads: [string, unknown][] = [
      ["dashboard.runs", { limit: 1 }],
      ["dashboard.run", { runId: h.runs.alice }],
      ["dashboard.attention", {}],
      ["dashboard.agents", {}],
    ];
    // The limiter's clock stands still, so nothing is earned back however slowly this runs.
    const clock = vi.spyOn(performance, "now").mockReturnValue(performance.now());
    try {
      // One full bucket, spent by the four together.
      for (let i = 0; i < DASHBOARD_READS_PER_MINUTE; i++) {
        const [method, params] = reads[i % reads.length]!;
        const reply = await rpc(target, cookie, method, params);
        expect([reply.status, reply.json?.ok], `${method}, read ${i + 1}`).toEqual([200, true]);
      }
      // Spent: the next read of each of the four is refused, so none has a bucket of its own.
      for (const [method, params] of reads) {
        const reply = await rpc(target, cookie, method, params);
        expect([reply.status, reply.json?.ok, reply.json?.error?.code], method).toEqual([200, false, "RATE_LIMITED"]);
      }
    } finally {
      clock.mockRestore();
    }
  });

  it("ends the session when its credential is revoked", async () => {
    const issued = await h.credentials.issue({ principal: "revoked-soon", preset: "viewer" });
    const cookies = await Promise.all(targets.map(async (t) => [t, cookieOf(await signIn(t, issued.token))] as const));
    for (const [target, cookie] of cookies) expect((await session(target, cookie)).status).toBe(200);
    await h.credentials.revoke(issued.credential.id);
    h.audit.records.length = 0;
    for (const [target, cookie] of cookies) {
      const reply = await session(target, cookie);
      expect([reply.status, reply.json?.error?.code]).toEqual([401, "AUTH_INVALID"]);
      expect(reply.headers["set-cookie"]?.[0]).toMatch(/Max-Age=0$/);
      expect((await rpc(target, cookie, "dashboard.session")).json?.error?.code).toBe("AUTH_INVALID");
    }
    expect(h.audit.records).toContainEqual(
      expect.objectContaining({ event: "session.closed", reason: "credential-revoked" }),
    );
  });
});

describe("a session follows its credential", () => {
  let daemon: DaemonHandle | undefined;
  afterEach(async () => {
    await daemon?.close();
    daemon = undefined;
  });

  async function start(credentials: CredentialStore) {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    daemon = await startDaemon({
      orreryVersion: "0",
      capabilities: [],
      auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver, audit: new MemoryAuditSink() },
      dashboard: { assets, listeners: ["main"] },
    });
    return { listener: "main", url: daemon.url } as const;
  }

  it("fails with AUTH_INVALID once the credential expires", async () => {
    let now = Date.now();
    const credentials = new CredentialStore({ now: () => new Date(now) });
    const issued = await credentials.issue({ principal: "brief", preset: "viewer", ttlMs: 60_000 });
    const target = await start(credentials);
    const signedIn = await signIn(target, issued.token);
    // The cookie lives no longer than the credential.
    expect(signedIn.headers["set-cookie"]?.[0]).toMatch(/Max-Age=(59|60)$/);
    const cookie = cookieOf(signedIn);
    expect((await session(target, cookie)).status).toBe(200);
    now += 61_000;
    expect((await session(target, cookie)).json?.error?.code).toBe("AUTH_INVALID");
  });

  it("takes a narrowed grant on the next request", async () => {
    const file = join(dir, "credentials.json");
    const credentials = new CredentialStore({ file });
    const issued = await credentials.issue({ principal: "narrowed", preset: "viewer" });
    const target = await start(credentials);
    const cookie = cookieOf(await signIn(target, issued.token));
    const wide = (await session(target, cookie)).json!.permissions as string[];
    expect(wide).toContain("runs.read");
    const stored = JSON.parse(await readFile(file, "utf8")) as { credentials: { permissions: string[] }[] };
    stored.credentials[0]!.permissions = stored.credentials[0]!.permissions.filter((p) => p !== "runs.read");
    await writeFile(file, JSON.stringify(stored));
    const narrow = (await session(target, cookie)).json!.permissions as string[];
    expect(narrow).not.toContain("runs.read");
    expect(narrow.length).toBe(wide.length - 1);
  });

  it("ends every session when the daemon restarts", async () => {
    const credentials = new CredentialStore();
    const issued = await credentials.issue({ principal: "restarted", preset: "viewer" });
    const first = await start(credentials);
    const cookie = cookieOf(await signIn(first, issued.token));
    expect((await session(first, cookie)).status).toBe(200);
    await daemon!.close();
    const second = await start(credentials);
    const reply = await session(second, cookie);
    expect([reply.status, reply.json?.error?.code]).toEqual([401, "AUTH_INVALID"]);
  });

  it("answers the ordinary 404 on every dashboard path with the flag off", async () => {
    const credentials = new CredentialStore();
    const issued = await credentials.issue({ principal: "off", preset: "viewer" });
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    daemon = await startDaemon({
      orreryVersion: "0",
      capabilities: [],
      auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver },
      dashboard: { assets, listeners: ["main"] },
    });
    const target = { listener: "main", url: daemon.url } as const;
    const notFound = await send(target, "/no-such-path");
    expect(notFound.status).toBe(404);
    for (const path of ["/dashboard", "/dashboard/", "/dashboard/api/session", "/dashboard/api/rpc"])
      for (const method of ["GET", "POST", "DELETE"]) {
        // Node gives the body of a GET or a DELETE no length, so the daemon would read it as a second request.
        const body = JSON.stringify({ credential: issued.token });
        const framed = { ...pageHeaders(target), "content-length": String(Buffer.byteLength(body)) };
        const reply = await send(target, path, { method, body, headers: framed });
        expect([reply.status, reply.text], `${method} ${path}`).toEqual([404, notFound.text]);
        expect(reply.headers["set-cookie"]).toBeUndefined();
      }
  });
});

/** Every file under `root` (the ingress socket aside) and the SHA-256 of its bytes. */
async function snapshot(root: string): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const entry of await readdir(root, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile()) continue;
    const path = join(entry.parentPath, entry.name);
    if (!(await stat(path)).isFile()) continue;
    out[path] = createHash("sha256")
      .update(await readFile(path))
      .digest("hex");
  }
  return out;
}
