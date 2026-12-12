/**
 * #2006: two lifecycle gaps on the dashboard's browser routes, closed.
 *
 * 1. A read dispatched from `POST /dashboard/api/rpc` can outlive its session or its credential.
 *    Its answer is withheld when, by the time it settles, the session was signed out, the
 *    credential revoked, or the grant narrowed.
 * 2. Concurrent sign-ins cannot all pass the limiter's check before any of them fails: each takes
 *    a slot synchronously, before its body is read.
 *
 * The routes run here behind a test-only server with a fake, delayed `dispatch`: no method of the
 * daemon's table is enabled or reached. This proves the route's own checks, not live tailnet
 * exposure, which stays for the security suite (#2016).
 */
import { createServer, request, type IncomingHttpHeaders, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ResponseMessage } from "@orrery/protocol";
import {
  Authorizer,
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  type ResourceResolver,
} from "../src/auth/index.js";
import { DASHBOARD_SESSION_LIMITS, type DashboardMount } from "../src/dashboard/options.js";
import { routeDashboard, type DashboardRuntime } from "../src/dashboard/routes.js";
import { DashboardSessions, SignInLimiter, type SignInLimits } from "../src/dashboard/sessions.js";

const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};

/** What the fake method answers. Must never reach a caller whose authority lapsed mid-read. */
const PENDING_DATA = "pending-read-result";

interface Reply {
  status: number;
  headers: IncomingHttpHeaders;
  text: string;
  json: { ok?: boolean; error?: { code: string }; [key: string]: unknown } | undefined;
}

function deferred<T = void>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => (resolve = r));
  return { promise, resolve };
}

interface Fixture {
  url: string;
  credentials: CredentialStore;
  audit: MemoryAuditSink;
  limiter: SignInLimiter;
  /** Resolves when the fake method has been entered; `release` lets it answer. */
  dispatched: () => Promise<void>;
  release: () => void;
  close: () => Promise<void>;
}

let fixture: Fixture | undefined;
let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-dash-2006-life-"));
  await chmod(dir, 0o700);
});
afterEach(async () => {
  await fixture?.close();
  fixture = undefined;
  await rm(dir, { recursive: true, force: true });
});

async function start(
  credentials: CredentialStore,
  limits: SignInLimits = { perAddress: 5, perDaemon: 30, windowMs: 60_000 },
): Promise<Fixture> {
  const audit = new MemoryAuditSink();
  const authorizer = new Authorizer({ ownership: new OwnershipStore(), resolver, audit });
  const limiter = new SignInLimiter(limits);
  let entered = deferred();
  let gate = deferred();
  const runtime: DashboardRuntime = {
    sessions: new DashboardSessions(DASHBOARD_SESSION_LIMITS),
    signIns: limiter,
    credentials,
    authorizer,
    // Test-only and harmless: a read that answers fixed data once the test releases it. It runs
    // the route's clamp as the real dispatch does, and touches nothing of the daemon.
    dispatch: async (body, _principal, _meta, clamp): Promise<ResponseMessage> => {
      const envelope = JSON.parse(body) as { id: number; method: string };
      clamp(envelope.method);
      entered.resolve();
      await gate.promise;
      return { kind: "response", id: envelope.id, ok: true, result: { data: PENDING_DATA } };
    },
  };
  const mount: DashboardMount = {
    assets: { get: () => undefined },
    listeners: new Set(["main"]),
    sessions: DASHBOARD_SESSION_LIMITS,
  };
  const server: Server = createServer((req, res) => {
    void routeDashboard({
      mount,
      runtime,
      listener: "main",
      ingress: { ok: true, meta: { transport: "dashboard", remote: undefined } },
      path: (req.url ?? "").split("?")[0] ?? "",
      req,
      res,
    });
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  const { port } = server.address() as AddressInfo;
  return {
    url: `http://127.0.0.1:${port}`,
    credentials,
    audit,
    limiter,
    dispatched: () => entered.promise,
    release: () => {
      gate.resolve();
      entered = deferred();
      gate = deferred();
    },
    close: () => {
      gate.resolve();
      server.closeAllConnections();
      return new Promise<void>((r) => server.close(() => r()));
    },
  };
}

function pageHeaders(url: string): Record<string, string> {
  return {
    origin: url,
    "x-orrery-dashboard": "1",
    "content-type": "application/json",
    "sec-fetch-site": "same-origin",
  };
}

/** Send a request; `body` may be a promise, so the headers go out before the body does. */
function send(
  url: string,
  path: string,
  {
    method = "GET",
    headers = {},
    body,
  }: { method?: string; headers?: Record<string, string>; body?: string | Promise<string> } = {},
): Promise<Reply> {
  return new Promise((resolve, reject) => {
    const req = request(new URL(path, url), { method, headers: { ...pageHeaders(url), ...headers } }, (res) => {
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
        resolve({ status: res.statusCode ?? 0, headers: res.headers, text, json });
      });
    });
    req.on("error", reject);
    if (body instanceof Promise) {
      req.flushHeaders();
      void body.then((b) => req.end(b));
    } else req.end(body);
  });
}

