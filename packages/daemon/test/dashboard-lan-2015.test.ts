/**
 * #2015: the dashboard's local network listener. A real TLS listener in this process: the rules
 * see a private address of a synthetic machine (`192.168.1.20` on `eth0`), while the injected
 * platform opens the socket on loopback, so nothing depends on the runner's own network. Peers
 * on other machines are simulated by giving each accepted socket a `remoteAddress`, as the
 * workspace proof's tests do. Synthetic addresses, names and credentials only.
 */
import { once } from "node:events";
import { X509Certificate, generateKeyPairSync } from "node:crypto";
import { request as httpRequest, type IncomingHttpHeaders } from "node:http";
import { request as httpsRequest } from "node:https";
import {
  chmodSync,
  linkSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  symlinkSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { mkdtemp, rm, stat } from "node:fs/promises";
import { connect as connectPlain, Server, type Socket } from "node:net";
import type { NetworkInterfaceInfo } from "node:os";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { checkServerIdentity, connect, type PeerCertificate, type TLSSocket } from "node:tls";
import WebSocket from "ws";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { DashboardStatusResultSchema } from "@orrery/protocol";
import { startDaemon, type DashboardLanPlatform } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, type ResourceResolver } from "../src/auth/index.js";
import { DaemonSecurityError } from "../src/auth/transport.js";
import { dashboardMount } from "../src/dashboard/options.js";
import {
  lanAddressRefusal,
  lanRangeRefusal,
  parseLanBind,
  parseLanRange,
  prefixOfNetmask,
  rangeNetwork,
  resolveLan,
  resolveLanBinding,
} from "../src/dashboard/lan.js";
import {
  LAN_CERT_FILE,
  LAN_KEY_FILE,
  LAN_WINDOWS_DIRECTORY,
  NODE_LAN_KEY_STORAGE,
  lanCertificate,
  makeLanCertificate,
  windowsLanKeyBoundary,
  type LanKeyStorage,
  type WindowsFirstRunFunctions,
  type WindowsLanKeyBoundary,
} from "../src/dashboard/lan-certificate.js";
import { harness, type Harness } from "./security-harness.js";

