/**
 * Browser sessions for the daemon dashboard (#2006, docs/adr/0015-daemon-dashboard.md).
 *
 * A session is what a browser holds instead of a bearer credential. It is made once, from a
 * credential the person posts to `POST /dashboard/api/session`, and from then on the browser
 * presents only an opaque cookie. The session is that credential's principal and nothing more:
 * every request re-reads the credential (`CredentialStore.current`), so a revocation, an expiry
 * or a narrowed grant takes effect on the next request, exactly as on an open socket.
 *
 * - **The id is 256 random bits** and the daemon keeps only its SHA-256. A heap dump or a log
 *   line holding the table cannot be replayed as a cookie.
 * - **Memory only.** Nothing is written to disk, so a daemon restart ends every session.
 * - **Bound to the credential id and the listener** it was made on: a cookie set on the loopback
 *   listener is not a session on the tailnet ingress, and the reverse.
 * - **Lifetime:** idle `idleMs`, absolute `absoluteMs`, never past the credential's own expiry.
 * - **A new id at every sign-in.** `open` never reuses or extends an id, so a cookie planted
 *   before sign-in (session fixation) is never the one that becomes signed in.
 * - **At most `maxSessions`.** A sign-in beyond that ends the session used least recently.
 * - **A public id beside the secret** (#2017): `ds_` and 96 random bits, drawn apart from the
 *   cookie value, so the owner can list and revoke a session (`dashboard.sessions.*`) by a name
 *   that says nothing about the cookie and cannot be turned into one.
 */
import { createHash, randomBytes } from "node:crypto";
import type { DashboardListener, DashboardSessionLimits } from "./options.js";

/** A cookie value the daemon issued: 32 random bytes, base64url, no padding. */
const SESSION_VALUE = /^[A-Za-z0-9_-]{43}$/;

/** One live session, as the daemon holds it. The cookie value itself is never kept. */
export interface DashboardSession {
  /** The public id (#2017): what the owner lists and revokes, and what the audit log names. */
  readonly id: string;
  /** The principal the credential named at sign-in, for the audit log. */
  readonly principal: string;
  /** The credential the session was made from. Every request re-checks it. */
  readonly credentialId: string;
  readonly listener: DashboardListener;
  /** The client address the listener saw at sign-in, when it had one. */
  readonly remote?: string | undefined;
  readonly createdAt: number;
  lastUsedAt: number;
  /** The absolute end: `createdAt + absoluteMs`, or the credential's expiry if sooner. */
  readonly expiresAt: number;
}

/** Why a cookie is not a session. Audit only: the caller always gets the same answer. */
export type SessionMiss = "unknown" | "malformed" | "idle" | "expired" | "listener";

/** Why a session ended, for the `session.closed` audit record. */
export type SessionEnd =
  "signed-out" | "replaced" | "evicted" | "idle" | "expired" | "revoked" | `credential-${string}`;

export type SessionLookup =
  { ok: true; session: DashboardSession } | { ok: false; reason: SessionMiss; session?: DashboardSession | undefined };

function digest(value: string): string {
  return createHash("sha256").update(value, "utf8").digest("hex");
}

/** A new public id: 12 random bytes of its own, never derived from the cookie. */
function publicId(): string {
  return `ds_${randomBytes(12).toString("base64url")}`;
}

export class DashboardSessions {
  /** Keyed by the SHA-256 of the cookie value. */
  private readonly table = new Map<string, DashboardSession>();

  constructor(
    private readonly limits: Pick<DashboardSessionLimits, "idleMs" | "absoluteMs" | "maxSessions">,
    private readonly now: () => number = Date.now,
    /** Told about every session the table ends on its own (eviction, idle, expiry). */
    private readonly onEnd: (session: DashboardSession, why: SessionEnd) => void = () => {},
  ) {}

  /** How many sessions are live. */
  get size(): number {
    return this.table.size;
  }

