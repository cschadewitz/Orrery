/**
 * Authentication at the transport: who is on the other end of this HTTP request or socket
 * upgrade, decided before any body is read, any method is looked up or any notification is
 * sent.
 *
 * Two modes, both explicit - a daemon given neither does not start (`startDaemon`):
 *
 * - `token`: every `/rpc` request and every `/socket` upgrade carries a bearer credential
 *   (credentials.ts). In an `Authorization: Bearer` header, or - because a browser-style
 *   WebSocket client cannot set headers - as a `orrery.bearer.<token>` subprotocol beside
 *   `orrery.v1`. The daemon selects `orrery.v1` and never echoes the bearer protocol back.
 * - `loopback-unauthenticated`: the pre-authentication daemon, kept for supervisors that have
 *   not migrated. Refused unless the daemon is bound to loopback, and every request is still
 *   held to the loopback, Host and Origin rules below. It speaks for `LOCAL_PRINCIPAL`.
 *
 * Whatever the mode:
 *
 * - **Credentials never travel in a URL.** A query string naming one is refused as
 *   `AUTH_INVALID`, and a URL is never logged.
 * - **Browsers are not local clients.** A request carrying an `Origin` not in `allowedOrigins`
 *   is refused, and on a loopback bind the `Host` must be a loopback name - which is what
 *   stops a web page from reaching the daemon by DNS rebinding.
 * - **Remote means a TLS-terminating proxy.** A non-loopback bind is refused at startup unless
 *   `trustedProxies` names the proxy in front of it; once it does, a request from any other
 *   peer is refused (no direct-backend bypass) and a proxied request must say it arrived over
 *   https. Forwarded headers are believed only from a trusted proxy and are only ever used for
 *   the audit log's client address and that https check - never for identity.
 * - **Tailnet ingress is a separate listener** (#1644, tailnet-ingress.ts). A gate built with
 *   an ingress profile serves only the Unix socket that `tailscale serve` proxies to. It
 *   requires token mode, `X-Forwarded-Proto: https`, refuses Funnel requests, can require an
 *   app capability that serve forwards, and never applies the loopback `Host` rule (serve sends
 *   `Host: localhost` to a Unix backend). The bearer credential remains the only identity.
 * - **The proxy socket is the same listener** (#1863), opened for a TLS-terminating sidecar
 *   when the daemon runs in a container (a Tailscale or Caddy container sharing the socket's
 *   directory). The same rules apply, without the app capability gate: a proxy other than
 *   `tailscale serve` does not strip a client's copy of that header.
 * - **The dashboard's local network listener is a separate listener too** (#2015,
 *   dashboard/lan.ts). A gate built with a LAN profile admits only to `admitTransport`, for the
 *   dashboard's routes: `admit` (`/rpc`, `/socket`) and `admitLoopbackPeer` refuse everything on
 *   it. The peer's own socket address must be in the listener's ranges, the `Host` must be one
 *   the listener answers to, and any header a relay adds (`X-Forwarded-*`, `Forwarded`, `Via`,
 *   `X-Real-IP`, `CF-Connecting-IP`, `True-Client-IP`, `Tailscale-*`) refuses the request, so a
 *   port-forward or a proxy in front of it fails closed.
 * - **A route that identifies its caller itself still passes the listener's rules.** The
 *   dashboard's routes (#2003) take a session cookie, not a bearer credential, so they cannot
 *   use `admit`. `admitTransport` holds them to everything above that is not the credential, and
 *   refuses a request that an undeclared proxy forwarded. The workspace proof (#2011,
 *   link-proof.ts) passes it too, after `admitLoopbackPeer`: that request carries no credential
 *   by design, and its answer decides no caller.
 */
import type { IncomingMessage } from "node:http";
import { isIP } from "node:net";
import type { ProtocolError } from "@orrery/protocol";
import type { AuditSink } from "./audit.js";
import { CredentialStore, type CredentialCheck } from "./credentials.js";
import { authError, type AuthFailureCode } from "./errors.js";
import type { AdmissionSource, Authorizer, RequestMeta } from "./guard.js";
import type { OwnershipStore } from "./ownership.js";
import { LOCAL_PRINCIPAL, type Principal } from "./principal.js";
import type { ResourceResolver } from "./resources.js";