const posix = process.platform !== "win32";
const ADDRESS = "192.168.1.20";
const NAME = "orrery.lan";
/** A peer on the bound interface's own subnet. */
const NEIGHBOUR = "192.168.1.33";
const SHELL = '<!doctype html><html lang="en"><head><title>Orrery dashboard</title></head><body></body></html>\n';
const assets = {
  get: (path: string) =>
    path === "index.html"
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

/** What `os.networkInterfaces()` reports on each platform, for one machine on 192.168.1.0/24. */
const MACHINES: Record<"linux" | "darwin" | "win32", Record<string, NetworkInterfaceInfo[]>> = {
  linux: {
    lo: [info({ address: "127.0.0.1", netmask: "255.0.0.0", internal: true, cidr: "127.0.0.1/8" })],
    eth0: [
      info({ address: ADDRESS, netmask: "255.255.255.0", cidr: `${ADDRESS}/24` }),
      info({
        address: "fe80::a00:27ff:fe4e:66a1",
        netmask: "ffff:ffff:ffff:ffff::",
        family: "IPv6",
        scopeid: 2,
        cidr: "fe80::a00:27ff:fe4e:66a1/64",
      }),
      info({
        address: "fd00:1::20",
        netmask: "ffff:ffff:ffff:ffff::",
        family: "IPv6",
        scopeid: 0,
        cidr: "fd00:1::20/64",
      }),
    ],
    tailscale0: [info({ address: "100.101.102.103", netmask: "255.255.255.255", cidr: "100.101.102.103/32" })],
  },
  darwin: {
    lo0: [info({ address: "127.0.0.1", netmask: "255.0.0.0", internal: true, cidr: "127.0.0.1/8" })],
    en0: [
      info({
        address: "fe80::1c2b:3a4d:5e6f:7081",
        netmask: "ffff:ffff:ffff:ffff::",
        family: "IPv6",
        scopeid: 14,
        cidr: "fe80::1c2b:3a4d:5e6f:7081/64",
      }),
      // An older Node reported no `cidr`; the netmask says the subnet.
      info({ address: ADDRESS, netmask: "255.255.255.0" }),
    ],
    utun3: [
      info({ address: "fe80::ce81:b1c:bd2c:69e", netmask: "ffff:ffff:ffff:ffff::", family: "IPv6", scopeid: 18 }),
    ],
  },
  win32: {
    "Loopback Pseudo-Interface 1": [
      info({ address: "127.0.0.1", netmask: "255.0.0.0", internal: true, cidr: "127.0.0.1/8" }),
    ],
    Ethernet: [
      info({
        address: "fe80::5d3c:9a1b:2e4f:7c60",
        netmask: "ffff:ffff:ffff:ffff::",
        family: "IPv6",
        scopeid: 12,
        cidr: "fe80::5d3c:9a1b:2e4f:7c60/64",
      }),
      // Node 18.0 to 18.3 reported the family as a number.
      info({ address: ADDRESS, netmask: "255.255.255.0", family: 4 as unknown as "IPv4", cidr: `${ADDRESS}/24` }),
    ],
    "Wi-Fi": [info({ address: "10.20.30.40", netmask: "255.255.0.0", cidr: "10.20.30.40/16" })],
  },
};

/** A platform reporting `machine`, that opens every listener on loopback instead. */
function platformOf(machine: Record<string, NetworkInterfaceInfo[]>, listened: string[] = []): DashboardLanPlatform {
  return {
    networkInterfaces: () => machine,
    listen: (server, host, port, ready) => {
      listened.push(host);
      server.listen(port, "127.0.0.1", ready);
    },
  };
}

const pair = makeLanCertificate({ addresses: [ADDRESS], names: [NAME] });
const lanOption = (over: Record<string, unknown> = {}) => ({
  address: ADDRESS,
  port: 0,
  names: [NAME],
  tls: pair,
  platform: platformOf(MACHINES.linux),
  ...over,
});

afterEach(() => vi.unstubAllEnvs());

describe("the bind address, its interface and the peer ranges", () => {
  it("refuses every bind that is not one private address of this machine", () => {
    for (const address of ["0.0.0.0", "::", "203.0.113.5", "2001:db8::1", "127.0.0.1", "::1", "100.101.102.103"])
      expect(() => resolveLan(lanOption({ address })), address).toThrow(DaemonSecurityError);
    expect(lanAddressRefusal("100.101.102.103")).toMatch(/tailnet/);
    expect(lanAddressRefusal("fd7a:115c:a1e0::1")).toMatch(/tailnet/);
    expect(lanAddressRefusal("0.0.0.0")).toMatch(/every address/);
    // Private, but no interface holds it.
    expect(() => resolveLan(lanOption({ address: "192.168.9.9" }))).toThrow(/no interface of this machine holds it/);
    // Link-local IPv6 needs its zone, and the zone must be the interface's.
    expect(() => resolveLan(lanOption({ address: "fe80::a00:27ff:fe4e:66a1" }))).toThrow(/zone/);
    expect(() => resolveLan(lanOption({ address: "fe80::a00:27ff:fe4e:66a1%wlan0" }))).toThrow(DaemonSecurityError);
    for (const address of ["10.0.0.1", "172.16.0.1", "169.254.1.1", "fd00::1", "192.168.1.20"])
      expect(lanAddressRefusal(address), address).toBeUndefined();
  });

  it("parses --dashboard-lan as <address>:<port> or [<ipv6>]:<port>", () => {
    expect(parseLanBind("192.168.1.20:6723")).toEqual({ address: "192.168.1.20", port: 6723 });
    expect(parseLanBind("[fd00::20]:6723")).toEqual({ address: "fd00::20", port: 6723 });
    expect(parseLanBind("[fe80::1%en0]:443")).toEqual({ address: "fe80::1%en0", port: 443 });
    for (const bad of ["192.168.1.20", "192.168.1.20:0", "192.168.1.20:70000", "fd00::20:6723", ":6723"])
      expect(() => parseLanBind(bad), bad).toThrow(/--dashboard-lan takes/);
  });

  it("takes only private peer ranges no wider than the range they are in", () => {
    expect(parseLanRange("10.1.0.0/16")).toEqual({ network: "10.1.0.0", prefix: 16, family: "ipv4" });
    expect(parseLanRange("fd00:1::/64")).toMatchObject({ prefix: 64, family: "ipv6" });
    for (const bad of ["203.0.113.0/24", "0.0.0.0/0", "10.0.0.0/7", "100.64.0.0/10", "192.168.1.0", "fc00::/6"])
      expect(() => parseLanRange(bad), bad).toThrow(DaemonSecurityError);
    // A ULA range that holds the tailnet's IPv6 range, though it starts outside it.
    for (const over of ["fd00::/8", "fd7a::/16", "fd7a:115c::/32", "fc00::/7"])
      expect(() => parseLanRange(over), over).toThrow(/shares addresses with the tailnet/);
  });

  /** A machine whose one interface reports `address` with `cidr` (or only `netmask`). */
  const oneInterface = (
    address: string,
    subnet: { cidr?: string; netmask?: string },
    family: "IPv4" | "IPv6" = "IPv4",
  ): DashboardLanPlatform =>
    platformOf({
      eth0: [
        info({
          address,
          family,
          netmask: subnet.netmask ?? (family === "IPv4" ? "255.255.255.255" : "ffff:ffff:ffff:ffff::"),
          cidr: subnet.cidr ?? null,
          ...(family === "IPv6" ? { scopeid: 2 } : {}),
        }),
      ],
    });

  it.each([
    ["a /0 on a private address", "10.1.2.3", { cidr: "10.1.2.3/0" }, "IPv4", /tailnet|not inside one private range/],
    ["a /8 past 172.16.0.0/12", "172.16.5.5", { netmask: "255.0.0.0" }, "IPv4", /not inside one private range/],
    ["a /8 past 192.168.0.0/16", "192.168.1.20", { cidr: "192.168.1.20/8" }, "IPv4", /not inside one private range/],
    ["a /9 past 169.254.0.0/16", "169.254.3.4", { cidr: "169.254.3.4/9" }, "IPv4", /not inside one private range/],
    [
      "a /1 over the tailnet's 100.64.0.0/10",
      "10.1.2.3",
      { cidr: "10.1.2.3/1" },
      "IPv4",
      /shares addresses with the tailnet/,
    ],
    [
      "a ULA /8 over the tailnet's fd7a:115c:a1e0::/48",
      "fd00:1::20",
      { cidr: "fd00:1::20/8" },
      "IPv6",
      /shares addresses with the tailnet/,
    ],
    ["a /0 on a ULA address", "fd00:1::20", { netmask: "::" }, "IPv6", /tailnet|not inside one private range/],
    ["a /6 past fc00::/7", "fd00:1::20", { cidr: "fd00:1::20/6" }, "IPv6", /tailnet|not inside one private range/],
    ["a /9 past fe80::/10", "fe80::1%eth0", { cidr: "fe80::1/9" }, "IPv6", /not inside one private range/],
  ] as const)(
    "refuses an interface that reports %s, before any certificate or port",
    (_, address, subnet, family, why) => {
      const platform = oneInterface(address.replace(/%.*$/, ""), subnet, family);
      expect(() => resolveLanBinding({ address, port: 6723, platform })).toThrow(DaemonSecurityError);
      expect(() => resolveLanBinding({ address, port: 6723, platform })).toThrow(why);
      expect(() => resolveLanBinding({ address, port: 6723, platform })).toThrow(/interface 'eth0'/);
      // `allow` ranges cannot rescue it: the interface's own subnet is always among the peers.
      expect(() => resolveLanBinding({ address, port: 6723, platform, allow: ["10.9.0.0/16"] })).toThrow(
        DaemonSecurityError,
      );
    },
  );

  it.each([
    ["10.1.2.3", { cidr: "10.1.2.3/8" }, "IPv4", "10.0.0.0/8"],
    ["172.20.1.2", { netmask: "255.240.0.0" }, "IPv4", "172.16.0.0/12"],
    ["192.168.1.20", { netmask: "255.255.0.0" }, "IPv4", "192.168.0.0/16"],
    ["fd00:1::20", { cidr: "fd00:1::20/48" }, "IPv6", "fd00:1::/48"],
    ["fe80::1%eth0", { cidr: "fe80::1/10" }, "IPv6", "fe80::/10"],
  ] as const)("takes an interface subnet wholly inside one private range: %s", (address, subnet, family, peers) => {
    const platform = oneInterface(address.replace(/%.*$/, ""), subnet, family);
    expect(resolveLanBinding({ address, port: 6723, platform }).peers).toEqual([peers]);
  });

  it("names each peer range by its network, never by the address that named it", () => {
    expect(rangeNetwork({ network: "169.254.77.2", prefix: 24, family: "ipv4" })).toBe("169.254.77.0");
    expect(rangeNetwork({ network: "10.1.2.3", prefix: 32, family: "ipv4" })).toBe("10.1.2.3");
    expect(rangeNetwork({ network: "fd00:1:2:3::20", prefix: 48, family: "ipv6" })).toBe("fd00:1:2::");
    const lan = resolveLanBinding({
      address: ADDRESS,
      port: 1,
      allow: ["10.1.2.3/16"],
      platform: platformOf(MACHINES.linux),
    });
    expect(lan.peers).toEqual(["192.168.1.0/24", "10.1.0.0/16"]);
  });

  it("holds ranges to one rule, whichever way they overlap the tailnet", () => {
    expect(lanRangeRefusal({ network: "fd7a:115c:a1e0:1::", prefix: 64, family: "ipv6" })).toMatch(/tailnet/);
    expect(lanRangeRefusal({ network: "100.64.1.0", prefix: 24, family: "ipv4" })).toMatch(/tailnet/);
    expect(lanRangeRefusal({ network: "fd7b::", prefix: 16, family: "ipv6" })).toBeUndefined();
    expect(lanRangeRefusal({ network: "10.0.0.0", prefix: 8, family: "ipv4" })).toBeUndefined();
  });

  it("reads netmasks of either family", () => {
    expect(prefixOfNetmask("255.255.255.0")).toBe(24);
    expect(prefixOfNetmask("255.255.240.0")).toBe(20);
    expect(prefixOfNetmask("ffff:ffff:ffff:ffff::")).toBe(64);
    expect(prefixOfNetmask("255.0.255.0")).toBeUndefined();
  });

  it.each([
    ["linux", ADDRESS, ADDRESS, ["192.168.1.0/24"]],
    ["linux", "fe80::a00:27ff:fe4e:66a1%eth0", "fe80::a00:27ff:fe4e:66a1%eth0", ["fe80::/64"]],
    ["linux", "fe80::a00:27ff:fe4e:66a1%2", "fe80::a00:27ff:fe4e:66a1%2", ["fe80::/64"]],
    ["linux", "fd00:1::20", "fd00:1::20", ["fd00:1::/64"]],
    ["darwin", ADDRESS, ADDRESS, ["192.168.1.0/24"]],
    ["darwin", "fe80::1c2b:3a4d:5e6f:7081%en0", "fe80::1c2b:3a4d:5e6f:7081%en0", ["fe80::/64"]],
    ["win32", ADDRESS, ADDRESS, ["192.168.1.0/24"]],
    ["win32", "fe80::5d3c:9a1b:2e4f:7c60%12", "fe80::5d3c:9a1b:2e4f:7c60%12", ["fe80::/64"]],
    ["win32", "10.20.30.40", "10.20.30.40", ["10.20.0.0/16"]],
  ] as const)("on %s, binds %s with the interface's subnet as its peers", (os, address, bindHost, peers) => {
    const lan = resolveLanBinding({ address, port: 6723, platform: platformOf(MACHINES[os]) });
    expect(lan.bindHost).toBe(bindHost);
    expect(lan.peers).toEqual(peers);
  });

  it("admits peers on the interface's subnet and the named ranges, and nothing else", () => {
    const lan = resolveLanBinding({
      address: ADDRESS,
      port: 1,
      allow: ["10.1.0.0/16"],
      platform: platformOf(MACHINES.linux),
    });
    expect(lan.peers).toEqual(["192.168.1.0/24", "10.1.0.0/16"]);
    for (const peer of [NEIGHBOUR, "::ffff:192.168.1.200", "10.1.2.3"]) expect(lan.peerAllowed(peer), peer).toBe(true);
    for (const peer of ["192.168.2.5", "127.0.0.1", "203.0.113.9", "100.101.102.1", undefined])
      expect(lan.peerAllowed(peer), String(peer)).toBe(false);
  });

  it("refuses names that are not host names", () => {
    for (const name of ["localhost", "a b", "evil.example/x", "192.168.1.21", "-x.lan"])
      expect(() => resolveLan(lanOption({ names: [name] })), name).toThrow(DaemonSecurityError);
    expect(resolveLan(lanOption({ names: ["Orrery.LAN."] })).names).toEqual([NAME]);
  });

  it("refuses a certificate and key that do not match, or are not PEM", () => {
    const other = generateKeyPairSync("ec", { namedCurve: "P-256" }).privateKey.export({
      type: "pkcs8",
      format: "pem",
    });
    expect(() => resolveLan(lanOption({ tls: { cert: pair.cert, key: other } }))).toThrow(/do not match/);
    expect(() => resolveLan(lanOption({ tls: { cert: "nope", key: pair.key } }))).toThrow(/not a PEM certificate/);
    expect(() => resolveLan(lanOption({ tls: undefined }))).toThrow(DaemonSecurityError);
  });
});

describe("the mount", () => {
  it("opens nothing with the flag off, however the option reads", () => {
    const bindings = { main: { host: "127.0.0.1", trustedProxies: [] }, tailnetIngress: false };
    expect(dashboardMount({ assets, listeners: ["lan"], lan: lanOption() }, bindings, { env: {} })).toBeUndefined();
    const on = { env: { ORRERY_EXPERIMENTAL: "daemon-dashboard" } };
    expect(dashboardMount({ assets, listeners: ["lan"], lan: lanOption() }, bindings, on)?.listeners).toEqual(
      new Set(["lan"]),
    );
    // Both or neither: listed without settings, or settings without the listing, refuse the start.
    expect(() => dashboardMount({ assets, listeners: ["lan"] }, bindings, on)).toThrow(DaemonSecurityError);
    expect(() => dashboardMount({ assets, listeners: ["main"], lan: lanOption() }, bindings, on)).toThrow(
      DaemonSecurityError,
    );
  });
});

describe("startDaemon refuses a bad local network listener before any port opens", () => {
  const credentials = new CredentialStore();
  const auth = { mode: "token" as const, credentials, ownership: new OwnershipStore(), resolver };
  const base = { orreryVersion: "0", capabilities: [] };

  it.each([
    ["every address", { address: "0.0.0.0" }],
    ["every IPv6 address", { address: "::" }],
    ["a public address", { address: "203.0.113.5" }],
    ["a tailnet address", { address: "100.101.102.103" }],
    ["an address this machine does not hold", { address: "192.168.9.9" }],
    [
      "a key that is not the certificate's",
      { tls: { cert: pair.cert, key: makeLanCertificate({ addresses: [ADDRESS], names: [] }).key } },
    ],
  ])("%s", async (_, over) => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    const listen = vi.spyOn(Server.prototype, "listen");
    try {
      await expect(
        startDaemon({ ...base, auth, dashboard: { assets, listeners: ["main", "lan"], lan: lanOption(over) } }),
      ).rejects.toThrow(DaemonSecurityError);
      expect(listen).not.toHaveBeenCalled();
    } finally {
      listen.mockRestore();
    }
  });

  it("with --unauthenticated-loopback", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    const listen = vi.spyOn(Server.prototype, "listen");
    try {
      await expect(
        startDaemon({
          ...base,
          auth: { mode: "loopback-unauthenticated" },
          dashboard: { assets, listeners: ["lan"], lan: lanOption() },
        }),
      ).rejects.toThrow(DaemonSecurityError);
      expect(listen).not.toHaveBeenCalled();
    } finally {
      listen.mockRestore();
    }
  });

  it("opens no listener with the flag off", async () => {
    // Off explicitly, whatever the environment the tests run in names.
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const listened: string[] = [];
    const daemon = await startDaemon({
      ...base,
      auth,
      dashboard: {
        assets,
        listeners: ["main", "lan"],
        lan: lanOption({ platform: platformOf(MACHINES.linux, listened) }),
      },
    });
    try {
      expect(daemon.dashboardLan).toBeUndefined();
      expect(listened).toEqual([]);
    } finally {
      await daemon.close();
    }
  });

  it("ends at once with connections open that have not finished, or begun, a TLS handshake", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    const daemon = await startDaemon({
      ...base,
      auth,
      dashboard: { assets, listeners: ["main", "lan"], lan: lanOption({ platform: platformOf(MACHINES.linux, []) }) },
    });
    const port = Number(new URL(daemon.dashboardLan!.url).port);
    // The second sends the start of a handshake record, and never the rest.
    const clients = await Promise.all(
      [Buffer.alloc(0), Buffer.from([0x16, 0x03, 0x01, 0x02, 0x00, 0x01])].map(async (sent) => {
        const socket = connectPlain(port, "127.0.0.1");
        socket.on("error", () => {});
        await once(socket, "connect");
        socket.write(sent);
        return socket;
      }),
    );
    // Let the daemon accept them. Node alone would wait two minutes for the handshakes.
    await new Promise((resolve) => setTimeout(resolve, 50));
    const ended = clients.map((socket) => once(socket, "close"));
    const from = Date.now();
    await daemon.close();
    expect(Date.now() - from).toBeLessThan(10_000);
    await Promise.all(ended);
  });
});

