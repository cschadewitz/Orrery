/**
 * #2016: the dashboard's security suite. One sweep over every listener that carries the dashboard
 * (the loopback main listener, the tailnet ingress as `tailscale serve` reaches it over its Unix
 * socket, and the local network TLS listener), every route under `/dashboard/`, and the hostile
 * inputs each must refuse. The per-slice tests (#2006, #2007, #2008, #2015, #2017) prove their own
 * acceptance; this file is the one place where the refusals are walked together, and the one the
 * threat model in docs/daemon-security.md ("Dashboard threat model") points at, row by row.
 *
 * Everything is synthetic and in this process. Peers on other machines are simulated by giving
 * each accepted socket a `remoteAddress`, as the workspace proof's and the local network
 * listener's tests do, never by the runner's own outward address. The local network listener
 * binds a synthetic private address (`192.168.1.20` on `eth0`) while the injected platform opens
 * the socket on loopback. The forged credentials are the published fixtures of
 * `tools/auth-negative-test` (#392), which no daemon ever issues.
 *
 * The address of a run's files (#2547) exists only with the `remote-files` flag on and answers what a
 * page cannot put a header on, so its sweep over the same listeners is in dashboard-files-2547.test.ts.
 * Here the flag is off, and the address is one more unknown path.
 *
 * Not here: a live tailnet, a real local network or a real browser. What those leave open is in
 * the threat model's residual risks.
 */
import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { chmod, mkdtemp, readFile, rename, rm, writeFile } from "node:fs/promises";
import { createServer, request as httpRequest, type IncomingHttpHeaders, type IncomingMessage } from "node:http";
import { request as httpsRequest } from "node:https";
import { Server, type AddressInfo, type Socket } from "node:net";
import type { NetworkInterfaceInfo } from "node:os";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { checkServerIdentity, Server as TlsServer } from "node:tls";
import WebSocket from "ws";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import {
  DASHBOARD_EVENTS_PATH,
  DASHBOARD_METHODS as CONTRACT_METHODS,
  DASHBOARD_SIGNIN_LIMITS,
  DASHBOARD_SIGNIN_PATH,
  DASHBOARD_SIGNIN_WAIT_PATH,
  DashboardSignInPendingResultSchema,
  DashboardSignInStartSchema,
  DashboardSignInWaitSchema,
  parseDashboardInvalidated,
  parseDashboardPacket,
  type ResponseMessage,
} from "@orrery/protocol";
import { createDaemonIdentity, type DashboardLanPlatform } from "@orrery/daemon";
import {
  Authorizer,
  CredentialStore,
  MemoryAuditSink,
  OPERATIONS,
  OwnershipStore,
  type ResourceResolver,
} from "../src/auth/index.js";
import {
  cookieValue,
  LOOPBACK_COOKIE,
  LOOPBACK_PENDING_COOKIE,
  SECURE_COOKIE,
  SECURE_PENDING_COOKIE,
} from "../src/dashboard/gate.js";
import { makeLanCertificate } from "../src/dashboard/lan-certificate.js";
import { DASHBOARD_METHODS, isDashboardMethod } from "../src/dashboard/methods.js";
import { DASHBOARD_SESSION_LIMITS, type DashboardListener, type DashboardMount } from "../src/dashboard/options.js";
import { routeDashboard, type BodyTimers, type DashboardRuntime } from "../src/dashboard/routes.js";
import { DashboardSessions, SignInLimiter } from "../src/dashboard/sessions.js";
import { harness, type Harness } from "./security-harness.js";
import { incubatingWithout } from "./incubating-flags.js";

const linux = process.platform === "linux";
const INGRESS_ORIGIN = "https://daemon.example.ts.net";
const ADDRESS = "192.168.1.20";
/** A peer on the local network listener's own subnet. */
const NEIGHBOUR = "192.168.1.33";
/** The tailnet peer `tailscale serve` names in `X-Forwarded-For`. */
const TAILNET_PEER = "100.64.0.7";
/** The body deadline the live daemons here run with: short, so a slow body is refused quickly. */
const BODY_DEADLINE_MS = 400;

/**
 * The published fixtures of `tools/auth-negative-test/probe.js` (#392): a credential id and a
 * secret in Orrery's shape that no daemon issues. Checked against the probe's own text below.
 */
const FIXTURE_ID = "negfix392zzz";
const FIXTURE_SECRET = "negative_fixture_392_not_a_credential______";
const FORGED_TOKEN = `orca1.${FIXTURE_ID}.${FIXTURE_SECRET}`;

const SHELL = '<!doctype html><html lang="en"><head><title>Orrery dashboard</title></head><body></body></html>\n';
const ASSET = "assets/app.0123abcd.js";
const assets = {
  get: (path: string) =>
    path === ASSET
      ? { bytes: Buffer.from("console.log(1)\n"), contentType: "text/javascript; charset=utf-8", hash: "x" }
      : path === "index.html"
        ? { bytes: Buffer.from(SHELL), contentType: "text/html; charset=utf-8", hash: "y" }
        : undefined,
};
const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};

const info = (over: Partial<NetworkInterfaceInfo> & { address: string; netmask: string }): NetworkInterfaceInfo =>
  ({ family: "IPv4", mac: "02:00:00:00:00:01", internal: false, cidr: null, ...over }) as NetworkInterfaceInfo;
/** One synthetic machine on 192.168.1.0/24 with a tailnet interface beside it. */
const MACHINE: Record<string, NetworkInterfaceInfo[]> = {
  lo: [info({ address: "127.0.0.1", netmask: "255.0.0.0", internal: true, cidr: "127.0.0.1/8" })],
  eth0: [info({ address: ADDRESS, netmask: "255.255.255.0", cidr: `${ADDRESS}/24` })],
  tailscale0: [info({ address: "100.101.102.103", netmask: "255.255.255.255", cidr: "100.101.102.103/32" })],
};
const platform: DashboardLanPlatform = {
  networkInterfaces: () => MACHINE,
  listen: (server, _host, port, ready) => server.listen(port, "127.0.0.1", ready),
};
const pair = makeLanCertificate({ addresses: [ADDRESS], names: [] });

/** A listener as a browser reaches it. */
interface Target {
  readonly listener: DashboardListener;
  /** The listener's own origin, as a page on it sends `Origin`. */
  readonly origin: string;
}

interface Reply {
  listener: DashboardListener;
  path: string;
  status: number;
  headers: IncomingHttpHeaders;
  text: string;
  json: { ok?: boolean; error?: { code: string; message?: string }; [key: string]: unknown } | undefined;
}

/**
 * The design's policy, written out here rather than read from `headers.ts`, so a weakened policy in
 * the source fails this suite instead of moving the expectation with it.
 */
const PINNED_CSP =
  "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; " +
  "connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/** Every reply any test here received, for the sweeps at the end. */
const replies: Reply[] = [];
/** Every cookie value the daemon set during the suite. None may come back in a body or a record. */
const issuedCookies = new Set<string>();
/** Every token the suite holds. None may come back in a body, a header, a record or a log line. */
const tokens = new Set<string>([FORGED_TOKEN]);
/** What the daemon wrote to the console while the suite ran. */
const logLines: string[] = [];

/** The socket peer each kind of listener reports for its next connections. */
const peers: { main: string | undefined; lan: string } = { main: undefined, lan: NEIGHBOUR };

let h: Harness;
let dir: string;
let lanPort: number;
let ingressSocket: string | undefined;
let targets: Target[];
let emit: ReturnType<typeof vi.spyOn> | undefined;
const tokenOf: Record<"owner" | "operator" | "viewer" | "client" | "dashboard", string> = {
  owner: "",
  operator: "",
  viewer: "",
  client: "",
  dashboard: "",
};

const lanHost = () => `${ADDRESS}:${lanPort}`;

/** What a same-origin page on `target` sends with a data request. */
function pageHeaders(target: Target): Record<string, string> {
  const own: Record<string, string> =
    target.listener === "tailnet-ingress"
      ? {
          origin: INGRESS_ORIGIN,
          // What `tailscale serve` adds in front of a Unix socket backend (it sends `Host: localhost`).
          "x-forwarded-proto": "https",
          "x-forwarded-host": new URL(INGRESS_ORIGIN).host,
          "x-forwarded-for": TAILNET_PEER,
        }
      : target.listener === "lan"
        ? { host: lanHost(), origin: target.origin }
        : { origin: target.origin };
  return { ...own, "x-orrery-dashboard": "1", "content-type": "application/json", "sec-fetch-site": "same-origin" };
}

interface SendInit {
  method?: string;
  /** Replaces the page's headers entirely. */
  headers?: Record<string, string>;
  /** Added to the page's headers; a value of `undefined` removes one. */
  extra?: Record<string, string | undefined>;
  body?: string | undefined;
}

function headersFor(target: Target, init: SendInit): Record<string, string> {
  const all: Record<string, string | undefined> = { ...(init.headers ?? pageHeaders(target)), ...init.extra };
  return Object.fromEntries(Object.entries(all).filter((entry): entry is [string, string] => entry[1] !== undefined));
}

/** Open a request to `target`; the caller writes and ends it. */
function open(
  target: Target,
  path: string,
  method: string,
  headers: Record<string, string>,
  done: (res: IncomingMessage) => void,
) {
  if (target.listener === "main") {
    // Not `new URL(path, origin)`: that resolves dot segments, and the raw path is what is under test.
    const { hostname, port } = new URL(target.origin);
    return httpRequest({ host: hostname, port, path, method, headers, agent: false }, done);
  }
  if (target.listener === "tailnet-ingress")
    return httpRequest({ socketPath: ingressSocket!, path, method, headers, agent: false }, done);
  return httpsRequest(
    {
      host: "127.0.0.1",
      port: lanPort,
      path,
      method,
      headers,
      agent: false,
      ca: pair.cert,
      // The certificate names the address a browser asked for, not the loopback socket.
      checkServerIdentity: (_, cert) => checkServerIdentity(ADDRESS, cert),
    },
    done,
  );
}