/** The subprotocol a socket client offers, and the daemon selects. */
export const SOCKET_PROTOCOL = "orrery.v1";
/** The prefix of the subprotocol that carries a bearer token on a socket upgrade. */
export const SOCKET_BEARER_PREFIX = "orrery.bearer.";
/**
 * The two as clients from before the rename to Orrery offer them: selected and read until the next protocol major.
 * A client that offers both names for one token is reading either kind of daemon, not two tokens.
 */
export const LEGACY_SOCKET_PROTOCOL = "orca.v1"; // rename-keep: pre-rename subprotocol
export const LEGACY_SOCKET_BEARER_PREFIX = "orca.bearer."; // rename-keep: pre-rename subprotocol

interface CommonAuthOptions {
  /** Browser origins allowed to call the daemon. Empty (the default): no browser may. */
  allowedOrigins?: readonly string[] | undefined;
  audit?: AuditSink | undefined;
}

export interface TokenAuthOptions extends CommonAuthOptions {
  mode: "token";
  credentials: CredentialStore;
  ownership: OwnershipStore;
  resolver: ResourceResolver;
  /** Where `runs.start` hears `run.created`; defaults to the daemon's engine feed. */
  admissions?: AdmissionSource | undefined;
  /** Peer addresses of TLS-terminating reverse proxies. Required for a non-loopback bind. */
  trustedProxies?: readonly string[] | undefined;
  /** How often an idle socket re-checks its credential. Default 5000 ms. */
  revalidateMs?: number | undefined;
}

export interface LoopbackAuthOptions extends CommonAuthOptions {
  mode: "loopback-unauthenticated";
}

export type DaemonAuthOptions = TokenAuthOptions | LoopbackAuthOptions;

/**
 * The extra rules of the tailnet ingress listener (#1644), and of the proxy socket that
 * generalizes it (#1863). Absent: the ordinary TCP listener.
 */
export interface TailnetIngressProfile {
  /** What the listener is called in a refusal: "tailnet ingress" (the default) or "proxy socket". */
  label?: string | undefined;
  /**
   * When set, a request must carry this capability in `Tailscale-App-Capabilities`, which
   * `tailscale serve --accept-app-caps <name>` writes from the tailnet policy and strips from
   * client input. An extra gate on which tailnet devices may try; never an identity.
   */
  appCapability?: string | undefined;
}

/** The rules of the dashboard's local network listener (#2015). Absent: not that listener. */
export interface LanListenerProfile {
  /** Whether the socket's peer address is in the listener's ranges. */
  peerAllowed(address: string | undefined): boolean;
  /** The `Host` values the listener answers to, lower-case, each with its port. */
  hosts(): ReadonlySet<string>;
}

/** Tailscale's app capability names are `<domain>/<path>`; the domain is the owner's. */
const APP_CAPABILITY = /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+\/[A-Za-z0-9._~/-]+$/;

export class DaemonSecurityError extends Error {
  override readonly name = "DaemonSecurityError";
}

export function isLoopbackAddress(address: string | undefined): boolean {
  if (!address) return false;
  const a = address.replace(/^\[|\]$/g, "").replace(/^::ffff:/i, "");
  return a === "::1" || a === "localhost" || /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(a);
}

function normalizePeer(address: string | undefined): string | undefined {
  return address?.replace(/^::ffff:(\d+\.\d+\.\d+\.\d+)$/i, "$1");
}

/**
 * Refuse a deployment that would be unsafe before the port is ever opened. Called by
 * `startDaemon`; exported so a supervisor can check a configuration without starting one.
 */