interface Reply {
  status: number;
  headers: IncomingHttpHeaders;
  text: string;
  json: { ok?: boolean; error?: { code: string }; [key: string]: unknown } | undefined;
  cert: PeerCertificate;
  protocol: string | null;
}

describe("the local network listener, live", () => {
  let h: Harness;
  let port: number;
  let viewer: string;
  let owner: string;
  let peer = NEIGHBOUR;
  const listened: string[] = [];
  let emit: ReturnType<typeof vi.spyOn>;
  const ORIGIN = () => `https://${ADDRESS}:${port}`;

  /** What a same-origin page on the listener sends. */
  const page = (over: Record<string, string> = {}) => ({
    host: `${ADDRESS}:${port}`,
    origin: ORIGIN(),
    "x-orrery-dashboard": "1",
    "content-type": "application/json",
    "sec-fetch-site": "same-origin",
    ...over,
  });

  function send(
    path: string,
    {
      method = "GET",
      headers = page(),
      body,
    }: { method?: string; headers?: Record<string, string>; body?: string | undefined } = {},
  ): Promise<Reply> {
    return new Promise((resolve, reject) => {
      const req = httpsRequest(
        {
          host: "127.0.0.1",
          port,
          path,
          method,
          headers,
          agent: false,
          ca: pair.cert,
          // The certificate must name the address the browser asked for, not the loopback socket.
          checkServerIdentity: (_, cert) => checkServerIdentity(ADDRESS, cert),
        },
        (res) => {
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
            const socket = res.socket as TLSSocket;
            resolve({
              status: res.statusCode ?? 0,
              headers: res.headers,
              text,
              json,
              cert: socket.getPeerCertificate(),
              protocol: socket.getProtocol(),
            });
          });
        },
      );
      req.on("error", reject);
      req.end(body);
    });
  }
  const signIn = (headers = page()) =>
    send("/dashboard/api/session", { method: "POST", headers, body: JSON.stringify({ credential: viewer }) });
  const cookieOf = (reply: Reply) => (reply.headers["set-cookie"]?.[0] ?? "").split(";")[0]!;
  const refusals = (reason: string) => h.audit.records.filter((r) => r.event === "authn.denied" && r.reason === reason);

  beforeAll(async () => {
    const credentials = new CredentialStore();
    viewer = (await credentials.issue({ principal: "watcher", preset: "viewer" })).token;
    owner = (await credentials.issue({ principal: "keeper", preset: "owner" })).token;
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    h = await harness({ credentials }, undefined, {
      dashboard: {
        assets,
        listeners: ["main", "lan"],
        lan: lanOption({ allow: ["10.1.0.0/16"], platform: platformOf(MACHINES.linux, listened) }),
      },
    });
    vi.unstubAllEnvs();
    port = Number(new URL(h.daemon.dashboardLan!.url).port);
    // Every socket the daemon accepts reports `peer`, the address of a machine on the network.
    const original = Reflect.get(Server.prototype, "emit") as (
      this: Server,
      e: string | symbol,
      ...a: unknown[]
    ) => boolean;
    emit = vi.spyOn(Server.prototype, "emit").mockImplementation(function (this: Server, event, ...args) {
      if (event === "connection" || event === "secureConnection") {
        const address = peer;
        Object.defineProperty(args[0] as Socket, "remoteAddress", { get: () => address, configurable: true });
      }
      return original.call(this, event, ...args);
    });
  });
  afterAll(async () => {
    emit?.mockRestore();
    await h?.close();
  });
  afterEach(() => {
    peer = NEIGHBOUR;
  });

  it("binds the configured address and reports its URL, fingerprint and peers", () => {
    expect(listened).toEqual([ADDRESS]);
    expect(h.daemon.dashboardLan).toEqual({
      url: `https://${NAME}:${port}/dashboard/`,
      fingerprint: new X509Certificate(pair.cert).fingerprint256,
      peers: ["192.168.1.0/24", "10.1.0.0/16"],
    });
  });

  it("names itself, with its fingerprint, in the owner's dashboard.status (#2017)", async () => {
    peer = "127.0.0.1";
    const reply = await h.rpc(owner, "dashboard.status", {});
    expect(reply.body.ok, JSON.stringify(reply.body.error)).toBe(true);
    const status = DashboardStatusResultSchema.parse(reply.body.result);
    expect(status.listeners.find((l) => l.name === "lan")).toEqual({
      name: "lan",
      url: h.daemon.dashboardLan!.url,
      fingerprint: h.daemon.dashboardLan!.fingerprint,
    });
    expect(status.listeners.find((l) => l.name === "main")?.fingerprint).toBeUndefined();
  });

  it("serves the sign-in page over TLS 1.2 or later with the configured certificate, and no HSTS", async () => {
    const reply = await send("/dashboard/", { headers: { host: `${ADDRESS}:${port}`, "sec-fetch-site": "none" } });
    expect([reply.status, reply.text]).toEqual([200, SHELL]);
    expect(reply.cert.fingerprint256).toBe(h.daemon.dashboardLan!.fingerprint);
    expect(["TLSv1.2", "TLSv1.3"]).toContain(reply.protocol);
    expect(reply.headers["strict-transport-security"]).toBeUndefined();
    expect(reply.headers["content-security-policy"]).toBeDefined();
  });

  it("refuses TLS 1.1 and gives a plain HTTP request no dashboard response", async () => {
    const old = await new Promise<string>((resolve) => {
      const socket = connect({
        host: "127.0.0.1",
        port,
        maxVersion: "TLSv1.1",
        minVersion: "TLSv1",
        ca: pair.cert,
        rejectUnauthorized: false,
      });
      socket.on("secureConnect", () => resolve("connected"));
      socket.on("error", () => resolve("refused"));
    });
    expect(old).toBe("refused");
    const plain = await new Promise<string>((resolve) => {
      const req = httpRequest(
        { host: "127.0.0.1", port, path: "/dashboard/", headers: { host: `${ADDRESS}:${port}` }, agent: false },
        (res) => {
          const chunks: Buffer[] = [];
          res.on("data", (c: Buffer) => chunks.push(c));
          res.on("end", () => resolve(`${res.statusCode} ${Buffer.concat(chunks).toString("utf8")}`));
        },
      );
      req.on("error", () => resolve("no response"));
      req.setTimeout(5_000, () => req.destroy());
      req.end();
    });
    expect(plain).not.toContain("Orrery dashboard");
    expect(plain).not.toMatch(/^200/);
  });

  it("answers 404 for everything outside /dashboard/: /rpc, /link/proof, /health, /socket", async () => {
    for (const [method, path] of [
      ["POST", "/rpc"],
      ["POST", "/link/proof"],
      ["GET", "/health"],
      ["GET", "/socket"],
      ["GET", "/"],
    ] as const) {
      const reply = await send(path, {
        method,
        headers: { host: `${ADDRESS}:${port}`, authorization: `Bearer ${viewer}`, "content-type": "application/json" },
        body:
          method === "POST" ? JSON.stringify({ kind: "request", id: 1, method: "runs.list", params: {} }) : undefined,
      });
      expect(reply.status, path).toBe(404);
    }
    // A WebSocket upgrade is not answered at all.
    const upgraded = await new Promise<string>((resolve) => {
      const ws = new WebSocket(`wss://127.0.0.1:${port}/socket`, ["orrery.v1", `orrery.bearer.${viewer}`], {
        headers: { host: `${ADDRESS}:${port}` },
        // Only whether the upgrade is answered matters here, not who answers it.
        rejectUnauthorized: false,
      });
      ws.on("open", () => {
        ws.close();
        resolve("open");
      });
      ws.on("error", () => resolve("refused"));
    });
    expect(upgraded).toBe("refused");
    // The main listener is unchanged: it still answers /rpc with a bearer credential.
    const main = await fetch(`${h.daemon.url}/rpc`, {
      method: "POST",
      headers: { authorization: `Bearer ${viewer}`, "content-type": "application/json" },
      body: JSON.stringify({ kind: "request", id: 1, method: "runs.list", params: {} }),
    });
    expect(main.status).toBe(200);
  });

  it("signs in with a __Host- Secure cookie and reads through it, as the configured name too", async () => {
    for (const host of [`${ADDRESS}:${port}`, `${NAME}:${port}`]) {
      const headers = page({ host, origin: `https://${host}` });
      const reply = await signIn(headers);
      expect(reply.status, host).toBe(200);
      expect(reply.json).toMatchObject({ principal: "watcher", listener: "lan", mode: "read-only" });
      const set = reply.headers["set-cookie"]![0]!;
      expect(set).toMatch(/^__Host-orrery-dash=[A-Za-z0-9_-]{43}; Secure; HttpOnly; SameSite=Strict; Path=\//);
      expect(set).not.toMatch(/Domain=/i);
      const cookie = cookieOf(reply);
      const who = await send("/dashboard/api/session", { headers: { ...headers, cookie } });
      expect(who.json).toMatchObject({ principal: "watcher", listener: "lan" });
      const read = await send("/dashboard/api/rpc", {
        method: "POST",
        headers: { ...headers, cookie },
        body: JSON.stringify({ kind: "request", id: 2, method: "dashboard.session", params: {} }),
      });
      expect(read.status).toBe(200);
      // Read-only: nothing but the dashboard reads, whatever the credential holds.
      const write = await send("/dashboard/api/rpc", {
        method: "POST",
        headers: { ...headers, cookie },
        body: JSON.stringify({ kind: "request", id: 3, method: "runs.list", params: {} }),
      });
      expect(write.json).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
      const out = await send("/dashboard/api/session", { method: "DELETE", headers: { ...headers, cookie } });
      expect(out.status).toBe(204);
      expect((await send("/dashboard/api/session", { headers: { ...headers, cookie } })).status).toBe(401);
    }
  });

  it("does not take a session made on the loopback listener", async () => {
    const main = await fetch(`${h.daemon.url}/dashboard/api/session`, {
      method: "POST",
      headers: { origin: h.daemon.url, "x-orrery-dashboard": "1", "content-type": "application/json" },
      body: JSON.stringify({ credential: viewer }),
    });
    const value = main.headers.get("set-cookie")!.split(";")[0]!.split("=")[1]!;
    const reply = await send("/dashboard/api/session", { headers: page({ cookie: `__Host-orrery-dash=${value}` }) });
    expect(reply.status).toBe(401);
  });

  it("refuses an Origin that is not the listener's own", async () => {
    for (const origin of [`http://${ADDRESS}:${port}`, `https://${ADDRESS}`, "https://evil.example", h.daemon.url]) {
      expect((await signIn(page({ origin }))).status, origin).toBe(403);
      const shell = await send("/dashboard/", { headers: { host: `${ADDRESS}:${port}`, origin } });
      expect(shell.status, origin).toBe(403);
    }
    // A name the listener answers to, but not the one this request's Host names.
    expect((await signIn(page({ origin: `https://${NAME}:${port}` }))).status).toBe(403);
  });

  it("refuses, and audits, a Host it does not answer to", async () => {
    const before = refusals("lan-host").length;
    for (const host of [`evil.example:${port}`, ADDRESS, `${ADDRESS}:1`, `localhost:${port}`, `127.0.0.1:${port}`]) {
      expect((await send("/dashboard/", { headers: { host } })).status, host).toBe(403);
      expect((await signIn(page({ host, origin: `https://${host}` }))).status, host).toBe(403);
    }
    expect(refusals("lan-host").length - before).toBe(10);
  });

  it("refuses, and audits, a peer outside its ranges", async () => {
    for (const outside of ["192.168.2.5", "203.0.113.9", "127.0.0.1", "100.101.102.1"]) {
      peer = outside;
      const before = refusals("lan-peer-not-allowed").length;
      expect((await signIn()).status, outside).toBe(403);
      expect((await send("/dashboard/")).status, outside).toBe(403);
      expect(refusals("lan-peer-not-allowed").length - before).toBe(2);
      expect(refusals("lan-peer-not-allowed").at(-1)?.remote).toBe(outside);
    }
    // A named range is admitted.
    peer = "10.1.2.3";
    expect((await signIn()).status).toBe(200);
  });

  it("refuses, and audits, every request a relay forwarded", async () => {
    for (const [name, value] of [
      ["x-forwarded-for", NEIGHBOUR],
      ["x-forwarded-host", `${ADDRESS}:${port}`],
      ["x-forwarded-proto", "https"],
      ["forwarded", `for=${NEIGHBOUR}`],
      ["x-real-ip", NEIGHBOUR],
      ["cf-connecting-ip", "203.0.113.9"],
      ["true-client-ip", "203.0.113.9"],
      ["via", "1.1 proxy"],
      ["tailscale-funnel-request", "?1"],
    ] as const) {
      const before = refusals("lan-relayed").length;
      expect((await signIn(page({ [name]: value }))).status, name).toBe(403);
      expect((await send("/dashboard/", { headers: { host: `${ADDRESS}:${port}`, [name]: value } })).status, name).toBe(
        403,
      );
      expect(refusals("lan-relayed").length - before, name).toBe(2);
    }
  });

  it("audits a session opened on it with the listener and the peer", async () => {
    peer = "192.168.1.77";
    expect((await signIn()).status).toBe(200);
    const opened = h.audit.records.filter((r) => r.event === "session.opened").at(-1);
    expect(opened).toMatchObject({ target: { listener: "lan" }, remote: "192.168.1.77" });
  });
});

