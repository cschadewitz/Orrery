/**
 * The dashboard's local network listener (#2015, the design's "The local network listener"): a
 * listener of its own, opened only when the owner asks for it at start-up
 * (`orrery serve --dashboard --dashboard-lan <address>:<port>`), that terminates TLS itself and
 * serves the dashboard's routes and nothing else.
 *
 * Everything here is decided before any port opens, and every doubt refuses the start with a
 * `DaemonSecurityError`:
 *
 * - **One private address of this machine.** The bind address must be in `10.0.0.0/8`,
 *   `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `fc00::/7` or `fe80::/10`, and an
 *   interface of this machine must hold it. `0.0.0.0`, `::`, a public address, loopback and the
 *   tailnet's `100.64.0.0/10` (whose route is the ingress) are refused. A link-local IPv6
 *   address needs its zone (`%en0`, `%12`), which must name the interface that holds it.
 * - **Peers.** By default only the bound interface's own subnet, from its netmask. `allow`
 *   widens that with more private ranges, never with a public or tailnet one. The interface's
 *   subnet obeys the same rule (`lanRangeRefusal`): when the OS reports one wider than a single
 *   private range, or one that shares addresses with the tailnet, the start is refused.
 * - **Host.** The bound address or a configured name, with the listener's port. The browser's
 *   `Origin` must then be `https://` and that same host.
 * - **TLS always**, 1.2 or later, with a certificate and key that match.
 *
 * Interfaces are read through `DashboardLanPlatform`, so the address and netmask parsing is
 * tested against what Linux, macOS and Windows report without a real interface of each kind.
 */
import { X509Certificate, createPrivateKey } from "node:crypto";
import { BlockList, isIP } from "node:net";
import { networkInterfaces, type NetworkInterfaceInfo } from "node:os";
import type { Server } from "node:net";
import { OrreryError } from "@orrery/core";
import { DaemonSecurityError } from "../auth/transport.js";

/** What the listener needs of the machine; `NODE_LAN_PLATFORM` outside tests. */
export interface DashboardLanPlatform {
  /** `os.networkInterfaces()`, or what a test says a machine reports. */
  networkInterfaces(): Record<string, readonly NetworkInterfaceInfo[] | undefined>;
  /**
   * Open `server` on `host` (an address, with its zone for a link-local IPv6 one) and `port`.
   * Only tests replace it, to listen on loopback while the rules above see a private address.
   */
  listen(server: Server, host: string, port: number, ready: () => void): void;
}

export const NODE_LAN_PLATFORM: DashboardLanPlatform = {
  networkInterfaces: () => networkInterfaces(),
  listen: (server, host, port, ready) => void server.listen(port, host, ready),
};

/** `DashboardOptions.lan`: the local network listener, as the owner asked for it at start-up. */
export interface DashboardLanOptions {
  /** The address to bind: an IPv4 address, or an IPv6 one (with `%zone` when link-local). */
  address: string;
  /** The port; `0` lets the system choose (tests). */
  port: number;
  /** Names a browser may use for this listener (`orrery.lan`), besides the bound address. */
  names?: readonly string[] | undefined;
  /** More private ranges (CIDR) whose peers may connect, besides the interface's own subnet. */
  allow?: readonly string[] | undefined;
  /** The certificate chain and private key, PEM. Their pair is checked before the start. */
  tls: { cert: string; key: string };
  /** The machine's interfaces and how to listen; left out, the real ones. */
  platform?: DashboardLanPlatform | undefined;
}

/** The local network listener, resolved: what `startDaemon` opens and the gate holds it to. */
export interface DashboardLanMount {
  /** The bound address without its zone, as it appears in a URL host (IPv6 in brackets). */
  readonly address: string;
  /** What `listen` is given: the address with its zone, for a link-local IPv6 one. */
  readonly bindHost: string;
  readonly family: "ipv4" | "ipv6";
  /** The port asked for; `0` until `startDaemon` has listened, then the one bound. */
  port: number;
  /** The configured names, lower-case. */
  readonly names: readonly string[];
  /** The ranges a peer must be in, as CIDR text, for the docs and `dashboard status`. */
  readonly peers: readonly string[];
  readonly tls: { readonly cert: string; readonly key: string };
  /** SHA-256 of the certificate the listener serves, `AB:CD:…`, as a browser shows it. */
  readonly fingerprint: string;
  readonly platform: DashboardLanPlatform;
  /** Whether a peer address may connect. */
  readonly peerAllowed: (address: string | undefined) => boolean;
}

