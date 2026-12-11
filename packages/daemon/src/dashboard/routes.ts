/**
 * The dashboard's route table (#2003): where a request for a path under `/dashboard/` goes on a
 * listener that carries the dashboard. `handlerFor` in `server.ts` asks it before its own 404,
 * and only after the listener's `TransportGate` admitted the request.
 *
 * The table holds the static files (#2008, `static.ts`): the web bundle's shell and assets, for
 * every path under `/dashboard/` except `/dashboard/api/`. Sessions and the read facade's routes
 * arrive with #2006; until then a path under `/dashboard/api/` that the gate admits falls through
 * to the daemon's ordinary 404. Every response under `/dashboard/` carries `DASHBOARD_HEADERS`
 * (`headers.ts`), which `handlerFor` sets before the gate runs.
 *
 * What every route slice owes, and what this file holds it to:
 *
 * 1. **The listener's ingress restrictions stay in force.** A route never sees a request the
 *    gate refused: `DashboardRequest.ingress` is the gate's admission (`admitTransport`: the
 *    trusted-proxy, peer and loopback `Host` rules on the main listener, the https, Funnel and
 *    app capability rules on the tailnet ingress, no forwarding headers from an undeclared
 *    proxy, no credential in the URL), and `routeDashboard` throws without one. A route may add
 *    to these rules. It must not answer ahead of them, re-admit what they refused, or be
 *    registered anywhere but in `ROUTES`.
 * 2. **Each route adds its own cookie and `Origin` checks.** The gate decides no caller and does
 *    not look at `Origin` for a dashboard path, so admission by the gate is not authorization. A
 *    route states its own check as `guard`, which runs before `handle` on every request the
 *    route claims: the session cookie where the route needs a caller, and an `Origin` equal to
 *    the listener's own on every request that is not a plain read. A route with no `guard`
 *    cannot be registered: the type requires one and `routeDashboard` refuses to run one without.
 */
import type { IncomingMessage, ServerResponse } from "node:http";
import type { TransportAdmission } from "../auth/transport.js";
import type { DashboardListener, DashboardMount } from "./options.js";
import { STATIC_ROUTE } from "./static.js";

/** One request for a path under `/dashboard/`, on a listener that carries the dashboard. */
export interface DashboardRequest {
  readonly mount: DashboardMount;
  /** The listener it arrived on. Its rules differ per listener, so a route must know. */
  readonly listener: DashboardListener;
  /**
   * The listener's gate admitted this request (rule 1 above). It names no principal: who the
   * caller is remains the route's `guard` to decide.
   */
  readonly ingress: Extract<TransportAdmission, { ok: true }>;
  /** The request path without its query string. */
  readonly path: string;
  readonly req: IncomingMessage;
  readonly res: ServerResponse;
}

/** One route of the dashboard. */
export interface DashboardRoute {
  /** Whether the request is this route's, by method and path. It answers nothing. */
  readonly matches: (request: DashboardRequest) => boolean;
  /**
   * The route's own check of the caller (rule 2 above), run before `handle`: its session cookie
   * and `Origin` rules. Answers `true` to let the request through; otherwise it has refused the
   * request and answered it, and `handle` does not run.
   */
  readonly guard: (request: DashboardRequest) => boolean | Promise<boolean>;
  /** Answer the request. Runs only for a request the gate admitted and `guard` let through. */
  readonly handle: (request: DashboardRequest) => void | Promise<void>;
}

/** Tried in order; the first that `matches` takes the request. */
const ROUTES: readonly DashboardRoute[] = [STATIC_ROUTE];

/** Whether `path` (no query string) belongs to the dashboard. */
export function isDashboardPath(path: string): boolean {
  return path === "/dashboard" || path.startsWith("/dashboard/");
}

/**
 * Give `request` to `routes` under the two rules above. `false` means no route claimed it and
 * the caller still owes a reply. Throws, before any route runs, on a request the gate did not
 * admit and on a route without a guard: both are faults in the caller, not requests to answer.
 */
export async function runDashboardRoutes(
  routes: readonly DashboardRoute[],
  request: DashboardRequest,
): Promise<boolean> {
  if ((request.ingress as { ok?: unknown } | undefined)?.ok !== true)
    throw new Error("a dashboard route was offered a request its listener's gate did not admit");
  for (const route of routes)
    if (typeof route.guard !== "function") throw new Error("a dashboard route has no guard of its own");
  for (const route of routes) {
    if (!route.matches(request)) continue;
    if (await route.guard(request)) await route.handle(request);
    return true;
  }
  return false;
}

/** Give `request` to the dashboard's routes. `false`: none claimed it; the caller owes a reply. */
export function routeDashboard(request: DashboardRequest): Promise<boolean> {
  return runDashboardRoutes(ROUTES, request);
}