export function validateDeployment(
  auth: DaemonAuthOptions | undefined,
  host: string,
): asserts auth is DaemonAuthOptions {
  if (!auth)
    throw new DaemonSecurityError(
      "no authentication policy: start the daemon with token authentication, or with the explicit loopback-unauthenticated compatibility mode on a loopback address",
    );
  for (const origin of auth.allowedOrigins ?? []) {
    let parsed: URL;
    try {
      parsed = new URL(origin);
    } catch {
      throw new DaemonSecurityError(`allowed origin '${origin}' is not an origin`);
    }
    if (parsed.origin !== origin) throw new DaemonSecurityError(`allowed origin '${origin}' is not an origin`);
  }
  const loopback = isLoopbackAddress(host);
  if (auth.mode === "loopback-unauthenticated") {
    if (!loopback)
      throw new DaemonSecurityError(
        `the unauthenticated compatibility mode is loopback-only, and '${host}' is not a loopback address`,
      );
    return;
  }
  if (auth.mode !== "token") throw new DaemonSecurityError("unknown authentication mode");
  if (!(auth.credentials instanceof CredentialStore) || !auth.ownership || !auth.resolver)
    throw new DaemonSecurityError("token authentication needs a credential store, an ownership store and a resolver");
  for (const proxy of auth.trustedProxies ?? [])
    if (!isIP(proxy)) throw new DaemonSecurityError(`trusted proxy '${proxy}' is not an IP address`);
  if (!loopback && !(auth.trustedProxies ?? []).length)
    throw new DaemonSecurityError(
      `'${host}' is not a loopback address: a remote daemon must sit behind a TLS-terminating proxy named in trustedProxies`,
    );
}

/** Refuse an ingress listener the policy cannot carry, before its socket is opened. */
export function validateIngress(auth: DaemonAuthOptions, profile: TailnetIngressProfile): void {
  const label = profile.label ?? "tailnet ingress";
  if (auth.mode !== "token") throw new DaemonSecurityError(`the ${label} listener needs token authentication`);
  if (profile.appCapability !== undefined && !APP_CAPABILITY.test(profile.appCapability))
    throw new DaemonSecurityError(
      `app capability '${profile.appCapability}' is not a '<domain>/<name>' capability name`,
    );
}

export type Admission =
  | { ok: true; principal: Principal; credentialId?: string | undefined; meta: RequestMeta }
  | { ok: false; status: 400 | 401 | 403; error: ProtocolError; meta: RequestMeta };

/**
 * What `admitTransport` answers: the listener's rules passed or refused. It names no principal,
 * because the caller is still undecided: the route that asked owes that check.
 */
export type TransportAdmission = { ok: true; meta: RequestMeta } | Extract<Admission, { ok: false }>;

type Refuse = (
  status: 400 | 401 | 403,
  code: AuthFailureCode,
  reason: string,
  credentialId?: string,
) => Extract<Admission, { ok: false }>;

const URL_CREDENTIAL_KEYS = ["token", "access_token", "auth", "authorization", "bearer", "credential", "key"];

function header(req: IncomingMessage, name: string): string | undefined {
  const value = req.headers[name];
  return Array.isArray(value) ? value.join(",") : value;
}

/**
 * Headers a proxy adds to what it relays, `tailscale serve` and Funnel included. A client can
 * send them too, so they are only ever a reason to refuse.
 */
function forwarded(req: IncomingMessage): boolean {
  return relayed(req, false);
}

/**
 * Whether any relay or client-address header is on the request (`forwarded`, `via`,
 * `x-forwarded-*`, `x-real-ip`, `tailscale-*` and the CDN ones): for a route that is for this
 * machine's own processes only, such as `/session-rpc` (#1855), which nothing should relay to.
 */
export function carriesRelayHeaders(req: IncomingMessage): boolean {
  return relayed(req, true);
}

/**
 * `forwarded`, plus, with `wide`, the client-address headers CDNs and other relays add. The
 * local network listener refuses all of them: nothing should relay a request to it.
 */
function relayed(req: IncomingMessage, wide: boolean): boolean {
  return Object.keys(req.headers).some(
    (name) =>
      name === "forwarded" ||
      name === "via" ||
      name === "x-real-ip" ||
      name.startsWith("x-forwarded-") ||
      name.startsWith("tailscale-") ||
      (wide && (name === "cf-connecting-ip" || name === "true-client-ip" || name === "x-client-ip")),
  );
}

export class TransportGate {
  private readonly trusted: ReadonlySet<string>;
  private readonly origins: ReadonlySet<string>;
  private readonly loopbackBind: boolean;

  constructor(
    private readonly auth: DaemonAuthOptions,
    host: string,
    private readonly authorizer: Authorizer,
    private readonly ingress?: TailnetIngressProfile,
    private readonly lan?: LanListenerProfile,
  ) {
    validateDeployment(auth, host);
    if (ingress) validateIngress(auth, ingress);
    if (ingress && lan)
      throw new DaemonSecurityError("a listener is the tailnet ingress or the local network one, not both");
    if (lan && auth.mode !== "token")
      throw new DaemonSecurityError("the dashboard's local network listener needs token authentication");
    this.trusted = new Set(auth.mode === "token" ? (auth.trustedProxies ?? []) : []);
    this.origins = new Set(auth.allowedOrigins ?? []);
    this.loopbackBind = isLoopbackAddress(host);
  }