interface Range {
  readonly network: string;
  readonly prefix: number;
  readonly family: "ipv4" | "ipv6";
}

/** The ranges a bind address, and any peer range, must be in. */
export const LAN_PRIVATE_RANGES: readonly Range[] = [
  { network: "10.0.0.0", prefix: 8, family: "ipv4" },
  { network: "172.16.0.0", prefix: 12, family: "ipv4" },
  { network: "192.168.0.0", prefix: 16, family: "ipv4" },
  { network: "169.254.0.0", prefix: 16, family: "ipv4" },
  { network: "fc00::", prefix: 7, family: "ipv6" },
  { network: "fe80::", prefix: 10, family: "ipv6" },
];

/** The tailnet's addresses: private, but their route is the ingress, never this listener. */
const TAILNET_RANGES: readonly Range[] = [
  { network: "100.64.0.0", prefix: 10, family: "ipv4" },
  { network: "fd7a:115c:a1e0::", prefix: 48, family: "ipv6" },
];

/** One DNS name: labels of letters, digits and inner hyphens, not all digits at the end. */
const HOST_NAME = /^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)*[a-z](?:[a-z0-9-]{0,61}[a-z0-9])?$/;

function blockOf(ranges: readonly Range[]): BlockList {
  const list = new BlockList();
  for (const r of ranges) list.addSubnet(r.network, r.prefix, r.family);
  return list;
}

const PRIVATE = blockOf(LAN_PRIVATE_RANGES);
const TAILNET = blockOf(TAILNET_RANGES);

/** `::ffff:a.b.c.d` as `a.b.c.d`, the zone dropped, brackets dropped. */
export function plainAddress(address: string): string {
  const bare = address.replace(/^\[|\]$/g, "").replace(/%.*$/, "");
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/i.exec(bare);
  return (mapped ? mapped[1]! : bare).toLowerCase();
}

function familyOf(address: string): "ipv4" | "ipv6" | undefined {
  const v = isIP(address);
  return v === 4 ? "ipv4" : v === 6 ? "ipv6" : undefined;
}

/**
 * Why `address` may not be the local network listener's, or `undefined` when it is a private
 * address of the right kind. Says nothing about whether this machine holds it.
 */
export function lanAddressRefusal(address: string): string | undefined {
  const plain = plainAddress(address);
  const family = familyOf(plain);
  if (!family) return `'${address}' is not an IP address`;
  if (plain === "0.0.0.0" || plain === "::") return `'${address}' is every address, not one`;
  if (TAILNET.check(plain, family))
    return `'${address}' is a tailnet address; the tailnet reaches the dashboard through --tailnet-ingress`;
  if (!PRIVATE.check(plain, family))
    return `'${address}' is not in a private range (10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, fc00::/7, fe80::/10)`;
  return undefined;
}

/** `bytes` with every bit past the first `prefix` cleared. */
function masked(bytes: Uint8Array, prefix: number): Uint8Array {
  return bytes.map((byte, i) => {
    const keep = Math.max(0, Math.min(8, prefix - i * 8));
    return byte & ((0xff << (8 - keep)) & 0xff);
  });
}

/** The network a range names, host bits cleared: `169.254.77.2/24` reads `169.254.77.0`. */
export function rangeNetwork(range: Range): string {
  const bytes = masked(addressBytes(range.network), range.prefix);
  if (range.family === "ipv4") return [...bytes].join(".");
  const groups: string[] = [];
  for (let i = 0; i < 16; i += 2) groups.push(((bytes[i]! << 8) | bytes[i + 1]!).toString(16));
  // The canonical text form (RFC 5952): what the URL parser writes for an IPv6 host.
  return new URL(`http://[${groups.join(":")}]/`).hostname.replace(/^\[|\]$/g, "");
}

