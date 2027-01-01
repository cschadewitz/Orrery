/**
 * #2015: `orrery serve --dashboard --dashboard-lan <address>:<port>` and what `orrery dashboard
 * status` shows of it. Synthetic interfaces, addresses and names only; nothing here opens a
 * port (the listener itself is packages/daemon/test/dashboard-lan-2015).
 */
import { X509Certificate } from "node:crypto";
import { chmod, mkdtemp, readdir, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  DaemonSecurityError,
  NODE_LAN_KEY_STORAGE,
  makeLanCertificate,
  openAuthDirectory,
  type DashboardLanPlatform,
} from "@orrery/daemon";
import { dashboardCommand, dashboardStatus } from "../src/commands/dashboard.js";
import type { CommandContext } from "../src/commands/index.js";
import { dashboardAddresses, NO_WEB_BUNDLE, serveDashboardOption, writeDashboardStatus } from "../src/dashboard.js";

const ON = { env: { ORRERY_EXPERIMENTAL: "daemon-dashboard" } };
const load = async () => ({ assets: NO_WEB_BUNDLE });
const platform: DashboardLanPlatform = {
  networkInterfaces: () => ({
    eth0: [
      {
        address: "192.168.1.20",
        netmask: "255.255.255.0",
        family: "IPv4",
        mac: "02:00:00:00:00:01",
        internal: false,
        cidr: "192.168.1.20/24",
      },
    ],
  }),
  listen: () => {
    throw new Error("nothing here listens");
  },
};
const posix = process.platform !== "win32";

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-dashboard-lan-2015-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

const serve = (flags: Record<string, unknown>) =>
  serveDashboardOption({ dashboard: true, ...flags }, undefined, ON, load, { authDir: dir, platform });

