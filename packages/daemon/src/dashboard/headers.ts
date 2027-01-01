/**
 * The headers on every response under `/dashboard/` (#2008, the design's "Response headers"):
 * the strict Content-Security-Policy and the headers that keep the page out of other origins.
 * `handlerFor` sets them on a dashboard path before the listener's gate runs, so a refusal, a
 * 404 and a 503 carry them as a page does; a route may only add to them or narrow
 * `Cache-Control` for what it serves.
 *
 * The policy allows script, style, fonts and fetches from the page's own origin only, no inline
 * script or style, no `eval`, no framing, no `<base>`, and forms only back to itself. The web
 * bundle's build (packages/dashboard/scripts/embed.js) refuses output this policy would block.
 */
import type { ServerResponse } from "node:http";

/** The dashboard's Content-Security-Policy. */
export const DASHBOARD_CSP = [
  "default-src 'none'",
  "script-src 'self'",
  "style-src 'self'",
  "font-src 'self'",
  "img-src 'self' data:",
  "connect-src 'self'",
  "frame-ancestors 'none'",
  "base-uri 'none'",
  "form-action 'self'",
].join("; ");

/**
 * The page's policy while it can show the files of a run (#2547): audio and video from its own
 * origin too. Pictures it could always load from there. What a file itself is sent with is
 * `FILE_CSP` (`file-route.ts`).
 */
export const DASHBOARD_CSP_WITH_FILES = `${DASHBOARD_CSP}; media-src 'self'`;

/**
 * Every response under `/dashboard/` carries these. `Cache-Control: no-store` is the default: a
 * route that serves an immutable, content-hashed file replaces it for that response. No
 * `Access-Control-Allow-*` header is ever among them.
 */
export const DASHBOARD_HEADERS: Readonly<Record<string, string>> = Object.freeze({
  "content-security-policy": DASHBOARD_CSP,
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
  "cross-origin-opener-policy": "same-origin",
  "cross-origin-resource-policy": "same-origin",
  "x-frame-options": "DENY",
  "cache-control": "no-store",
});

/** Put `DASHBOARD_HEADERS` on `res`, ahead of whatever answers it. */
export function setDashboardHeaders(res: ServerResponse): void {
  for (const [name, value] of Object.entries(DASHBOARD_HEADERS)) res.setHeader(name, value);
}