describe("the certificate the daemon makes", () => {
  let dir: string;
  beforeAll(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-lan-cert-"));
  });
  afterAll(async () => {
    await rm(dir, { recursive: true, force: true });
  });

  it("names the address and the names, is P-256 and self-signed, and keeps its key 0600", async () => {
    const made = lanCertificate(dir, { addresses: [ADDRESS, "[fd00:1::20]"], names: [NAME] });
    expect(made.made).toBe(true);
    const cert = new X509Certificate(made.cert);
    expect(cert.subjectAltName).toBe(`DNS:${NAME}, IP Address:${ADDRESS}, IP Address:FD00:1:0:0:0:0:0:20`);
    expect(cert.publicKey.asymmetricKeyDetails?.namedCurve).toBe("prime256v1");
    expect(cert.verify(cert.publicKey)).toBe(true);
    expect(cert.ca).toBe(false);
    expect(cert.keyUsage).toEqual(["1.3.6.1.5.5.7.3.1"]);
    expect(made.fingerprint).toBe(cert.fingerprint256);
    if (posix) {
      expect(made.kept).toBe("file");
      expect((await stat(join(dir, LAN_KEY_FILE))).mode & 0o777).toBe(0o600);
      expect((await stat(join(dir, LAN_CERT_FILE))).mode & 0o777).toBe(0o600);
    }
  });

  it("is the same one after a restart, and a new one when the names change or it nears its end", () => {
    const subject = { addresses: [ADDRESS], names: [NAME] };
    const first = lanCertificate(dir, subject);
    const again = lanCertificate(dir, subject);
    expect(again.made).toBe(false);
    expect(again.fingerprint).toBe(first.fingerprint);
    const renamed = lanCertificate(dir, { addresses: [ADDRESS], names: ["other.lan"] });
    expect(renamed.made).toBe(true);
    expect(renamed.fingerprint).not.toBe(first.fingerprint);
    const late = lanCertificate(
      dir,
      { addresses: [ADDRESS], names: ["other.lan"] },
      new Date(Date.now() + 380 * 86_400_000),
    );
    expect(late.made).toBe(true);
  });
});

