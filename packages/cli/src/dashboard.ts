/**
 * What `orrery serve` gives `startDaemon` for the daemon dashboard (#2008): the web bundle
 * embedded in `@orrery/dashboard/embedded` as the `AssetSource`, and the listeners the caller
 * chose. With the incubating `daemon-dashboard` flag off nothing is read and nothing is passed.
 *
 * The listeners come from `ORRERY_DASHBOARD_LISTENERS` (`main`, `tailnet-ingress`, or both,
 * separated by commas) until `orrery serve --dashboard` replaces it (#2010). Unset or empty, the
 * dashboard is mounted nowhere: no listener is a default. The daemon still checks each listed
 * listener against what it opens (`dashboardMount`) and refuses to start on a `main` that is not
 * loopback-only. The static files are served on `main` only for now: listed, `tailnet-ingress`
 * answers 404 under `/dashboard/` until the route adopts #2053's configured ingress-origin rule.
 *
 * A build that did not build `packages/dashboard` has no embedded module; the source is then
 * empty, and the daemon answers 503 under `/dashboard/` and serves everything else as usual.
 * The daemon bundle always carries the module (packages/app/scripts/build-daemon.js refuses to
 * build without it).
 */
import { featureEnabled, OrreryError, type FeatureContext } from "@orrery/core";
import {
  DASHBOARD_FLAG,
  DASHBOARD_LISTENERS,
  type AssetSource,
  type DashboardListener,
  type DashboardOptions,
} from "@orrery/daemon";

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

/** The listeners `ORRERY_DASHBOARD_LISTENERS` names; an unknown name is refused. */
export function dashboardListeners(value: string | undefined): DashboardListener[] {
  const names = (value ?? "")
    .split(",")
    .map((part) => part.trim())
    .filter(Boolean);
  for (const name of names)
    if (!(DASHBOARD_LISTENERS as readonly string[]).includes(name))
      throw new OrreryError(
        "CONFIG_INVALID",
        `ORRERY_DASHBOARD_LISTENERS names "${name}"; the dashboard can be served on ${DASHBOARD_LISTENERS.join(" or ")}`,
      );
  return [...new Set(names)] as DashboardListener[];
}

/** `DaemonOptions.dashboard` for `orrery serve`, or `undefined` with the flag off. */
export async function serveDashboardOption(
  context: FeatureContext = {},
  load?: () => Promise<{ assets: AssetSource }>,
): Promise<DashboardOptions | undefined> {
  if (!featureEnabled(DASHBOARD_FLAG, context)) return undefined;
  const env = context.env ?? process.env;
  const listeners = dashboardListeners(env.ORRERY_DASHBOARD_LISTENERS);
  return { assets: await embeddedWebBundle(load), listeners };
}