describe("serve --dashboard-lan", () => {
  it("is refused without --dashboard, and its refinements without it", async () => {
    await expect(
      serveDashboardOption({ "dashboard-lan": "192.168.1.20:6723" }, undefined, ON, load, { authDir: dir, platform }),
    ).rejects.toThrow(/needs --dashboard too/);
    for (const flag of ["dashboard-name", "dashboard-allow", "dashboard-tls-cert", "dashboard-tls-key"])
      await expect(serve({ [flag]: flag.endsWith("cert") || flag.endsWith("key") ? "f" : ["x"] })).rejects.toThrow(
        new RegExp(`--${flag} refines --dashboard-lan`),
      );
    // Without the experimental flag, or with --unauthenticated-loopback, as --dashboard is.
    await expect(
      serveDashboardOption({ dashboard: true, "dashboard-lan": "192.168.1.20:6723" }, undefined, { env: {} }, load),
    ).rejects.toThrow(/experimental 'daemon-dashboard' flag/);
    await expect(serve({ "dashboard-lan": "192.168.1.20:6723", "unauthenticated-loopback": true })).rejects.toThrow(
      /not --unauthenticated-loopback/,
    );
  });

  it("refuses a bad bind before it makes a certificate", async () => {
    for (const bind of ["0.0.0.0:6723", "[::]:6723", "203.0.113.5:6723", "100.101.102.103:6723", "192.168.9.9:6723"])
      await expect(serve({ "dashboard-lan": bind }), bind).rejects.toThrow(DaemonSecurityError);
    await expect(serve({ "dashboard-lan": "192.168.1.20" })).rejects.toThrow(/<address>:<port>/);
    await expect(serve({ "dashboard-lan": "192.168.1.20:6723", "dashboard-allow": ["0.0.0.0/0"] })).rejects.toThrow(
      DaemonSecurityError,
    );
    expect(await readdir(dir)).toEqual([]);
  });

  it("makes the daemon's own certificate in the auth directory, and reuses it", async () => {
    const flags = { "dashboard-lan": "192.168.1.20:6723", "dashboard-name": ["orrery.lan"] };
    const first = await serve(flags);
    expect(first?.option.listeners).toEqual(["main", "lan"]);
    expect(first?.lan).toEqual({ generated: true, inMemory: !posix });
    const lan = first!.option.lan!;
    expect(lan).toMatchObject({ address: "192.168.1.20", port: 6723, names: ["orrery.lan"], allow: [] });
    expect(new X509Certificate(lan.tls.cert).subjectAltName).toBe("DNS:orrery.lan, IP Address:192.168.1.20");
    if (posix) expect((await stat(join(dir, "dashboard-lan.key.pem"))).mode & 0o777).toBe(0o600);
    const again = await serve(flags);
    expect(again!.option.lan!.tls.cert).toBe(lan.tls.cert);
  });

  it("refuses an interface subnet wider than one private range before it makes a certificate", async () => {
    const broad = (cidr: string): DashboardLanPlatform => ({
      ...platform,
      networkInterfaces: () => ({
        eth0: [
          {
            address: "192.168.1.20",
            netmask: "255.0.0.0",
            family: "IPv4",
            mac: "02:00:00:00:00:01",
            internal: false,
            cidr,
          },
        ],
      }),
    });
    for (const cidr of ["192.168.1.20/8", "192.168.1.20/0"])
      await expect(
        serveDashboardOption({ dashboard: true, "dashboard-lan": "192.168.1.20:6723" }, undefined, ON, load, {
          authDir: dir,
          platform: broad(cidr),
        }),
        cidr,
      ).rejects.toThrow(DaemonSecurityError);
    expect(await readdir(dir)).toEqual([]);
  });

  it.skipIf(!posix)("refuses to reuse a key others can read", async () => {
    const flags = { "dashboard-lan": "192.168.1.20:6723" };
    await serve(flags);
    await chmod(join(dir, "dashboard-lan.key.pem"), 0o644);
    await expect(serve(flags)).rejects.toThrow(/is not private/);
  });

  it("keeps the key in memory only where it cannot be kept private (Windows without the native layer)", async () => {
    const served = await serveDashboardOption(
      { dashboard: true, "dashboard-lan": "192.168.1.20:6723" },
      undefined,
      ON,
      load,
      {
        authDir: dir,
        platform,
        keyStorage: { ...NODE_LAN_KEY_STORAGE, platform: "win32", uid: undefined, windows: () => undefined },
      },
    );
    expect(served?.lan).toEqual({ generated: true, inMemory: true });
    expect(await readdir(dir)).toEqual([]);
  });

  it("uses the owner's certificate and key files, both or neither", async () => {
    const pair = makeLanCertificate({ addresses: ["192.168.1.20"], names: [] });
    await writeFile(join(dir, "c.pem"), pair.cert);
    await writeFile(join(dir, "k.pem"), pair.key);
    const own = await serve({
      "dashboard-lan": "192.168.1.20:6723",
      "dashboard-tls-cert": join(dir, "c.pem"),
      "dashboard-tls-key": join(dir, "k.pem"),
    });
    expect(own?.lan).toEqual({ generated: false, inMemory: false });
    expect(own!.option.lan!.tls).toEqual({ cert: pair.cert, key: pair.key });
    await expect(
      serve({ "dashboard-lan": "192.168.1.20:6723", "dashboard-tls-cert": join(dir, "c.pem") }),
    ).rejects.toThrow(/go together/);
  });

  it("lists the listener with its fingerprint", async () => {
    const served = await serve({ "dashboard-lan": "192.168.1.20:6723" });
    const lan = { url: "https://192.168.1.20:6723/dashboard/", fingerprint: "AB:CD" };
    expect(dashboardAddresses("http://127.0.0.1:6722", served!, lan)).toEqual([
      { listener: "main", url: "http://127.0.0.1:6722/dashboard/" },
      { listener: "lan", url: lan.url, fingerprint: "AB:CD" },
    ]);
  });
});

