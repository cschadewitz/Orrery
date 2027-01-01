/**
 * #2010: `orrery serve --dashboard`, the `dashboard` preset at `auth issue`, `orrery dashboard
 * status`, and the Funnel advice. Synthetic workspaces and tailnet names only; nothing here runs
 * Tailscale or starts a daemon (the daemon side is packages/daemon/test/dashboard-serve-2010).
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { openAuthDirectory } from "@orrery/daemon";
import { authCommand } from "../src/commands/auth.js";
import { dashboardCommand, dashboardStatus } from "../src/commands/dashboard.js";
import type { CommandContext } from "../src/commands/index.js";
import { funnelWarning, type TailnetIngressRequest } from "../src/commands/tailnet-ingress.js";
import {
  DASHBOARD_SIGN_IN_HINTS,
  dashboardAddresses,
  NO_WEB_BUNDLE,
  serveDashboardOption,
  writeDashboardStatus,
} from "../src/dashboard.js";

const ON = { env: { ORRERY_EXPERIMENTAL: "daemon-dashboard" } };
const OFF = { env: {} };
const load = async () => ({ assets: NO_WEB_BUNDLE });
const tailnet: TailnetIngressRequest = {
  socketPath: "/srv/orrery/run/ingress.sock",
  serveCommand: "sudo tailscale serve --bg --https=443 unix:/srv/orrery/run/ingress.sock",
  certDomain: "box.tail1234.ts.net",
};

describe("serve --dashboard", () => {
  it("passes nothing without --dashboard, whatever the flag, and loads no bundle", async () => {
    let loaded = false;
    const watch = async () => {
      loaded = true;
      return { assets: NO_WEB_BUNDLE };
    };
    expect(await serveDashboardOption({}, tailnet, ON, watch)).toBeUndefined();
    expect(await serveDashboardOption({}, undefined, OFF, watch)).toBeUndefined();
    expect(loaded).toBe(false);
  });

  it("is refused without the experimental flag, naming it", async () => {
    await expect(serveDashboardOption({ dashboard: true }, undefined, OFF, load)).rejects.toThrow(
      /needs the experimental 'daemon-dashboard' flag: set experimental: \{ daemon-dashboard: true \} in orrery\.config\.yaml, or ORRERY_EXPERIMENTAL=daemon-dashboard/,
    );
  });

  it("is refused with --unauthenticated-loopback", async () => {
    await expect(
      serveDashboardOption({ dashboard: true, "unauthenticated-loopback": true }, undefined, ON, load),
    ).rejects.toThrow(/not --unauthenticated-loopback/);
  });

  it("is refused off loopback or behind a proxy: no LAN or proxied listener carries it", async () => {
    for (const flags of [
      { host: "0.0.0.0" },
      { host: "192.0.2.10" },
      { host: "127.0.0.1", "trusted-proxy": ["127.0.0.1"] },
    ])
      await expect(serveDashboardOption({ dashboard: true, ...flags }, undefined, ON, load)).rejects.toThrow(
        /loopback listener and the tailnet ingress only/,
      );
  });

  it("mounts on loopback alone without a tailnet ingress", async () => {
    const serve = await serveDashboardOption({ dashboard: true, host: "::1" }, undefined, ON, load);
    expect(serve?.option.listeners).toEqual(["main"]);
    expect(serve?.option.ingressOrigin).toBeUndefined();
    expect(serve?.option.assets).toBe(NO_WEB_BUNDLE);
    expect(dashboardAddresses("http://127.0.0.1:6722", serve!)).toEqual([
      { listener: "main", url: "http://127.0.0.1:6722/dashboard/" },
    ]);
  });

  it("adds the tailnet ingress, with the CertDomains name as its expected origin", async () => {
    const serve = await serveDashboardOption({ dashboard: true }, tailnet, ON, load);
    expect(serve?.option.listeners).toEqual(["main", "tailnet-ingress"]);
    expect(serve?.option.ingressOrigin).toBe("https://box.tail1234.ts.net");
    expect(dashboardAddresses("http://127.0.0.1:6722", serve!)).toEqual([
      { listener: "main", url: "http://127.0.0.1:6722/dashboard/" },
      { listener: "tailnet-ingress", url: "https://box.tail1234.ts.net/dashboard/" },
    ]);
  });

  it("points sign-in at the viewer preset first, and names dashboard as the wider bearer option", () => {
    const [first, second] = DASHBOARD_SIGN_IN_HINTS;
    expect(first).toMatch(/--preset viewer/);
    expect(first).not.toMatch(/--preset dashboard/);
    expect(second).toMatch(/--preset dashboard.*host telemetry.*bearer credential on every daemon API/);
  });

  it("is refused with a tailnet ingress whose tailnet lists no HTTPS name", async () => {
    const { certDomain: _, ...nameless } = tailnet;
    await expect(serveDashboardOption({ dashboard: true }, nameless, ON, load)).rejects.toThrow(
      /lists no HTTPS certificate domain/,
    );
  });
});

describe("the Funnel advice", () => {
  const status = (body: unknown, code = 0) => ({
    platform: "linux" as const,
    run: async (_file: string, args: readonly string[]) => {
      expect(args).toEqual(["serve", "status", "--json"]);
      return { kind: "exited" as const, code, stdout: JSON.stringify(body) };
    },
  });

  it("warns when serve shows Funnel on for the name's port 443", async () => {
    expect(
      await funnelWarning("box.tail1234.ts.net", status({ AllowFunnel: { "box.tail1234.ts.net:443": true } })),
    ).toMatch(/Funnel on for box\.tail1234\.ts\.net:443.*refuses every Funnel request/);
  });

  it("says nothing for another port, Funnel off, or a serve that does not answer", async () => {
    const name = "box.tail1234.ts.net";
    expect(await funnelWarning(name, status({ AllowFunnel: { "box.tail1234.ts.net:8443": true } }))).toBeUndefined();
    expect(await funnelWarning(name, status({ AllowFunnel: { "box.tail1234.ts.net:443": false } }))).toBeUndefined();
    expect(await funnelWarning(name, status({}))).toBeUndefined();
    expect(await funnelWarning(name, status({ AllowFunnel: { "box.tail1234.ts.net:443": true } }, 1))).toBeUndefined();
  });
});

describe("the dashboard preset and dashboard status", () => {
  let dir: string;
  const lines: string[] = [];
  const ctx = (positionals: string[], flags: CommandContext["flags"] = {}): CommandContext => ({
    cwd: dir,
    flags,
    positionals,
    out: (line: string) => void lines.push(line),
    err: (line: string) => void lines.push(line),
  });

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-2010-"));
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    lines.length = 0;
  });
  afterEach(async () => {
    vi.unstubAllEnvs();
    await rm(dir, { recursive: true, force: true });
  });

  it("auth issue --preset dashboard needs the flag; issued, auth list shows it as any other", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    await expect(authCommand(ctx(["issue", "phone"], { preset: "dashboard" }))).rejects.toThrow(
      /--preset dashboard needs the experimental 'daemon-dashboard' flag/,
    );
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    expect(await authCommand(ctx(["issue", "phone"], { preset: "dashboard", json: true }))).toBe(0);
    const record = openAuthDirectory(join(dir, "auth"))
      .credentials.list()
      .find((c) => c.principal === "phone")!;
    expect([...record.permissions].sort()).toEqual(
      ["agents.read", "artifacts.read", "host.telemetry.read", "plan.read", "runs.read", "workflows.read"].sort(),
    );
    expect(record.scope).toEqual({ workflows: "*", runs: "all" });
    lines.length = 0;
    expect(await authCommand(ctx(["list"]))).toBe(0);
    expect(lines).toEqual([`${record.id} phone active workflows=* runs=all`]);
  });

  it("is off when no serve --dashboard ran, or when the one that did has stopped", async () => {
    expect(await dashboardStatus(ctx([]))).toMatchObject({ on: false, listeners: [] });
    const auth = openAuthDirectory(join(dir, "auth"));
    writeDashboardStatus(auth.dir, {
      pid: 4_000_000,
      startedAt: "2026-12-10T00:00:00.000Z",
      daemonUrl: "http://127.0.0.1:6722",
      listeners: [{ listener: "main", url: "http://127.0.0.1:6722/dashboard/" }],
    });
    const stopped = await dashboardStatus(
      ctx([]),
      async () => undefined,
      () => false,
    );
    expect(stopped).toMatchObject({ on: false, reason: expect.stringMatching(/no longer running/) });
  });

  it("lists each listener's URL and the daemon's role, and never prints a token", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    await authCommand(ctx(["issue", "phone"], { preset: "dashboard", json: true }));
    const issued = lines.join("\n");
    const token = /orca1\.[A-Za-z0-9_-]{12}\.[A-Za-z0-9_-]{43}/.exec(issued)?.[0];
    expect(token).toBeDefined();
    const auth = openAuthDirectory(join(dir, "auth"));
    await writeFile(auth.tokenFile, `${token}\n`, { mode: 0o600 });
    const clear = writeDashboardStatus(auth.dir, {
      pid: process.pid,
      startedAt: "2026-12-10T00:00:00.000Z",
      // The discard port: the command's real call finds no daemon there.
      daemonUrl: "http://127.0.0.1:9",
      listeners: [
        { listener: "main", url: "http://127.0.0.1:6722/dashboard/" },
        { listener: "tailnet-ingress", url: "https://box.tail1234.ts.net/dashboard/" },
      ],
    });
    const asked: string[] = [];
    const call = async (_ctx: unknown, url: string, method: string) => {
      asked.push(`${url} ${method}`);
      return { kind: "session", data: { role: "standalone" } };
    };
    const status = await dashboardStatus(ctx([]), call, () => true);
    expect(status).toMatchObject({
      on: true,
      role: "standalone",
      listeners: [
        { listener: "main", url: "http://127.0.0.1:6722/dashboard/" },
        { listener: "tailnet-ingress", url: "https://box.tail1234.ts.net/dashboard/" },
      ],
    });
    // `dashboard.status` first (#2017); this answer is not one, so the role comes from the session read.
    expect(asked).toEqual(["http://127.0.0.1:9 dashboard.status", "http://127.0.0.1:9 dashboard.session"]);
    // The command itself, in both forms: the file holds no credential and neither output prints one.
    lines.length = 0;
    expect(await dashboardCommand(ctx(["status"]))).toBe(0);
    expect(await dashboardCommand(ctx(["status"], { json: true }))).toBe(0);
    const printed = lines.join("\n");
    expect(printed).toContain("http://127.0.0.1:6722/dashboard/");
    expect(printed).toContain("https://box.tail1234.ts.net/dashboard/");
    expect(printed).toContain("role: unknown");
    expect(printed).not.toContain(token!);
    expect(printed).not.toMatch(/orca1\./);
    clear();
    expect(await dashboardStatus(ctx([]))).toMatchObject({ on: false });
  });
});