  get revalidateMs(): number {
    return this.auth.mode === "token" ? (this.auth.revalidateMs ?? 5000) : 5000;
  }

  /** Decide who this request is, or why it is refused. Reads headers only - never the body. */
  admit(req: IncomingMessage, transport: RequestMeta["transport"]): Admission {
    const meta: RequestMeta = { transport, remote: undefined };
    const refuse = this.refuser(meta);
    // The local network listener carries the dashboard's routes only: no bearer route at all.
    if (this.lan) {
      meta.remote = normalizePeer(req.socket.remoteAddress);
      return refuse(403, "AUTH_FORBIDDEN", "lan-dashboard-only");
    }
    const listener = this.admitListener(req, meta, refuse);
    if (!listener.ok) return listener;
    return this.admitCaller(req, transport, meta, refuse);
  }

  /**
   * The listener's rules without the caller's credential, for a route that identifies its
   * caller itself (the dashboard's session cookie, #2003). Everything `admit` holds a request
   * to before it reads a credential: the trusted-proxy, peer and loopback `Host` rules on the
   * TCP listener, the https, Funnel and app capability rules on the tailnet ingress, and no
   * credential in the URL. Two differences from `admit`:
   *
   * - On the TCP listener a request that carries forwarding headers is refused unless a trusted
   *   proxy sent it. A proxy the policy does not name is relaying it, so the listener cannot be
   *   shown to be loopback-only for this request. `/rpc` and `/socket` keep their rule as it is.
   * - `allowedOrigins` is not consulted. It admits other origins to `/rpc`; a cookie route is
   *   same-origin only and owes its own stricter `Origin` check.
   *
   * It decides no principal. A route that passes this has still to identify its caller.
   */
  admitTransport(req: IncomingMessage, transport: RequestMeta["transport"]): TransportAdmission {
    const meta: RequestMeta = { transport, remote: undefined };
    const refuse = this.refuser(meta);
    const listener = this.admitListener(req, meta, refuse);
    if (!listener.ok) return listener;
    if (!this.ingress && !listener.viaProxy && forwarded(req))
      return refuse(403, "AUTH_FORBIDDEN", "forwarded-by-undeclared-proxy");
    // The dashboard rides the TCP listener only while it is loopback-only with no proxy (#2003),
    // so its socket peer is this machine. Held to that here too (#2016): a peer address that is
    // not loopback means the listener is not what the mount was told, and the request is refused
    // rather than trusted to the bind alone.
    if (transport === "dashboard" && !this.ingress && !this.lan && !isLoopbackAddress(meta.remote))
      return refuse(403, "AUTH_FORBIDDEN", "dashboard-peer-not-loopback");
    return this.refuseUrlCredential(req, refuse) ?? { ok: true, meta };
  }

  /**
   * Whether `address` (a socket peer) is a proxy this listener trusts (`trustedProxies`): a
   * request from it started somewhere else, whatever the peer address says. `/session-rpc` (#1855)
   * refuses such a peer outright, so a loopback address named here is refused for a direct local
   * shim too: the socket cannot tell the two apart, and the check fails closed.
   */
  isTrustedProxy(address: string | undefined): boolean {
    const peer = normalizePeer(address);
    return peer !== undefined && this.trusted.has(peer);
  }

  /**
   * The workspace proof's own peer rule (#2011, link-proof.ts), checked before anything else
   * about that request: the socket's peer must itself be a loopback address, whatever address
   * the listener is bound to, and must not be a trusted proxy, which relays requests that did not
   * start on this machine. A hub reaches a member's proof through ssh to its loopback port, so
   * nothing it needs is refused. Refused here, a request has read no credential store.
   */
  admitLoopbackPeer(req: IncomingMessage, transport: RequestMeta["transport"]): TransportAdmission {
    const peer = normalizePeer(req.socket.remoteAddress);
    const meta: RequestMeta = { transport, remote: peer };
    const refuse = this.refuser(meta);
    if (this.ingress || this.lan || !isLoopbackAddress(peer))
      return refuse(403, "AUTH_FORBIDDEN", "link-proof-peer-not-loopback");
    if (this.trusted.has(peer!)) return refuse(403, "AUTH_FORBIDDEN", "link-proof-peer-is-proxy");
    return { ok: true, meta };
  }

