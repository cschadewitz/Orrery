/**
 * #2003: the daemon dashboard's option seam. `startDaemon` accepts `dashboard`, and mounts
 * nothing unless the experimental `daemon-dashboard` flag is on, the option was given and it lists
 * a listener. No listener is a default, and `main` is refused unless it is loopback-only.
 *
 * These tests hold the seam itself, so they stand an empty route table in for the real one
 * (the routes behind it have tests of their own: dashboard-sessions-2006.test.ts and
 * dashboard-static-2008.test.ts): a `GET /dashboard/` the listener's gate admits answers the
 * daemon's ordinary 404 in every case, and one the gate refuses gets the gate's refusal and
 * reaches no route.
 */
import { request } from "node:http";
import { chmod, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// The seam itself: a spy over an empty route table, run the way the real one is, to see which
// requests reach it. The routes behind the seam have tests of their own (the sessions:
// dashboard-sessions-2006.test.ts; the static files: dashboard-static-2008.test.ts).
vi.mock("../src/dashboard/routes.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../src/dashboard/routes.js")>();
  return {
    ...actual,
    routeDashboard: vi.fn((request: Parameters<typeof actual.routeDashboard>[0]) =>
      actual.runDashboardRoutes([], request),
    ),
  };
});
import {
  DASHBOARD_SESSION_LIMITS,
  dashboardMount,
  startDaemon,
  type AssetSource,
  type DaemonHandle,
  type DashboardBindings,
  type DashboardListener,
  type DashboardOptions,
} from "@orrery/daemon";
import {
  CredentialStore,
  DaemonSecurityError,
  MemoryAuditSink,
  OwnershipStore,
  type ResourceResolver,
  type TokenAuthOptions,
} from "../src/auth/index.js";
import {
  routeDashboard,
  runDashboardRoutes,
  type DashboardRequest,
  type DashboardRoute,
} from "../src/dashboard/routes.js";

const linux = process.platform === "linux";
const routed = vi.mocked(routeDashboard);
const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};
const tokenAuth = (extra: Partial<TokenAuthOptions> = {}): TokenAuthOptions => ({
  mode: "token",
  credentials: new CredentialStore(),
  ownership: new OwnershipStore(),
  resolver,
  ...extra,
});
const on = { env: { ORRERY_EXPERIMENTAL: "daemon-dashboard" } };
const off = { env: {} };
/** The tailnet HTTPS name a dashboard on the ingress is configured with (#2006). */
const INGRESS_ORIGIN = "https://daemon.example.ts.net";

/** An asset source that records what it was asked for; nothing may ask yet. */
function assetSource(): AssetSource & { asked: string[] } {
  const asked: string[] = [];
  return {
    asked,
    get: (path) => {
      asked.push(path);
      return undefined;
    },
  };
}

interface Reply {
  status: number;
  contentType: string | undefined;
  body: unknown;
}
type Target = { url: string } | { socketPath: string };
/**
 * One request, over TCP (`url`) or the ingress socket (`socketPath`). Over the socket it says
 * what `tailscale serve` says (`X-Forwarded-Proto: https`) unless `headers` is given.
 */
function send(target: Target, path: string, method = "GET", given?: Record<string, string>): Promise<Reply> {
  return new Promise((resolve, reject) => {
    const done = (res: import("node:http").IncomingMessage) => {
      const chunks: Buffer[] = [];
      res.on("data", (chunk: Buffer) => chunks.push(chunk));
      res.on("end", () =>
        resolve({
          status: res.statusCode ?? 0,
          contentType: res.headers["content-type"],
          body: JSON.parse(Buffer.concat(chunks).toString("utf8")) as unknown,
        }),
      );
    };
    const headers = given ?? ("url" in target ? {} : { "x-forwarded-proto": "https" });
    const req =
      "url" in target
        ? request(new URL(path, target.url), { method, headers }, done)
        : request({ socketPath: target.socketPath, path, method, headers }, done);
    req.on("error", reject);
    req.end();
  });
}

