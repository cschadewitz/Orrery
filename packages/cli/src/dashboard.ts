/**
 * `orrery serve --dashboard` (#2010): what `orrery serve` gives `startDaemon` for the daemon
 * dashboard, the addresses it prints, and the status file `orrery dashboard status` reads.
 *
 * Nothing is served unless the owner passes `--dashboard`, and `--dashboard` is refused unless
 * the incubating `daemon-dashboard` flag is on and the daemon authenticates by credential (never
 * with `--unauthenticated-loopback`). With it, the routes are mounted on:
 *
 * - the main listener, which must be loopback-only: bound to a loopback address with no
 *   `--trusted-proxy`. Anything else is refused here, before the daemon starts, and again by the
 *   daemon itself (`dashboardMount`).
 * - the `--tailnet-ingress` listener, when one is open. Its browser origin is
 *   `https://<CertDomains[0]>`, the tailnet HTTPS name `tailscale status --json` lists; without
 *   one the start is refused, because no browser origin could be checked.
 * - the local network listener (#2015), only with `--dashboard-lan <address>:<port>` beside
 *   `--dashboard`: its own TLS listener on one private address of this machine, dashboard routes
 *   only. `--dashboard-name`, `--dashboard-allow`, `--dashboard-tls-cert` and
 *   `--dashboard-tls-key` refine it and are refused without it. With no certificate named, the
 *   daemon's own is made, or reused, in the auth directory, and its fingerprint printed. These are
 *   start-up flags and never workspace configuration, so `config.set` cannot open the listener.
 *
 * The web bundle is the one embedded in `@orrery/dashboard/embedded`. A build that did not build
 * `packages/dashboard` has no embedded module; the source is then empty, and the daemon answers
 * 503 under `/dashboard/` and serves everything else as usual. The daemon bundle always carries
 * the module (packages/app/scripts/build-daemon.js refuses to build without it).
 */
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { featureEnabled, OrreryError, type FeatureContext } from "@orrery/core";
import {
  DASHBOARD_FLAG,
  DASHBOARD_LISTENERS,
  isLoopbackAddress,
  lanCertificate,
  parseLanBind,
  resolveLanBinding,
  type AssetSource,
  type DashboardLanPlatform,
  type DashboardListener,
  type LanKeyStorage,
  type DashboardOptions,
} from "@orrery/daemon";
import type { TailnetIngressRequest } from "./commands/tailnet-ingress.js";

/** An asset source with no files: the daemon answers 503 for every static path. */
export const NO_WEB_BUNDLE: AssetSource = { get: () => undefined };

/** The embedded web bundle, or `NO_WEB_BUNDLE` when this build has none. */
export async function embeddedWebBundle(
  load: () => Promise<{ assets: AssetSource }> = () => import("@orrery/dashboard/embedded"),
): Promise<AssetSource> {
  try {
    const { assets } = await load();
    return assets;
  } catch {
    return NO_WEB_BUNDLE;
  }
}

/** What `--dashboard` resolved to before the daemon starts. */
export interface DashboardServe {
  option: DashboardOptions;
  /** The tailnet HTTPS name the ingress answers on, when the ingress carries the dashboard. */
  certDomain?: string | undefined;
  /**
   * When `--dashboard-lan` was given: whether its certificate is the daemon's own (made or reused
   * in the auth directory) rather than the owner's files, and, when it is, whether it was kept on
   * file or made in memory for this start only (Windows, where its key's privacy cannot be
   * checked). The daemon reports the fingerprint.
   */
  lan?: { generated: boolean; inMemory?: boolean | undefined } | undefined;
}

/** The flags that refine `--dashboard-lan`, refused without it. */
const LAN_FLAGS = ["dashboard-name", "dashboard-allow", "dashboard-tls-cert", "dashboard-tls-key"] as const;

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
}

/**
 * `DashboardOptions.lan` from the flags, or `undefined` without `--dashboard-lan`. The address,
 * names and ranges are checked first (`resolveLanBinding`), so a bind the daemon would refuse
 * makes and reads no certificate.
 */
