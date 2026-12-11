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
 * such an id is shown without a link. Nothing else from the daemon is ever put in a URL.
 */
import { useEffect, useState } from "react";
import { RUN_STATUSES, type RunStatus } from "@orrery/design";
import { ID_LENGTH } from "./contract.js";

export type Route =
  | { readonly screen: "overview" }
  | { readonly screen: "runs"; readonly status?: RunStatus }
  | { readonly screen: "run"; readonly runId: string }
  | { readonly screen: "attention" }
  | { readonly screen: "agents" };

export const BASE = "/dashboard/";
const RUN_PREFIX = "runs/";

/** Whether `id` can be a run's page: one to `ID_LENGTH` characters, and not dots alone. */
export function routableRunId(id: string): boolean {
  return id.length > 0 && id.length <= ID_LENGTH && !/^\.+$/.test(id);
}

/** The run id a `runs/<segment>` path names, or `undefined`. */
function runIdOf(path: string): string | undefined {
  const segment = path.slice(RUN_PREFIX.length);
  if (!segment || segment.includes("/")) return undefined;
  try {
    const id = decodeURIComponent(segment);
    return routableRunId(id) ? id : undefined;
  } catch {
    return undefined;
  }
}

export function parseRoute(pathname: string, search: string): Route {
  const path = pathname.startsWith(BASE) ? pathname.slice(BASE.length).replace(/\/$/, "") : undefined;
  if (path?.startsWith(RUN_PREFIX)) {
    const runId = runIdOf(path);
    return runId === undefined ? { screen: "overview" } : { screen: "run", runId };
  }
  switch (path) {
    case "runs": {
      const status = new URLSearchParams(search).get("status");
      return (RUN_STATUSES as readonly string[]).includes(status ?? "")
        ? { screen: "runs", status: status as RunStatus }
        : { screen: "runs" };
    }
    case "attention":
    case "agents":
      return { screen: path };
    default:
      // The root, and any path the dashboard does not have.
      return { screen: "overview" };
  }
}

/** The path of `route`. A run whose id is not `routableRunId` has none: `undefined`. */
export function href(route: Exclude<Route, { screen: "run" }>): string;
export function href(route: Route): string | undefined;
export function href(route: Route): string | undefined {
  switch (route.screen) {
    case "overview":
      return BASE;
    case "runs":
      return route.status ? `${BASE}runs?status=${route.status}` : `${BASE}runs`;
    case "run":
      return routableRunId(route.runId) ? `${BASE}${RUN_PREFIX}${encodeURIComponent(route.runId)}` : undefined;
    default:
      return `${BASE}${route.screen}`;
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