function collect(target: Target, path: string, res: IncomingMessage, resolve: (reply: Reply) => void): void {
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
    for (const set of res.headers["set-cookie"] ?? []) {
      const value = set.split(";")[0]!.split("=").slice(1).join("=");
      if (value) issuedCookies.add(value);
    }
    const reply = { listener: target.listener, path, status: res.statusCode ?? 0, headers: res.headers, text, json };
    replies.push(reply);
    resolve(reply);
  });
}

function send(target: Target, path: string, init: SendInit = {}): Promise<Reply> {
  return new Promise((resolve, reject) => {
    const req = open(target, path, init.method ?? "GET", headersFor(target, init), (res) =>
      collect(target, path, res, resolve),
    );
    req.on("error", reject);
    req.end(init.body);
  });
}

const cookieOf = (reply: Reply): string => (reply.headers["set-cookie"]?.[0] ?? "").split(";")[0]!;

async function signIn(target: Target, credential: string): Promise<string> {
  const reply = await send(target, "/dashboard/api/session", { method: "POST", body: JSON.stringify({ credential }) });
  expect(reply.status, `${target.listener} sign-in: ${reply.text}`).toBe(200);
  return cookieOf(reply);
}

const rpcBody = (method: string, params: unknown = {}) => JSON.stringify({ kind: "request", id: 9, method, params });

function rpc(target: Target, cookie: string, method: string, params: unknown = {}): Promise<Reply> {
  return send(target, "/dashboard/api/rpc", { method: "POST", extra: { cookie }, body: rpcBody(method, params) });
}

/** The dashboard's routes, each as a page would call it. */
const ROUTES: readonly { name: string; method: string; path: string; body?: () => string }[] = [
  {
    name: "sign-in",
    method: "POST",
    path: "/dashboard/api/session",
    body: () => JSON.stringify({ credential: tokenOf.viewer }),
  },
  { name: "who-am-i", method: "GET", path: "/dashboard/api/session" },
  { name: "sign-out", method: "DELETE", path: "/dashboard/api/session" },
  { name: "rpc", method: "POST", path: "/dashboard/api/rpc", body: () => rpcBody("dashboard.session") },
  { name: "events", method: "GET", path: DASHBOARD_EVENTS_PATH },
  // Approve-in-app sign-in (#2018): asking the owner, and waiting for the answer.
  { name: "signin", method: "POST", path: DASHBOARD_SIGNIN_PATH, body: () => "{}" },
  { name: "signin-wait", method: "POST", path: DASHBOARD_SIGNIN_WAIT_PATH, body: () => "{}" },
  { name: "shell", method: "GET", path: "/dashboard/" },
  { name: "asset", method: "GET", path: `/dashboard/${ASSET}` },
];
const API_ROUTES = ROUTES.filter((route) => route.path.startsWith("/dashboard/api/"));

/** `route` on `target`, as a page sends it, with `init` on top. Events streams are closed once their head is in. */
function call(target: Target, route: (typeof ROUTES)[number], init: SendInit = {}): Promise<Reply> {
  if (route.path === DASHBOARD_EVENTS_PATH) return head(target, route.path, init);
  return send(target, route.path, { method: route.method, body: route.body?.(), ...init });
}

/** The status and headers of a `GET`, without waiting for a stream to end. */
function head(target: Target, path: string, init: SendInit = {}): Promise<Reply> {
  return new Promise((resolve, reject) => {
    const req = open(target, path, init.method ?? "GET", headersFor(target, init), (res) => {
      if (res.statusCode === 200 && /event-stream/.test(String(res.headers["content-type"]))) {
        const reply = { listener: target.listener, path, status: 200, headers: res.headers, text: "", json: undefined };
        replies.push(reply);
        res.destroy();
        resolve(reply);
        return;
      }
      collect(target, path, res, resolve);
    });
    req.on("error", reject);
    req.end(init.body);
  });
}

/** An open event stream. */
interface Stream {
  readonly status: number;
  readonly text: () => string;
  readonly ended: Promise<void>;
  close(): void;
}

function stream(target: Target, cookie: string): Promise<Stream> {
  return new Promise((resolve, reject) => {
    const req = open(target, DASHBOARD_EVENTS_PATH, "GET", headersFor(target, { extra: { cookie } }), (res) => {
      let text = "";
      res.setEncoding("utf8");
      res.on("data", (chunk: string) => (text += chunk));
      const ended = new Promise<void>((done) => {
        res.on("end", () => done());
        res.on("close", () => done());
      });
      replies.push({
        listener: target.listener,
        path: DASHBOARD_EVENTS_PATH,
        status: res.statusCode ?? 0,
        headers: res.headers,
        text: "",
        json: undefined,
      });
      resolve({ status: res.statusCode ?? 0, text: () => text, ended, close: () => res.destroy() });
    });
    req.on("error", reject);
    req.end();
  });
}

function sessionEvents(text: string): unknown[] {
  const out: unknown[] = [];
  for (const block of text.split("\n\n")) {
    const data = block.split("\n").find((line) => line.startsWith("data: "));
    if (data) out.push(JSON.parse(data.slice(6)));
  }
  return out;
}

const denials = (reason: string) => h.audit.records.filter((r) => r.event === "authn.denied" && r.reason === reason);
const opened = () => h.audit.records.filter((r) => r.event === "session.opened").length;

function refused(reply: Reply, status: number, code: string, what: string): void {
  expect([reply.status, reply.json?.ok, reply.json?.error?.code], what).toEqual([status, false, code]);
  expect(reply.headers["set-cookie"]?.some((c) => !/=;|Max-Age=0/.test(c)) ?? false, `${what}: no session set`).toBe(
    false,
  );
}

beforeAll(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-dash-2016-"));
  await chmod(dir, 0o700);
  const credentials = new CredentialStore({ file: join(dir, "credentials.json") });
  for (const preset of ["owner", "operator", "viewer", "client", "dashboard"] as const)
    tokenOf[preset] = (await credentials.issue({ principal: `suite-${preset}`, preset })).token;
  for (const token of Object.values(tokenOf)) tokens.add(token);
  for (const method of ["log", "info", "warn", "error", "debug"] as const)
    vi.spyOn(console, method).mockImplementation(
      (...args: unknown[]) => void logLines.push(args.map(String).join(" ")),
    );
  vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
  vi.stubEnv("ORRERY_INCUBATING", incubatingWithout("remote-files"));
  h = await harness({ credentials, revalidateMs: 50 }, undefined, {
    // An identity, so the read facade mounts and the allowlisted reads answer.
    identity: createDaemonIdentity("20162016-2016-4016-8016-201620162016"),
    dashboard: {
      assets,
      listeners: linux ? ["main", "tailnet-ingress", "lan"] : ["main", "lan"],
      ingressOrigin: INGRESS_ORIGIN,
      lan: { address: ADDRESS, port: 0, tls: pair, platform },
      sessions: { bodyDeadlineMs: BODY_DEADLINE_MS },
    },
    ...(linux ? { tailnetIngress: { socketPath: join(dir, "ingress.sock") } } : {}),
  });
  vi.unstubAllEnvs();
  for (const token of Object.values(h.tokens)) tokens.add(token);
  lanPort = Number(new URL(h.daemon.dashboardLan!.url).port);
  ingressSocket = h.daemon.ingressSocket;
  targets = [
    { listener: "main", origin: h.daemon.url },
    ...(linux ? [{ listener: "tailnet-ingress" as const, origin: INGRESS_ORIGIN }] : []),
    { listener: "lan", origin: `https://${ADDRESS}:${lanPort}` },
  ];
  // Every socket the daemon accepts reports the peer the test names for its kind of listener.
  const original = Reflect.get(Server.prototype, "emit") as (
    this: Server,
    e: string | symbol,
    ...a: unknown[]
  ) => boolean;
  emit = vi.spyOn(Server.prototype, "emit").mockImplementation(function (this: Server, event, ...args) {
    if ((event === "connection" || event === "secureConnection") && typeof this.address() !== "string") {
      const address = this instanceof TlsServer ? peers.lan : peers.main;
      if (address !== undefined)
        Object.defineProperty(args[0] as Socket, "remoteAddress", { get: () => address, configurable: true });
    }
    return original.call(this, event, ...args);
  });
});

afterAll(async () => {
  emit?.mockRestore();
  await h?.close();
  vi.restoreAllMocks();
  await rm(dir, { recursive: true, force: true });
});

describe("the suite's own footing", () => {
  it("uses the auth negative probe's published fixtures, and serves every listener it names", () => {
    const probe = readFileSync(new URL("../../../tools/auth-negative-test/probe.js", import.meta.url), "utf8");
    expect(probe).toContain(`export const FIXTURE_ID = "${FIXTURE_ID}";`);
    expect(probe).toContain(`export const FIXTURE_SECRET = "${FIXTURE_SECRET}";`);
    expect(targets.map((t) => t.listener)).toEqual(linux ? ["main", "tailnet-ingress", "lan"] : ["main", "lan"]);
  });

  it("lets a same-origin page in on every listener, so each refusal below is the refusal it names", async () => {
    for (const target of targets) {
      const shell = await send(target, "/dashboard/");
      expect([shell.status, shell.text], target.listener).toEqual([200, SHELL]);
      const cookie = await signIn(target, tokenOf.viewer);
      const who = await rpc(target, cookie, "dashboard.session");
      expect([who.status, who.json?.ok], `${target.listener}: ${who.text}`).toEqual([200, true]);
      const opened = await stream(target, cookie);
      expect(opened.status).toBe(200);
      opened.close();
    }
  });
});

