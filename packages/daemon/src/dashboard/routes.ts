/**
 * The dashboard's route table (#2003): where a request for a path under `/dashboard/` goes on a
 * listener that carries the dashboard. `handlerFor` in `server.ts` asks it before its own 404,
 * and only after the listener's `TransportGate` admitted the request.
 *
 * The routes (#2006):
 *
 * - `GET /dashboard/` and the static files of the `AssetSource` (a placeholder page while the
 *   bundle holds no `index.html`, until #2008). They hold no data, so they need no session; they
 *   still pass the listener's rules.
 * - `POST /dashboard/api/session` signs in: the credential in a JSON body, checked with the
 *   `CredentialStore`, turned into a session cookie. `GET` says who the session is; `DELETE`
 *   signs out.
 * - `POST /dashboard/api/rpc`: one request envelope from a session, dispatched through the
 *   daemon's guarded method table as the session's principal, after the read-only clamp
 *   (`DASHBOARD_METHODS`). Nothing else of the table is reachable from a browser.
 *
 * Any other path under `/dashboard/` falls through to the daemon's ordinary 404. `/rpc` and
 * `/socket` never read the cookie, so a session is no credential there.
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
import type { ResponseMessage } from "@orrery/protocol";
import type { CredentialStore } from "../auth/credentials.js";
import { authForbidden, type AuthFailureCode } from "../auth/errors.js";
import type { Authorizer, RequestMeta } from "../auth/guard.js";
import type { Principal } from "../auth/principal.js";
import type { TransportAdmission } from "../auth/transport.js";
import {
  SECURITY_HEADERS,
  clearedCookie,
  cookieValue,
  crossSite,
  listenerHost,
  sendDashboardJson,
  sendRefusal,
  sessionCookie,
  type GateRefusal,
} from "./gate.js";
import { isDashboardMethod } from "./methods.js";
import type { DashboardListener, DashboardMount } from "./options.js";
import type { DashboardSession, DashboardSessions, SignInLimiter } from "./sessions.js";

/**
 * What the routes need of the daemon they run in. `startDaemon` builds one per daemon, so the
 * session table and the sign-in limiter live exactly as long as the daemon does.
 */
export interface DashboardRuntime {
  readonly sessions: DashboardSessions;
  readonly signIns: SignInLimiter;
  readonly credentials: CredentialStore;
  readonly authorizer: Authorizer;
  /**
   * Run one request envelope through the daemon's guarded method table with `principal` bound,
   * as `/rpc` does. `clamp` runs first, once the envelope parses and before the operation check
   * and the params; it throws to refuse.
   */
  dispatch(
    body: string,
    principal: Principal,
    meta: RequestMeta,
    clamp: (method: string) => void,
  ): Promise<ResponseMessage>;
}

/** One request for a path under `/dashboard/`, on a listener that carries the dashboard. */
export interface DashboardRequest {
  readonly mount: DashboardMount;
  readonly runtime: DashboardRuntime;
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

const API = "/dashboard/api/";
const SESSION_PATH = "/dashboard/api/session";
const RPC_PATH = "/dashboard/api/rpc";
/** A sign-in body holds one credential; an rpc body one small read envelope. */
const MAX_SIGN_IN_BYTES = 4096;
const MAX_RPC_BYTES = 65_536;

const NOT_FOUND = { kind: "response", id: 0, ok: false, error: { code: "PROTOCOL_METHOD", message: "not found" } };

/** Refuse `request` and audit why. The caller sees only the code. */
function refuse(
  request: DashboardRequest,
  refusal: GateRefusal,
  credentialId?: string,
  headers: Record<string, string | string[]> = {},
): false {
  request.runtime.authorizer.denyAuthentication(request.ingress.meta, refusal.code, refusal.reason, credentialId);
  request.req.resume();
  sendRefusal(request.res, refusal, headers);
  return false;
}

function refuseAuth(
  request: DashboardRequest,
  status: 401 | 403,
  code: AuthFailureCode,
  reason: string,
  credentialId?: string,
  headers?: Record<string, string | string[]>,
): false {
  return refuse(request, { status, code, reason }, credentialId, headers);
}

/** The listener's own `Host` rule, then cross-site protection: every API route's first check. */
function apiGuard(request: DashboardRequest): boolean {
  const refusal =
    listenerHost(request.req, request.listener, request.mount.ingressOrigin) ??
    crossSite(request.req, request.listener, request.mount.ingressOrigin);
  return refusal ? refuse(request, refusal) : true;
}

async function readLimited(req: IncomingMessage, max: number): Promise<string | undefined> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    const buf = chunk as Buffer;
    size += buf.length;
    if (size > max) return undefined;
    chunks.push(buf);
  }
  return Buffer.concat(chunks).toString("utf8");
}