const DASHBOARD_PATHS = ["/dashboard/", "/dashboard", "/dashboard/index.html", "/dashboard/api/session"];
const NOT_FOUND: Reply = {
  status: 404,
  contentType: "application/json",
  body: { kind: "response", id: 0, ok: false, error: { code: "PROTOCOL_METHOD", message: "not found" } },
};
const FORBIDDEN = { status: 403, body: { ok: false, error: { code: "AUTH_FORBIDDEN" } } };
const INVALID = { status: 401, body: { ok: false, error: { code: "AUTH_INVALID" } } };

/** What `startDaemon` tells `dashboardMount` about the listeners it opens. */
const loopback: DashboardBindings = { main: { host: "127.0.0.1", trustedProxies: [] }, tailnetIngress: false };
const withIngress: DashboardBindings = { ...loopback, tailnetIngress: true };
const BOTH: readonly DashboardListener[] = ["main", "tailnet-ingress"];

let dir: string;
let daemon: DaemonHandle | undefined;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-"));
  await chmod(dir, 0o700);
  routed.mockClear();
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await daemon?.close();
  daemon = undefined;
  await rm(dir, { recursive: true, force: true });
});

describe("dashboardMount", () => {
  const option: DashboardOptions = { assets: assetSource(), listeners: BOTH, ingressOrigin: INGRESS_ORIGIN };
  const listed = (listeners: DashboardOptions["listeners"], bindings: DashboardBindings) => [
    ...(dashboardMount({ ...option, listeners }, bindings, on)?.listeners ?? ["none: nothing mounted"]),
  ];

  it("mounts nothing with the flag off, or with no option", () => {
    expect(dashboardMount(option, withIngress, off)).toBeUndefined();
    expect(dashboardMount(undefined, withIngress, on)).toBeUndefined();
    expect(dashboardMount(undefined, withIngress, off)).toBeUndefined();
  });

  it("does not read the option with the flag off, so a malformed or refused one changes nothing", () => {
    expect(dashboardMount({ ...option, sessions: { idleMs: -1 } }, loopback, off)).toBeUndefined();
    const exposed: DashboardBindings = {
      main: { host: "0.0.0.0", trustedProxies: ["10.0.0.5"] },
      tailnetIngress: false,
    };
    expect(dashboardMount(option, exposed, off)).toBeUndefined();
  });

  it("carries the dashboard on no listener when the option lists none: no listener is a default", () => {
    const { listeners: _, ingressOrigin: __, ...unlisted } = option;
    const mount = dashboardMount(unlisted, withIngress, on);
    expect([...(mount?.listeners ?? ["none: nothing mounted"])]).toEqual([]);
    expect(listed(undefined, withIngress)).toEqual([]);
    expect(listed([], withIngress)).toEqual([]);
    // The rest of the option is still resolved, so a later slice reads one shape.
    expect(mount?.assets).toBe(option.assets);
    expect(mount?.sessions).toEqual(DASHBOARD_SESSION_LIMITS);
    expect(DASHBOARD_SESSION_LIMITS).toEqual({
      idleMs: 12 * 60 * 60 * 1000,
      absoluteMs: 7 * 24 * 60 * 60 * 1000,
      maxSessions: 32,
      maxStreamsPerSession: 4,
      bodyDeadlineMs: 10_000,
    });
  });

  it("mounts only on the listeners the option lists, and only on ones that are open", () => {
    expect(listed(["main"], withIngress)).toEqual(["main"]);
    expect(listed(["tailnet-ingress"], withIngress)).toEqual(["tailnet-ingress"]);
    expect(listed(["tailnet-ingress", "main"], withIngress)).toEqual(["main", "tailnet-ingress"]);
    expect(listed(["tailnet-ingress"], loopback)).toEqual([]);
    expect(listed(BOTH, loopback)).toEqual(["main"]);
    for (const host of ["127.0.0.1", "::1", "localhost"])
      expect(listed(["main"], { ...loopback, main: { host, trustedProxies: [] } })).toEqual(["main"]);
    expect(() => listed(["public" as never], loopback)).toThrow(/dashboard listener "public"/);
    // The local network listener (#2015) is listed by name and needs its own settings too.
    expect(() => listed(["lan"], loopback)).toThrow(/local network listener opens only when/);
  });

  it("refuses `main` when it cannot be shown to be loopback-only, whatever its name says", () => {
    const main = (host: string, trustedProxies: readonly string[]): DashboardBindings => ({
      main: { host, trustedProxies },
      tailnetIngress: true,
    });
    const exposed = [
      main("0.0.0.0", ["10.0.0.5"]), // bound off loopback, behind a proxy
      main("192.168.1.10", ["10.0.0.5"]),
      main("::", ["10.0.0.5"]),
      main("127.0.0.1", ["127.0.0.1"]), // bound to loopback, but a reverse proxy is in front of it
      main("0.0.0.0", []), // never a deployment `validateDeployment` allows; refused here on its own
      main("", []),
    ];
    for (const bindings of exposed) {
      expect(() => listed(["main"], bindings), JSON.stringify(bindings.main)).toThrow(DaemonSecurityError);
      expect(() => listed(BOTH, bindings)).toThrow(/cannot be shown to be loopback-only/);
      // Not listed, `main` is not asked about: the ingress alone is still the caller's to choose.
      expect(listed(["tailnet-ingress"], bindings)).toEqual(["tailnet-ingress"]);
      expect(listed(undefined, bindings)).toEqual([]);
    }
  });

  it("takes session limits one by one and refuses a limit that is not a positive whole number", () => {
    expect(dashboardMount({ ...option, sessions: { idleMs: 60_000, maxSessions: 2 } }, loopback, on)?.sessions).toEqual(
      { ...DASHBOARD_SESSION_LIMITS, idleMs: 60_000, maxSessions: 2 },
    );
    for (const bad of [0, -1, 1.5, Number.NaN, Number.POSITIVE_INFINITY])
      expect(() => dashboardMount({ ...option, sessions: { maxSessions: bad } }, loopback, on)).toThrow(
        /maxSessions must be a positive whole number/,
      );
    expect(() => dashboardMount({ ...option, sessions: { idleMs: 2_000, absoluteMs: 1_000 } }, loopback, on)).toThrow(
      /idleMs must not exceed absoluteMs/,
    );
  });
});