describe("dashboard status", () => {
  it("prints the local network listener's address and certificate fingerprint", async () => {
    await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
    const lines: string[] = [];
    const ctx = (flags: CommandContext["flags"] = {}): CommandContext => ({
      cwd: dir,
      flags,
      positionals: ["status"],
      out: (line: string) => void lines.push(line),
      err: (line: string) => void lines.push(line),
    });
    const auth = openAuthDirectory(join(dir, "auth"));
    const fingerprint = new X509Certificate(makeLanCertificate({ addresses: ["192.168.1.20"], names: [] }).cert)
      .fingerprint256;
    const clear = writeDashboardStatus(auth.dir, {
      pid: process.pid,
      startedAt: "2026-12-10T00:00:00.000Z",
      daemonUrl: "http://127.0.0.1:9",
      listeners: [
        { listener: "main", url: "http://127.0.0.1:6722/dashboard/" },
        { listener: "lan", url: "https://192.168.1.20:6723/dashboard/", fingerprint },
      ],
    });
    const status = await dashboardStatus(
      ctx(),
      async () => undefined,
      () => true,
    );
    expect(status.listeners).toEqual([
      { listener: "main", url: "http://127.0.0.1:6722/dashboard/" },
      { listener: "lan", url: "https://192.168.1.20:6723/dashboard/", fingerprint },
    ]);
    expect(await dashboardCommand(ctx())).toBe(0);
    expect(lines.join("\n")).toContain(`certificate SHA-256 ${fingerprint}`);
    clear();
  });

  it("prints the fingerprint the daemon serves now, never a pin from the file (#2017)", async () => {
    const lines: string[] = [];
    const ctx = (): CommandContext => ({
      cwd: dir,
      flags: {},
      positionals: ["status"],
      out: (line: string) => void lines.push(line),
      err: (line: string) => void lines.push(line),
    });
    const auth = openAuthDirectory(join(dir, "auth"));
    const pin = (address: string) =>
      new X509Certificate(makeLanCertificate({ addresses: [address], names: [] }).cert).fingerprint256;
    const saved = pin("192.168.1.20");
    const live = pin("192.168.1.21");
    expect(live).not.toBe(saved);
    const answer = (fingerprint?: string) => async () => ({
      served: true,
      listeners: [
        { name: "main", url: "http://127.0.0.1:6722/dashboard/" },
        { name: "lan", url: "https://192.168.1.21:6723/dashboard/", ...(fingerprint ? { fingerprint } : {}) },
      ],
      role: "standalone",
      sessions: { open: 0, max: 64 },
      members: [],
    });
    const lan = { listener: "lan", url: "https://192.168.1.21:6723/dashboard/" };
    // A saved pin that differs from the live one: the live one is printed, the saved one is not.
    let clear = writeDashboardStatus(auth.dir, {
      pid: process.pid,
      startedAt: "2026-12-10T00:00:00.000Z",
      daemonUrl: "http://127.0.0.1:9",
      listeners: [{ listener: "lan", url: "https://192.168.1.20:6723/dashboard/", fingerprint: saved }],
    });
    let status = await dashboardStatus(ctx(), answer(live), () => true);
    expect(status.listeners).toContainEqual({ ...lan, fingerprint: live });
    expect(JSON.stringify(status)).not.toContain(saved);
    // The daemon names no pin: none is filled in from the file.
    status = await dashboardStatus(ctx(), answer(), () => true);
    expect(status.listeners).toContainEqual(lan);
    expect(JSON.stringify(status)).not.toContain(saved);
    clear();
    // A live pin with none saved is printed.
    clear = writeDashboardStatus(auth.dir, {
      pid: process.pid,
      startedAt: "2026-12-10T00:00:00.000Z",
      daemonUrl: "http://127.0.0.1:9",
      listeners: [{ listener: "lan", url: "https://192.168.1.21:6723/dashboard/" }],
    });
    status = await dashboardStatus(ctx(), answer(live), () => true);
    expect(status.listeners).toContainEqual({ ...lan, fingerprint: live });
    clear();
  });
});