describe("the daemon's own key is private, or it is not kept", () => {
  let dir: string;
  const subject = { addresses: [ADDRESS], names: [NAME] };
  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-lan-key-"));
  });
  afterEach(async () => {
    await rm(dir, { recursive: true, force: true });
  });
  const real = NODE_LAN_KEY_STORAGE;
  const keyFile = () => join(dir, LAN_KEY_FILE);
  const certFile = () => join(dir, LAN_CERT_FILE);

  it.skipIf(!posix)("refuses a key on file that the group or others can read, and leaves it as it is", () => {
    lanCertificate(dir, subject);
    const before = readFileSync(keyFile(), "utf8");
    for (const mode of [0o640, 0o604, 0o660, 0o606]) {
      chmodSync(keyFile(), mode);
      expect(() => lanCertificate(dir, subject), mode.toString(8)).toThrow(DaemonSecurityError);
      expect(() => lanCertificate(dir, subject), mode.toString(8)).toThrow(/is not private: its mode is 0[67]/);
      expect(readFileSync(keyFile(), "utf8")).toBe(before);
    }
    chmodSync(keyFile(), 0o600);
    expect(lanCertificate(dir, subject).made).toBe(false);
  });

  it.skipIf(!posix)("refuses a key on file another user owns", () => {
    lanCertificate(dir, subject);
    // This process speaks as another user that owns the directory, so only the key's owner differs.
    const other = real.uid! + 1;
    const storage: LanKeyStorage = {
      ...real,
      uid: other,
      lstat: (path) => Object.assign(lstatSync(path), path === dir ? { uid: other } : {}),
    };
    expect(() => lanCertificate(dir, subject, undefined, storage)).toThrow(/is not private: another user owns it/);
  });

  it.skipIf(!posix)("refuses a key on file that is a link, or has a second name", () => {
    lanCertificate(dir, subject);
    const elsewhere = join(dir, "elsewhere.pem");
    linkSync(keyFile(), elsewhere);
    expect(() => lanCertificate(dir, subject)).toThrow(/more than one link/);
    unlinkSync(keyFile());
    symlinkSync(elsewhere, keyFile());
    expect(() => lanCertificate(dir, subject)).toThrow(/cannot be opened safely/);
  });

  it.skipIf(!posix)("refuses a certificate on file that others can write", () => {
    lanCertificate(dir, subject);
    chmodSync(certFile(), 0o666);
    expect(() => lanCertificate(dir, subject)).toThrow(/certificate .* is not private: others can write it/);
  });

  it.skipIf(!posix)("writes nothing into a directory that is not private", () => {
    chmodSync(dir, 0o755);
    expect(() => lanCertificate(dir, subject)).toThrow(/cannot be kept private .* its mode is 0755/);
    expect(readdirSync(dir)).toEqual([]);
    chmodSync(dir, 0o700);
    const storage: LanKeyStorage = { ...real, uid: real.uid! + 1 };
    expect(() => lanCertificate(dir, subject, undefined, storage)).toThrow(/another user owns it/);
    expect(readdirSync(dir)).toEqual([]);
  });

  it.skipIf(!posix)("refuses a key whose new file is not owner-only by its handle", () => {
    // A filesystem that ignored the creation mode: the handle's own mode is checked before writing.
    const storage: LanKeyStorage = {
      ...real,
      fstat: (fd) => Object.assign(real.fstat(fd), { mode: 0o100644 }),
    };
    expect(() => lanCertificate(dir, subject, undefined, storage)).toThrow(/could not be made private/);
    expect(readdirSync(dir)).toEqual([]);
  });

  it("keeps no key on Windows without the native layer, where mode bits are not an ACL: one in memory for each start", () => {
    const windows: LanKeyStorage = { ...real, platform: "win32", uid: undefined, windows: () => undefined };
    const first = lanCertificate(dir, subject, undefined, windows);
    const second = lanCertificate(dir, subject, undefined, windows);
    expect(first).toMatchObject({ made: true, kept: "memory" });
    expect(second.fingerprint).not.toBe(first.fingerprint);
    expect(readdirSync(dir)).toEqual([]);
    // Nor reads one a POSIX start left behind.
    if (posix) {
      const onFile = lanCertificate(dir, subject);
      expect(lanCertificate(dir, subject, undefined, windows).fingerprint).not.toBe(onFile.fingerprint);
    }
  });
});

