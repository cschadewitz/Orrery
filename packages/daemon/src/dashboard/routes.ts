/**
 * The dashboard's route table (#2003): where a request for a path under `/dashboard/` goes on a
 * listener that carries the dashboard. `handlerFor` in `server.ts` asks it before its own 404,
 * and only after the listener's `TransportGate` admitted the request.
 *
 * The routes:
 *
 * - The static files (#2008, `static.ts`): the web bundle's shell and assets, for every path
 *   under `/dashboard/` except `/dashboard/api/`. They hold no data, so they need no session;
 *   they still pass the listener's rules and their own guard.
 * - `POST /dashboard/api/session` signs in (#2006): the credential in a JSON body, checked with
 *   the `CredentialStore`, turned into a session cookie. `GET` says who the session is;
 *   `DELETE` signs out.
 * - `POST /dashboard/api/rpc` (#2006): one request envelope from a session, dispatched through
 *   the daemon's guarded method table as the session's principal, after the read-only clamp
 *   (`DASHBOARD_METHODS`: the `dashboard.*` reads in `methods.ts`). Nothing else of the table is
 *   reachable from a browser, but for the two file reads behind the next route.
 * - `GET /dashboard/api/files/<file>` (#2547, `file-route.ts`): the bytes of one file of a run, as
 *   the session's own `files.stat` and `files.read`. Only with the `remote-files` flag on.
 * - `POST /dashboard/api/signin` and `POST /dashboard/api/signin/wait` (#2018): approve-in-app
 *   sign-in. The first makes a waiting request and answers its code with a pre-session cookie;
 *   the second answers `waiting` until the owner approves, then makes the session for the
 *   browser holding that cookie. Only on a daemon that writes.
 * - `GET /dashboard/api/events` (#2007): server-sent events for a session, carrying
 *   `dashboard.invalidated` and nothing else (`events.ts`), and only for the collections the
 *   rpc route's clamp lets the page reread (`DASHBOARD_SESSION_COLLECTIONS`). It names what the
 *   page should reread through the rpc route; it is no second way to read. The raw `subscribe`
 *   stream stays where it was, on `/socket`, which never reads the cookie.
 *
 * Any other path under `/dashboard/api/` falls through to the daemon's ordinary 404. `/rpc` and
 * `/socket` never read the cookie, so a session is no credential there. Every response under
 * `/dashboard/` carries `DASHBOARD_HEADERS` (`headers.ts`), which `handlerFor` sets before the
 * gate runs.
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
import {
  DASHBOARD_EVENTS_PATH,
  DASHBOARD_FILES_METHOD,
  DASHBOARD_SIGNIN_LIMITS,
  DASHBOARD_SIGNIN_PATH,
  DASHBOARD_SIGNIN_WAIT_PATH,
  DASHBOARD_WATCH_LIMITED,
  formatSignInCode,
  type DashboardSignInStart,
  type DashboardSignInWait,
  type DashboardWatchLimitDetails,
  type ResponseMessage,
} from "@orrery/protocol";
import type { CredentialStore } from "../auth/credentials.js";
import { authForbidden, type AuthFailureCode } from "../auth/errors.js";
import type { Authorizer, RequestMeta } from "../auth/guard.js";
import type { Principal } from "../auth/principal.js";
import type { TransportAdmission } from "../auth/transport.js";
import {
  clearedCookie,
  clearedPendingCookie,
  cookieValue,
  pendingCookie,
  pendingCookieValue,
  crossSite,
  listenerHost,
  sendDashboardJson,
  sendRefusal,
  sessionCookie,
  type GateRefusal,
} from "./gate.js";
import type { DashboardEventStreams } from "./events.js";
import { fileRoute, type DashboardFileReads } from "./file-route.js";
import { isDashboardMethod } from "./methods.js";
import type { DashboardListener, DashboardMount } from "./options.js";
import type { DashboardSession, DashboardSessions, SignInLimiter } from "./sessions.js";
import type { DashboardSignIns } from "./signin.js";
import { DASHBOARD_HEADERS } from "./headers.js";
import { STATIC_ROUTE } from "./static.js";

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
   * Approve-in-app sign-in (#2018): the browsers waiting for the owner, and the limiter every new
   * request passes before anything else. Both present only on a daemon that writes; absent, the
   * sign-in request routes are no routes and answer the ordinary 404.
   */
  readonly signInRequests?: { table: DashboardSignIns; starts: SignInLimiter } | undefined;
  /**
   * The event streams (#2007), on a daemon that mounts the read facade. Absent: the events path
   * is no route, and answers the ordinary 404.
   */
  readonly streams?: DashboardEventStreams | undefined;
  /**
   * The bytes of a run's files (#2547), with the `remote-files` flag on. Absent: the files path is
   * no route and `dashboard.files` no method, for a session as for anyone.
   */
  readonly files?: DashboardFileReads | undefined;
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
  /**
   * The timers a body's deadline (`DashboardSessionLimits.bodyDeadlineMs`) runs on. Absent: the
   * process's own. A test passes a clock it moves.
   */
  readonly timers?: BodyTimers | undefined;
}