describe("sessions: missing, forged, cross-listener, expired and revoked", () => {
  it("refuses every data route with no cookie: AUTH_REQUIRED", async () => {
    for (const target of targets)
      for (const route of API_ROUTES.filter(
        (r) => !["sign-in", "sign-out", "signin", "signin-wait"].includes(r.name),
      )) {
        const reply = await call(target, route);
        refused(reply, 401, "AUTH_REQUIRED", `${target.listener} ${route.name}`);
      }
  });

  it("never turns a forged, malformed or doubled cookie into a session", async () => {
    for (const target of targets) {
      const name = target.listener === "main" ? LOOPBACK_COOKIE : SECURE_COOKIE;
      const real = (await signIn(target, tokenOf.viewer)).split("=")[1]!;
      const forged = [
        randomBytes(32).toString("base64url"),
        FIXTURE_SECRET,
        real.slice(0, -1) + (real.endsWith("A") ? "B" : "A"),
        createHash("sha256").update(real).digest("hex"),
        `${real}x`,
        "",
        "%00",
        "a".repeat(8000),
        `"${real}"`,
        ` ${real.toUpperCase()}`,
      ];
      for (const value of forged)
        for (const route of API_ROUTES.filter(
          (r) => r.name === "who-am-i" || r.name === "rpc" || r.name === "events",
        )) {
          const reply = await call(target, route, { extra: { cookie: `${name}=${value}` } });
          expect(reply.status, `${target.listener} ${route.name} ${value.slice(0, 20)}`).toBe(401);
          expect(reply.json?.ok).toBe(false);
        }
      // Two cookies of the session's name (a sibling host planted one): the request carries none.
      const doubled = await call(target, API_ROUTES[1]!, {
        extra: { cookie: `${name}=${real}; ${name}=${FIXTURE_SECRET}` },
      });
      refused(doubled, 401, "AUTH_REQUIRED", `${target.listener} doubled`);
      // The real value under the other listener kind's name is not this listener's cookie.
      const other = name === LOOPBACK_COOKIE ? SECURE_COOKIE : LOOPBACK_COOKIE;
      refused(
        await call(target, API_ROUTES[1]!, { extra: { cookie: `${other}=${real}` } }),
        401,
        "AUTH_REQUIRED",
        "name",
      );
    }
  });

  it("refuses a cookie made on another listener on every one", async () => {
    const made = new Map<DashboardListener, string>();
    for (const target of targets) made.set(target.listener, (await signIn(target, tokenOf.viewer)).split("=")[1]!);
    for (const target of targets)
      for (const [from, value] of made) {
        if (from === target.listener) continue;
        const name = target.listener === "main" ? LOOPBACK_COOKIE : SECURE_COOKIE;
        const before = denials("dashboard-session-listener").length;
        const reply = await rpc(target, `${name}=${value}`, "dashboard.session");
        refused(reply, 401, "AUTH_INVALID", `${from} cookie on ${target.listener}`);
        expect(denials("dashboard-session-listener").length).toBe(before + 1);
      }
    // Refused elsewhere, each session still holds where it was made.
    for (const target of targets) {
      const name = target.listener === "main" ? LOOPBACK_COOKIE : SECURE_COOKIE;
      expect((await rpc(target, `${name}=${made.get(target.listener)}`, "dashboard.session")).json?.ok).toBe(true);
    }
  });

  it("ends a session at its credential's expiry", async () => {
    const issued = await h.credentials.issue({ principal: "expires-soon", preset: "viewer", ttlMs: 1_500 });
    tokens.add(issued.token);
    const cookies = await Promise.all(targets.map(async (t) => [t, await signIn(t, issued.token)] as const));
    await new Promise((r) => setTimeout(r, 1_600));
    for (const [target, cookie] of cookies) {
      refused(await rpc(target, cookie, "dashboard.session"), 401, "AUTH_INVALID", `${target.listener} expired`);
      refused(await call(target, API_ROUTES[1]!, { extra: { cookie } }), 401, "AUTH_INVALID", "after expiry");
    }
  });

  it("refuses the next request of every session once its credential is revoked, with no stream open", async () => {
    const issued = await h.credentials.issue({ principal: "revoked-at-rest", preset: "viewer" });
    tokens.add(issued.token);
    const cookies = await Promise.all(targets.map(async (t) => [t, await signIn(t, issued.token)] as const));
    for (const [target, cookie] of cookies)
      expect((await rpc(target, cookie, "dashboard.session")).json?.ok).toBe(true);
    await h.credentials.revoke(issued.credential.id);
    for (const [target, cookie] of cookies) {
      const before = h.audit.records.filter(
        (r) => r.event === "session.closed" && r.reason === "credential-revoked",
      ).length;
      const route = target.listener === "lan" ? API_ROUTES[1]! : API_ROUTES[3]!;
      refused(
        await call(target, route, { extra: { cookie } }),
        401,
        "AUTH_INVALID",
        `${target.listener} after revocation`,
      );
      expect(
        h.audit.records.filter((r) => r.event === "session.closed" && r.reason === "credential-revoked"),
      ).toHaveLength(before + 1);
      // Ended, not merely refused once.
      refused(await rpc(target, cookie, "dashboard.session"), 401, "AUTH_INVALID", `${target.listener} ended`);
    }
  });

  it("ends a session, and its open event stream, when its credential is revoked mid-stream", async () => {
    const issued = await h.credentials.issue({ principal: "revoked-mid-stream", preset: "viewer" });
    tokens.add(issued.token);
    const open = await Promise.all(
      targets.map(async (t) => {
        const cookie = await signIn(t, issued.token);
        return { target: t, cookie, events: await stream(t, cookie) };
      }),
    );
    await h.credentials.revoke(issued.credential.id);
    for (const { target, cookie, events } of open) {
      await events.ended;
      expect(sessionEvents(events.text()), target.listener).toEqual([]);
      refused(await rpc(target, cookie, "dashboard.session"), 401, "AUTH_INVALID", `${target.listener} revoked`);
    }
    expect(
      h.audit.records.filter((r) => r.event === "session.closed" && r.reason === "credential-revoked").length,
    ).toBeGreaterThanOrEqual(targets.length);
    // A revoked credential signs in nowhere.
    for (const target of targets) {
      const again = await send(target, "/dashboard/api/session", {
        method: "POST",
        body: JSON.stringify({ credential: issued.token }),
      });
      refused(again, 401, "AUTH_INVALID", `${target.listener} sign-in after revocation`);
    }
  });

  it("ends a stream with one session event when the credential's scope is narrowed mid-stream", async () => {
    const file = join(dir, "credentials.json");
    const issued = await h.credentials.issue({ principal: "narrowed-mid-stream", preset: "viewer" });
    tokens.add(issued.token);
    const open = await Promise.all(
      targets.map(async (t) => {
        const cookie = await signIn(t, issued.token);
        return { target: t, cookie, events: await stream(t, cookie) };
      }),
    );
    const stored = JSON.parse(await readFile(file, "utf8")) as {
      credentials: { id: string; scope: unknown }[];
    };
    stored.credentials.find((c) => c.id === issued.credential.id)!.scope = { workflows: ["gated"], runs: "owned" };
    // Replaced whole, as the store does it: a stream re-reads this file, and an empty one ends it with no event.
    await writeFile(`${file}.tmp`, JSON.stringify(stored));
    await rename(`${file}.tmp`, file);
    for (const { target, cookie, events } of open) {
      await events.ended;
      expect(sessionEvents(events.text()), target.listener).toEqual([
        { collection: "session", reason: "grant-changed" },
      ]);
      // The session lives on under the narrower scope: it sees nothing outside it.
      const who = await rpc(target, cookie, "dashboard.session");
      expect(who.json?.ok, who.text).toBe(true);
      expect(JSON.stringify(who.json)).toContain('"runs":"owned"');
    }
  });

  it("does not take the cookie as a credential on /rpc or /socket, and the LAN listener has neither", async () => {
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.owner);
      const bearerRoute = await send(target, "/rpc", {
        method: "POST",
        extra: { cookie, origin: undefined },
        body: rpcBody("hello"),
      });
      if (target.listener === "lan") expect(bearerRoute.status).toBe(404);
      else refused(bearerRoute, 401, "AUTH_REQUIRED", `${target.listener} /rpc`);
    }
    const cookie = await signIn(targets[0]!, tokenOf.owner);
    const status = await new Promise<number>((resolve, reject) => {
      const ws = new WebSocket(h.daemon.socketUrl!, ["orrery.v1"], { headers: { cookie } });
      ws.on("unexpected-response", (_req, res) => resolve(res.statusCode ?? 0));
      ws.on("open", () => reject(new Error("a cookie opened the socket")));
      ws.on("error", () => undefined);
    });
    expect(status).toBe(401);
  });
});