async function signIn(f: Fixture, credential: string): Promise<string> {
  const reply = await send(f.url, "/dashboard/api/session", { method: "POST", body: JSON.stringify({ credential }) });
  expect(reply.status).toBe(200);
  return reply.headers["set-cookie"]![0]!.split(";")[0]!;
}

/**
 * Start a read that parks inside the fake method. Its reply comes once the test releases it
 * (boxed, since an async function would otherwise wait for it).
 */
async function pendingRead(f: Fixture, cookie: string): Promise<{ reply: Promise<Reply> }> {
  const reply = send(f.url, "/dashboard/api/rpc", {
    method: "POST",
    headers: { cookie },
    body: JSON.stringify({ kind: "request", id: 7, method: "dashboard.overview", params: {} }),
  });
  await f.dispatched();
  return { reply };
}

describe("a read pending when its authority lapses", () => {
  it("answers when nothing changed while it was pending", async () => {
    const credentials = new CredentialStore();
    const issued = await credentials.issue({ principal: "steady", preset: "viewer" });
    fixture = await start(credentials);
    const cookie = await signIn(fixture, issued.token);
    const { reply } = await pendingRead(fixture, cookie);
    fixture.release();
    const answered = await reply;
    expect(answered.status).toBe(200);
    expect(answered.text).toContain(PENDING_DATA);
  });

  it("is withheld after sign-out", async () => {
    const credentials = new CredentialStore();
    const issued = await credentials.issue({ principal: "leaving", preset: "viewer" });
    fixture = await start(credentials);
    const cookie = await signIn(fixture, issued.token);
    const { reply } = await pendingRead(fixture, cookie);
    const out = await send(fixture.url, "/dashboard/api/session", { method: "DELETE", headers: { cookie } });
    expect(out.status).toBe(204);
    fixture.release();
    const answered = await reply;
    expect([answered.status, answered.json?.error?.code]).toEqual([401, "AUTH_INVALID"]);
    expect(answered.text).not.toContain(PENDING_DATA);
  });

  it("is withheld after the credential is revoked, and the session ends", async () => {
    const credentials = new CredentialStore();
    const issued = await credentials.issue({ principal: "revoked", preset: "viewer" });
    fixture = await start(credentials);
    const cookie = await signIn(fixture, issued.token);
    const { reply } = await pendingRead(fixture, cookie);
    await credentials.revoke(issued.credential.id);
    fixture.release();
    const answered = await reply;
    expect([answered.status, answered.json?.error?.code]).toEqual([401, "AUTH_INVALID"]);
    expect(answered.headers["set-cookie"]?.[0]).toMatch(/Max-Age=0$/);
    expect(answered.text).not.toContain(PENDING_DATA);
    expect(fixture.audit.records).toContainEqual(
      expect.objectContaining({ event: "session.closed", reason: "credential-revoked" }),
    );
  });

  it("is withheld after the grant narrows; the session lives on under the narrower grant", async () => {
    const file = join(dir, "credentials.json");
    const credentials = new CredentialStore({ file });
    const issued = await credentials.issue({ principal: "narrowed", preset: "viewer" });
    fixture = await start(credentials);
    const cookie = await signIn(fixture, issued.token);
    const { reply } = await pendingRead(fixture, cookie);
    const stored = JSON.parse(await readFile(file, "utf8")) as { credentials: { permissions: string[] }[] };
    stored.credentials[0]!.permissions = stored.credentials[0]!.permissions.filter((p) => p !== "runs.read");
    await writeFile(file, JSON.stringify(stored));
    fixture.release();
    const answered = await reply;
    expect([answered.status, answered.json?.error?.code]).toEqual([403, "AUTH_FORBIDDEN"]);
    expect(answered.text).not.toContain(PENDING_DATA);
    expect(fixture.audit.records).toContainEqual(
      expect.objectContaining({ reason: "dashboard-grant-changed-during-read" }),
    );
    // A read dispatched under the narrower grant is answered.
    const { reply: next } = await pendingRead(fixture, cookie);
    fixture.release();
    expect((await next).status).toBe(200);
  });
});