function tooLarge(request: DashboardRequest): void {
  sendDashboardJson(
    request.res,
    413,
    { kind: "response", id: 0, ok: false, error: { code: "PROTOCOL_MESSAGE", message: "body too large" } },
    { connection: "close" },
  );
}

/**
 * The session this request's cookie names, its credential re-read now; or `undefined` once it
 * has refused the request. A session whose credential is revoked, expired or gone ends here.
 */
function signedIn(
  request: DashboardRequest,
): { principal: Principal; session: DashboardSession; value: string } | undefined {
  const { runtime, listener, req } = request;
  const value = cookieValue(req, listener);
  if (value === undefined) {
    refuseAuth(request, 401, "AUTH_REQUIRED", "dashboard-no-session");
    return undefined;
  }
  const lookup = runtime.sessions.resolve(value, listener);
  if (!lookup.ok) {
    refuseAuth(request, 401, "AUTH_INVALID", `dashboard-session-${lookup.reason}`, lookup.session?.credentialId, {
      "set-cookie": clearedCookie(listener),
    });
    return undefined;
  }
  const { session } = lookup;
  const check = runtime.credentials.current(session.credentialId);
  if (!check.ok) {
    runtime.sessions.close(value);
    runtime.authorizer.dashboardSession(
      "session.closed",
      { id: session.principal, credentialId: session.credentialId },
      request.ingress.meta,
      listener,
      `credential-${check.reason}`,
    );
    refuseAuth(request, 401, "AUTH_INVALID", check.reason, session.credentialId, {
      "set-cookie": clearedCookie(listener),
    });
    return undefined;
  }
  return { principal: check.principal, session, value };
}

/** Who a session is, as `GET` and a sign-in answer it. Never a token. */
function whoAmI(request: DashboardRequest, principal: Principal, session: DashboardSession) {
  return {
    principal: principal.id,
    credentialId: session.credentialId,
    mode: "read-only" as const,
    listener: request.listener,
    permissions: [...principal.permissions].sort(),
    expiresAt: new Date(session.expiresAt).toISOString(),
    idleExpiresAt: new Date(request.runtime.sessions.idleEnd(session)).toISOString(),
  };
}

/** `POST /dashboard/api/session`: sign in with a credential posted once in the body. */
const signIn: DashboardRoute = {
  matches: ({ req, path }) => req.method === "POST" && path === SESSION_PATH,
  guard: apiGuard,
  handle: async (request) => {
    const { runtime, req, res, ingress } = request;
    const address = ingress.meta.remote ?? "unknown";
    // Check the limits and take this attempt's slot in one synchronous step, before any await:
    // requests that arrive together cannot all pass the check and then all fail.
    const slot = runtime.signIns.reserve(address);
    if (!slot.ok) {
      req.resume();
      runtime.authorizer.denyAuthentication(ingress.meta, "AUTH_INVALID", "dashboard-sign-in-rate-limited");
      // The status and `Retry-After` say why; the envelope is the one every refused sign-in gets,
      // so a limited request learns nothing about the credential it carried, which is not read.
      return sendRefusal(res, { status: 429, code: "AUTH_INVALID" }, { "retry-after": String(slot.retryAfter) });
    }
    try {
      if (signInWith(request, await readLimited(req, MAX_SIGN_IN_BYTES))) slot.attempt.succeeded();
    } finally {
      // Anything but a session made counts as a failure: a bad credential, a body too large, a
      // request that ended before its body did.
      slot.attempt.failed();
    }
  },
};