describe("cross-site requests: Origin, Referer, fetch metadata, the custom header and content type", () => {
  const foreign = [
    "https://evil.example",
    "null",
    "http://127.0.0.1.evil.example",
    "https://daemon.example.ts.net.evil.example",
  ];

  it("refuses a foreign, null or other listener's Origin on every API route", async () => {
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.viewer);
      const others = targets.filter((t) => t !== target).map((t) => t.origin);
      // The same host over the other scheme is another origin too.
      const scheme = target.origin.startsWith("https:")
        ? target.origin.replace("https:", "http:")
        : target.origin.replace("http:", "https:");
      for (const route of API_ROUTES)
        for (const origin of [...foreign, ...others, scheme]) {
          const before = opened();
          const reply = await call(target, route, { extra: { cookie, origin } });
          refused(reply, 403, "AUTH_FORBIDDEN", `${target.listener} ${route.name} Origin ${origin}`);
          expect(opened()).toBe(before);
        }
    }
  });

  it("refuses a write with no Origin, whatever the Referer says", async () => {
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.viewer);
      for (const route of API_ROUTES.filter((r) => r.method !== "GET"))
        for (const referer of [undefined, `${target.origin}/dashboard/`, "https://evil.example/"]) {
          const reply = await call(target, route, { extra: { cookie, origin: undefined, referer } });
          refused(reply, 403, "AUTH_FORBIDDEN", `${target.listener} ${route.name} referer ${referer}`);
        }
      // A foreign Referer beside the page's own Origin changes nothing: Referer is never read.
      const ok = await rpc(target, cookie, "dashboard.session");
      expect(ok.json?.ok).toBe(true);
    }
  });

  it("refuses cross-site and same-site fetch metadata, and a missing or wrong custom header", async () => {
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.viewer);
      for (const route of API_ROUTES) {
        for (const site of ["cross-site", "same-site", "none"]) {
          const reply = await call(target, route, { extra: { cookie, "sec-fetch-site": site } });
          refused(reply, 403, "AUTH_FORBIDDEN", `${target.listener} ${route.name} ${site}`);
        }
        for (const value of [undefined, "0", "true", "1, 1"]) {
          const reply = await call(target, route, { extra: { cookie, "x-orrery-dashboard": value } });
          refused(reply, 403, "AUTH_FORBIDDEN", `${target.listener} ${route.name} header ${value}`);
        }
      }
    }
  });

  it("refuses every content type a cross-site form can send, on every write", async () => {
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.viewer);
      for (const route of API_ROUTES.filter((r) => r.method !== "GET"))
        for (const type of [
          undefined,
          "application/x-www-form-urlencoded",
          "multipart/form-data; boundary=x",
          "text/plain",
          "text/plain; charset=application/json",
        ]) {
          const before = opened();
          const reply = await call(target, route, { extra: { cookie, "content-type": type } });
          refused(reply, 403, "AUTH_FORBIDDEN", `${target.listener} ${route.name} ${type}`);
          expect(opened()).toBe(before);
        }
    }
  });

  it("answers no preflight and sends no CORS header", async () => {
    for (const target of targets)
      for (const route of ROUTES) {
        const reply = await send(target, route.path, {
          method: "OPTIONS",
          extra: { origin: "https://evil.example", "access-control-request-method": "POST" },
        });
        expect(reply.status, `${target.listener} ${route.name}`).not.toBe(200);
        expect(Object.keys(reply.headers).filter((n) => n.startsWith("access-control-"))).toEqual([]);
      }
  });
});

describe("DNS rebinding, forwarded headers and Funnel", () => {
  it("refuses a Host the listener does not answer to, on every route", async () => {
    const hosts: Record<DashboardListener, (extra: Record<string, string>) => Record<string, string>[]> = {
      // A rebound page sends its own name as both Host and Origin, so the Origin check agrees with it.
      main: () =>
        [
          "evil.example",
          "127.0.0.1.evil.example",
          `evil.example:${new URL(h.daemon.url).port}`,
          "0x7f000001.evil.example",
        ].map((host) => ({ host, origin: `http://${host}` })),
      "tailnet-ingress": () => [
        { "x-forwarded-host": "evil.example" },
        { "x-forwarded-host": "daemon.example.ts.net.evil.example" },
        { "x-forwarded-host": "localhost" },
        { "x-forwarded-host": "evil.example", origin: "https://evil.example" },
      ],
      lan: () =>
        [`evil.example:${lanPort}`, "evil.example", ADDRESS, `192.168.1.21:${lanPort}`, `localhost:${lanPort}`].map(
          (host) => ({
            host,
            origin: `https://${host}`,
          }),
        ),
    };
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.viewer);
      for (const route of ROUTES)
        for (const extra of hosts[target.listener]({})) {
          const before = opened();
          const reply = await call(target, route, { extra: { cookie, ...extra } });
          expect(reply.status, `${target.listener} ${route.name} ${JSON.stringify(extra)}`).toBe(403);
          expect(reply.text).not.toContain("<title>");
          expect(opened()).toBe(before);
        }
      // The ingress also refuses a request with no forwarded name at all.
      if (target.listener === "tailnet-ingress")
        refused(
          await call(target, ROUTES[1]!, { extra: { cookie, "x-forwarded-host": undefined } }),
          403,
          "AUTH_FORBIDDEN",
          "no name",
        );
    }
  });

  it("refuses forwarding and relay headers from a peer nobody declared, and Funnel everywhere", async () => {
    const relays: Record<DashboardListener, Record<string, string>[]> = {
      main: [
        { "x-forwarded-for": "203.0.113.9" },
        { forwarded: "for=203.0.113.9" },
        { "x-real-ip": "203.0.113.9" },
        { via: "1.1 relay" },
        { "x-forwarded-proto": "https" },
        { "tailscale-funnel-request": "?1" },
        { "tailscale-user-login": "someone@example.com" },
      ],
      "tailnet-ingress": [{ "tailscale-funnel-request": "?1" }, { "x-forwarded-proto": "http" }],
      lan: [
        { "x-forwarded-for": NEIGHBOUR },
        { forwarded: "for=192.168.1.40" },
        { "x-real-ip": "203.0.113.9" },
        { via: "1.1 relay" },
        { "cf-connecting-ip": "203.0.113.9" },
        { "true-client-ip": "203.0.113.9" },
        { "x-client-ip": "203.0.113.9" },
        { "tailscale-funnel-request": "?1" },
      ],
    };
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.viewer);
      for (const route of ROUTES)
        for (const extra of relays[target.listener]) {
          const before = opened();
          const reply = await call(target, route, { extra: { cookie, ...extra } });
          refused(reply, 403, "AUTH_FORBIDDEN", `${target.listener} ${route.name} ${JSON.stringify(extra)}`);
          expect(opened()).toBe(before);
        }
    }
    expect(denials("forwarded-by-undeclared-proxy").length).toBeGreaterThan(0);
    expect(denials("lan-relayed").length).toBeGreaterThan(0);
    if (linux) expect(denials("ingress-funnel").length).toBeGreaterThan(0);
  });
});

describe("peers: public, tailnet and out-of-range addresses on the accepted socket", () => {
  const outside = [
    "203.0.113.9",
    "100.101.102.103",
    "10.9.9.9",
    "192.168.2.5",
    "::ffff:198.51.100.7",
    "2001:db8::5",
    "fd7a:115c:a1e0::9",
  ];

  it("refuses a non-loopback peer on the loopback listener, on every route, and reads no credential", async () => {
    const main = targets.find((t) => t.listener === "main")!;
    const cookie = await signIn(main, tokenOf.viewer);
    const authenticate = vi.spyOn(h.credentials, "authenticate");
    try {
      for (const peer of outside) {
        peers.main = peer;
        for (const route of ROUTES) {
          const reply = await call(main, route, { extra: { cookie } });
          refused(reply, 403, "AUTH_FORBIDDEN", `main ${route.name} from ${peer}`);
        }
      }
      expect(authenticate).not.toHaveBeenCalled();
      expect(denials("dashboard-peer-not-loopback").length).toBeGreaterThanOrEqual(outside.length * ROUTES.length);
      // Loopback peers in any spelling still reach it.
      for (const peer of ["127.0.0.1", "127.0.0.2", "::1", "::ffff:127.0.0.1"]) {
        peers.main = peer;
        expect((await send(main, "/dashboard/")).status, peer).toBe(200);
      }
    } finally {
      peers.main = undefined;
      authenticate.mockRestore();
    }
  });

  it("refuses a public, tailnet or out-of-subnet peer on the local network listener, on every route", async () => {
    const lan = targets.find((t) => t.listener === "lan")!;
    const cookie = await signIn(lan, tokenOf.viewer);
    const authenticate = vi.spyOn(h.credentials, "authenticate");
    try {
      for (const peer of outside) {
        peers.lan = peer;
        for (const route of ROUTES) {
          const reply = await call(lan, route, { extra: { cookie } });
          refused(reply, 403, "AUTH_FORBIDDEN", `lan ${route.name} from ${peer}`);
        }
      }
      expect(authenticate).not.toHaveBeenCalled();
      expect(denials("lan-peer-not-allowed").length).toBeGreaterThanOrEqual(outside.length * ROUTES.length);
    } finally {
      peers.lan = NEIGHBOUR;
      authenticate.mockRestore();
    }
    // The peer is the socket's, never a header's: a neighbour's name in a header is refused as relayed.
    peers.lan = "203.0.113.9";
    try {
      refused(
        await call(lan, ROUTES[1]!, { extra: { cookie, "x-forwarded-for": NEIGHBOUR } }),
        403,
        "AUTH_FORBIDDEN",
        "header peer",
      );
    } finally {
      peers.lan = NEIGHBOUR;
    }
  });
});

describe("credentials in URLs", () => {
  const keys = [
    "token",
    "access_token",
    "auth",
    "authorization",
    "bearer",
    "credential",
    "key",
    "TOKEN",
    "Access_Token",
  ];

  it("refuses a credential in the query on every route of every listener, and never echoes it", async () => {
    for (const target of targets)
      for (const route of ROUTES)
        for (const key of keys) {
          const path = `${route.path}?${key}=${encodeURIComponent(tokenOf.owner)}`;
          const reply = await (route.path === DASHBOARD_EVENTS_PATH
            ? head(target, path)
            : send(target, path, { method: route.method, body: route.body?.() }));
          refused(reply, 401, "AUTH_INVALID", `${target.listener} ${route.name} ?${key}`);
          expect(reply.text).not.toContain(tokenOf.owner.split(".")[2]!);
        }
    expect(denials("credential-in-url").length).toBeGreaterThanOrEqual(targets.length * ROUTES.length * keys.length);
  });
});