describe("concurrent sign-ins", () => {
  it("lets no more attempts past the limiter than it has slots, whatever arrives together", async () => {
    const credentials = new CredentialStore();
    fixture = await start(credentials, { perAddress: 2, perDaemon: 3, windowMs: 60_000 });
    const authenticate = vi.spyOn(credentials, "authenticate");
    const reserve = vi.spyOn(fixture.limiter, "reserve");
    const bodies = deferred<string>();
    const replies = Array.from({ length: 6 }, () =>
      send(fixture!.url, "/dashboard/api/session", { method: "POST", body: bodies.promise }),
    );
    // Every request has passed (or been refused by) the limiter before any body is sent.
    await vi.waitFor(() => expect(reserve).toHaveBeenCalledTimes(6));
    bodies.resolve(JSON.stringify({ credential: "orr_not.a.credential" }));
    const statuses = (await Promise.all(replies)).map((r) => r.status).sort();
    expect(statuses).toEqual([401, 401, 429, 429, 429, 429]);
    expect(authenticate).toHaveBeenCalledTimes(2);
    // Both failures were recorded once settled: the next attempt waits out the window.
    const after = await send(fixture.url, "/dashboard/api/session", {
      method: "POST",
      body: JSON.stringify({ credential: "orr_not.a.credential" }),
    });
    expect(after.status).toBe(429);
    expect(Number(after.headers["retry-after"])).toBeGreaterThan(1);
    expect(authenticate).toHaveBeenCalledTimes(2);
  });

  it("gives a slot back on success, and counts a failure exactly once", () => {
    const limiter = new SignInLimiter({ perAddress: 2, perDaemon: 3, windowMs: 60_000 }, () => 0);
    const a = limiter.reserve("10.0.0.1");
    const b = limiter.reserve("10.0.0.1");
    expect(a.ok && b.ok).toBe(true);
    expect(limiter.reserve("10.0.0.1")).toEqual({ ok: false, retryAfter: 1 });
    // The daemon-wide limit counts slots in flight too.
    const c = limiter.reserve("10.0.0.2");
    expect(c.ok).toBe(true);
    expect(limiter.reserve("10.0.0.3")).toEqual({ ok: false, retryAfter: 1 });
    if (!a.ok || !b.ok || !c.ok) return;
    a.attempt.succeeded();
    a.attempt.failed();
    c.attempt.succeeded();
    expect(limiter.reserve("10.0.0.3").ok).toBe(true);
    b.attempt.failed();
    b.attempt.failed();
    // One failure recorded, one slot (0.0.3's) still held: one more from 10.0.0.1 fits.
    expect(limiter.reserve("10.0.0.1").ok).toBe(true);
  });
});
