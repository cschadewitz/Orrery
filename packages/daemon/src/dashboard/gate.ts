/**
 * The dashboard's own gate (#2006): the checks a dashboard route adds to its listener's
 * `TransportGate`, which has already run (`admitTransport`) by the time any of these do.
 *
 * In order, for every route:
 *
 * 1. **The listener's rules** were the transport gate's: on `main` the loopback `Host`, no
 *    forwarding headers from an undeclared proxy (so `Tailscale-Funnel-Request` too), no
 *    credential in the URL; on the tailnet ingress https, no Funnel, the app capability, no
 *    credential in the URL; on the local network listener (#2015) a peer in its ranges, nothing
 *    relayed, a `Host` it answers to, no credential in the URL. `listenerHost` adds the ingress's `Host` rule, which the transport
 *    gate cannot apply because `tailscale serve` sends `Host: localhost` to a Unix socket backend:
 *    the name the browser asked for arrives as `X-Forwarded-Host`, and it must be the tailnet
 *    HTTPS name the dashboard was configured with.
 * 2. **Cross-site protection** (`crossSite`) on every request that is not a static file: an
 *    `Origin` equal to the listener's own origin (required on every non-GET, checked when sent on
 *    a GET, since a browser sends none on a same-origin GET), `Sec-Fetch-Site: same-origin` when
 *    the browser sends it, the custom header `X-Orrery-Dashboard: 1`, and a JSON content type on
 *    every non-GET. A cross-site form can set none of the last two, and a cross-site `fetch` that
 *    sets them is preflighted, which the dashboard never answers with CORS headers.
 * 3. **The session** (routes.ts): the cookie, the session it names, and the credential re-read.
 *
 * No response from the dashboard ever carries an `Access-Control-*` header. The policy headers
 * themselves (CSP and the rest) are `DASHBOARD_HEADERS` in `headers.ts` (#2008).
 */
import type { IncomingMessage, ServerResponse } from "node:http";
import { authError, type AuthFailureCode } from "../auth/errors.js";
import { DASHBOARD_HEADERS } from "./headers.js";
import type { DashboardListener } from "./options.js";

/** The custom header every dashboard API request carries, and its one value. */
export const DASHBOARD_HEADER = "x-orrery-dashboard";

/** The session cookie on an https listener: host-only, Secure, never sent cross-site. */
export const SECURE_COOKIE = "__Host-orrery-dash";
/**
 * The session cookie on the plain-HTTP loopback listener: the same, without the `__Host-` prefix
 * and `Secure`, because not every browser stores a Secure cookie from `http://localhost`.
 */
export const LOOPBACK_COOKIE = "orrery-dash";

/**
 * The pre-session cookie of approve-in-app sign-in (#2018), named apart from the session cookie
 * so neither is ever taken for the other: it names a waiting request, never a session.
 */
export const SECURE_PENDING_COOKIE = "__Host-orrery-dash-pending";
export const LOOPBACK_PENDING_COOKIE = "orrery-dash-pending";

/** Whether the listener is served over https, so its cookie can be `Secure` and `__Host-`. */
export function secureListener(listener: DashboardListener): boolean {
  return listener !== "main";
}

export function cookieName(listener: DashboardListener): string {
  return secureListener(listener) ? SECURE_COOKIE : LOOPBACK_COOKIE;
}

/** The `Set-Cookie` value for a session on `listener`, living `maxAgeSeconds`. */
export function sessionCookie(listener: DashboardListener, value: string, maxAgeSeconds: number): string {
  return [
    `${cookieName(listener)}=${value}`,
    ...(secureListener(listener) ? ["Secure"] : []),
    "HttpOnly",
    "SameSite=Strict",
    "Path=/",
    `Max-Age=${Math.max(0, Math.floor(maxAgeSeconds))}`,
  ].join("; ");
}

/** The `Set-Cookie` value that clears the session cookie on `listener`. */
export function clearedCookie(listener: DashboardListener): string {
  return sessionCookie(listener, "", 0);
}

export function pendingCookieName(listener: DashboardListener): string {
  return secureListener(listener) ? SECURE_PENDING_COOKIE : LOOPBACK_PENDING_COOKIE;
}

/** The `Set-Cookie` value for a waiting sign-in request on `listener` (#2018), with the session cookie's attributes. */
export function pendingCookie(listener: DashboardListener, value: string, maxAgeSeconds: number): string {
  return [
    `${pendingCookieName(listener)}=${value}`,
    ...(secureListener(listener) ? ["Secure"] : []),
    "HttpOnly",
    "SameSite=Strict",
    "Path=/",
    `Max-Age=${Math.max(0, Math.floor(maxAgeSeconds))}`,
  ].join("; ");
}

/** The `Set-Cookie` value that clears the pre-session cookie on `listener`. */
export function clearedPendingCookie(listener: DashboardListener): string {
  return pendingCookie(listener, "", 0);
}