describe("bodies: oversized and slow", () => {
  it("answers 413 to a sign-in body over 4 KiB and an rpc body over 64 KiB, and opens no session", async () => {
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.viewer);
      const before = opened();
      const big = JSON.stringify({ credential: tokenOf.viewer, pad: "x".repeat(4096) });
      const signInReply = await send(target, "/dashboard/api/session", { method: "POST", body: big });
      expect([signInReply.status, signInReply.json?.ok, signInReply.headers.connection], target.listener).toEqual([
        413,
        false,
        "close",
      ]);
      expect(opened()).toBe(before);
      const huge = JSON.stringify({
        kind: "request",
        id: 1,
        method: "dashboard.session",
        params: { pad: "x".repeat(65_536) },
      });
      const rpcReply = await send(target, "/dashboard/api/rpc", { method: "POST", extra: { cookie }, body: huge });
      expect([rpcReply.status, rpcReply.json?.ok], target.listener).toEqual([413, false]);
    }
  });

  it("answers 408 and closes a sign-in or rpc whose body is slower than the deadline", async () => {
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.viewer);
      for (const [path, extra] of [
        ["/dashboard/api/session", {}],
        ["/dashboard/api/rpc", { cookie }],
      ] as const) {
        const began = Date.now();
        const reply = await new Promise<Reply & { closed: Promise<void> }>((resolve, reject) => {
          const headers = headersFor(target, { extra: { ...extra, "content-length": "200" } });
          const req = open(target, path, "POST", headers, (res) => {
            const closed = new Promise<void>((done) => res.socket.once("close", () => done()));
            collect(target, path, res, (r) => resolve({ ...r, closed }));
          });
          req.on("error", reject);
          // A trickle that never finishes the body it announced.
          req.write('{"credential":"');
        });
        expect([reply.status, reply.json?.ok, reply.headers.connection], `${target.listener} ${path}`).toEqual([
          408,
          false,
          "close",
        ]);
        expect(Date.now() - began).toBeGreaterThanOrEqual(BODY_DEADLINE_MS - 50);
        expect(Date.now() - began).toBeLessThan(BODY_DEADLINE_MS + 5_000);
        await reply.closed;
      }
    }
  });
});

describe("approve-in-app sign-in at the browser boundary (#2018)", () => {
  /** One waiting request, as the browser that asked holds it. */
  interface Asked {
    readonly code: string;
    /** `name=value`, as the browser sends it back. */
    readonly cookie: string;
    readonly value: string;
  }
  const pendingName = (target: Target) =>
    target.listener === "main" ? LOOPBACK_PENDING_COOKIE : SECURE_PENDING_COOKIE;
  const sessionName = (target: Target) => (target.listener === "main" ? LOOPBACK_COOKIE : SECURE_COOKIE);
  /** Each request asks from an address of its own, so the per-address limit on asking is not what refuses. */
  let asker = 0;

  async function ask(target: Target): Promise<Asked> {
    asker += 1;
    if (target.listener === "main") peers.main = `127.0.1.${asker}`;
    if (target.listener === "lan") peers.lan = `192.168.1.${100 + asker}`;
    try {
      const extra = target.listener === "tailnet-ingress" ? { "x-forwarded-for": `100.64.1.${asker}` } : {};
      const reply = await send(target, DASHBOARD_SIGNIN_PATH, { method: "POST", extra, body: "{}" });
      expect(reply.status, `${target.listener} signin: ${reply.text}`).toBe(200);
      const { code } = DashboardSignInStartSchema.parse(reply.json);
      const cookie = cookieOf(reply);
      expect(cookie.startsWith(`${pendingName(target)}=`), cookie).toBe(true);
      return { code, cookie, value: cookie.slice(cookie.indexOf("=") + 1) };
    } finally {
      peers.main = undefined;
      peers.lan = NEIGHBOUR;
    }
  }
  const waitOn = (target: Target, cookie?: string, extra: Record<string, string | undefined> = {}) =>
    send(target, DASHBOARD_SIGNIN_WAIT_PATH, {
      method: "POST",
      extra: { ...(cookie === undefined ? {} : { cookie }), ...extra },
      body: "{}",
    });
  const owner = async (method: string, params: unknown) => {
    const reply = await h.rpc(h.tokens.owner, method, params);
    expect(reply.body.ok, `${method}: ${JSON.stringify(reply.body.error)}`).toBe(true);
    return reply.body.result;
  };
  const waitingCodes = async () =>
    DashboardSignInPendingResultSchema.parse(await owner("dashboard.signin.pending", {})).requests.map((r) => r.code);
  const stillWaiting = async (target: Target, asked: Asked) => {
    const reply = await waitOn(target, asked.cookie);
    expect(reply.status, `${target.listener}: ${reply.text}`).toBe(200);
    expect(DashboardSignInWaitSchema.parse(reply.json).state).toBe("waiting");
  };

  /** One waiting request per listener, made once: asking is limited, and these tests only read them. */
  const held = new Map<DashboardListener, Asked>();
  beforeAll(async () => {
    for (const target of targets) held.set(target.listener, await ask(target));
  });
  afterAll(async () => {
    for (const asked of held.values()) await owner("dashboard.signin.deny", { code: asked.code });
  });

  it("refuses a cross-site, Origin-less or rebound request to ask or to wait on every listener, and starts or answers nothing", async () => {
    const rebound: Record<DashboardListener, Record<string, string>> = {
      main: { host: "evil.example", origin: "http://evil.example" },
      "tailnet-ingress": { "x-forwarded-host": "evil.example", origin: "https://evil.example" },
      lan: { host: `evil.example:${lanPort}`, origin: `https://evil.example:${lanPort}` },
    };
    const before = await waitingCodes();
    for (const target of targets) {
      const asked = held.get(target.listener)!;
      const hostile: Record<string, string | undefined>[] = [
        { origin: "https://evil.example" },
        { origin: "null" },
        { origin: undefined },
        { origin: undefined, referer: `${target.origin}/dashboard/` },
        ...targets.filter((t) => t !== target).map((t) => ({ origin: t.origin })),
        { "sec-fetch-site": "cross-site" },
        { "x-orrery-dashboard": undefined },
        { "content-type": "text/plain" },
        { "content-type": "application/x-www-form-urlencoded" },
        rebound[target.listener],
      ];
      for (const path of [DASHBOARD_SIGNIN_PATH, DASHBOARD_SIGNIN_WAIT_PATH])
        for (const extra of hostile) {
          // The wait carries the browser's own pre-session cookie: a cross-site page whose request
          // the browser attached it to still learns nothing.
          const reply = await send(target, path, {
            method: "POST",
            extra: { cookie: asked.cookie, ...extra },
            body: "{}",
          });
          const what = `${target.listener} ${path} ${JSON.stringify(extra)}`;
          // The one refusal every forbidden request gets: no state, no code, no cookie.
          expect([reply.status, reply.json], what).toEqual([
            403,
            { kind: "response", id: 0, ok: false, error: { code: "AUTH_FORBIDDEN", message: "not permitted" } },
          ]);
          expect(reply.headers["set-cookie"], what).toBeUndefined();
        }
      await stillWaiting(target, asked);
    }
    // Nothing was asked by any of that, and nothing waiting was touched.
    expect((await waitingCodes()).sort()).toEqual(before.sort());
  });

  it("takes a pre-session cookie for no session: no dashboard read, no event stream, no /rpc or /socket", async () => {
    const sessionsBefore = opened();
    for (const target of targets) {
      const asked = held.get(target.listener)!;
      // As the browser holds it, and renamed as this listener's session cookie.
      const asSession = `${sessionName(target)}=${asked.value}`;
      for (const method of DASHBOARD_METHODS) {
        refused(await rpc(target, asked.cookie, method), 401, "AUTH_REQUIRED", `${target.listener} ${method}`);
        refused(await rpc(target, asSession, method), 401, "AUTH_INVALID", `${target.listener} ${method} renamed`);
      }
      for (const cookie of [asked.cookie, asSession]) {
        const who = await send(target, "/dashboard/api/session", { extra: { cookie } });
        expect([who.status, who.json?.ok], `${target.listener} who-am-i ${cookie}`).toEqual([401, false]);
        const events = await head(target, DASHBOARD_EVENTS_PATH, { extra: { cookie } });
        expect([events.status, events.json?.ok], `${target.listener} events ${cookie}`).toEqual([401, false]);
      }
      // The bearer route reads no cookie, and no pre-session value is a bearer token.
      for (const extra of [
        { cookie: asked.cookie, origin: undefined },
        { cookie: asSession, origin: undefined },
        { authorization: `Bearer ${asked.value}`, origin: undefined },
      ]) {
        const bearerRoute = await send(target, "/rpc", { method: "POST", extra, body: rpcBody("dashboard.overview") });
        if (target.listener === "lan") expect(bearerRoute.status).toBe(404);
        else expect([bearerRoute.status, bearerRoute.json?.ok], `${target.listener} /rpc`).toEqual([401, false]);
      }
      await stillWaiting(target, asked);
    }
    const main = held.get("main")!;
    for (const headers of [
      { cookie: main.cookie },
      { cookie: `${LOOPBACK_COOKIE}=${main.value}` },
      { authorization: `Bearer ${main.value}` },
    ]) {
      const status = await new Promise<number>((resolve, reject) => {
        const ws = new WebSocket(h.daemon.socketUrl!, ["orrery.v1"], { headers });
        ws.on("unexpected-response", (_req, res) => resolve(res.statusCode ?? 0));
        ws.on("open", () => reject(new Error("a pre-session cookie opened the socket")));
        ws.on("error", () => undefined);
      });
      expect(status, JSON.stringify(Object.keys(headers))).toBe(401);
    }
    expect(opened()).toBe(sessionsBefore);
  });

  it("answers a wait with no cookie, or a forged, doubled or renamed one, as it answers none, and learns nothing", async () => {
    for (const target of targets) {
      const asked = held.get(target.listener)!;
      const name = pendingName(target);
      const other = name === LOOPBACK_PENDING_COOKIE ? SECURE_PENDING_COOKIE : LOOPBACK_PENDING_COOKIE;
      const session = await signIn(target, tokenOf.viewer);
      const none = await waitOn(target);
      refused(none, 401, "AUTH_INVALID", `${target.listener} no cookie`);
      const forged = [
        `${name}=${randomBytes(32).toString("base64url")}`,
        `${name}=${FIXTURE_SECRET}`,
        `${name}=${asked.value.slice(0, -1)}${asked.value.endsWith("A") ? "B" : "A"}`,
        `${name}=${createHash("sha256").update(asked.value).digest("hex")}`,
        `${name}=${asked.value}x`,
        `${name}=`,
        `${name}=${asked.value}; ${name}=${randomBytes(32).toString("base64url")}`,
        `${other}=${asked.value}`,
        `${sessionName(target)}=${asked.value}`,
        // A real session's value is no pre-session cookie either.
        `${name}=${session.slice(session.indexOf("=") + 1)}`,
        session,
      ];
      for (const cookie of forged) {
        const reply = await waitOn(target, cookie);
        refused(reply, 401, "AUTH_INVALID", `${target.listener} ${cookie.slice(0, 40)}`);
        expect(reply.json, `${target.listener} ${cookie.slice(0, 40)}`).toEqual(none.json);
        expect(reply.text).not.toContain(asked.code);
      }
      // None of it touched the request the real cookie names.
      await stillWaiting(target, asked);
      await send(target, "/dashboard/api/session", { method: "DELETE", extra: { cookie: session } });
    }
    expect(denials("dashboard-signin-malformed").length).toBeGreaterThan(0);
    expect(denials("dashboard-signin-unknown").length).toBeGreaterThan(0);
  });

  it("honours a pre-session cookie only on the listener that issued it, before and after approval", async () => {
    for (const from of targets) {
      const asked = await ask(from);
      const elsewhere = targets.filter((t) => t !== from);
      const tryElsewhere = async (when: string) => {
        for (const to of elsewhere) {
          const before = denials("dashboard-signin-listener").length;
          const sessions = opened();
          const reply = await waitOn(to, `${pendingName(to)}=${asked.value}`);
          refused(reply, 401, "AUTH_INVALID", `${from.listener} cookie on ${to.listener} ${when}`);
          expect(denials("dashboard-signin-listener").length).toBe(before + 1);
          expect(opened()).toBe(sessions);
        }
      };
      await tryElsewhere("while waiting");
      await stillWaiting(from, asked);
      await owner("dashboard.signin.approve", { code: asked.code });
      await tryElsewhere("once approved");
      // The listener that issued it still claims it, once.
      const claimed = await waitOn(from, asked.cookie);
      expect(claimed.status, claimed.text).toBe(200);
      expect(DashboardSignInWaitSchema.parse(claimed.json)).toMatchObject({
        state: "approved",
        session: { listener: from.listener },
      });
      const session = cookieOf(claimed);
      expect(session.startsWith(`${sessionName(from)}=`)).toBe(true);
      expect((await rpc(from, session, "dashboard.session")).json?.ok).toBe(true);
      refused(await waitOn(from, asked.cookie), 401, "AUTH_INVALID", `${from.listener} claimed twice`);
      await send(from, "/dashboard/api/session", { method: "DELETE", extra: { cookie: session } });
    }
  });
});