  /**
   * Make a session for the credential `principal` came from, on `listener`, and return the
   * cookie value, which is never stored. The credential's expiry (ISO time) caps its lifetime.
   */
  open(
    principal: { id: string; credentialId: string; expiresAt?: string | undefined },
    listener: DashboardListener,
    remote?: string,
  ): { value: string; session: DashboardSession } {
    const credentialExpiresAt = principal.expiresAt;
    const now = this.now();
    this.sweep(now);
    while (this.table.size >= this.limits.maxSessions) this.evictLeastRecent();
    const credentialEnd = credentialExpiresAt === undefined ? Infinity : Date.parse(credentialExpiresAt);
    const ids = new Set([...this.table.values()].map((held) => held.id));
    let id = publicId();
    while (ids.has(id)) id = publicId();
    const session: DashboardSession = {
      id,
      principal: principal.id,
      credentialId: principal.credentialId,
      listener,
      ...(remote ? { remote: remote.slice(0, 200) } : {}),
      createdAt: now,
      lastUsedAt: now,
      expiresAt: Math.min(now + this.limits.absoluteMs, Number.isNaN(credentialEnd) ? now : credentialEnd),
    };
    for (;;) {
      const value = randomBytes(32).toString("base64url");
      const key = digest(value);
      if (this.table.has(key)) continue;
      this.table.set(key, session);
      return { value, session };
    }
  }

  /**
   * The session `value` names on `listener`, touched as used; or why there is none. A session
   * found idle or past its end is removed here.
   */
  resolve(value: string | undefined, listener: DashboardListener): SessionLookup {
    if (value === undefined || !SESSION_VALUE.test(value)) return { ok: false, reason: "malformed" };
    const key = digest(value);
    const session = this.table.get(key);
    if (!session) return { ok: false, reason: "unknown" };
    if (session.listener !== listener) return { ok: false, reason: "listener" };
    const now = this.now();
    const lapsed = this.lapsed(session, now);
    if (lapsed) {
      this.table.delete(key);
      this.onEnd(session, lapsed);
      return { ok: false, reason: lapsed, session };
    }
    session.lastUsedAt = now;
    return { ok: true, session };
  }

  /** End the session `value` names, if there is one. Answers the session it ended. */
  close(value: string | undefined): DashboardSession | undefined {
    if (value === undefined || !SESSION_VALUE.test(value)) return undefined;
    const key = digest(value);
    const session = this.table.get(key);
    if (session) this.table.delete(key);
    return session;
  }

  /**
   * Whether `session` is still a session, without counting as a use of it: what an open event
   * stream asks while it idles (#2007), so a tab left open does not keep its session from going
   * idle. A session found idle or past its end is removed here, as `resolve` removes it.
   */
  alive(session: DashboardSession): boolean {
    for (const [key, held] of this.table) {
      if (held !== session) continue;
      const lapsed = this.lapsed(session, this.now());
      if (!lapsed) return true;
      this.table.delete(key);
      this.onEnd(session, lapsed);
      return false;
    }
    return false;
  }

  /**
   * The live sessions, the most recently used first (#2017). Sessions found idle or past their end
   * are removed first, as on a request. Listing touches none of them.
   */
  list(): DashboardSession[] {
    this.sweep(this.now());
    return [...this.table.values()].sort((a, b) => b.lastUsedAt - a.lastUsedAt || b.createdAt - a.createdAt);
  }

  /**
   * End the live session whose public id is `id` (#2017), and answer it; `undefined` when no live
   * session has that id. The caller audits and closes its streams: the table does not call
   * `onEnd` for an end it was asked for, as it does not for `close`.
   */
  revoke(id: string): DashboardSession | undefined {
    this.sweep(this.now());
    for (const [key, session] of this.table) {
      if (session.id !== id) continue;
      this.table.delete(key);
      return session;
    }
    return undefined;
  }

  /** The time a session stops being usable if it is not used again. */
  idleEnd(session: DashboardSession): number {
    return Math.min(session.lastUsedAt + this.limits.idleMs, session.expiresAt);
  }

  private lapsed(session: DashboardSession, now: number): "idle" | "expired" | undefined {
    if (now >= session.expiresAt) return "expired";
    if (now >= session.lastUsedAt + this.limits.idleMs) return "idle";
    return undefined;
  }

  private sweep(now: number): void {
    for (const [key, session] of this.table) {
      const lapsed = this.lapsed(session, now);
      if (!lapsed) continue;
      this.table.delete(key);
      this.onEnd(session, lapsed);
    }
  }

  private evictLeastRecent(): void {
    let oldest: [string, DashboardSession] | undefined;
    for (const entry of this.table) if (!oldest || entry[1].lastUsedAt < oldest[1].lastUsedAt) oldest = entry;
    if (!oldest) return;
    this.table.delete(oldest[0]);
    this.onEnd(oldest[1], "evicted");
  }
}

/** How many failed sign-ins the limiter allows in its window, per address and per daemon. */
export interface SignInLimits {
  readonly perAddress: number;
  readonly perDaemon: number;
  readonly windowMs: number;
}