  /** A refusal is audited where it is made, against the `meta` the rules fill in as they go. */
  private refuser(meta: RequestMeta): Refuse {
    return (status, code, reason, credentialId) => {
      this.authorizer.denyAuthentication(meta, code, reason, credentialId);
      return { ok: false as const, status, error: authError(code), meta };
    };
  }

  /** The rules of the listener a request arrived on: who may reach it at all, and how. */
  private admitListener(
    req: IncomingMessage,
    meta: RequestMeta,
    refuse: Refuse,
  ): { ok: true; viaProxy: boolean } | Extract<Admission, { ok: false }> {
    if (this.ingress) return this.refuseIngress(req, meta, refuse, this.ingress) ?? { ok: true, viaProxy: false };
    if (this.lan) return this.refuseLan(req, meta, refuse, this.lan) ?? { ok: true, viaProxy: false };
    const peer = normalizePeer(req.socket.remoteAddress);
    const viaProxy = peer !== undefined && this.trusted.has(peer);
    meta.remote = peer;

    if (this.trusted.size && !viaProxy) return refuse(403, "AUTH_FORBIDDEN", "direct-backend-bypass");
    if (viaProxy) {
      const proto = (header(req, "x-forwarded-proto") ?? "").split(",").pop()?.trim().toLowerCase();
      if (proto !== "https") return refuse(403, "AUTH_FORBIDDEN", "proxy-not-https");
      const forwardedFor = (header(req, "x-forwarded-for") ?? "").split(",").pop()?.trim();
      if (forwardedFor && isIP(forwardedFor)) meta.remote = forwardedFor;
    } else if (this.auth.mode === "loopback-unauthenticated" && !isLoopbackAddress(peer)) {
      return refuse(403, "AUTH_FORBIDDEN", "peer-not-loopback");
    }

    if (this.loopbackBind && !viaProxy) {
      let hostname: string;
      try {
        hostname = new URL(`http://${header(req, "host") ?? ""}`).hostname;
      } catch {
        return refuse(403, "AUTH_FORBIDDEN", "host-unparseable");
      }
      if (!isLoopbackAddress(hostname)) return refuse(403, "AUTH_FORBIDDEN", "host-not-loopback");
    }
    return { ok: true, viaProxy };
  }

  /**
   * The tailnet ingress listener: a Unix socket only `tailscale serve` is configured to reach
   * (the socket and its directory are the daemon user's, mode 0600 / 0700). Serve overwrites
   * `X-Forwarded-*`, strips client-supplied `Tailscale-*` headers and sends `Host: localhost`,
   * so the trusted-proxy and loopback `Host` rules do not apply here; these do.
   */
  private refuseIngress(
    req: IncomingMessage,
    meta: RequestMeta,
    refuse: Refuse,
    profile: TailnetIngressProfile,
  ): Extract<Admission, { ok: false }> | undefined {
    const forwardedFor = (header(req, "x-forwarded-for") ?? "").split(",").pop()?.trim();
    if (forwardedFor && isIP(forwardedFor)) meta.remote = forwardedFor;
    if (header(req, "tailscale-funnel-request") !== undefined) return refuse(403, "AUTH_FORBIDDEN", "ingress-funnel");
    const proto = (header(req, "x-forwarded-proto") ?? "").split(",").pop()?.trim().toLowerCase();
    if (proto !== "https") return refuse(403, "AUTH_FORBIDDEN", "ingress-not-https");
    if (
      profile.appCapability !== undefined &&
      !grantsCapability(header(req, "tailscale-app-capabilities"), profile.appCapability)
    )
      return refuse(403, "AUTH_FORBIDDEN", "ingress-app-capability");
    return undefined;
  }

