/**
 * The dashboard's static files (#2008): the web bundle's shell and its content-hashed assets,
 * taken only from the mount's `AssetSource` (the CLI passes the bundle embedded in its own
 * module), never from the file system.
 *
 * What a path under `/dashboard/` answers:
 * - `/dashboard` redirects to `/dashboard/`.
 * - `/dashboard/`, `/dashboard/index.html` and any navigation path (segments with no `.` in the
 *   last one, such as `/dashboard/runs/abc`) answer the shell, `Cache-Control: no-store`.
 * - `/dashboard/assets/<file>` answers that file when the bundle holds it, `Cache-Control: public,
 *   max-age=31536000, immutable`; its name carries its content hash, so it never changes.
 * - Any other path that names a file the bundle holds answers it with `no-cache`; anything else,
 *   404.
 * - A path with a percent sign, a backslash, an empty, `.` or `..` segment, or any character
 *   outside `A-Z a-z 0-9 . _ - /` answers 404 before the source is asked: there is no decoding
 *   and no normalising to get wrong.
 * - With no bundle at all (a source build that did not build `packages/dashboard`), every path
 *   answers 503 saying so; the rest of the daemon is unaffected.
 * - `/dashboard/api/` is not this route's: the session and data routes own it (#2006).
 *
 * The route's own guard (routes.ts rule 2): the files hold no data and need no session, so there
 * is no cookie to check, but a browser may fetch them only for this page. It refuses, with 403,
 * a request whose `Origin` is not the listener's own and a subresource request that
 * `Sec-Fetch-Site` marks as coming from another site; a top-level navigation from another site
 * may still open the shell. Only `GET` and `HEAD` are answered; any other method gets 405.
 *
 * The listener's own origin is the one the session routes use (#2006, `listenerOrigin` in
 * `gate.ts`), never the backend `Host` alone:
 * - On `main`, which `dashboardMount` lets carry the dashboard only while it is loopback-only
 *   (the transport gate holds `Host` to a loopback name there), it is `http://` and that `Host`.
 * - On the `tailnet-ingress` listener, `tailscale serve` sends the Unix socket backend
 *   `Host: localhost`, so `Host` says nothing about the browser. The origin there is the
 *   configured `ingressOrigin`, the tailnet HTTPS name the CLI read from Tailscale's
 *   `CertDomains`, and first the name serve forwards as `X-Forwarded-Host` must be that same name
 *   (`listenerHost`), or the request gets 403 before the bundle is asked for anything. The
 *   transport gate has already refused Funnel requests and anything not forwarded as https.
 */
import type { DashboardRequest, DashboardRoute } from "./routes.js";
import { DASHBOARD_CSP_WITH_FILES, setDashboardHeaders } from "./headers.js";
import { listenerHost, listenerOrigin } from "./gate.js";

const PREFIX = "/dashboard/";
const API = "/dashboard/api";
const IMMUTABLE = "public, max-age=31536000, immutable";
const SAFE_PATH = /^[A-Za-z0-9._/-]*$/;

/** Where `path` (under `/dashboard/`, no query) leads, before the asset source is asked. */
export type StaticTarget =
  | { readonly kind: "redirect" }
  | { readonly kind: "shell" }
  | { readonly kind: "file"; readonly file: string; readonly immutable: boolean }
  | { readonly kind: "not-found" };

/** Whether `path` is the session and data routes' (#2006) rather than this route's. */
function isApiPath(path: string): boolean {
  return path === API || path.startsWith(`${API}/`);
}

/** Classify `path` by its text alone. Anything unusual is `not-found`. */
export function staticTarget(path: string): StaticTarget {
  if (path === "/dashboard") return { kind: "redirect" };
  if (!path.startsWith(PREFIX)) return { kind: "not-found" };
  const rest = path.slice(PREFIX.length);
  if (!SAFE_PATH.test(rest)) return { kind: "not-found" };
  if (rest === "" || rest === "index.html") return { kind: "shell" };
  const segments = rest.split("/");
  // One trailing slash is a navigation path's; an empty segment anywhere else is not a path.
  if (segments.at(-1) === "" && segments.length > 1) segments.pop();
  if (segments.some((segment) => segment === "" || segment === "." || segment === "..")) return { kind: "not-found" };
  const last = segments.at(-1) ?? "";
  if (segments[0] === "assets") {
    if (segments.length < 2 || rest.endsWith("/")) return { kind: "not-found" };
    return { kind: "file", file: segments.join("/"), immutable: true };
  }
  if (last.includes("."))
    return rest.endsWith("/") ? { kind: "not-found" } : { kind: "file", file: rest, immutable: false };
  return { kind: "shell" };
}

