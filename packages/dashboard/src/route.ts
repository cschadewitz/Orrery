/**
 * Where the page is (#2009): a path under `/dashboard/`, read from and written to the history.
 * The daemon answers every navigation path under `/dashboard/` with the same shell, so a link
 * opened in a new tab lands on the same screen. Every href is built from constants and from the
 * eight statuses, never from daemon data.
 */
import { useEffect, useState } from "react";
import { RUN_STATUSES, type RunStatus } from "@orrery/design";

export type Route =
  | { readonly screen: "overview" }
  | { readonly screen: "runs"; readonly status?: RunStatus }
  | { readonly screen: "attention" }
  | { readonly screen: "agents" };

export const BASE = "/dashboard/";

export function parseRoute(pathname: string, search: string): Route {
  const path = pathname.startsWith(BASE) ? pathname.slice(BASE.length).replace(/\/$/, "") : undefined;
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

export function href(route: Route): string {
  switch (route.screen) {
    case "overview":
      return BASE;
    case "runs":
      return route.status ? `${BASE}runs?status=${route.status}` : `${BASE}runs`;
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