/** Whether `outer` holds every address of `inner` (same family). */
function holds(outer: Range, inner: Range): boolean {
  if (outer.family !== inner.family || outer.prefix > inner.prefix) return false;
  const a = masked(addressBytes(outer.network), outer.prefix);
  const b = masked(addressBytes(inner.network), outer.prefix);
  return a.every((byte, i) => byte === b[i]);
}

/**
 * Why the range `network/prefix` may not admit peers, or `undefined` when it lies wholly inside
 * one private range and shares no address with the tailnet. One rule for the `--dashboard-allow`
 * ranges and the subnet an interface reports, so a broad netmask (`/0`, a `/8` past
 * `172.16.0.0/12`, a ULA `/8` over the tailnet's `fd7a:115c:a1e0::/48`) widens nothing.
 */
export function lanRangeRefusal(range: Range): string | undefined {
  const text = `${range.network}/${range.prefix}`;
  if (TAILNET_RANGES.some((t) => holds(t, range) || holds(range, t)))
    return `'${text}' shares addresses with the tailnet's ${TAILNET_RANGES.filter((t) => t.family === range.family)
      .map((t) => `${t.network}/${t.prefix}`)
      .join(", ")}; the tailnet reaches the dashboard through --tailnet-ingress`;
  if (!LAN_PRIVATE_RANGES.some((r) => holds(r, range)))
    return `'${text}' is not inside one private range (10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, fc00::/7, fe80::/10)`;
  return undefined;
}

/** A CIDR's text checked: a private range that is no wider than the private range it is in. */
export function parseLanRange(text: string): Range {
  const m = /^([^/]+)\/(\d{1,3})$/.exec(text.trim());
  const address = m ? plainAddress(m[1]!) : "";
  const family = familyOf(address);
  const prefix = m ? Number(m[2]) : NaN;
  if (!m || !family || prefix > (family === "ipv4" ? 32 : 128))
    throw new DaemonSecurityError(`dashboard peer range '${text}' is not a CIDR range such as 192.168.1.0/24`);
  const range: Range = { network: address, prefix, family };
  const refusal = lanAddressRefusal(address) ?? lanRangeRefusal(range);
  if (refusal) throw new DaemonSecurityError(`dashboard peer range '${text}' is refused: ${refusal}`);
  return range;
}

/** Leading one bits of a netmask (`255.255.255.0`, `ffff:ffff:ffff:ffff::`), or `undefined`. */
export function prefixOfNetmask(netmask: string): number | undefined {
  const family = familyOf(netmask);
  if (!family) return undefined;
  const bytes = addressBytes(netmask);
  let bits = 0;
  let ended = false;
  for (const byte of bytes)
    for (let i = 7; i >= 0; i--) {
      const one = (byte >> i) & 1;
      if (one && ended) return undefined;
      if (one) bits++;
      else ended = true;
    }
  return bits;
}

/** The 4 or 16 bytes of an IP address (no zone). */
export function addressBytes(address: string): Uint8Array {
  const plain = address.replace(/%.*$/, "");
  if (isIP(plain) === 4) return Uint8Array.from(plain.split(".").map(Number));
  if (isIP(plain) !== 6) throw new Error(`'${address}' is not an IP address`);
  // An embedded IPv4 tail (`::ffff:192.168.1.20`) becomes its two hex groups.
  const text = plain.replace(/(\d+)\.(\d+)\.(\d+)\.(\d+)$/, (_, a: string, b: string, c: string, d: string) =>
    [(Number(a) << 8) | Number(b), (Number(c) << 8) | Number(d)].map((g) => g.toString(16)).join(":"),
  );
  const [head = "", rest] = text.split("::") as [string, string | undefined];
  const parse = (part: string) => (part ? part.split(":").map((h) => parseInt(h, 16)) : []);
  const front = parse(head);
  const back = rest === undefined ? [] : parse(rest);
  const all = [...front, ...new Array<number>(8 - front.length - back.length).fill(0), ...back];
  const out = new Uint8Array(16);
  all.forEach((g, i) => {
    out[i * 2] = (g >> 8) & 0xff;
    out[i * 2 + 1] = g & 0xff;
  });
  return out;
}