describe("on Windows the key is kept through the native layer, or not at all (#2330)", () => {
  let dir: string;
  const subject = { addresses: [ADDRESS], names: [NAME] };
  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-lan-key-win-"));
  });
  afterEach(async () => {
    await rm(dir, { recursive: true, force: true });
  });
  const home = () => join(dir, LAN_WINDOWS_DIRECTORY);

  /**
   * The native layer's steps over this file system, as the boundary is used: it creates only a new
   * directory, and refuses each path in `refused` as one it cannot verify. The real layer's ACL and
   * ancestry checks are the Windows workflow's (`windows-dashboard-lan-key.yml`).
   */
  function nativeLayer(refused: Set<string> = new Set()) {
    const calls: string[] = [];
    const refuse = (path: string) => {
      if (refused.has(path)) throw new Error("refused by the verifier");
    };
    const boundary: WindowsLanKeyBoundary = {
      directory: (path) => {
        calls.push(`directory ${path}`);
        refuse(path);
        if (!lstatSync(path).isDirectory()) throw new Error("not a directory");
      },
      mkdirPrivate: (path) => {
        calls.push(`mkdir ${path}`);
        refuse(path);
        mkdirSync(path);
      },
      read: (path, limit) => {
        calls.push(`read ${path}`);
        refuse(path);
        const text = readFileSync(path, "utf8");
        if (text.length > limit) throw new Error("too large");
        return text;
      },
      replace: (path, text) => {
        calls.push(`replace ${path}`);
        refuse(path);
        writeFileSync(path, text);
      },
    };
    const storage: LanKeyStorage = {
      ...NODE_LAN_KEY_STORAGE,
      platform: "win32",
      uid: undefined,
      windows: () => boundary,
    };
    return { storage, calls };
  }

  it("keeps the pair in auth\\dashboard-lan, made private by the layer, and reuses it after a restart", () => {
    const { storage, calls } = nativeLayer();
    const first = lanCertificate(dir, subject, undefined, storage);
    expect(first).toMatchObject({ made: true, kept: "file" });
    expect(readdirSync(dir)).toEqual([LAN_WINDOWS_DIRECTORY]);
    expect(readdirSync(home()).sort()).toEqual([LAN_CERT_FILE, LAN_KEY_FILE]);
    // Made, then checked, then the key written before its certificate.
    expect(calls).toEqual([
      `mkdir ${home()}`,
      `directory ${home()}`,
      `replace ${join(home(), LAN_KEY_FILE)}`,
      `replace ${join(home(), LAN_CERT_FILE)}`,
    ]);
    calls.length = 0;
    const again = lanCertificate(dir, subject, undefined, storage);
    expect(again).toMatchObject({ made: false, kept: "file", fingerprint: first.fingerprint });
    // A restart checks the directory again and only reads.
    expect(calls).toEqual([
      `directory ${home()}`,
      `read ${join(home(), LAN_CERT_FILE)}`,
      `read ${join(home(), LAN_KEY_FILE)}`,
    ]);
    const renamed = lanCertificate(dir, { addresses: [ADDRESS], names: ["other.lan"] }, undefined, storage);
    expect(renamed).toMatchObject({ made: true, kept: "file" });
    expect(renamed.fingerprint).not.toBe(first.fingerprint);
  });

  it("keeps nothing, in memory for that start, where the layer will not make the directory", () => {
    const { storage } = nativeLayer(new Set([join(dir, LAN_WINDOWS_DIRECTORY)]));
    const first = lanCertificate(dir, subject, undefined, storage);
    const second = lanCertificate(dir, subject, undefined, storage);
    expect(first).toMatchObject({ made: true, kept: "memory" });
    expect(second.fingerprint).not.toBe(first.fingerprint);
    expect(readdirSync(dir)).toEqual([]);
  });

  it("refuses to start, changing nothing, when the directory or a file on it is not private", () => {
    const made = nativeLayer();
    lanCertificate(dir, subject, undefined, made.storage);
    const before = [LAN_KEY_FILE, LAN_CERT_FILE].map((file) => readFileSync(join(home(), file), "utf8"));
    for (const path of [home(), join(home(), LAN_KEY_FILE), join(home(), LAN_CERT_FILE)]) {
      const { storage, calls } = nativeLayer(new Set([path]));
      expect(() => lanCertificate(dir, subject, undefined, storage), path).toThrow(DaemonSecurityError);
      expect(() => lanCertificate(dir, subject, undefined, storage), path).toThrow(
        /is not private to you \(refused by the verifier\)/,
      );
      expect(
        calls.some((call) => call.startsWith("replace") || call.startsWith("mkdir")),
        path,
      ).toBe(false);
    }
    expect([LAN_KEY_FILE, LAN_CERT_FILE].map((file) => readFileSync(join(home(), file), "utf8"))).toEqual(before);
  });

  it("with no addon, leaves a pair a packaged run kept untouched and unread, and starts with one in memory", () => {
    // The real adapter over the first-run functions, as a source checkout without the built addon
    // sees them: loading fails, and no other function may be reached.
    const steps: string[] = [];
    const missing = (name: string) => () => {
      steps.push(name);
      throw new Error("Windows first-run unavailable");
    };
    const fence: WindowsFirstRunFunctions = {
      available: () => {
        steps.push("available");
        return false;
      },
      directory: missing("directory"),
      privateChild: missing("privateChild"),
      read: missing("read"),
      write: missing("write"),
    };
    expect(windowsLanKeyBoundary(fence)).toBeUndefined();
    expect(steps).toEqual(["available"]);

    const packaged = nativeLayer();
    const before = lanCertificate(dir, subject, undefined, packaged.storage);
    const files = [LAN_KEY_FILE, LAN_CERT_FILE].map((file) => readFileSync(join(home(), file), "utf8"));
    const storage: LanKeyStorage = {
      ...NODE_LAN_KEY_STORAGE,
      platform: "win32",
      uid: undefined,
      windows: () => windowsLanKeyBoundary(fence),
    };
    const started = lanCertificate(dir, subject, undefined, storage);
    expect(started).toMatchObject({ made: true, kept: "memory" });
    expect(started.fingerprint).not.toBe(before.fingerprint);
    expect(steps).toEqual(["available", "available"]);
    expect(readdirSync(home()).sort()).toEqual([LAN_CERT_FILE, LAN_KEY_FILE]);
    expect([LAN_KEY_FILE, LAN_CERT_FILE].map((file) => readFileSync(join(home(), file), "utf8"))).toEqual(files);
    // A later packaged start reuses it.
    expect(lanCertificate(dir, subject, undefined, packaged.storage).fingerprint).toBe(before.fingerprint);
  });

  it("with the addon loaded, sends each step to it and passes its refusal through", () => {
    const steps: string[] = [];
    const fence: WindowsFirstRunFunctions = {
      available: () => true,
      directory: (path) => {
        steps.push(`directory ${path}`);
        throw new Error("the folder's ACL lets Everyone change it");
      },
      privateChild: (path) => steps.push(`privateChild ${path}`),
      read: (path, limit) => {
        steps.push(`read ${path} ${limit}`);
        return "";
      },
      write: (path, _text, replace) => steps.push(`write ${path} ${replace}`),
    };
    const boundary = windowsLanKeyBoundary(fence);
    expect(boundary).toBeDefined();
    mkdirSync(home());
    const storage: LanKeyStorage = {
      ...NODE_LAN_KEY_STORAGE,
      platform: "win32",
      uid: undefined,
      windows: () => boundary,
    };
    expect(() => lanCertificate(dir, subject, undefined, storage)).toThrow(
      /is not private to you \(the folder's ACL lets Everyone change it\)/,
    );
    expect(steps).toEqual([`directory ${home()}`]);
    boundary!.replace("k", "t");
    boundary!.mkdirPrivate("d");
    expect(steps.slice(1)).toEqual(["write k true", "privateChild d"]);
  });

  it("replaces a pair it cannot use, such as a lone certificate whose key was removed", () => {
    const { storage } = nativeLayer();
    const first = lanCertificate(dir, subject, undefined, storage);
    unlinkSync(join(home(), LAN_KEY_FILE));
    const next = lanCertificate(dir, subject, undefined, storage);
    expect(next).toMatchObject({ made: true, kept: "file" });
    expect(next.fingerprint).not.toBe(first.fingerprint);
    expect(lanCertificate(dir, subject, undefined, storage).fingerprint).toBe(next.fingerprint);
  });
});