/** Sign in with `body`, the request's whole body (`undefined`: too large). `true`: a session was made. */
function signInWith(request: DashboardRequest, body: string | undefined): boolean {
  const { runtime, listener, req, res, ingress } = request;
  if (body === undefined) {
    tooLarge(request);
    return false;
  }
  let credential: unknown;
  try {
    credential = (JSON.parse(body) as { credential?: unknown } | null)?.credential;
  } catch {
    credential = undefined;
  }
  // Every way a sign-in can fail gets the one answer the transport gives an invalid credential.
  const check =
    typeof credential === "string"
      ? runtime.credentials.authenticate(credential)
      : ({ ok: false, reason: "malformed", credentialId: undefined } as const);
  if (!check.ok || !check.principal.credentialId) {
    const reason = check.ok ? "no-credential-id" : check.reason;
    const credentialId = check.ok ? undefined : check.credentialId;
    refuseAuth(request, 401, "AUTH_INVALID", reason, credentialId);
    return false;
  }
  // No fixation: whatever cookie came in is ended, and the session gets a new id.
  const previous = runtime.sessions.close(cookieValue(req, listener));
  if (previous)
    runtime.authorizer.dashboardSession(
      "session.closed",
      { id: previous.principal, credentialId: previous.credentialId },
      ingress.meta,
      listener,
      "replaced",
    );
  const principal = check.principal;
  const { value, session } = runtime.sessions.open(
    { id: principal.id, credentialId: principal.credentialId!, expiresAt: principal.expiresAt },
    listener,
  );
  runtime.authorizer.dashboardSession("session.opened", principal, ingress.meta, listener);
  sendDashboardJson(res, 200, whoAmI(request, principal, session), {
    "set-cookie": sessionCookie(listener, value, (session.expiresAt - session.createdAt) / 1000),
  });
  return true;
}

/** `GET /dashboard/api/session`: who the session is. */
const whoIs: DashboardRoute = {
  matches: ({ req, path }) => (req.method === "GET" || req.method === "HEAD") && path === SESSION_PATH,
  guard: apiGuard,
  handle: (request) => {
    const current = signedIn(request);
    if (current) sendDashboardJson(request.res, 200, whoAmI(request, current.principal, current.session));
  },
};

/** `DELETE /dashboard/api/session`: sign out. Always clears the cookie. */
const signOut: DashboardRoute = {
  matches: ({ req, path }) => req.method === "DELETE" && path === SESSION_PATH,
  guard: apiGuard,
  handle: (request) => {
    const { runtime, listener, req, res, ingress } = request;
    req.resume();
    const ended = runtime.sessions.close(cookieValue(req, listener));
    if (ended)
      runtime.authorizer.dashboardSession(
        "session.closed",
        { id: ended.principal, credentialId: ended.credentialId },
        ingress.meta,
        listener,
        "signed-out",
      );
    res.writeHead(204, { ...SECURITY_HEADERS, "cache-control": "no-store", "set-cookie": clearedCookie(listener) });
    res.end();
  },
};

/** `POST /dashboard/api/rpc`: one read, clamped to `DASHBOARD_METHODS`. */
const rpc: DashboardRoute = {
  matches: ({ req, path }) => req.method === "POST" && path === RPC_PATH,
  guard: (request) => apiGuard(request) && signedIn(request) !== undefined,
  handle: async (request) => {
    const body = await readLimited(request.req, MAX_RPC_BYTES);
    if (body === undefined) return tooLarge(request);
    // The body can outlive the credential, as on `/rpc`: re-check before binding the principal.
    const current = signedIn(request);
    if (!current) return;
    const { principal } = current;
    const meta = request.ingress.meta;
    const response = await request.runtime.dispatch(body, principal, meta, (method) => {
      if (isDashboardMethod(method)) return;
      request.runtime.authorizer.deny(principal, meta, method, undefined, "AUTH_FORBIDDEN", "not-a-dashboard-method");
      throw authForbidden();
    });
    // The dispatch can outlive the session or the credential too: a read still pending at
    // sign-out, revocation, expiry or a narrowed grant is withheld, never answered.
    if (!stillCurrent(request, current)) return;
    sendDashboardJson(request.res, 200, response);
  },
};