/** A Node `family` as reported on any release (a string, or a number on Node 18.0 to 18.3). */
function interfaceFamily(info: NetworkInterfaceInfo): "ipv4" | "ipv6" | undefined {
  const f = info.family as unknown;
  if (f === "IPv4" || f === 4) return "ipv4";
  if (f === "IPv6" || f === 6) return "ipv6";
  return undefined;
}

/** `<address>:<port>` or `[<ipv6>]:<port>`, as `--dashboard-lan` takes it. */
export function parseLanBind(text: string): { address: string; port: number } {
  const m = /^\[([^\]]+)\]:(\d{1,5})$/.exec(text) ?? /^([^:[\]]+):(\d{1,5})$/.exec(text);
  const port = m ? Number(m[2]) : NaN;
  if (!m || !Number.isSafeInteger(port) || port < 1 || port > 65_535)
    throw new OrreryError(
      "CONFIG_INVALID",
      `--dashboard-lan takes <address>:<port>, such as 192.168.1.20:6723 or [fd00::20]:6723, not '${text}'`,
    );
  return { address: m[1]!, port };
}

/** The interface of this machine that holds `address`, with its subnet. */
function holder(
  address: string,
  zone: string | undefined,
  family: "ipv4" | "ipv6",
  platform: DashboardLanPlatform,
): { name: string; prefix: number } | undefined {
  for (const [name, entries] of Object.entries(platform.networkInterfaces())) {
    for (const info of entries ?? []) {
      if (info.internal || interfaceFamily(info) !== family) continue;
      if (plainAddress(info.address) !== address) continue;
      if (zone !== undefined) {
        const scope = "scopeid" in info ? String(info.scopeid) : undefined;
        if (zone !== name && zone !== scope) continue;
      }
      const fromCidr = info.cidr ? Number(info.cidr.split("/")[1]) : undefined;
      const prefix = Number.isSafeInteger(fromCidr) ? fromCidr : prefixOfNetmask(info.netmask);
      if (prefix === undefined) continue;
      return { name, prefix };
    }
  }
  return undefined;
}

/** The certificate and key checked as a pair, and the certificate's fingerprint. */
function checkedTls(tls: DashboardLanOptions["tls"] | undefined): { fingerprint: string } {
  if (!tls || typeof tls.cert !== "string" || typeof tls.key !== "string")
    throw new DaemonSecurityError("the dashboard's local network listener needs a TLS certificate and key");
  let cert: X509Certificate;
  try {
    cert = new X509Certificate(tls.cert);
  } catch {
    throw new DaemonSecurityError("the dashboard's local network certificate is not a PEM certificate");
  }
  let matches: boolean;
  try {
    matches = cert.checkPrivateKey(createPrivateKey(tls.key));
  } catch {
    throw new DaemonSecurityError("the dashboard's local network key is not a PEM private key");
  }
  if (!matches)
    throw new DaemonSecurityError("the dashboard's local network certificate and key do not match each other");
  return { fingerprint: cert.fingerprint256 };
}

/** `DashboardLanMount` without its certificate: what `resolveLanBinding` checks. */
export type DashboardLanBinding = Omit<DashboardLanMount, "tls" | "fingerprint">;

/**
 * The local network listener `option` asks for, checked against this machine. Throws a
 * `DaemonSecurityError` for every bind, range, name or certificate the rules above refuse, so
 * `dashboardMount` refuses the start before a port opens.
 */