function lanOption(
  flags: Record<string, unknown>,
  authDir: string | undefined,
  platform: DashboardLanPlatform | undefined,
  keyStorage: LanKeyStorage | undefined,
): { option: NonNullable<DashboardOptions["lan"]>; generated: boolean; inMemory: boolean } | undefined {
  const bind = flags["dashboard-lan"];
  if (typeof bind !== "string") return undefined;
  const { address, port } = parseLanBind(bind);
  const names = strings(flags["dashboard-name"]);
  const allow = strings(flags["dashboard-allow"]);
  const binding = resolveLanBinding({ address, port, names, allow, platform });
  const certFile = flags["dashboard-tls-cert"];
  const keyFile = flags["dashboard-tls-key"];
  if ((typeof certFile === "string") !== (typeof keyFile === "string"))
    throw new OrreryError("CONFIG_INVALID", "--dashboard-tls-cert and --dashboard-tls-key go together");
  let tls: { cert: string; key: string };
  let inMemory = false;
  const generated = typeof certFile !== "string";
  if (typeof certFile === "string" && typeof keyFile === "string") {
    tls = { cert: readFileSync(certFile, "utf8"), key: readFileSync(keyFile, "utf8") };
  } else {
    if (!authDir)
      throw new OrreryError("CONFIG_INVALID", "--dashboard-lan needs token authentication and its auth directory");
    const made = lanCertificate(authDir, { addresses: [binding.address], names: binding.names }, undefined, keyStorage);
    tls = made;
    inMemory = made.kept === "memory";
  }
  const option = {
    address,
    port,
    names,
    allow,
    tls: { cert: tls.cert, key: tls.key },
    ...(platform ? { platform } : {}),
  };
  return { option, generated, inMemory };
}

/**
 * `DaemonOptions.dashboard` for `orrery serve`, or `undefined` without `--dashboard`. Throws,
 * naming what is missing, when `--dashboard` cannot be honoured; it never narrows silently.
 */
export async function serveDashboardOption(
  flags: Record<string, unknown>,
  tailnet: TailnetIngressRequest | undefined,
  context: FeatureContext = {},
  load?: () => Promise<{ assets: AssetSource }>,
  lan: {
    authDir?: string | undefined;
    platform?: DashboardLanPlatform | undefined;
    /** Tests only: how the daemon's own key is kept private, instead of this machine's. */
    keyStorage?: LanKeyStorage | undefined;
  } = {},
): Promise<DashboardServe | undefined> {
  for (const flag of LAN_FLAGS)
    if (flags[flag] !== undefined && flags["dashboard-lan"] === undefined)
      throw new OrreryError("CONFIG_INVALID", `--${flag} refines --dashboard-lan, which was not given`);
  if (flags["dashboard-lan"] !== undefined && !flags.dashboard)
    throw new OrreryError("CONFIG_INVALID", "--dashboard-lan serves the dashboard, so it needs --dashboard too");
  if (!flags.dashboard) return undefined;
  if (!featureEnabled(DASHBOARD_FLAG, context))
    throw new OrreryError(
      "CONFIG_INVALID",
      `--dashboard needs the incubating '${DASHBOARD_FLAG}' flag: set ORRERY_INCUBATING=${DASHBOARD_FLAG}`,
    );
  if (flags["unauthenticated-loopback"])
    throw new OrreryError(
      "CONFIG_INVALID",
      "--dashboard signs browsers in with a credential, so it needs token authentication, not --unauthenticated-loopback",
    );
  const host = typeof flags.host === "string" ? flags.host : "127.0.0.1";
  const proxies = flags["trusted-proxy"];
  if (!isLoopbackAddress(host) || (Array.isArray(proxies) && proxies.length))
    throw new OrreryError(
      "CONFIG_INVALID",
      "--dashboard is served on the loopback listener and the tailnet ingress only: drop --host off loopback and --trusted-proxy, or reach the dashboard through --tailnet-ingress",
    );
  const listeners: DashboardListener[] = ["main"];
  let certDomain: string | undefined;
  if (tailnet) {
    if (!tailnet.certDomain)
      throw new OrreryError(
        "CONFIG_INVALID",
        "--dashboard with --tailnet-ingress needs the tailnet's HTTPS name, and this tailnet lists no HTTPS certificate domain yet; turn on MagicDNS and HTTPS certificates, then start serve again",
      );
    certDomain = tailnet.certDomain;
    listeners.push("tailnet-ingress");
  }
  // Checked last, after every refusal above: a certificate is made only for a start that can go on.
  const local = lanOption(flags, lan.authDir, lan.platform, lan.keyStorage);
  if (local) listeners.push("lan");
  return {
    option: {
      assets: await embeddedWebBundle(load),
      listeners,
      ...(certDomain ? { ingressOrigin: `https://${certDomain}` } : {}),
      ...(local ? { lan: local.option } : {}),
    },
    ...(certDomain ? { certDomain } : {}),
    ...(local ? { lan: { generated: local.generated, inMemory: local.inMemory } } : {}),
  };
}