/** What a body's deadline needs of a clock. */
export interface BodyTimers {
  setTimeout(run: () => void, ms: number): unknown;
  clearTimeout(timer: unknown): void;
}

const PROCESS_TIMERS: BodyTimers = {
  setTimeout: (run, ms) => {
    const timer = setTimeout(run, ms);
    // A deadline never keeps the process alive on its own.
    timer.unref?.();
    return timer;
  },
  clearTimeout: (timer) => clearTimeout(timer as ReturnType<typeof setTimeout>),
};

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

const SESSION_PATH = "/dashboard/api/session";
const RPC_PATH = "/dashboard/api/rpc";
/** A sign-in body holds one credential; an rpc body one small read envelope. */
const MAX_SIGN_IN_BYTES = 4096;
const MAX_RPC_BYTES = 65_536;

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

/** A request body as a route reads it: whole, or why not. */
type Body = { ok: true; text: string } | { ok: false; why: "too-large" | "too-slow" | "aborted" };

/**
 * Read `request`'s whole body, at most `max` bytes, within the mount's `bodyDeadlineMs` from now
 * (#2016). A body that is too large or too slow is answered here (413, 408) with its connection
 * closed, so a client that trickles bytes cannot hold the route, or the sign-in slot it took,
 * past the deadline. A request that ends before its body did is answered by no one: its socket
 * is gone.
 */
function readBody(request: DashboardRequest, max: number): Promise<Body> {
  const { req, runtime, mount } = request;
  const timers = runtime.timers ?? PROCESS_TIMERS;
  return new Promise<Body>((resolve) => {
    const chunks: Buffer[] = [];
    let size = 0;
    let settled = false;
    const settle = (body: Body) => {
      if (settled) return;
      settled = true;
      timers.clearTimeout(timer);
      req.off("data", onData);
      req.off("end", onEnd);
      req.off("error", onAborted);
      req.off("close", onAborted);
      if (!body.ok && body.why !== "aborted") {
        // Read nothing more of it, answer, and close the connection once the answer is out.
        req.pause();
        refuseBody(request, body.why);
      }
      resolve(body);
    };
    const onData = (chunk: Buffer) => {
      size += chunk.length;
      if (size > max) return settle({ ok: false, why: "too-large" });
      chunks.push(chunk);
    };
    const onEnd = () => settle({ ok: true, text: Buffer.concat(chunks).toString("utf8") });
    const onAborted = () => settle({ ok: false, why: "aborted" });
    const timer = timers.setTimeout(() => settle({ ok: false, why: "too-slow" }), mount.sessions.bodyDeadlineMs);
    req.on("data", onData);
    req.on("end", onEnd);
    req.on("error", onAborted);
    req.on("close", onAborted);
  });
}