describe("the read-only clamp over the cookie, for every preset", () => {
  const outside = Object.keys(OPERATIONS).filter((name) => !isDashboardMethod(name));
  const writes = Object.entries(OPERATIONS)
    .filter(([, spec]) => spec.audit === "mutation" || spec.audit === "decision")
    .map(([name]) => name);

  it("is the eight contract reads and nothing else", () => {
    expect([...DASHBOARD_METHODS].sort()).toEqual(
      ["agents", "attention", "files", "fleet", "overview", "run", "runs", "session"].map((m) => `dashboard.${m}`),
    );
    for (const method of DASHBOARD_METHODS) expect(CONTRACT_METHODS).toContain(method);
    expect(writes.length).toBeGreaterThan(20);
    for (const method of writes) expect(outside, method).toContain(method);
  });

  it("refuses every OPERATIONS entry outside the allowlist to owner, operator, viewer, client and dashboard sessions", async () => {
    for (const target of targets)
      for (const [preset, token] of Object.entries(tokenOf)) {
        const cookie = await signIn(target, token);
        const before = h.audit.records.length;
        for (let i = 0; i < outside.length; i += 32)
          await Promise.all(
            outside.slice(i, i + 32).map(async (method) => {
              const reply = await rpc(target, cookie, method, { runId: h.runs.alice, workflowId: "gated" });
              expect([reply.status, reply.json], `${target.listener} ${preset} ${method}`).toEqual([
                200,
                { kind: "response", id: 9, ok: false, error: { code: "AUTH_FORBIDDEN", message: "not permitted" } },
              ]);
            }),
          );
        const records = h.audit.records.slice(before);
        expect(records.filter((r) => r.reason === "not-a-dashboard-method")).toHaveLength(outside.length);
        expect(records.filter((r) => r.event !== "authz.denied")).toEqual([]);
        // The same session still reads, so each refusal was the clamp's and not a dead session.
        expect((await rpc(target, cookie, "dashboard.session")).json?.ok, `${target.listener} ${preset}`).toBe(true);
      }
    // Nothing moved: both parked runs still wait on their gates.
    expect((await h.orchestrator.pendingInputs(h.runs.alice)).map((r) => r.id)).toEqual([h.gates.alice]);
    expect((await h.orchestrator.pendingInputs(h.runs.bob)).map((r) => r.id)).toEqual([h.gates.bob]);
  });

  it("refuses a write hidden in a batch, a duplicated key or a notification envelope", async () => {
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.owner);
      const bodies = [
        JSON.stringify([{ kind: "request", id: 1, method: "runs.start", params: { workflowId: "gated" } }]),
        '{"kind":"request","id":1,"method":"dashboard.session","method":"runs.start","params":{"workflowId":"gated"}}',
        JSON.stringify({ kind: "notification", method: "runs.start", params: { workflowId: "gated" } }),
        JSON.stringify({ kind: "request", id: 1, method: "runs.start ", params: { workflowId: "gated" } }),
        JSON.stringify({ kind: "request", id: 1, method: "Dashboard.Session", params: {} }),
      ];
      for (const body of bodies) {
        const reply = await send(target, "/dashboard/api/rpc", { method: "POST", extra: { cookie }, body });
        expect(reply.json?.ok, `${target.listener} ${body}`).toBe(false);
      }
    }
    const runs = await h.rpc(h.tokens.owner, "runs.list", {});
    expect((runs.body.result as { runs: unknown[] }).runs).toHaveLength(3);
  });
});

