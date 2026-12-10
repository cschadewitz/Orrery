/**
 * #2003: the daemon dashboard's option seam. `startDaemon` accepts `dashboard`, and mounts
 * nothing unless the incubating `daemon-dashboard` flag is on and the option was given. No route
 * exists yet, so `GET /dashboard/` answers the daemon's ordinary 404 in every case, on the main
 * (loopback) listener and on the tailnet ingress listener.
 */
import { request } from "node:http";
import { chmod, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// The seam itself: a spy over the real (empty) route table, to see which requests reach it.
vi.mock("../src/dashboard/routes.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../src/dashboard/routes.js")>();
  return { ...actual, routeDashboard: vi.fn(actual.routeDashboard) };
});
import {
  DASHBOARD_SESSION_LIMITS,
  dashboardMount,
  startDaemon,
  type AssetSource,
  type DaemonHandle,
  type DashboardOptions,
} from "@orrery/daemon";
import { CredentialStore, OwnershipStore, type ResourceResolver, type TokenAuthOptions } from "../src/auth/index.js";
import { routeDashboard } from "../src/dashboard/routes.js";

const linux = process.platform === "linux";
const routed = vi.mocked(routeDashboard);
const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};
const tokenAuth = (): TokenAuthOptions => ({
  mode: "token",
  credentials: new CredentialStore(),
  ownership: new OwnershipStore(),
  resolver,
});
const on = { env: { ORRERY_INCUBATING: "daemon-dashboard" } };
const off = { env: {} };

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
/** One request, over TCP (`url`) or the ingress socket (`socketPath`). */
function send(target: { url: string } | { socketPath: string }, path: string, method = "GET"): Promise<Reply> {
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
    const headers = { "x-forwarded-proto": "https" };
    const req =
      "url" in target
        ? request(new URL(path, target.url), { method }, done)
        : request({ socketPath: target.socketPath, path, method, headers }, done);
    req.on("error", reject);
    req.end();
  });
}

const DASHBOARD_PATHS = ["/dashboard/", "/dashboard", "/dashboard/index.html", "/dashboard/api/session"];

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
  const option: DashboardOptions = { assets: assetSource() };

  it("mounts nothing with the flag off, or with no option", () => {
    expect(dashboardMount(option, ["main"], off)).toBeUndefined();
    expect(dashboardMount(undefined, ["main"], on)).toBeUndefined();
    expect(dashboardMount(undefined, ["main"], off)).toBeUndefined();
  });

  it("does not read the option with the flag off, so a malformed one changes nothing", () => {
    expect(dashboardMount({ ...option, sessions: { idleMs: -1 } }, ["main"], off)).toBeUndefined();
  });

  it("mounts on every open listener by default, with the default session limits", () => {
    const mount = dashboardMount(option, ["main", "tailnet-ingress"], on);
    expect([...(mount?.listeners ?? [])]).toEqual(["main", "tailnet-ingress"]);
    expect(mount?.assets).toBe(option.assets);
    expect(mount?.sessions).toEqual(DASHBOARD_SESSION_LIMITS);
    expect(DASHBOARD_SESSION_LIMITS).toEqual({
      idleMs: 12 * 60 * 60 * 1000,
      absoluteMs: 7 * 24 * 60 * 60 * 1000,
      maxSessions: 32,
      maxStreamsPerSession: 4,
    });
  });

  it("mounts only on the listeners the option names, and only on ones that are open", () => {
    const named = (listeners: DashboardOptions["listeners"], open: Parameters<typeof dashboardMount>[1]) => [
      ...(dashboardMount({ ...option, listeners }, open, on)?.listeners ?? []),
    ];
    expect(named(["tailnet-ingress"], ["main", "tailnet-ingress"])).toEqual(["tailnet-ingress"]);
    expect(named(["main"], ["main", "tailnet-ingress"])).toEqual(["main"]);
    expect(named(["tailnet-ingress"], ["main"])).toEqual([]);
    expect(named([], ["main", "tailnet-ingress"])).toEqual([]);
    expect(() => named(["lan" as never], ["main"])).toThrow(/dashboard listener "lan"/);
  });

  it("takes session limits one by one and refuses a limit that is not a positive whole number", () => {
    expect(dashboardMount({ ...option, sessions: { idleMs: 60_000, maxSessions: 2 } }, ["main"], on)?.sessions).toEqual(
      { ...DASHBOARD_SESSION_LIMITS, idleMs: 60_000, maxSessions: 2 },
    );
    for (const bad of [0, -1, 1.5, Number.NaN, Number.POSITIVE_INFINITY])
      expect(() => dashboardMount({ ...option, sessions: { maxSessions: bad } }, ["main"], on)).toThrow(
        /maxSessions must be a positive whole number/,
      );
    expect(() => dashboardMount({ ...option, sessions: { idleMs: 2_000, absoluteMs: 1_000 } }, ["main"], on)).toThrow(
      /idleMs must not exceed absoluteMs/,
    );
  });
});

