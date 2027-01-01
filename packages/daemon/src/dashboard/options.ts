/**
 * The daemon dashboard's option seam (#2003, docs/adr/0015-daemon-dashboard.md): what a caller
 * gives `startDaemon` to have a daemon serve its dashboard, and the one place that decides
 * whether anything is mounted.
 *
 * Nothing is mounted unless the experimental `daemon-dashboard` flag is on, the caller passed the
 * option, and the option lists a listener by name. No listener is a default. A listener the
 * option lists is checked here, where the mount is resolved, against what the daemon actually
 * opens: its name proves nothing about who can reach it, so `dashboardMount` reads the bind
 * address and the proxy policy and refuses the start when a listed listener cannot be shown to
 * be loopback-only or the tailnet ingress.
 *
 * Static files reach the daemon through `AssetSource`, so `@orrery/daemon` takes them from its
 * caller and depends on no UI package. The routes themselves (sessions, the read facade, static
 * files) are not here; see `routes.ts`.
 */
import { featureEnabled, OrreryError, type FeatureContext } from "@orrery/core";
import { DASHBOARD_MAX_SESSIONS } from "@orrery/protocol";
import { DaemonSecurityError, isLoopbackAddress } from "../auth/transport.js";
import { resolveLan, type DashboardLanMount, type DashboardLanOptions } from "./lan.js";

/** The experimental flag everything about the dashboard is behind (packages/core/src/features.ts). */
export const DASHBOARD_FLAG = "daemon-dashboard";

/** One static file of the dashboard's web bundle. */
export interface DashboardAsset {
  readonly bytes: Uint8Array;
  /** The `Content-Type` to serve it with, such as `text/html; charset=utf-8`. */
  readonly contentType: string;
  /** SHA-256 of `bytes` in lower-case hex, computed when the bundle was built. */
  readonly hash: string;
}

/**
 * Where the dashboard's static files come from. The caller supplies it (the CLI passes the
 * embedded web bundle), so the daemon never reads them from disk and never imports a UI package.
 */
export interface AssetSource {
  /**
   * The file at `path`, relative to the dashboard's root with no leading slash (`index.html`,
   * `assets/app.3f9c2d1a.js`), or `undefined` when the bundle holds none. Synchronous: the bundle
   * is held in memory.
   */
  get(path: string): DashboardAsset | undefined;
}

/**
 * A listener that can carry the dashboard's routes, once the option lists it:
 * - `main`: the daemon's TCP listener (`host` and `port`), and only while it is loopback-only:
 *   bound to a loopback address with no reverse proxy named in `trustedProxies`. The name does
 *   not say that, so `dashboardMount` checks it and refuses the start otherwise.
 * - `tailnet-ingress`: the Unix socket behind `tailscale serve` (`tailnetIngress`, #1644).
 * - `lan`: the local network listener (#2015, `lan.ts`), the dashboard's own TLS listener on one
 *   private address of this machine. It exists only when the option lists it and gives `lan`,
 *   and it carries the dashboard's routes and nothing else.
 */
export type DashboardListener = "main" | "tailnet-ingress" | "lan";

/** Every listener that can carry the dashboard, in a fixed order. None of them is a default. */
export const DASHBOARD_LISTENERS: readonly DashboardListener[] = ["main", "tailnet-ingress", "lan"];

/**
 * What the daemon opens, as `dashboardMount` needs it: the facts that decide who can reach each
 * listener, not the listeners' names.
 */
export interface DashboardBindings {
  /** The main TCP listener: the address it binds and the reverse proxies its policy trusts. */
  readonly main: { readonly host: string; readonly trustedProxies: readonly string[] };
  /** Whether this daemon opens the tailnet ingress socket. */
  readonly tailnetIngress: boolean;
}