/**
 * This listener's own origin, as a browser on the page would send it: on `main` (loopback-only
 * whenever it carries the dashboard) `http://` and its `Host`; on the tailnet ingress the
 * configured `ingressOrigin`, never the backend `Host`; on the local network listener (#2015)
 * `https://` and its `Host`, which its transport gate held to the bound address or a configured
 * name (`listenerOrigin` in `gate.ts`, the session routes' own rule).
 */
function ownOrigin(request: DashboardRequest): string | undefined {
  return listenerOrigin(request.req, request.listener, request.mount.ingressOrigin);
}

function header(request: DashboardRequest, name: string): string | undefined {
  const value = request.req.headers[name];
  return Array.isArray(value) ? value.join(",") : value;
}

function plain(request: DashboardRequest, status: number, text: string, extra: Record<string, string> = {}): void {
  const { req, res } = request;
  req.resume();
  setDashboardHeaders(res);
  const body = Buffer.from(`${text}\n`, "utf8");
  res.writeHead(status, {
    "content-type": "text/plain; charset=utf-8",
    "content-length": String(body.length),
    ...extra,
  });
  res.end(req.method === "HEAD" ? undefined : body);
}

/**
 * The static route's guard: methods, `Origin` and `Sec-Fetch-Site`. `true` lets the request
 * through; otherwise it has answered it.
 */
export function guardStatic(request: DashboardRequest): boolean {
  // On the tailnet ingress, the name the browser asked for must be the configured tailnet HTTPS
  // name before anything else is looked at (`listenerHost`; nothing to check on `main`).
  if (listenerHost(request.req, request.listener, request.mount.ingressOrigin)) {
    plain(request, 403, "Forbidden.");
    return false;
  }
  const method = request.req.method;
  if (method !== "GET" && method !== "HEAD") {
    plain(request, 405, "Method not allowed.", { allow: "GET, HEAD" });
    return false;
  }
  const origin = header(request, "origin");
  const own = ownOrigin(request);
  if (origin !== undefined && (own === undefined || origin !== own)) {
    plain(request, 403, "Forbidden.");
    return false;
  }
  const site = header(request, "sec-fetch-site");
  if (site !== undefined && site !== "same-origin" && site !== "none") {
    // Another site may link to the page, but may not load its files or frame it.
    const navigation =
      header(request, "sec-fetch-mode") === "navigate" && header(request, "sec-fetch-dest") === "document";
    if (!navigation || staticTarget(request.path).kind === "file") {
      plain(request, 403, "Forbidden.");
      return false;
    }
  }
  return true;
}

/** Answer a request the gate admitted and `guardStatic` let through. */
export function serveStatic(request: DashboardRequest): void {
  const { req, res, mount } = request;
  const target = staticTarget(request.path);
  if (target.kind === "redirect") {
    plain(request, 308, "See /dashboard/.", { location: PREFIX });
    return;
  }
  const shell = mount.assets.get("index.html");
  if (!shell) {
    plain(
      request,
      503,
      "The dashboard's web bundle is not part of this build. Build it with `pnpm run build`, which embeds packages/dashboard.",
    );
    return;
  }
  if (target.kind === "not-found") {
    plain(request, 404, "Not found.");
    return;
  }
  const asset = target.kind === "shell" ? shell : mount.assets.get(target.file);
  if (!asset) {
    plain(request, 404, "Not found.");
    return;
  }
  req.resume();
  setDashboardHeaders(res);
  res.writeHead(200, {
    "content-type": asset.contentType,
    "content-length": String(asset.bytes.byteLength),
    "cache-control": target.kind === "shell" ? "no-store" : target.immutable ? IMMUTABLE : "no-cache",
    ...(target.kind === "file" ? { etag: `"${asset.hash}"` } : {}),
    ...(target.kind === "shell" && request.runtime.files
      ? { "content-security-policy": DASHBOARD_CSP_WITH_FILES }
      : {}),
  });
  res.end(req.method === "HEAD" ? undefined : asset.bytes);
}

/** The route: every path under `/dashboard/` that is not the API's. */
export const STATIC_ROUTE: DashboardRoute = {
  matches: (request) => !isApiPath(request.path),
  guard: guardStatic,
  handle: serveStatic,
};