describe("startDaemon with a dashboard option", () => {
  async function start(flag: "on" | "off", dashboard: DashboardOptions | undefined, ingress: boolean) {
    vi.stubEnv("ORRERY_INCUBATING", flag === "on" ? "daemon-dashboard" : "");
    daemon = await startDaemon({
      orreryVersion: "0",
      capabilities: [],
      auth: tokenAuth(),
      ...(dashboard ? { dashboard } : {}),
      ...(ingress ? { tailnetIngress: { socketPath: join(dir, "ingress.sock") } } : {}),
    });
    return daemon;
  }

  /** Every dashboard path answers exactly what an unknown path answers on the same listener. */
  async function expectOrdinary404(target: { url: string } | { socketPath: string }) {
    const unknown = await send(target, "/no-such-path");
    expect(unknown).toEqual({
      status: 404,
      contentType: "application/json",
      body: { kind: "response", id: 0, ok: false, error: { code: "PROTOCOL_METHOD", message: "not found" } },
    });
    for (const path of DASHBOARD_PATHS) expect(await send(target, path), path).toEqual(unknown);
    expect(await send(target, "/dashboard/api/session", "POST")).toEqual(unknown);
  }

  const cases = [
    ["the flag off and a dashboard option", "off", true],
    ["the flag on and no dashboard option", "on", false],
    ["the flag off and no dashboard option", "off", false],
  ] as const;

  it.each(cases)("answers the ordinary 404 on the loopback listener with %s", async (_, flag, given) => {
    const assets = assetSource();
    const handle = await start(flag, given ? { assets } : undefined, false);
    expect(handle.host).toBe("127.0.0.1");
    await expectOrdinary404({ url: handle.url });
    expect(routed).not.toHaveBeenCalled();
    expect(assets.asked).toEqual([]);
  });

  it.runIf(linux).each(cases)(
    "answers the ordinary 404 on the tailnet ingress listener with %s",
    async (_, flag, given) => {
      const assets = assetSource();
      const handle = await start(flag, given ? { assets } : undefined, true);
      await expectOrdinary404({ socketPath: handle.ingressSocket! });
      await expectOrdinary404({ url: handle.url });
      expect(routed).not.toHaveBeenCalled();
      expect(assets.asked).toEqual([]);
    },
  );

  it("does not refuse to start on a malformed option while the flag is off", async () => {
    await expect(start("off", { assets: assetSource(), sessions: { maxSessions: 0 } }, false)).resolves.toBeDefined();
  });

  it("refuses to start on a malformed option once the flag is on", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "daemon-dashboard");
    await expect(
      startDaemon({
        orreryVersion: "0",
        capabilities: [],
        auth: tokenAuth(),
        dashboard: { assets: assetSource(), sessions: { maxSessions: 0 } },
      }),
    ).rejects.toThrow(/maxSessions/);
  });

  it("with the flag on and the option, hands dashboard paths to the route table, which has no route yet", async () => {
    const assets = assetSource();
    const handle = await start("on", { assets }, false);
    await expectOrdinary404({ url: handle.url });
    // Every dashboard path reached the seam on the main listener; the unknown path did not.
    expect(routed.mock.calls.map(([call]) => `${call.listener} ${call.req.method} ${call.path}`)).toEqual([
      ...DASHBOARD_PATHS.map((path) => `main GET ${path}`),
      "main POST /dashboard/api/session",
    ]);
    expect(routed.mock.calls[0]?.[0].mount.assets).toBe(assets);
    // A path that only starts with the same letters is not the dashboard's.
    routed.mockClear();
    expect((await send({ url: handle.url }, "/dashboards")).status).toBe(404);
    expect((await send({ url: handle.url }, "/dashboard/?token=x")).status).toBe(404);
    expect(routed.mock.calls.map(([call]) => call.path)).toEqual(["/dashboard/"]);
    expect(assets.asked).toEqual([]);
  });

  it("leaves /health and /rpc as they were with the flag on and the option", async () => {
    const handle = await start("on", { assets: assetSource() }, false);
    const health = await fetch(`${handle.url}/health`);
    expect([health.status, await health.json()]).toEqual([200, { ok: true }]);
    const rpc = await fetch(`${handle.url}/rpc`, { method: "POST", body: "{}" });
    expect(rpc.status).toBe(401);
    expect(routed).not.toHaveBeenCalled();
  });

  it.runIf(linux)("carries the routes only on the listeners the option names", async () => {
    const handle = await start("on", { assets: assetSource(), listeners: ["tailnet-ingress"] }, true);
    await expectOrdinary404({ url: handle.url });
    expect(routed).not.toHaveBeenCalled();
    await expectOrdinary404({ socketPath: handle.ingressSocket! });
    expect(new Set(routed.mock.calls.map(([call]) => call.listener))).toEqual(new Set(["tailnet-ingress"]));
    expect(routed).toHaveBeenCalledTimes(DASHBOARD_PATHS.length + 1);
  });
});
