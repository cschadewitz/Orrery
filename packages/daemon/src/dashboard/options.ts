/**
 * The daemon dashboard's option seam (#2003, docs/adr/0015-daemon-dashboard.md): what a caller
 * gives `startDaemon` to have a daemon serve its dashboard, and the one place that decides
 * whether anything is mounted.
 *
 * Nothing is mounted unless the incubating `daemon-dashboard` flag is on and the caller passed
 * the option. Static files reach the daemon through `AssetSource`, so `@orrery/daemon` takes
 * them from its caller and depends on no UI package. The routes themselves (sessions, the read
 * facade, static files) are not here; see `routes.ts`.
 */
import { featureEnabled, OrreryError, type FeatureContext } from "@orrery/core";

/** The incubating flag everything about the dashboard is behind (packages/core/src/features.ts). */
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
 * A listener that can carry the dashboard's routes:
 * - `main`: the daemon's TCP listener (`host` and `port`). Loopback, unless the owner put a
 *   reverse proxy in front of it (`trustedProxies`).
 * - `tailnet-ingress`: the Unix socket behind `tailscale serve` (`tailnetIngress`, #1644).
 */
export type DashboardListener = "main" | "tailnet-ingress";

/** Every listener that can carry the dashboard, in a fixed order. */
export const DASHBOARD_LISTENERS: readonly DashboardListener[] = ["main", "tailnet-ingress"];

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
}

/** The limits a daemon uses when the caller names none: 12 hours idle, 7 days in all. */
export const DASHBOARD_SESSION_LIMITS: DashboardSessionLimits = {
  idleMs: 12 * 60 * 60 * 1000,
  absoluteMs: 7 * 24 * 60 * 60 * 1000,
  maxSessions: 32,
  maxStreamsPerSession: 4,
};

/** `DaemonOptions.dashboard`: serve the dashboard under `/dashboard/`. */
export interface DashboardOptions {
  /** The web bundle's files. */
  assets: AssetSource;
  /**
   * Which listeners carry the dashboard's routes. Left out: every listener this daemon opens.
   * A listener named here that the daemon does not open carries nothing.
   */
  listeners?: readonly DashboardListener[] | undefined;
  /** Session limits; a limit left out takes its value from `DASHBOARD_SESSION_LIMITS`. */
  sessions?: Partial<DashboardSessionLimits> | undefined;
}

/** A dashboard that is mounted: the option, resolved against the listeners the daemon opens. */
export interface DashboardMount {
  readonly assets: AssetSource;
  /** The open listeners that carry the routes. May be empty. */
  readonly listeners: ReadonlySet<DashboardListener>;
  readonly sessions: DashboardSessionLimits;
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
  if (limits.idleMs > limits.absoluteMs)
    throw new OrreryError("CONFIG_INVALID", "dashboard session limit idleMs must not exceed absoluteMs");
  return limits;
}

/**
 * The dashboard this daemon mounts, or `undefined` when it mounts none: the `daemon-dashboard`
 * flag is off, or the caller passed no option. With the flag off the option is not read at all,
 * so a daemon behaves exactly as one that was never given it.
 *
 * `open` names the listeners this daemon opens.
 */
export function dashboardMount(
  option: DashboardOptions | undefined,
  open: readonly DashboardListener[],
  context: FeatureContext = {},
): DashboardMount | undefined {
  if (!option || !featureEnabled(DASHBOARD_FLAG, context)) return undefined;
  const wanted = option.listeners ?? DASHBOARD_LISTENERS;
  for (const name of wanted)
    if (!DASHBOARD_LISTENERS.includes(name))
      throw new OrreryError("CONFIG_INVALID", `dashboard listener "${String(name)}" is not one the daemon has`);
  return {
    assets: option.assets,
    listeners: new Set(DASHBOARD_LISTENERS.filter((name) => wanted.includes(name) && open.includes(name))),
    sessions: sessionLimits(option.sessions),
  };
}