/** Limits on browser sessions. Sessions are held in memory, so a restart ends them all. */
export interface DashboardSessionLimits {
  /** A session unused for this long ends. */
  readonly idleMs: number;
  /** A session ends this long after sign-in however it is used. */
  readonly absoluteMs: number;
  /** How many sessions one daemon holds at once. */
  readonly maxSessions: number;
  /** How many event streams one session may hold open. */
  readonly maxStreamsPerSession: number;
  /**
   * How long a sign-in or rpc request may take to send its whole body, from when its route
   * starts reading it (#2016). A slower body gets 408 and its connection closed, so a request
   * that trickles its body (slowloris) cannot hold a sign-in slot, or a socket, past it.
   */
  readonly bodyDeadlineMs: number;
}

/** The limits a daemon uses when the caller names none: 12 hours idle, 7 days in all, 10 seconds for a body. */
export const DASHBOARD_SESSION_LIMITS: DashboardSessionLimits = {
  idleMs: 12 * 60 * 60 * 1000,
  absoluteMs: 7 * 24 * 60 * 60 * 1000,
  maxSessions: 32,
  maxStreamsPerSession: 4,
  bodyDeadlineMs: 10_000,
};

/** `DaemonOptions.dashboard`: serve the dashboard under `/dashboard/`. */
export interface DashboardOptions {
  /** The web bundle's files. */
  assets: AssetSource;
  /**
   * Which listeners carry the dashboard's routes. Left out or empty: none, so nothing is served
   * anywhere. Each listener is an explicit choice of the caller's.
   *
   * `main` is refused (the daemon does not start) unless it is loopback-only; see
   * `DashboardListener`. `tailnet-ingress` listed on a daemon that opens no ingress socket
   * carries nothing.
   */
  listeners?: readonly DashboardListener[] | undefined;
  /** Session limits; a limit left out takes its value from `DASHBOARD_SESSION_LIMITS`. */
  sessions?: Partial<DashboardSessionLimits> | undefined;
  /**
   * The tailnet ingress's own origin, `https://<machine>.<tailnet>.ts.net` (with `:<port>` when
   * serve listens on another port): the tailnet HTTPS name the CLI reads from Tailscale's
   * `CertDomains` before it prints the serve command (#2006). A browser's `Origin` and serve's
   * `X-Forwarded-Host` must match it. Required, as an https origin, when `tailnet-ingress` is
   * listed and open: without it the daemon does not start.
   */
  ingressOrigin?: string | undefined;
  /**
   * The local network listener (#2015): its address, port, names, peer ranges and certificate.
   * Required when `listeners` lists `lan`, and refused when it does not: the listener opens only
   * when both say so. The address, ranges, names and certificate are checked before any port
   * opens (`resolveLan`); anything they refuse refuses the start.
   */
  lan?: DashboardLanOptions | undefined;
}

/** A dashboard that is mounted: the option, resolved against the listeners the daemon opens. */
export interface DashboardMount {
  readonly assets: AssetSource;
  /** The open listeners that carry the routes: listed by the caller and checked. May be empty. */
  readonly listeners: ReadonlySet<DashboardListener>;
  readonly sessions: DashboardSessionLimits;
  /** The tailnet ingress's https origin; set whenever `tailnet-ingress` is in `listeners`. */
  readonly ingressOrigin?: string | undefined;
  /** The local network listener, checked; set whenever `lan` is in `listeners`. */
  readonly lan?: DashboardLanMount | undefined;
}

/** `ingressOrigin` checked: an https origin and nothing more (no path, no credentials). */
function httpsOrigin(given: string | undefined): string {
  let parsed: URL | undefined;
  try {
    parsed = given === undefined ? undefined : new URL(given);
  } catch {
    parsed = undefined;
  }
  if (!parsed || parsed.protocol !== "https:" || parsed.origin !== given)
    throw new DaemonSecurityError(
      "the dashboard on the tailnet ingress needs ingressOrigin: its https origin, the tailnet HTTPS name",
    );
  return given;
}