/** Answer a body that was too large (413) or too slow (408), and close its connection. */
function refuseBody(request: DashboardRequest, why: "too-large" | "too-slow"): void {
  const { res, req } = request;
  if (res.headersSent || res.destroyed) {
    req.socket?.destroy();
    return;
  }
  res.once("finish", () => req.socket?.destroy());
  sendDashboardJson(
    res,
    why === "too-large" ? 413 : 408,
    {
      kind: "response",
      id: 0,
      ok: false,
      error: { code: "PROTOCOL_MESSAGE", message: why === "too-large" ? "body too large" : "body too slow" },
    },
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
      session.id,
    );
    refuseAuth(request, 401, "AUTH_INVALID", check.reason, session.credentialId, {
      "set-cookie": clearedCookie(listener),
    });
    return undefined;
  }
  return { principal: check.principal, session, value };
}

/**
 * The principal of `session` now, for an answer that goes on after its request: `undefined` once the
 * session or its credential ended. It never touches the session, so a stream or a download left
 * open does not keep it from going idle.
 */
function stillSignedIn(
  request: DashboardRequest,
  { session, value }: { session: DashboardSession; value: string },
): Principal | undefined {
  const { runtime, listener, ingress } = request;
  if (!runtime.sessions.alive(session)) return undefined;
  const check = runtime.credentials.current(session.credentialId);
  if (check.ok) return check.principal;
  // As on any request: a credential that lapsed ends the session it made.
  if (runtime.sessions.close(value))
    runtime.authorizer.dashboardSession(
      "session.closed",
      { id: session.principal, credentialId: session.credentialId },
      ingress.meta,
      listener,
      `credential-${check.reason}`,
      session.id,
    );
  return undefined;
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
      const body = await readBody(request, MAX_SIGN_IN_BYTES);
      if (body.ok && signInWith(request, body.text)) slot.attempt.succeeded();
    } finally {
      // Anything but a session made counts as a failure: a bad credential, a body too large or
      // too slow (#2016: the slot is never held past the body's deadline), a request that ended
      // before its body did.
      slot.attempt.failed();
    }
  },
};

/** Sign in with `body`, the request's whole body. `true`: a session was made. */
function signInWith(request: DashboardRequest, body: string): boolean {
  const { runtime, res } = request;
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
  const { session, cookie } = openSession(request, check.principal);
  sendDashboardJson(res, 200, whoAmI(request, check.principal, session), { "set-cookie": cookie });
  return true;
}

/**
 * Make a session for `principal`, whose credential was just checked, and answer its `Set-Cookie`.
 * A pasted credential and an approved request (#2018) both come here, so the two are the same
 * kind of session. No fixation: whatever session cookie came in is ended, and the session gets
 * a new value. `reason` marks the `session.opened` record (`approved`).
 */
function openSession(
  request: DashboardRequest,
  principal: Principal,
  reason?: string,
): { session: DashboardSession; cookie: string } {
  const { runtime, listener, req, ingress } = request;
  const previous = runtime.sessions.close(cookieValue(req, listener));
  if (previous)
    runtime.authorizer.dashboardSession(
      "session.closed",
      { id: previous.principal, credentialId: previous.credentialId },
      ingress.meta,
      listener,
      "replaced",
      previous.id,
    );
  const { value, session } = runtime.sessions.open(
    { id: principal.id, credentialId: principal.credentialId!, expiresAt: principal.expiresAt },
    listener,
    ingress.meta.remote,
  );
  runtime.authorizer.dashboardSession("session.opened", principal, ingress.meta, listener, reason, session.id);
  return { session, cookie: sessionCookie(listener, value, (session.expiresAt - session.createdAt) / 1000) };
}

/**
 * `POST /dashboard/api/signin` (#2018): ask the owner to approve this browser. The limiter runs
 * first, before the body or the table is touched; the body is never read. The answer is the code
 * to show and a pre-session cookie; nothing in it signs anybody in.
 */