  /**
   * The local network listener (#2015): the peer is the socket's own address and nothing a header
   * says, it must be in the listener's ranges, nothing may have relayed the request, and `Host`
   * must be a name the listener answers to (DNS rebinding).
   */
  private refuseLan(
    req: IncomingMessage,
    meta: RequestMeta,
    refuse: Refuse,
    profile: LanListenerProfile,
  ): Extract<Admission, { ok: false }> | undefined {
    const peer = normalizePeer(req.socket.remoteAddress);
    meta.remote = peer;
    if (!profile.peerAllowed(peer)) return refuse(403, "AUTH_FORBIDDEN", "lan-peer-not-allowed");
    if (relayed(req, true)) return refuse(403, "AUTH_FORBIDDEN", "lan-relayed");
    const host = (header(req, "host") ?? "").trim().toLowerCase();
    if (!profile.hosts().has(host)) return refuse(403, "AUTH_FORBIDDEN", "lan-host");
    return undefined;
  }

  /** Credentials never travel in a URL, whoever the caller turns out to be. */
  private refuseUrlCredential(req: IncomingMessage, refuse: Refuse): Extract<Admission, { ok: false }> | undefined {
    const query = new URL(req.url ?? "/", "http://daemon").searchParams;
    for (const key of query.keys())
      if (URL_CREDENTIAL_KEYS.includes(key.toLowerCase())) return refuse(401, "AUTH_INVALID", "credential-in-url");
    return undefined;
  }

  /** The rules every listener shares: Origin, no credential in the URL, and the credential. */
  private admitCaller(
    req: IncomingMessage,
    transport: RequestMeta["transport"],
    meta: RequestMeta,
    refuse: Refuse,
  ): Admission {
    const origin = header(req, "origin");
    if (origin !== undefined && !this.origins.has(origin)) return refuse(403, "AUTH_FORBIDDEN", "origin-not-allowed");

    const inUrl = this.refuseUrlCredential(req, refuse);
    if (inUrl) return inUrl;

    if (this.auth.mode === "loopback-unauthenticated") return { ok: true, principal: LOCAL_PRINCIPAL, meta };

    const presented = this.credentialOf(req, transport);
    if (presented === "malformed") return refuse(401, "AUTH_INVALID", "malformed");
    if (presented === undefined) return refuse(401, "AUTH_REQUIRED", "missing");
    const check = this.auth.credentials.authenticate(presented);
    if (!check.ok) return refuse(401, "AUTH_INVALID", check.reason, check.credentialId);
    return { ok: true, principal: check.principal, credentialId: check.principal.credentialId, meta };
  }

  /** Re-check a connection's credential; the loopback mode has none to lapse. */
  current(credentialId: string | undefined): CredentialCheck {
    if (this.auth.mode !== "token" || credentialId === undefined) return { ok: true, principal: LOCAL_PRINCIPAL };
    return this.auth.credentials.current(credentialId);
  }

  private credentialOf(req: IncomingMessage, transport: RequestMeta["transport"]): string | "malformed" | undefined {
    const found: string[] = [];
    const authorization = header(req, "authorization");
    if (authorization !== undefined) {
      const m = /^Bearer ([^\s,]+)$/.exec(authorization.trim());
      if (!m) return "malformed";
      found.push(m[1]!);
    }
    if (transport === "socket") {
      const offered = new Set<string>();
      for (const protocol of (header(req, "sec-websocket-protocol") ?? "").split(",")) {
        const p = protocol.trim();
        if (p.startsWith(SOCKET_BEARER_PREFIX)) offered.add(p.slice(SOCKET_BEARER_PREFIX.length));
        else if (p.startsWith(LEGACY_SOCKET_BEARER_PREFIX)) offered.add(p.slice(LEGACY_SOCKET_BEARER_PREFIX.length));
      }
      found.push(...offered);
    }
    if (found.length > 1) return "malformed";
    return found[0];
  }
}

/**
 * Whether serve's `Tailscale-App-Capabilities` value grants `capability`. Serve writes a JSON
 * object of the accepted capabilities the peer holds (RFC 2047-encoded only when it is not
 * ASCII, which a capability name and its JSON grants never need). Anything else is refused.
 */
function grantsCapability(value: string | undefined, capability: string): boolean {
  if (value === undefined || value.startsWith("=?")) return false;
  let parsed: unknown;
  try {
    parsed = JSON.parse(value);
  } catch {
    return false;
  }
  return (
    typeof parsed === "object" &&
    parsed !== null &&
    !Array.isArray(parsed) &&
    Object.prototype.hasOwnProperty.call(parsed, capability)
  );
}