/** One listener carrying the dashboard, and where a browser opens it. */
export interface DashboardAddress {
  listener: DashboardListener;
  url: string;
  /** The SHA-256 fingerprint of the certificate the listener serves (the local network one). */
  fingerprint?: string | undefined;
}

/**
 * The dashboard's addresses on a daemon listening on `mainUrl` (`http://127.0.0.1:6722`), with
 * the local network listener's when the daemon opened one (`DaemonHandle.dashboardLan`).
 */
export function dashboardAddresses(
  mainUrl: string,
  serve: DashboardServe,
  lan?: { url: string; fingerprint: string },
): DashboardAddress[] {
  return [
    { listener: "main", url: `${mainUrl.replace(/\/$/, "")}/dashboard/` },
    ...(serve.certDomain
      ? [{ listener: "tailnet-ingress" as const, url: `https://${serve.certDomain}/dashboard/` }]
      : []),
    ...(lan ? [{ listener: "lan" as const, url: lan.url, fingerprint: lan.fingerprint }] : []),
  ];
}

/**
 * What `serve --dashboard` prints after the addresses. It names the least credential that signs
 * in (`viewer`), and `dashboard` only for the host panel: that preset's token is an ordinary
 * bearer credential with viewer rights over every run plus host telemetry, on any daemon API.
 */
export const DASHBOARD_SIGN_IN_HINTS: readonly string[] = [
  "dashboard: sign in with a viewer credential: 'orrery auth issue <name> --preset viewer'",
  "dashboard: '--preset dashboard' adds host telemetry for the host panel; its token is a bearer credential on every daemon API, not only the dashboard",
];

/**
 * The status file `serve --dashboard` writes beside the credentials (`auth/`, mode 0700) and
 * removes when it stops: which process serves the dashboard, and where. It holds no credential.
 */
export const DASHBOARD_STATUS_FILE = "dashboard.json";

export interface DashboardStatusRecord {
  version: 1;
  pid: number;
  startedAt: string;
  /** The main listener's URL, where `dashboard status` asks the daemon for its role. */
  daemonUrl: string;
  listeners: DashboardAddress[];
}

/** A status record as written, or `undefined` for anything else. */
function statusRecord(value: unknown): DashboardStatusRecord | undefined {
  if (!value || typeof value !== "object") return undefined;
  const r = value as Record<string, unknown>;
  if (r.version !== 1 || !Number.isSafeInteger(r.pid) || (r.pid as number) <= 0) return undefined;
  if (typeof r.startedAt !== "string" || typeof r.daemonUrl !== "string" || !Array.isArray(r.listeners))
    return undefined;
  const listeners: DashboardAddress[] = [];
  for (const entry of r.listeners as unknown[]) {
    const e = entry as Record<string, unknown> | null;
    if (!e || typeof e.url !== "string" || !(DASHBOARD_LISTENERS as readonly unknown[]).includes(e.listener))
      return undefined;
    if (e.fingerprint !== undefined && typeof e.fingerprint !== "string") return undefined;
    listeners.push({
      listener: e.listener as DashboardListener,
      url: e.url,
      ...(typeof e.fingerprint === "string" ? { fingerprint: e.fingerprint } : {}),
    });
  }
  return { version: 1, pid: r.pid as number, startedAt: r.startedAt, daemonUrl: r.daemonUrl, listeners };
}

export function writeDashboardStatus(authDir: string, record: Omit<DashboardStatusRecord, "version">): () => void {
  const file = join(authDir, DASHBOARD_STATUS_FILE);
  writeFileSync(file, `${JSON.stringify({ version: 1, ...record }, null, 2)}\n`, { mode: 0o600 });
  return () => {
    try {
      // Only this process's own record: a later serve may have replaced it.
      if (readDashboardStatus(authDir)?.pid === record.pid) rmSync(file, { force: true });
    } catch {
      // Best effort: `dashboard status` also checks that the process is alive.
    }
  };
}

export function readDashboardStatus(authDir: string): DashboardStatusRecord | undefined {
  try {
    return statusRecord(JSON.parse(readFileSync(join(authDir, DASHBOARD_STATUS_FILE), "utf8")));
  } catch {
    return undefined;
  }
}

/** Whether a process with `pid` is running (one owned by another user counts). */
export function processAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}