const askOwner: DashboardRoute = {
  matches: ({ req, path, runtime }) =>
    runtime.signInRequests !== undefined && req.method === "POST" && path === DASHBOARD_SIGNIN_PATH,
  guard: apiGuard,
  handle: (request) => {
    const { runtime, req, res, ingress, listener } = request;
    req.resume();
    const held = runtime.signInRequests!;
    const slot = held.starts.reserve(ingress.meta.remote ?? "unknown");
    if (!slot.ok) {
      runtime.authorizer.denyAuthentication(ingress.meta, "AUTH_INVALID", "dashboard-signin-rate-limited");
      return sendRefusal(res, { status: 429, code: "AUTH_INVALID" }, { "retry-after": String(slot.retryAfter) });
    }
    // Every request counts, made or not: the limit is on asking.
    slot.attempt.failed();
    const started = held.table.start(listener, ingress.meta.remote, pendingCookieValue(req, listener));
    if (!started.ok) {
      runtime.authorizer.denyAuthentication(ingress.meta, "AUTH_INVALID", "dashboard-signin-full");
      return sendRefusal(
        res,
        { status: 429, code: "AUTH_INVALID" },
        { "retry-after": String(Math.ceil(DASHBOARD_SIGNIN_LIMITS.ttlMs / 1000 / 5)) },
      );
    }
    runtime.authorizer.dashboardSignIn("signin.requested", ingress.meta, listener);
    const { request: made, value } = started;
    const answer: DashboardSignInStart = {
      code: formatSignInCode(made.code),
      expiresAt: new Date(made.expiresAt).toISOString(),
      pollMs: DASHBOARD_SIGNIN_LIMITS.pollMs,
    };
    sendDashboardJson(res, 200, answer, {
      "set-cookie": pendingCookie(listener, value, (made.expiresAt - made.createdAt) / 1000),
    });
  },
};

/**
 * `POST /dashboard/api/signin/wait` (#2018): whether the owner approved this browser's request.
 * Only the pre-session cookie names the request; a code in the body is not read. While it waits
 * the answer is `waiting` and its end, nothing more. Once approved, the credential is read again
 * and the session is made here, for this browser, once. Any other request (denied, voided,
 * expired, claimed, unknown) gets the refusal every failed sign-in gets.
 */
const awaitOwner: DashboardRoute = {
  matches: ({ req, path, runtime }) =>
    runtime.signInRequests !== undefined && req.method === "POST" && path === DASHBOARD_SIGNIN_WAIT_PATH,
  guard: apiGuard,
  handle: (request) => {
    const { runtime, req, res, listener } = request;
    req.resume();
    const table = runtime.signInRequests!.table;
    const value = pendingCookieValue(req, listener);
    const ended = (reason: string, credentialId?: string) =>
      refuseAuth(request, 401, "AUTH_INVALID", reason, credentialId, { "set-cookie": clearedPendingCookie(listener) });
    const found = table.lookup(value, listener);
    if (!found.ok) return void ended(`dashboard-signin-${found.reason}`);
    if (found.request.state !== "approved") {
      const answer: DashboardSignInWait = {
        state: "waiting",
        expiresAt: new Date(found.request.expiresAt).toISOString(),
      };
      return sendDashboardJson(res, 200, answer);
    }
    const claimed = table.claim(value!, listener);
    if (!claimed?.credentialId) return void ended("dashboard-signin-unknown");
    const check = runtime.credentials.current(claimed.credentialId);
    if (!check.ok || check.principal.credentialId !== claimed.credentialId)
      return void ended(`dashboard-signin-credential-${check.ok ? "mismatch" : check.reason}`, claimed.credentialId);
    const { session, cookie } = openSession(request, check.principal, "approved");
    const answer: DashboardSignInWait = { state: "approved", session: whoAmI(request, check.principal, session) };
    sendDashboardJson(res, 200, answer, { "set-cookie": [cookie, clearedPendingCookie(listener)] });
  },
};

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
        ended.id,
      );
    res.writeHead(204, { ...DASHBOARD_HEADERS, "set-cookie": clearedCookie(listener) });
    res.end();
  },
};