describe("streams, sessions and sign-in floods", () => {
  it("holds a session to four event streams on every listener", async () => {
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.viewer);
      const held = await Promise.all([0, 1, 2, 3].map(() => stream(target, cookie)));
      expect(held.map((s) => s.status)).toEqual([200, 200, 200, 200]);
      const fifth = await head(target, DASHBOARD_EVENTS_PATH, { extra: { cookie } });
      expect([fifth.status, fifth.json?.error?.code], target.listener).toEqual([429, "WATCH_LIMITED"]);
      for (const s of held) s.close();
    }
  });

  describe("on a daemon of their own, so the limits they spend are not the suite's", () => {
    let f: Harness;
    let lan: Target;
    let main: Target;
    const saved = { lanPort: 0 };

    beforeAll(async () => {
      vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
      vi.stubEnv("ORRERY_INCUBATING", incubatingWithout("remote-files"));
      f = await harness({}, undefined, {
        identity: createDaemonIdentity("20162016-2016-4016-8016-201620162017"),
        dashboard: {
          assets,
          listeners: ["main", "lan"],
          lan: { address: ADDRESS, port: 0, tls: pair, platform, allow: ["10.20.0.0/16"] },
          sessions: { maxSessions: 3, bodyDeadlineMs: BODY_DEADLINE_MS },
        },
      });
      vi.unstubAllEnvs();
      for (const token of Object.values(f.tokens)) tokens.add(token);
      saved.lanPort = lanPort;
      lanPort = Number(new URL(f.daemon.dashboardLan!.url).port);
      lan = { listener: "lan", origin: `https://${ADDRESS}:${lanPort}` };
      main = { listener: "main", origin: f.daemon.url };
    });
    afterAll(async () => {
      lanPort = saved.lanPort;
      peers.lan = NEIGHBOUR;
      await f?.close();
    });

    const tryIn = (target: Target, credential: string) =>
      send(target, "/dashboard/api/session", { method: "POST", body: JSON.stringify({ credential }) });

    it("holds the daemon to its session cap, ending the one used least recently", async () => {
      const cookies: string[] = [];
      for (let i = 0; i < 4; i += 1) {
        cookies.push(cookieOf(await tryIn(main, f.tokens.viewer)));
        await new Promise((r) => setTimeout(r, 5));
      }
      refused(await rpc(main, cookies[0]!, "dashboard.session"), 401, "AUTH_INVALID", "evicted");
      for (const cookie of cookies.slice(1)) expect((await rpc(main, cookie, "dashboard.session")).json?.ok).toBe(true);
      expect(f.audit.records.some((r) => r.event === "session.closed" && r.reason === "evicted")).toBe(true);
    });

    it("lets one address fail five times a minute even when its attempts arrive together, then refuses it before reading", async () => {
      peers.lan = "192.168.1.50";
      const flood = await Promise.all(Array.from({ length: 12 }, () => tryIn(lan, FORGED_TOKEN)));
      const statuses = flood.map((r) => r.status).sort();
      expect(statuses.filter((s) => s === 401)).toHaveLength(5);
      expect(statuses.filter((s) => s === 429)).toHaveLength(7);
      for (const reply of flood) {
        expect(reply.json).toMatchObject({ ok: false, error: { code: "AUTH_INVALID" } });
        if (reply.status === 429) expect(Number(reply.headers["retry-after"])).toBeGreaterThan(0);
      }
      // A good credential from the same address waits too, unread; another address is unaffected.
      const authenticate = vi.spyOn(f.credentials, "authenticate");
      try {
        expect((await tryIn(lan, f.tokens.viewer)).status).toBe(429);
        expect(authenticate).not.toHaveBeenCalled();
      } finally {
        authenticate.mockRestore();
      }
      peers.lan = "192.168.1.51";
      expect((await tryIn(lan, f.tokens.viewer)).status).toBe(200);
    });

    it("refuses every sign-in on the daemon once thirty fail in a minute, from any address", async () => {
      // Five failures already came from 192.168.1.50; 25 more from five other neighbours.
      for (let n = 0; n < 5; n += 1) {
        peers.lan = `10.20.0.${n + 1}`;
        for (let i = 0; i < 5; i += 1) expect((await tryIn(lan, FORGED_TOKEN)).status).toBe(401);
      }
      peers.lan = "10.20.9.9";
      const fresh = await tryIn(lan, f.tokens.viewer);
      expect(fresh.status).toBe(429);
      expect((await tryIn(main, f.tokens.viewer)).status).toBe(429);
      expect(f.audit.records.filter((r) => r.reason === "dashboard-sign-in-rate-limited").length).toBeGreaterThan(7);
    });

    it("answers a request to ask without reading its body, limits asking per address before the table, and holds five", async () => {
      const ask = (target: Target, init: SendInit = {}) =>
        send(target, DASHBOARD_SIGNIN_PATH, { method: "POST", body: "{}", ...init });
      const waiting = async () => {
        const reply = await f.rpc(f.tokens.owner, "dashboard.signin.pending", {});
        return DashboardSignInPendingResultSchema.parse(reply.body.result).requests.length;
      };
      // A body that trickles and never ends holds nothing: the answer comes at once, not at the deadline.
      for (const [target, peer] of [
        [main, undefined],
        [lan, "192.168.1.70"],
      ] as const) {
        if (peer) peers.lan = peer;
        const began = Date.now();
        const reply = await new Promise<Reply>((resolve, reject) => {
          const headers = headersFor(target, { extra: { "content-length": "4096" } });
          const late = setTimeout(
            () => reject(new Error(`${target.listener}: no answer while the body trickles`)),
            5_000,
          );
          const req = open(target, DASHBOARD_SIGNIN_PATH, "POST", headers, (res) =>
            collect(target, DASHBOARD_SIGNIN_PATH, res, (r) => {
              clearTimeout(late);
              req.destroy();
              resolve(r);
            }),
          );
          req.on("error", () => undefined);
          req.write('{"pad":"');
        });
        expect(reply.status, `${target.listener}: ${reply.text}`).toBe(200);
        DashboardSignInStartSchema.parse(reply.json);
        expect(Date.now() - began).toBeLessThan(BODY_DEADLINE_MS);
      }
      expect(await waiting()).toBe(2);
      // Three a minute from one address, then 429 before the table is touched.
      peers.lan = "192.168.1.71";
      for (let i = 0; i < DASHBOARD_SIGNIN_LIMITS.startsPerAddress; i += 1) expect((await ask(lan)).status).toBe(200);
      const limited = await ask(lan);
      refused(limited, 429, "AUTH_INVALID", "fourth from one address");
      expect(Number(limited.headers["retry-after"])).toBeGreaterThan(0);
      expect(f.audit.records.at(-1)).toMatchObject({ event: "authn.denied", reason: "dashboard-signin-rate-limited" });
      expect(await waiting()).toBe(DASHBOARD_SIGNIN_LIMITS.maxWaiting);
      // Five waiting: another address is refused too, and nothing more is held.
      peers.lan = "192.168.1.72";
      refused(await ask(lan), 429, "AUTH_INVALID", "a sixth request");
      expect(f.audit.records.at(-1)).toMatchObject({ event: "authn.denied", reason: "dashboard-signin-full" });
      expect(await waiting()).toBe(DASHBOARD_SIGNIN_LIMITS.maxWaiting);
      peers.lan = NEIGHBOUR;
    });
  });
});

describe("static routes: traversal, dot segments and encodings", () => {
  const paths = [
    "/dashboard/../health",
    "/dashboard/../rpc",
    "/dashboard/./index.html",
    "/dashboard/assets/../index.html",
    "/dashboard//index.html",
    "/dashboard/%2e%2e/health",
    "/dashboard/%2E%2E%2Fhealth",
    "/dashboard/assets/..%2f..%2fpackage.json",
    "/dashboard/assets/%2e%2e%5cindex.html",
    "/dashboard/\\..\\package.json",
    "/dashboard/assets/app.0123abcd.js%00.html",
    "/dashboard/assets/.env",
    "/dashboard/assets/..",
    "/dashboard/.",
    "/dashboard/..",
    "/dashboard/api/../session",
    "/dashboard/api/./rpc",
    "/dashboard/api/rpc/",
    "/dashboard/api/session/..",
    "/dashboard/%61ssets/app.0123abcd.js",
    "/dashboard/assets/app.0123abcd.js/",
  ];

  it("answers 404 to every unusual path on every listener, and never a file it was not asked for", async () => {
    for (const target of targets) {
      const cookie = await signIn(target, tokenOf.viewer);
      for (const path of paths)
        for (const method of ["GET", "POST"]) {
          const reply = await send(target, path, {
            method,
            extra: { cookie },
            body: method === "POST" ? rpcBody("dashboard.session") : undefined,
          });
          // 405 is the static route refusing a method it never answers, for a path it holds as its own.
          expect(reply.status, `${target.listener} ${method} ${path}`).toBe(
            method === "GET" ? 404 : reply.status === 405 ? 405 : 404,
          );
          expect(reply.text).not.toContain("<title>");
          expect(reply.text).not.toContain('"ok":true');
        }
    }
  });
});

describe("what every response carries, and what none does", () => {
  it("puts the strict policy headers on every response under /dashboard/, refusals included", () => {
    const dashboard = replies.filter((r) => r.path.startsWith("/dashboard"));
    expect(dashboard.length).toBeGreaterThan(1000);
    for (const listener of targets.map((t) => t.listener))
      expect(dashboard.some((r) => r.listener === listener && r.status >= 400)).toBe(true);
    for (const reply of dashboard) {
      const where = `${reply.listener} ${reply.status} ${reply.path}`;
      expect(reply.headers["content-security-policy"], where).toBe(PINNED_CSP);
      expect(reply.headers["x-content-type-options"], where).toBe("nosniff");
      expect(reply.headers["referrer-policy"], where).toBe("no-referrer");
      expect(reply.headers["x-frame-options"], where).toBe("DENY");
      expect(reply.headers["cross-origin-opener-policy"], where).toBe("same-origin");
      expect(reply.headers["cross-origin-resource-policy"], where).toBe("same-origin");
      if (!reply.path.includes("/assets/") || reply.status !== 200)
        expect(reply.headers["cache-control"], where).toMatch(/no-store|no-cache/);
      if (reply.path.startsWith("/dashboard/api/")) expect(reply.headers["cache-control"], where).toMatch(/^no-store/);
      expect(reply.headers["strict-transport-security"], where).toBeUndefined();
    }
  });

  it("sends no CORS header on any response", () => {
    for (const reply of replies)
      expect(
        Object.keys(reply.headers).filter((name) => name.startsWith("access-control-")),
        reply.path,
      ).toEqual([]);
  });

  it("never echoes a token, a secret, a cookie or its hash in a body, a header, an audit record or a log line", () => {
    expect(issuedCookies.size).toBeGreaterThan(20);
    const secrets = [...tokens].flatMap((token) => [token, token.split(".")[2]!]).filter(Boolean);
    const hashes = [...tokens].map((token) =>
      createHash("sha256")
        .update(token.split(".")[2] ?? token)
        .digest("hex"),
    );
    const cookies = [...issuedCookies];
    const cookieHashes = cookies.map((value) => createHash("sha256").update(value).digest("hex"));
    const needles = [...secrets, ...hashes, ...cookies, ...cookieHashes];
    for (const reply of replies) {
      const { "set-cookie": _set, ...rest } = reply.headers;
      const seen = `${reply.text}\n${JSON.stringify(rest)}`;
      for (const needle of needles) expect(seen.includes(needle), `${reply.listener} ${reply.path}`).toBe(false);
    }
    const audit = JSON.stringify(h.audit.records);
    expect(h.audit.records.length).toBeGreaterThan(1000);
    for (const needle of needles) expect(audit.includes(needle)).toBe(false);
    const logs = logLines.join("\n");
    for (const needle of needles) expect(logs.includes(needle)).toBe(false);
  });
});