describe("the route table's contract", () => {
  const mount = dashboardMount({ assets: assetSource(), listeners: ["main"] }, loopback, on)!;
  const admitted = (): DashboardRequest => ({
    mount,
    runtime: {} as DashboardRequest["runtime"],
    listener: "main",
    ingress: { ok: true, meta: { transport: "dashboard", remote: "127.0.0.1" } },
    path: "/dashboard/",
    req: {} as DashboardRequest["req"],
    res: {} as DashboardRequest["res"],
  });
  const route = (matches: boolean, guard: boolean) => {
    const calls: string[] = [];
    const made: DashboardRoute = {
      matches: () => (calls.push("matches"), matches),
      guard: () => (calls.push("guard"), guard),
      handle: () => void calls.push("handle"),
    };
    return { made, calls };
  };

  it("runs a route's own guard before it handles, and does not handle what the guard refused", async () => {
    const let_through = route(true, true);
    expect(await runDashboardRoutes([let_through.made], admitted())).toBe(true);
    expect(let_through.calls).toEqual(["matches", "guard", "handle"]);
    const refused = route(true, false);
    const next = route(true, true);
    // The guard answered its refusal: the request is taken, and no later route sees it.
    expect(await runDashboardRoutes([refused.made, next.made], admitted())).toBe(true);
    expect(refused.calls).toEqual(["matches", "guard"]);
    expect(next.calls).toEqual([]);
    const other = route(false, true);
    expect(await runDashboardRoutes([other.made], admitted())).toBe(false);
    expect(other.calls).toEqual(["matches"]);
  });

  it("refuses to run a route that has no guard of its own", async () => {
    const { made, calls } = route(true, true);
    const unguarded = { matches: made.matches, handle: made.handle } as unknown as DashboardRoute;
    await expect(runDashboardRoutes([unguarded], admitted())).rejects.toThrow(/no guard/);
    await expect(runDashboardRoutes([made, unguarded], admitted())).rejects.toThrow(/no guard/);
    expect(calls).not.toContain("handle");
  });

  it("refuses a request the listener's gate did not admit, before any route sees it", async () => {
    const { made, calls } = route(true, true);
    const refused = { ok: false, status: 403 } as unknown as DashboardRequest["ingress"];
    for (const ingress of [undefined as unknown as DashboardRequest["ingress"], refused]) {
      await expect(runDashboardRoutes([made], { ...admitted(), ingress })).rejects.toThrow(/gate did not admit/);
      await expect(routeDashboard({ ...admitted(), ingress })).rejects.toThrow(/gate did not admit/);
    }
    expect(calls).toEqual([]);
  });

  it("hands the seam's requests to an empty table here, which claims none", async () => {
    expect(await routeDashboard(admitted())).toBe(false);
  });
});