/** The pre-session cookie's value on `listener`, read under the same rule as the session cookie's. */
export function pendingCookieValue(req: IncomingMessage, listener: DashboardListener): string | undefined {
  return namedCookie(req, pendingCookieName(listener));
}

/**
 * The session cookie's value on `listener`, or `undefined`. Only this listener's own cookie name
 * is read. Two cookies of that name (one planted by a sibling host) make the request carry none.
 */
export function cookieValue(req: IncomingMessage, listener: DashboardListener): string | undefined {
  return namedCookie(req, cookieName(listener));
}

/** The one cookie called `name`; none when there are two. */
function namedCookie(req: IncomingMessage, name: string): string | undefined {
  const raw = req.headers.cookie;
  if (raw === undefined) return undefined;
  const found: string[] = [];
  for (const part of raw.split(";")) {
    const eq = part.indexOf("=");
    if (eq < 0) continue;
    if (part.slice(0, eq).trim() === name) found.push(part.slice(eq + 1).trim());
  }
  return found.length === 1 ? found[0] : undefined;
}

function header(req: IncomingMessage, name: string): string | undefined {
  const value = req.headers[name];
  return Array.isArray(value) ? value.join(",") : value;
}

/** The listener's own origin, as a browser on it would send `Origin`. */
export function listenerOrigin(
  req: IncomingMessage,
  listener: DashboardListener,
  ingressOrigin: string | undefined,
): string | undefined {
  if (listener === "tailnet-ingress") return ingressOrigin;
  const host = header(req, "host")?.trim().toLowerCase();
  // The local network listener (#2015) is https, and its transport gate has already held `Host`
  // to the bound address or a configured name, with the listener's port.
  if (listener === "lan") return host ? `https://${host}` : undefined;
  // `main` carries the dashboard only on a loopback bind with no proxy, and the transport gate
  // has already held `Host` to a loopback name: the origin is that name over plain HTTP.
  return host ? `http://${host}` : undefined;
}

/** A refusal one of these checks made: the reason is for the audit log only. */
export interface GateRefusal {
  status: 401 | 403;
  code: AuthFailureCode;
  reason: string;
}

/**
 * The listener's `Host` rule that the transport gate leaves to the dashboard: on the tailnet
 * ingress the name the browser used (`X-Forwarded-Host`, which `tailscale serve` writes) must be
 * the configured tailnet HTTPS name. On `main` and on the local network listener (#2015) the
 * transport gate already applied it.
 */
export function listenerHost(
  req: IncomingMessage,
  listener: DashboardListener,
  ingressOrigin: string | undefined,
): GateRefusal | undefined {
  if (listener !== "tailnet-ingress") return undefined;
  if (!ingressOrigin) return { status: 403, code: "AUTH_FORBIDDEN", reason: "dashboard-no-ingress-origin" };
  const forwardedHost = header(req, "x-forwarded-host")?.trim().toLowerCase();
  if (forwardedHost !== new URL(ingressOrigin).host)
    return { status: 403, code: "AUTH_FORBIDDEN", reason: "dashboard-host" };
  return undefined;
}

/** Cross-site protection for a data request (rule 2 in the file comment). */
export function crossSite(
  req: IncomingMessage,
  listener: DashboardListener,
  ingressOrigin: string | undefined,
): GateRefusal | undefined {
  const forbid = (reason: string): GateRefusal => ({ status: 403, code: "AUTH_FORBIDDEN", reason });
  const read = req.method === "GET" || req.method === "HEAD";
  const own = listenerOrigin(req, listener, ingressOrigin);
  const origin = header(req, "origin");
  if (origin === undefined ? !read : origin !== own) return forbid("dashboard-origin");
  const site = header(req, "sec-fetch-site");
  if (site !== undefined && site !== "same-origin") return forbid("dashboard-fetch-site");
  if (header(req, DASHBOARD_HEADER) !== "1") return forbid("dashboard-header");
  if (!read) {
    const type = (header(req, "content-type") ?? "").split(";")[0]!.trim().toLowerCase();
    if (type !== "application/json") return forbid("dashboard-content-type");
  }
  return undefined;
}

/**
 * Answer a dashboard data request with JSON and `DASHBOARD_HEADERS` (`headers.ts`, the same
 * policy headers every response under `/dashboard/` carries, `Cache-Control: no-store`).
 */
export function sendDashboardJson(
  res: ServerResponse,
  status: number,
  body: unknown,
  headers: Record<string, string | string[]> = {},
): void {
  res.writeHead(status, { ...DASHBOARD_HEADERS, "content-type": "application/json", ...headers });
  res.end(JSON.stringify(body));
}

/** Answer a refusal: the protocol's error envelope, the same one `/rpc` sends. */
export function sendRefusal(
  res: ServerResponse,
  refusal: { status: GateRefusal["status"] | 429; code: AuthFailureCode },
  headers: Record<string, string | string[]> = {},
): void {
  sendDashboardJson(
    res,
    refusal.status,
    { kind: "response", id: 0, ok: false, error: authError(refusal.code) },
    headers,
  );
}