/**
 * Whether the session `before` names is still live with the same credential, and that
 * credential still grants at least what it did when the read was dispatched; otherwise the
 * request has been refused. A narrowed grant keeps the session (its next request runs under the
 * narrower grant) but withholds this answer, which was computed under the wider one.
 */
function stillCurrent(request: DashboardRequest, before: { principal: Principal; session: DashboardSession }): boolean {
  const after = signedIn(request);
  if (!after) return false;
  if (after.session !== before.session) {
    refuseAuth(request, 401, "AUTH_INVALID", "dashboard-session-replaced", before.session.credentialId);
    return false;
  }
  const was = before.principal;
  const now = after.principal;
  const same =
    now.id === was.id &&
    now.credentialId === was.credentialId &&
    [...was.permissions].every((permission) => now.permissions.has(permission)) &&
    JSON.stringify(now.scope) === JSON.stringify(was.scope);
  if (same) return true;
  refuseAuth(request, 403, "AUTH_FORBIDDEN", "dashboard-grant-changed-during-read", was.credentialId);
  return false;
}

/** A file name the bundle can hold: plain segments, none starting with a dot. */
const ASSET_PATH = /^(?:[A-Za-z0-9_-][A-Za-z0-9._-]*\/)*[A-Za-z0-9_-][A-Za-z0-9._-]*$/;
/** A file name carrying its content hash, which may be cached for good. */
const HASHED = /\.[0-9a-f]{8,}\.[A-Za-z0-9]+$/;

/** Shown while the daemon is given no bundle with an `index.html` (#2008 builds the real one). */
const PLACEHOLDER = `<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Orrery dashboard</title></head>
<body><h1>Orrery dashboard</h1><p>This daemon carries the dashboard, but its web bundle is not built in yet.</p></body>
</html>
`;

/**
 * `GET /dashboard/` and the bundle's files. Public within the listener's rules: a file holds no
 * data. Any other method on these paths is refused.
 */
const staticFiles: DashboardRoute = {
  matches: ({ path }) => path === "/dashboard" || (path.startsWith("/dashboard/") && !path.startsWith(API)),
  guard: (request) => {
    const refusal = listenerHost(request.req, request.listener, request.mount.ingressOrigin);
    return refusal ? refuse(request, refusal) : true;
  },
  handle: ({ mount, req, res, path }) => {
    req.resume();
    if (req.method !== "GET" && req.method !== "HEAD") {
      res.writeHead(405, { ...SECURITY_HEADERS, allow: "GET, HEAD", "content-type": "application/json" });
      return void res.end(JSON.stringify(NOT_FOUND));
    }
    if (path === "/dashboard") {
      res.writeHead(308, { ...SECURITY_HEADERS, location: "/dashboard/" });
      return void res.end();
    }
    const name = path.slice("/dashboard/".length) || "index.html";
    const asset = ASSET_PATH.test(name) ? mount.assets.get(name) : undefined;
    const placeholder = !asset && name === "index.html";
    if (!asset && !placeholder) return sendDashboardJson(res, 404, NOT_FOUND);
    const bytes = asset ? asset.bytes : Buffer.from(PLACEHOLDER, "utf8");
    const html = name.endsWith(".html");
    res.writeHead(200, {
      ...SECURITY_HEADERS,
      "content-type": asset ? asset.contentType : "text/html; charset=utf-8",
      "content-length": String(bytes.byteLength),
      "cache-control": html ? "no-store" : HASHED.test(name) ? "public, max-age=31536000, immutable" : "no-cache",
    });
    res.end(req.method === "HEAD" ? undefined : bytes);
  },
};

/** Tried in order; the first that `matches` takes the request. */
const ROUTES: readonly DashboardRoute[] = [signIn, whoIs, signOut, rpc, staticFiles];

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