function sessionLimits(given: Partial<DashboardSessionLimits> = {}): DashboardSessionLimits {
  const limits = { ...DASHBOARD_SESSION_LIMITS };
  for (const key of Object.keys(limits) as (keyof DashboardSessionLimits)[]) {
    const value = given[key];
    if (value === undefined) continue;
    if (!Number.isSafeInteger(value) || value <= 0)
      throw new OrreryError("CONFIG_INVALID", `dashboard session limit ${key} must be a positive whole number`);
    limits[key] = value;
  }
  // The owner lists every session in one answer (#2017), which holds at most this many.
  if (limits.maxSessions > DASHBOARD_MAX_SESSIONS)
    throw new OrreryError(
      "CONFIG_INVALID",
      `dashboard session limit maxSessions must not exceed ${DASHBOARD_MAX_SESSIONS}`,
    );
  if (limits.idleMs > limits.absoluteMs)
    throw new OrreryError("CONFIG_INVALID", "dashboard session limit idleMs must not exceed absoluteMs");
  return limits;
}

/**
 * Why the main listener may not carry the dashboard, or `undefined` when it is loopback-only.
 * Fails closed: both facts must hold, and neither is inferred from the other.
 */
function mainNotLoopbackOnly(main: DashboardBindings["main"]): string | undefined {
  if (!isLoopbackAddress(main.host)) return `it is bound to '${main.host}', which is not a loopback address`;
  if (main.trustedProxies.length) return "a reverse proxy is in front of it (trustedProxies)";
  return undefined;
}

/**
 * The dashboard this daemon mounts, or `undefined` when it mounts none: the `daemon-dashboard`
 * flag is off, or the caller passed no option. With the flag off the option is not read at all,
 * so a daemon behaves exactly as one that was never given it.
 *
 * `bindings` says what this daemon opens. The no-public-listener rule is enforced here, before
 * any listener opens: a listener carries the dashboard only when the option lists it and it is
 * the tailnet ingress or a main listener that is loopback-only. Listing `main` on a daemon bound
 * off loopback, or behind a reverse proxy, throws a `DaemonSecurityError`, so the daemon does not
 * start. The local network listener is a separate, explicit opt-in: listed as `lan` and given
 * its settings in `option.lan`, both, or neither (#2015).
 */
export function dashboardMount(
  option: DashboardOptions | undefined,
  bindings: DashboardBindings,
  context: FeatureContext = {},
): DashboardMount | undefined {
  if (!option || !featureEnabled(DASHBOARD_FLAG, context)) return undefined;
  const wanted = option.listeners ?? [];
  for (const name of wanted)
    if (!DASHBOARD_LISTENERS.includes(name))
      throw new OrreryError("CONFIG_INVALID", `dashboard listener "${String(name)}" is not one the daemon has`);
  const listeners = new Set<DashboardListener>();
  if (wanted.includes("main")) {
    const exposed = mainNotLoopbackOnly(bindings.main);
    if (exposed)
      throw new DaemonSecurityError(
        `the dashboard cannot be served on the main listener: ${exposed}, so it cannot be shown to be loopback-only`,
      );
    listeners.add("main");
  }
  let ingressOrigin: string | undefined;
  if (wanted.includes("tailnet-ingress") && bindings.tailnetIngress) {
    ingressOrigin = httpsOrigin(option.ingressOrigin);
    listeners.add("tailnet-ingress");
  }
  let lan: DashboardLanMount | undefined;
  if (wanted.includes("lan") !== (option.lan !== undefined))
    throw new DaemonSecurityError(
      "the dashboard's local network listener opens only when the listeners name 'lan' and its settings are given, both",
    );
  if (option.lan) {
    lan = resolveLan(option.lan);
    listeners.add("lan");
  }
  return {
    assets: option.assets,
    listeners,
    sessions: sessionLimits(option.sessions),
    ...(ingressOrigin ? { ingressOrigin } : {}),
    ...(lan ? { lan } : {}),
  };
}