describe("startDaemon with a dashboard option", () => {
  interface Started {
    flag: "on" | "off";
    dashboard?: DashboardOptions | undefined;
    ingress?: boolean;
    host?: string | undefined;
    auth?: Partial<TokenAuthOptions>;
  }
  async function start({ flag, dashboard, ingress = false, host, auth }: Started) {
    vi.stubEnv("ORRERY_EXPERIMENTAL", flag === "on" ? "daemon-dashboard" : "");
    daemon = await startDaemon({
      orreryVersion: "0",
      capabilities: [],
      auth: tokenAuth(auth),
      ...(host ? { host } : {}),
      ...(dashboard ? { dashboard: { ingressOrigin: INGRESS_ORIGIN, ...dashboard } } : {}),
      ...(ingress ? { tailnetIngress: { socketPath: join(dir, "ingress.sock") } } : {}),
    });
    return daemon;
  }
  const seen = () => routed.mock.calls.map(([call]) => `${call.listener} ${call.req.method} ${call.path}`);

  /** Every dashboard path answers exactly what an unknown path answers on the same listener. */
  async function expectOrdinary404(target: Target, headers?: Record<string, string>) {
    const unknown = await send(target, "/no-such-path", "GET", headers);
    expect(unknown).toEqual(NOT_FOUND);
    for (const path of DASHBOARD_PATHS) expect(await send(target, path, "GET", headers), path).toEqual(unknown);
    expect(await send(target, "/dashboard/api/session", "POST", headers)).toEqual(unknown);
  }
  /**
   * A listener that carries no dashboard does not treat its paths at all: requests the gate
   * would refuse on a mounted listener get the same 404 as any unknown path, as before #2003.
   */
  async function expectUntouched(target: Target) {
    await expectOrdinary404(target);
    expect(await send(target, "/dashboard/?token=x")).toEqual(NOT_FOUND);
    expect(await send(target, "/dashboard/", "GET", { host: "dashboard.example" })).toEqual(NOT_FOUND);
    expect(await send(target, "/dashboard/", "GET", { "tailscale-funnel-request": "?1" })).toEqual(NOT_FOUND);
    expect(routed).not.toHaveBeenCalled();
  }
  /** A listener that carries the dashboard: every path reaches the (empty) table, then the 404. */
  async function expectMounted(target: Target, listener: DashboardListener) {
    routed.mockClear();
    await expectOrdinary404(target);
    expect(seen()).toEqual([
      ...DASHBOARD_PATHS.map((path) => `${listener} GET ${path}`),
      `${listener} POST /dashboard/api/session`,
    ]);
    for (const [call] of routed.mock.calls) expect(call.ingress.ok).toBe(true);
    routed.mockClear();
  }

  const unmounted = [
    ["the flag off and an option that lists every listener", "off", { listeners: BOTH }],
    ["the flag off and no option", "off", undefined],
    ["the flag on and no option", "on", undefined],
    ["the flag on and an option that lists no listener", "on", {}],
    ["the flag on and an option whose list is empty", "on", { listeners: [] }],
  ] as const;

  it.each(unmounted)("mounts nothing on the loopback listener with %s", async (_, flag, given) => {
    const assets = assetSource();
    const handle = await start({ flag, dashboard: given && { assets, ...given } });
    expect(handle.host).toBe("127.0.0.1");
    await expectUntouched({ url: handle.url });
    expect(assets.asked).toEqual([]);
  });

  it.runIf(linux).each(unmounted)("mounts nothing on the tailnet ingress listener with %s", async (_, flag, given) => {
    const assets = assetSource();
    const handle = await start({ flag, dashboard: given && { assets, ...given }, ingress: true });
    await expectUntouched({ socketPath: handle.ingressSocket! });
    await expectUntouched({ url: handle.url });
    expect(assets.asked).toEqual([]);
  });

  it("does not refuse to start on a malformed option while the flag is off", async () => {
    await expect(
      start({ flag: "off", dashboard: { assets: assetSource(), sessions: { maxSessions: 0 } } }),
    ).resolves.toBeDefined();
  });

  it("refuses to start on a malformed option once the flag is on", async () => {
    await expect(
      start({ flag: "on", dashboard: { assets: assetSource(), sessions: { maxSessions: 0 } } }),
    ).rejects.toThrow(/maxSessions/);
  });

  describe("`main`, bound to loopback with no proxy", () => {
    it("carries the routes once the option lists it, and hands the table what the gate admitted", async () => {
      const assets = assetSource();
      const handle = await start({ flag: "on", dashboard: { assets, listeners: ["main"] } });
      await expectMounted({ url: handle.url }, "main");
      expect((await send({ url: handle.url }, "/dashboard/")).status).toBe(404);
      expect(routed.mock.calls[0]?.[0].mount.assets).toBe(assets);
      expect(routed.mock.calls[0]?.[0].ingress).toEqual({
        ok: true,
        meta: { transport: "dashboard", remote: "127.0.0.1" },
      });
      // A path that only starts with the same letters is not the dashboard's.
      routed.mockClear();
      expect(await send({ url: handle.url }, "/dashboards")).toEqual(NOT_FOUND);
      expect(await send({ url: handle.url }, "/dashboard/?tab=runs")).toEqual(NOT_FOUND);
      expect(routed.mock.calls.map(([call]) => call.path)).toEqual(["/dashboard/"]);
      expect(assets.asked).toEqual([]);
    });

    it("still applies the gate: a request it refuses gets the refusal and reaches no route", async () => {
      const audit = new MemoryAuditSink();
      const handle = await start({
        flag: "on",
        dashboard: { assets: assetSource(), listeners: ["main"] },
        auth: { audit },
      });
      const target = { url: handle.url };
      const refusals = [
        // DNS rebinding: the loopback `Host` rule.
        [{ host: "dashboard.example" }, "/dashboard/", FORBIDDEN, "host-not-loopback"],
        // A proxy the policy does not name is relaying it: the listener is not loopback-only.
        [{ "x-forwarded-for": "203.0.113.9" }, "/dashboard/", FORBIDDEN, "forwarded-by-undeclared-proxy"],
        [{ "x-forwarded-proto": "https" }, "/dashboard/index.html", FORBIDDEN, "forwarded-by-undeclared-proxy"],
        [{ forwarded: "for=203.0.113.9" }, "/dashboard/", FORBIDDEN, "forwarded-by-undeclared-proxy"],
        [{ via: "1.1 proxy" }, "/dashboard/", FORBIDDEN, "forwarded-by-undeclared-proxy"],
        [{ "x-real-ip": "203.0.113.9" }, "/dashboard/", FORBIDDEN, "forwarded-by-undeclared-proxy"],
        [{ "tailscale-funnel-request": "?1" }, "/dashboard/", FORBIDDEN, "forwarded-by-undeclared-proxy"],
        // No credential in a URL.
        [{}, "/dashboard/?token=x", INVALID, "credential-in-url"],
        [{}, "/dashboard/api/session?access_token=x", INVALID, "credential-in-url"],
      ] as const;
      for (const [headers, path, refusal, reason] of refusals) {
        for (const method of ["GET", "POST"]) expect(await send(target, path, method, headers)).toMatchObject(refusal);
        expect(audit.records.at(-1), reason).toMatchObject({ reason, transport: "dashboard" });
      }
      expect(routed).not.toHaveBeenCalled();
      // The gate decides no caller for a dashboard path: no bearer credential is asked for, and
      // `allowedOrigins` is not what admits a browser. Both are the route's own guard to check.
      audit.records.length = 0;
      expect(await send(target, "/dashboard/", "POST", { origin: "https://elsewhere.example" })).toEqual(NOT_FOUND);
      expect(seen()).toEqual(["main POST /dashboard/"]);
      expect(audit.records).toEqual([]);
    });

    it("leaves /health and /rpc as they were", async () => {
      const handle = await start({ flag: "on", dashboard: { assets: assetSource(), listeners: ["main"] } });
      const health = await fetch(`${handle.url}/health`);
      expect([health.status, await health.json()]).toEqual([200, { ok: true }]);
      const rpc = await fetch(`${handle.url}/rpc`, { method: "POST", body: "{}" });
      expect(rpc.status).toBe(401);
      // `/rpc` keeps its own rule for forwarding headers: ignored from a peer that is no proxy.
      const forwarded = await fetch(`${handle.url}/rpc`, {
        method: "POST",
        body: "{}",
        headers: { "x-forwarded-for": "203.0.113.9" },
      });
      expect(forwarded.status).toBe(401);
      expect(routed).not.toHaveBeenCalled();
    });
  });

  describe("`main`, behind a reverse proxy or bound off loopback", () => {
    /** The proxy is this machine, so the test can speak as it. */
    const proxied = { trustedProxies: ["127.0.0.1"] };
    const asProxy = { "x-forwarded-proto": "https" };

    it.each([
      ["bound to loopback behind a reverse proxy", undefined],
      ["bound off loopback", "0.0.0.0"],
    ])("refuses to start when the option lists `main` and it is %s", async (_, host) => {
      for (const listeners of [["main"], BOTH] as const) {
        const starting = start({ flag: "on", dashboard: { assets: assetSource(), listeners }, host, auth: proxied });
        await expect(starting).rejects.toThrow(DaemonSecurityError);
        await expect(starting).rejects.toThrow(/dashboard cannot be served on the main listener/);
        expect(daemon).toBeUndefined();
      }
    });

    it("starts and mounts nothing on a proxied `main` the option does not list", async () => {
      for (const dashboard of [{ assets: assetSource() }, { assets: assetSource(), listeners: [] }]) {
        const handle = await start({ flag: "on", dashboard, auth: proxied });
        await expectOrdinary404({ url: handle.url }, asProxy);
        expect(routed).not.toHaveBeenCalled();
        await handle.close();
        daemon = undefined;
      }
    });

    it("starts as it always did with the flag off, though the option lists `main`", async () => {
      const handle = await start({
        flag: "off",
        dashboard: { assets: assetSource(), listeners: ["main"] },
        auth: proxied,
      });
      await expectOrdinary404({ url: handle.url }, asProxy);
      expect(routed).not.toHaveBeenCalled();
    });

    it.runIf(linux)("mounts nothing on a `main` bound off loopback that the option does not list", async () => {
      const handle = await start({ flag: "on", dashboard: { assets: assetSource() }, host: "0.0.0.0", auth: proxied });
      expect(handle.host).toBe("0.0.0.0");
      await expectOrdinary404({ url: `http://127.0.0.1:${handle.port}` }, asProxy);
      expect(routed).not.toHaveBeenCalled();
    });

    it.runIf(linux)("can still carry the routes on the tailnet ingress alone, and never on that `main`", async () => {
      const handle = await start({
        flag: "on",
        dashboard: { assets: assetSource(), listeners: ["tailnet-ingress"] },
        ingress: true,
        auth: proxied,
      });
      await expectOrdinary404({ url: handle.url }, asProxy);
      expect(routed).not.toHaveBeenCalled();
      await expectMounted({ socketPath: handle.ingressSocket! }, "tailnet-ingress");
    });
  });

  describe.runIf(linux)("`tailnet-ingress`", () => {
    it("carries the routes only when the option lists it, and `main` stays untouched", async () => {
      const handle = await start({
        flag: "on",
        dashboard: { assets: assetSource(), listeners: ["tailnet-ingress"] },
        ingress: true,
      });
      await expectUntouched({ url: handle.url });
      await expectMounted({ socketPath: handle.ingressSocket! }, "tailnet-ingress");
    });

    it("carries nothing when only `main` is listed, and both when both are", async () => {
      const only = await start({
        flag: "on",
        dashboard: { assets: assetSource(), listeners: ["main"] },
        ingress: true,
      });
      await expectUntouched({ socketPath: only.ingressSocket! });
      await expectMounted({ url: only.url }, "main");
      await only.close();
      const both = await start({ flag: "on", dashboard: { assets: assetSource(), listeners: BOTH }, ingress: true });
      await expectMounted({ url: both.url }, "main");
      await expectMounted({ socketPath: both.ingressSocket! }, "tailnet-ingress");
    });

    it("still applies the ingress gate: https, no Funnel, the app capability, no credential in a URL", async () => {
      const audit = new MemoryAuditSink();
      const capability = "example.com/cap/orrery";
      vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
      daemon = await startDaemon({
        orreryVersion: "0",
        capabilities: [],
        auth: tokenAuth({ audit }),
        dashboard: { assets: assetSource(), listeners: ["tailnet-ingress"], ingressOrigin: INGRESS_ORIGIN },
        tailnetIngress: { socketPath: join(dir, "ingress.sock"), appCapability: capability },
      });
      const target = { socketPath: daemon.ingressSocket! };
      const served = {
        "x-forwarded-proto": "https",
        "tailscale-app-capabilities": JSON.stringify({ [capability]: [] }),
      };
      const refusals = [
        [{}, "/dashboard/", FORBIDDEN, "ingress-not-https"],
        [{ ...served, "x-forwarded-proto": "http" }, "/dashboard/", FORBIDDEN, "ingress-not-https"],
        [{ ...served, "tailscale-funnel-request": "?1" }, "/dashboard/", FORBIDDEN, "ingress-funnel"],
        [{ "x-forwarded-proto": "https" }, "/dashboard/index.html", FORBIDDEN, "ingress-app-capability"],
        [served, "/dashboard/?token=x", INVALID, "credential-in-url"],
      ] as const;
      for (const [headers, path, refusal, reason] of refusals) {
        for (const method of ["GET", "POST"]) expect(await send(target, path, method, headers)).toMatchObject(refusal);
        expect(audit.records.at(-1), reason).toMatchObject({ reason, transport: "dashboard" });
      }
      expect(routed).not.toHaveBeenCalled();
      // What serve sends is admitted, forwarding headers and all, and reaches the empty table.
      expect(await send(target, "/dashboard/", "GET", { ...served, "x-forwarded-for": "100.64.0.7" })).toEqual(
        NOT_FOUND,
      );
      expect(seen()).toEqual(["tailnet-ingress GET /dashboard/"]);
      expect(routed.mock.calls[0]?.[0].ingress.meta).toEqual({ transport: "dashboard", remote: "100.64.0.7" });
    });
  });
});