/** A clock the test moves, for a body's deadline. */
class FakeTimers implements BodyTimers {
  private t = 0;
  private next = 0;
  private readonly timers = new Map<number, { at: number; run: () => void }>();
  setTimeout = (run: () => void, ms: number): unknown => {
    const id = ++this.next;
    this.timers.set(id, { at: this.t + ms, run });
    return id;
  };
  clearTimeout = (timer: unknown): void => void this.timers.delete(timer as number);
  get pending(): number {
    return this.timers.size;
  }
  advance(ms: number): void {
    this.t += ms;
    for (const [id, timer] of [...this.timers].sort((a, b) => a[1].at - b[1].at))
      if (timer.at <= this.t) {
        this.timers.delete(id);
        timer.run();
      }
  }
}

describe("the sign-in body deadline, on a clock the test moves", () => {
  const settle = () => new Promise((r) => setTimeout(r, 30));

  async function start(limiter: SignInLimiter, timers: FakeTimers, deadlineMs: number) {
    const credentials = new CredentialStore();
    const viewer = await credentials.issue({ principal: "deadline", preset: "viewer" });
    const audit = new MemoryAuditSink();
    let dispatched = 0;
    const runtime: DashboardRuntime = {
      sessions: new DashboardSessions(DASHBOARD_SESSION_LIMITS),
      signIns: limiter,
      credentials,
      authorizer: new Authorizer({ ownership: new OwnershipStore(), resolver, audit }),
      timers,
      // Test-only: a read that answers fixed data, after the route's clamp.
      dispatch: async (body, _principal, _meta, clamp): Promise<ResponseMessage> => {
        const envelope = JSON.parse(body) as { id: number; method: string };
        clamp(envelope.method);
        dispatched += 1;
        return { kind: "response", id: envelope.id, ok: true, result: {} };
      },
    };
    const mount: DashboardMount = {
      assets: { get: () => undefined },
      listeners: new Set(["main"]),
      sessions: { ...DASHBOARD_SESSION_LIMITS, bodyDeadlineMs: deadlineMs },
    };
    const server = createServer((req, res) => {
      void routeDashboard({
        mount,
        runtime,
        listener: "main",
        ingress: { ok: true, meta: { transport: "dashboard", remote: "192.0.2.1" } },
        path: (req.url ?? "").split("?")[0] ?? "",
        req,
        res,
      });
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
    const page = {
      origin: url,
      "x-orrery-dashboard": "1",
      "content-type": "application/json",
      "sec-fetch-site": "same-origin",
    };
    /** Send headers and `partial`; the body is never finished unless `rest` is given. */
    const post = (path: string, partial: string, extra: Record<string, string> = {}, rest?: string) => {
      let status: number | undefined;
      let cookie = "";
      let closed = false;
      const req = httpRequest(new URL(path, url), {
        method: "POST",
        agent: false,
        headers: {
          ...page,
          ...extra,
          "content-length": String(Buffer.byteLength(partial + (rest ?? "")) + (rest === undefined ? 50 : 0)),
        },
      });
      const answered = new Promise<number>((resolve) =>
        req.on("response", (res) => {
          status = res.statusCode;
          cookie = (res.headers["set-cookie"]?.[0] ?? "").split(";")[0]!;
          res.resume();
          res.on("close", () => (closed = true));
          resolve(res.statusCode ?? 0);
        }),
      );
      req.on("error", () => undefined);
      req.on("close", () => (closed = true));
      req.write(partial);
      if (rest !== undefined) req.end(rest);
      return { answered, status: () => status, cookie: () => cookie, closed: () => closed };
    };
    return {
      viewer: viewer.token,
      post,
      dispatched: () => dispatched,
      close: () => {
        server.closeAllConnections();
        return new Promise<void>((r) => server.close(() => r()));
      },
    };
  }

  it("holds a trickling sign-in's slot only until the deadline, then answers 408, closes it and counts a failure", async () => {
    const timers = new FakeTimers();
    const limiter = new SignInLimiter({ perAddress: 1, perDaemon: 30, windowMs: 60_000 });
    const f = await start(limiter, timers, 10_000);
    try {
      const slow = f.post("/dashboard/api/session", '{"credential":"');
      await settle();
      // The slow attempt holds the address's one slot: another sign-in waits, its body unread.
      expect(limiter.retryAfter("192.0.2.1")).toBe(1);
      timers.advance(9_999);
      await settle();
      expect(slow.status()).toBeUndefined();
      timers.advance(1);
      expect(await slow.answered).toBe(408);
      await settle();
      expect(slow.closed()).toBe(true);
      expect(timers.pending).toBe(0);
      // Settled as a failure: the address has used its one failure of the window.
      const wait = limiter.retryAfter("192.0.2.1");
      expect(wait).toBeGreaterThan(1);
      expect(wait).toBeLessThanOrEqual(60);
    } finally {
      await f.close();
    }
  });

  it("gives a body that arrives in time its answer, and clears its deadline", async () => {
    const timers = new FakeTimers();
    const limiter = new SignInLimiter({ perAddress: 5, perDaemon: 30, windowMs: 60_000 });
    const f = await start(limiter, timers, 10_000);
    try {
      const quick = f.post("/dashboard/api/session", "", {}, JSON.stringify({ credential: f.viewer }));
      expect(await quick.answered).toBe(200);
      expect(timers.pending).toBe(0);
      expect(limiter.retryAfter("192.0.2.1")).toBeUndefined();
    } finally {
      await f.close();
    }
  });

  it("answers 408 to an rpc body slower than the deadline, with nothing dispatched", async () => {
    const timers = new FakeTimers();
    const f = await start(new SignInLimiter(), timers, 2_000);
    try {
      const signIn = f.post("/dashboard/api/session", "", {}, JSON.stringify({ credential: f.viewer }));
      expect(await signIn.answered).toBe(200);
      const cookie = signIn.cookie();
      expect(cookie).toMatch(/^orrery-dash=/);
      const slow = f.post("/dashboard/api/rpc", '{"kind":"request","id":1,', { cookie });
      await settle();
      timers.advance(1_999);
      await settle();
      expect(slow.status()).toBeUndefined();
      timers.advance(1);
      expect(await slow.answered).toBe(408);
      expect(f.dispatched()).toBe(0);
      // A whole body on time is dispatched as before.
      const quick = f.post("/dashboard/api/rpc", "", { cookie }, rpcBody("dashboard.session"));
      expect(await quick.answered).toBe(200);
      expect(f.dispatched()).toBe(1);
      expect(timers.pending).toBe(0);
    } finally {
      await f.close();
    }
  });
});

describe("fuzzing the cookie parser and the packet decoders", () => {
  /** A small seeded generator, so a failure names its case and replays. */
  function rng(seed: number) {
    let s = seed >>> 0;
    return () => {
      s = (s + 0x6d2b79f5) >>> 0;
      let t = s;
      t = Math.imul(t ^ (t >>> 15), t | 1);
      t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }
  const ALPHABET = "=; ,\t\"'\\%Aa0_-~é\u0000\u202e" + LOOPBACK_COOKIE + SECURE_COOKIE;
  const text = (next: () => number, max: number) =>
    Array.from({ length: Math.floor(next() * max) }, () => ALPHABET[Math.floor(next() * ALPHABET.length)]).join("");

  it("never throws on a Cookie header and never answers a value it did not see exactly once", () => {
    const next = rng(2016);
    const sessions = new DashboardSessions(DASHBOARD_SESSION_LIMITS);
    for (let i = 0; i < 5_000; i += 1) {
      const header = text(next, 200);
      for (const listener of ["main", "tailnet-ingress", "lan"] as const) {
        const req = { headers: { cookie: header } } as unknown as IncomingMessage;
        let value: string | undefined;
        expect(() => (value = cookieValue(req, listener)), JSON.stringify(header)).not.toThrow();
        if (value !== undefined) {
          const name = listener === "main" ? LOOPBACK_COOKIE : SECURE_COOKIE;
          const named = header.split(";").filter((part) => part.slice(0, part.indexOf("=")).trim() === name);
          expect(named, JSON.stringify(header)).toHaveLength(1);
        }
        expect(sessions.resolve(value, listener).ok).toBe(false);
      }
    }
  });

  it("decodes random and mangled packets without throwing, and accepts nothing that is not one", () => {
    const next = rng(392);
    const any = (depth: number): unknown => {
      const pick = Math.floor(next() * (depth > 3 ? 5 : 8));
      switch (pick) {
        case 0:
          return null;
        case 1:
          return next() < 0.5;
        case 2:
          return Math.floor(next() * 1e6) - 5e5;
        case 3:
          return text(next, 30);
        case 4:
          return next() * 1e20;
        case 5:
          return Array.from({ length: Math.floor(next() * 4) }, () => any(depth + 1));
        default:
          return Object.fromEntries(
            Array.from({ length: Math.floor(next() * 5) }, () => [
              ["kind", "schema", "data", "major", "context", "collection", "reason", "__proto__"][
                Math.floor(next() * 8)
              ]!,
              any(depth + 1),
            ]),
          );
      }
    };
    for (let i = 0; i < 3_000; i += 1) {
      const value = any(0);
      expect(() => parseDashboardPacket(value), JSON.stringify(value)).not.toThrow();
      expect(() => parseDashboardInvalidated(value)).not.toThrow();
      const packet = parseDashboardPacket(value);
      if (packet.ok) expect(parseDashboardPacket(packet.value).ok).toBe(true);
      // `__proto__` from JSON never reaches a decoded value's prototype.
      expect(Object.prototype).not.toHaveProperty("polluted");
    }
    // Deep and wide values are refused before they are walked.
    let deep: unknown = "x";
    for (let i = 0; i < 10_000; i += 1) deep = [deep];
    expect(() => parseDashboardPacket(deep)).not.toThrow();
    expect(parseDashboardPacket(deep).ok).toBe(false);
    expect(parseDashboardPacket({ kind: "overview", pad: "x".repeat(400_000) }).ok).toBe(false);
  });
});
