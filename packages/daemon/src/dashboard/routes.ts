/**
 * The dashboard's route table (#2003): where a request for a path under `/dashboard/` goes on a
 * listener that carries the dashboard. `handlerFor` in `server.ts` asks it before its own 404.
 *
 * The table is empty: this is the seam only. Sessions and the read facade's routes arrive with
 * #2006, static files with #2008. Until then every path under `/dashboard/` falls through to
 * the daemon's ordinary 404, whether or not a dashboard is mounted.
 */
import type { IncomingMessage, ServerResponse } from "node:http";
import type { DashboardListener, DashboardMount } from "./options.js";

/** One request for a path under `/dashboard/`, on a listener that carries the dashboard. */
export interface DashboardRequest {
  readonly mount: DashboardMount;
  /** The listener it arrived on. Its rules differ per listener, so a route must know. */
  readonly listener: DashboardListener;
  /** The request path without its query string. */
  readonly path: string;
  readonly req: IncomingMessage;
  readonly res: ServerResponse;
}

/** Answers `true` once it has answered the request, `false` to leave it to the next route. */
export type DashboardRoute = (request: DashboardRequest) => boolean | Promise<boolean>;

/** Tried in order. */
const ROUTES: readonly DashboardRoute[] = [];

/** Whether `path` (no query string) belongs to the dashboard. */
export function isDashboardPath(path: string): boolean {
  return path === "/dashboard" || path.startsWith("/dashboard/");
}

/** Give `request` to the routes. `false` means none answered and the caller still owes a reply. */
export async function routeDashboard(request: DashboardRequest): Promise<boolean> {
  for (const route of ROUTES) if (await route(request)) return true;
  return false;
}