/** 5 failures a minute per client address, 30 a minute per daemon. */
export const SIGN_IN_LIMITS: SignInLimits = { perAddress: 5, perDaemon: 30, windowMs: 60_000 };

/** Addresses the limiter remembers at most; beyond it the stalest is forgotten. */
const MAX_TRACKED_ADDRESSES = 4096;

/**
 * One sign-in attempt holding a slot in the limiter, taken by `SignInLimiter.reserve` before the
 * request body is awaited. Settle it exactly once: `failed` counts it as a failed sign-in,
 * `succeeded` gives the slot back. Later calls do nothing.
 */
export interface SignInAttempt {
  failed(): void;
  succeeded(): void;
}

/**
 * Failed sign-ins in a sliding window. A sign-in is refused before its credential is read once
 * its address, or the daemon as a whole, has used up the window's failures.
 *
 * Attempts still in flight count against the same limits (`reserve`): a slot is taken
 * synchronously, before the body is read, and held until the attempt settles. So requests that
 * arrive together cannot all pass the check and then all fail: at most `perAddress` attempts
 * from one address, and `perDaemon` in all, are ever past the check without a recorded outcome.
 */
export class SignInLimiter {
  private readonly byAddress = new Map<string, number[]>();
  private daemon: number[] = [];
  /** Attempts reserved and not yet settled. */
  private readonly pendingByAddress = new Map<string, number>();
  private pendingDaemon = 0;

  constructor(
    private readonly limits: SignInLimits = SIGN_IN_LIMITS,
    private readonly now: () => number = Date.now,
  ) {}

  /**
   * `undefined` to go ahead; otherwise the whole seconds until a sign-in may be tried. Counts
   * recorded failures and attempts still in flight.
   */
  retryAfter(address: string): number | undefined {
    const now = this.now();
    const from = now - this.limits.windowMs;
    this.daemon = this.daemon.filter((at) => at > from);
    const mine = (this.byAddress.get(address) ?? []).filter((at) => at > from);
    if (mine.length) this.byAddress.set(address, mine);
    else this.byAddress.delete(address);
    const waits: number[] = [];
    if (mine.length >= this.limits.perAddress) waits.push(mine[mine.length - this.limits.perAddress]!);
    if (this.daemon.length >= this.limits.perDaemon)
      waits.push(this.daemon[this.daemon.length - this.limits.perDaemon]!);
    if (waits.length) {
      const until = Math.max(...waits) + this.limits.windowMs;
      return Math.max(1, Math.ceil((until - now) / 1000));
    }
    // Full only because of attempts still in flight: one of them settles soon.
    const pending = this.pendingByAddress.get(address) ?? 0;
    if (mine.length + pending >= this.limits.perAddress) return 1;
    if (this.daemon.length + this.pendingDaemon >= this.limits.perDaemon) return 1;
    return undefined;
  }

  /**
   * Check the limits and, if there is room, take a slot for one attempt from `address`, in one
   * synchronous step. Answers the slot, or the whole seconds to wait.
   */
  reserve(address: string): { ok: true; attempt: SignInAttempt } | { ok: false; retryAfter: number } {
    const wait = this.retryAfter(address);
    if (wait !== undefined) return { ok: false, retryAfter: wait };
    this.pendingDaemon += 1;
    this.pendingByAddress.set(address, (this.pendingByAddress.get(address) ?? 0) + 1);
    let settled = false;
    const release = () => {
      if (settled) return false;
      settled = true;
      this.pendingDaemon -= 1;
      const left = (this.pendingByAddress.get(address) ?? 1) - 1;
      if (left > 0) this.pendingByAddress.set(address, left);
      else this.pendingByAddress.delete(address);
      return true;
    };
    return {
      ok: true,
      attempt: {
        failed: () => {
          if (release()) this.failed(address);
        },
        succeeded: () => void release(),
      },
    };
  }

  /** Count a failed sign-in from `address`. */
  failed(address: string): void {
    const now = this.now();
    this.daemon.push(now);
    const mine = this.byAddress.get(address) ?? [];
    this.byAddress.delete(address);
    mine.push(now);
    this.byAddress.set(address, mine);
    // A Map iterates in insertion order and an address is re-inserted on each failure, so the
    // first key is the one that failed longest ago.
    while (this.byAddress.size > MAX_TRACKED_ADDRESSES) {
      const stalest = this.byAddress.keys().next().value;
      if (stalest === undefined) break;
      this.byAddress.delete(stalest);
    }
  }
}
