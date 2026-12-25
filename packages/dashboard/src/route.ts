/**
 * Where the page is (#2009): a path under `/dashboard/`, read from and written to the history.
 * The daemon answers every navigation path under `/dashboard/` with the same shell, so a link
 * opened in a new tab lands on the same screen. Every href is built from constants and from the
 * eight statuses, with one exception: a run's page, `/dashboard/runs/<id>`, carries the run's id
 * percent-encoded as one path segment under that fixed prefix (`encodeURIComponent`), so it is
 * always a same-origin path under `/dashboard/runs/`. No scheme, host, query or further segment
 * can come from the id, and a path that does not decode to one id of at most `ID_LENGTH`
 * characters is not a run's page. An id of dots alone (`.`, `..`, …) is neither built nor read:
 * `encodeURIComponent` leaves dots as they are, and a browser resolves `.` and `..` segments (also
 * spelled `%2E`) instead of keeping them, so such a path would land on another screen. A run with
 * such an id is shown without a link.
 *
 * On a hub (#2013) the page also has the Fleet screen, `/dashboard/fleet`, and one daemon's rows
 * under `/dashboard/daemons/<member>/`: `runs`, `runs/<run>`, `attention` and `agents`. A member's
 * id is the second value from the daemon that goes in a URL, held to the same rules as a run's:
 * one percent-encoded segment under a fixed prefix, one to `ID_LENGTH` characters, never dots
 * alone (plain or `%2E`). A member whose id cannot be a path is shown without a link. Nothing
 * else from the daemon is ever put in the page's own URL. The address of a run's file, which is not
 * a page, is built in `file-bytes.ts`.
 */
import { useEffect, useState } from "react";
import { RUN_STATUSES, type RunStatus } from "@orrery/design";
import { ID_LENGTH } from "./contract.js";

/** `daemon`: the hub's member whose rows these are; absent, the daemon the page is on. */
export type Route =
  | { readonly screen: "overview" }
  | { readonly screen: "fleet" }
  | { readonly screen: "runs"; readonly status?: RunStatus; readonly daemon?: string }
  | { readonly screen: "run"; readonly runId: string; readonly daemon?: string }
  | { readonly screen: "attention"; readonly daemon?: string }
  | { readonly screen: "agents"; readonly daemon?: string };

export const BASE = "/dashboard/";
const RUN_PREFIX = "runs/";
const DAEMON_PREFIX = "daemons/";

/** Whether `id` (a run's or a member's) can be one path segment: one to `ID_LENGTH` characters, not dots alone. */
export function routableId(id: string): boolean {
  return id.length > 0 && id.length <= ID_LENGTH && !/^\.+$/.test(id);
}
/** Whether `id` can be a run's page. */
export const routableRunId = routableId;

/** The id one path segment names, or `undefined`: decoded, and `routableId`. */
function idOf(segment: string | undefined): string | undefined {
  if (!segment) return undefined;
  try {
    const id = decodeURIComponent(segment);
    return routableId(id) ? id : undefined;
  } catch {
    return undefined;
  }
}

const OVERVIEW: Route = { screen: "overview" };

/** A screen of this daemon's (`daemon` absent) or of member `daemon`'s, from its path after the base. */
function screenOf(path: string, search: string, daemon: string | undefined): Route {
  const on = daemon === undefined ? {} : { daemon };
  if (path.startsWith(RUN_PREFIX)) {
    const rest = path.slice(RUN_PREFIX.length);
    const runId = rest.includes("/") ? undefined : idOf(rest);
    return runId === undefined ? OVERVIEW : { screen: "run", runId, ...on };
  }
  switch (path) {
    case "runs": {
      const status = new URLSearchParams(search).get("status");
      return (RUN_STATUSES as readonly string[]).includes(status ?? "")
        ? { screen: "runs", status: status as RunStatus, ...on }
        : { screen: "runs", ...on };
    }
    case "attention":
    case "agents":
      return { screen: path, ...on };
    case "fleet":
      return daemon === undefined ? { screen: "fleet" } : OVERVIEW;
    default:
      // The root, and any path the dashboard does not have.
      return OVERVIEW;
  }
}

export function parseRoute(pathname: string, search: string): Route {
  const path = pathname.startsWith(BASE) ? pathname.slice(BASE.length).replace(/\/$/, "") : undefined;
  if (path === undefined) return OVERVIEW;
  if (!path.startsWith(DAEMON_PREFIX)) return screenOf(path, search, undefined);
  const rest = path.slice(DAEMON_PREFIX.length);
  const slash = rest.indexOf("/");
  const daemon = slash < 0 ? undefined : idOf(rest.slice(0, slash));
  if (daemon === undefined) return OVERVIEW;
  const screen = screenOf(rest.slice(slash + 1), search, daemon);
  // Only the row screens are a member's: its overview is on the Fleet screen.
  return "daemon" in screen ? screen : OVERVIEW;
}

/** A route that is always a path: none of its parts comes from the daemon. */
type Plain =
  | { readonly screen: "overview" }
  | { readonly screen: "fleet" }
  | { readonly screen: "runs"; readonly status?: RunStatus; readonly daemon?: undefined }
  | { readonly screen: "attention" | "agents"; readonly daemon?: undefined };

/** The path of `route`. A run or member whose id is not `routableId` has none: `undefined`. */
export function href(route: Plain): string;
export function href(route: Route): string | undefined;
export function href(route: Route | Plain): string | undefined {
  let base = BASE;
  if ("daemon" in route && route.daemon !== undefined) {
    if (!routableId(route.daemon)) return undefined;
    base = `${BASE}${DAEMON_PREFIX}${encodeURIComponent(route.daemon)}/`;
  }
  switch (route.screen) {
    case "overview":
      return BASE;
    case "fleet":
      return `${BASE}fleet`;
    case "runs":
      return route.status ? `${base}runs?status=${route.status}` : `${base}runs`;
    case "run":
      return routableId(route.runId) ? `${base}${RUN_PREFIX}${encodeURIComponent(route.runId)}` : undefined;
    default:
      return `${base}${route.screen}`;
  }
}

/** Go to `to` without a reload. The fixture mode's `?case=` stays with the page. */
export function navigate(to: string, replace = false): void {
  const cases = new URLSearchParams(location.search).getAll("case");
  const url = new URL(to, location.origin);
  for (const id of cases) url.searchParams.append("case", id);
  history[replace ? "replaceState" : "pushState"](null, "", `${url.pathname}${url.search}`);
  dispatchEvent(new PopStateEvent("popstate"));
}

/** The current route, kept in step with the history. */
export function useRoute(): Route {
  const read = () => parseRoute(location.pathname, location.search);
  const [route, setRoute] = useState(read);
  useEffect(() => {
    const update = () => setRoute(read());
    addEventListener("popstate", update);
    return () => removeEventListener("popstate", update);
  }, []);
  return route;
}