export function resolveLan(option: DashboardLanOptions): DashboardLanMount {
  const binding = resolveLanBinding(option);
  const { fingerprint } = checkedTls(option.tls);
  return Object.assign(binding, { tls: { cert: option.tls.cert, key: option.tls.key }, fingerprint });
}

/**
 * Everything `resolveLan` checks but the certificate: the address, its interface, the port, the
 * names and the peer ranges. The CLI asks this before it makes or reads a certificate, so a bind
 * that will be refused writes nothing.
 */
export function resolveLanBinding(option: Omit<DashboardLanOptions, "tls">): DashboardLanBinding {
  const platform = option.platform ?? NODE_LAN_PLATFORM;
  const raw = option.address.replace(/^\[|\]$/g, "");
  const zone = /%(.+)$/.exec(raw)?.[1];
  const address = plainAddress(raw);
  const family = familyOf(address);
  const refusal = lanAddressRefusal(raw);
  if (refusal || !family)
    throw new DaemonSecurityError(`the dashboard's local network listener cannot bind it: ${refusal ?? "no address"}`);
  const linkLocal6 = family === "ipv6" && blockOf([LAN_PRIVATE_RANGES[5]!]).check(address, "ipv6");
  if (linkLocal6 && zone === undefined)
    throw new DaemonSecurityError(
      `'${option.address}' is a link-local IPv6 address: give its zone too, such as [${address}%en0]:<port>`,
    );
  if (!Number.isSafeInteger(option.port) || option.port < 0 || option.port > 65_535)
    throw new DaemonSecurityError(`'${String(option.port)}' is not a port`);
  const held = holder(address, zone, family, platform);
  if (!held)
    throw new DaemonSecurityError(
      `the dashboard's local network listener cannot bind '${option.address}': no interface of this machine holds it`,
    );
  const names: string[] = [];
  for (const given of option.names ?? []) {
    const name = given.trim().toLowerCase().replace(/\.$/, "");
    if (!HOST_NAME.test(name) || name === "localhost" || name.endsWith(".localhost"))
      throw new DaemonSecurityError(`dashboard name '${given}' is not a host name this listener can answer to`);
    if (!names.includes(name)) names.push(name);
  }
  // The interface's subnet is held to the same rule as an `allow` range: a netmask the OS reports
  // wider than one private range, or over the tailnet, refuses the start rather than admit it.
  const own: Range = { network: address, prefix: held.prefix, family };
  const ownRefusal = lanRangeRefusal(own);
  if (ownRefusal)
    throw new DaemonSecurityError(
      `the dashboard's local network listener cannot take its peers from interface '${held.name}': ${ownRefusal}. Give the interface a narrower netmask, or bind an address on another interface`,
    );
  const ranges = [own, ...(option.allow ?? []).map(parseLanRange)];
  const peers = blockOf(ranges);
  return {
    address: family === "ipv6" ? `[${address}]` : address,
    bindHost: zone === undefined ? address : `${address}%${zone}`,
    family,
    port: option.port,
    names,
    // As networks, not as the address that named them: the interface's own range is its subnet.
    peers: ranges.map((r) => `${rangeNetwork(r)}/${r.prefix}`),
    platform,
    peerAllowed: (peer) => {
      if (peer === undefined) return false;
      const plain = plainAddress(peer);
      const f = familyOf(plain);
      return f !== undefined && peers.check(plain, f);
    },
  };
}

/**
 * The hosts a browser may name for `lan` in `Host`: the address and each name, with the port
 * (and without it as well when the port is 443, which a browser leaves out).
 */
export function lanHosts(lan: DashboardLanMount): ReadonlySet<string> {
  const hosts = new Set<string>();
  for (const name of [lan.address, ...lan.names]) {
    hosts.add(`${name}:${lan.port}`);
    if (lan.port === 443) hosts.add(name);
  }
  return hosts;
}

/** The listener's URL for a browser: its first name, or its address. */
export function lanUrl(lan: DashboardLanMount): string {
  const host = lan.names[0] ?? lan.address;
  return `https://${host}${lan.port === 443 ? "" : `:${lan.port}`}/dashboard/`;
}