/** `POST /dashboard/api/rpc`: one read, clamped to `DASHBOARD_METHODS`. */
const rpc: DashboardRoute = {
  matches: ({ req, path }) => req.method === "POST" && path === RPC_PATH,
  guard: (request) => apiGuard(request) && signedIn(request) !== undefined,
  handle: async (request) => {
    const read = await readBody(request, MAX_RPC_BYTES);
    if (!read.ok) return;
    const body = read.text;
    // The body can outlive the credential, as on `/rpc`: re-check before binding the principal.
    const current = signedIn(request);
    if (!current) return;
    const { principal } = current;
    const meta = request.ingress.meta;
    const response = await request.runtime.dispatch(body, principal, meta, (method) => {
      if (isDashboardMethod(method) && (method !== DASHBOARD_FILES_METHOD || request.runtime.files)) return;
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
  if (grantsAsMuch(before.principal, after.principal)) return true;
  refuseAuth(request, 403, "AUTH_FORBIDDEN", "dashboard-grant-changed-during-read", before.principal.credentialId);
  return false;
}

/** Whether `now` is the credential `was` is, with at least its permissions and exactly its scope. */
const grantsAsMuch = (was: Principal, now: Principal): boolean =>
  now.id === was.id &&
  now.credentialId === was.credentialId &&
  [...was.permissions].every((permission) => now.permissions.has(permission)) &&
  JSON.stringify(now.scope) === JSON.stringify(was.scope);

/**
 * `GET /dashboard/api/events`: the session's stream of invalidations (`events.ts`). The same
 * guard as the rpc route: the listener's `Host` rule, the cross-site checks (the custom header
 * included, so a page reads the stream with `fetch` and an `EventSource` from another site
 * cannot open one) and the session with its credential re-read.
 */
const events: DashboardRoute = {
  matches: ({ req, path, runtime }) =>
    runtime.streams !== undefined && req.method === "GET" && path === DASHBOARD_EVENTS_PATH,
  guard: (request) => apiGuard(request) && signedIn(request) !== undefined,
  handle: (request) => {
    const { runtime, req, res } = request;
    const meta = request.ingress.meta;
    req.resume();
    const signed = signedIn(request);
    if (!signed || !runtime.streams) return;
    const opened = runtime.streams.start({
      session: signed.session,
      principal: signed.principal,
      // Asked before every frame and on the revalidation interval.
      current: () => stillSignedIn(request, signed),
      sink: {
        begin: () => {
          res.writeHead(200, {
            ...DASHBOARD_HEADERS,
            "content-type": "text/event-stream; charset=utf-8",
            // Nothing between the daemon and the page may hold an event back or rewrite it.
            "cache-control": "no-store, no-transform",
            "x-accel-buffering": "no",
          });
          res.flushHeaders();
        },
        write: (chunk) => res.write(chunk),
        end: () => res.end(),
        get writableLength() {
          return res.writableLength;
        },
      },
    });
    if (!opened.ok) {
      const details: DashboardWatchLimitDetails = { retryable: true, limit: opened.limit };
      runtime.authorizer.deny(
        signed.principal,
        meta,
        "dashboard.events",
        undefined,
        DASHBOARD_WATCH_LIMITED,
        `dashboard-streams-${opened.limit}`,
      );
      return sendDashboardJson(res, 429, {
        kind: "response",
        id: 0,
        ok: false,
        error: { code: DASHBOARD_WATCH_LIMITED, message: "too many dashboard event streams", details },
      });
    }
    // The browser went away, or the response ended: give the stream's place back.
    res.on("close", () => opened.stream.close());
  },
};

/** Tried in order; the first that `matches` takes the request. */
const ROUTES: readonly DashboardRoute[] = [
  signIn,
  whoIs,
  signOut,
  askOwner,
  awaitOwner,
  rpc,
  events,
  fileRoute({ signedIn, stillSignedIn, stillCurrent, grantsAsMuch, refuse }),
  STATIC_ROUTE,
];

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
