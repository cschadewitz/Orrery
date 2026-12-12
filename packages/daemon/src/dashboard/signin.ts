/**
 * Approve-in-app sign-in (#2018, protocol 2.99): the daemon's table of browsers waiting for the
 * owner to approve them.
 *
 * A browser asks (`POST /dashboard/api/signin`) and gets two things: a short code it shows, and
 * a pre-session cookie it cannot read. The code is what the owner types; the cookie is what
 * claims the approval. So a code read off a screen over someone's shoulder signs nobody in: the
 * browser that asked holds the only cookie that turns the approval into a session.
 *
 * - **The cookie value is 256 random bits**, and the table keeps only its SHA-256, as the
 *   session table does (`sessions.ts`).
 * - **The code is 8 characters** from `DASHBOARD_SIGNIN_CODE_ALPHABET` (31 characters), drawn
 *   apart from the cookie. `answer` compares a typed code with every waiting request in
 *   constant time, and never stops at the first match.
 * - **Short-lived and bounded.** A request lives `ttlMs`; at most `maxWaiting` wait at once; a
 *   code that matches none counts as a wrong answer against every one waiting, and the
 *   `maxWrongAnswers`th voids it. At most `maxWrongAnswers × maxWaiting` guesses are ever tried
 *   against codes that live 5 minutes.
 * - **Used once.** An approved request is claimed by the first `signin/wait` with its cookie and
 *   leaves the table. One that is never claimed has its credential revoked when it ends
 *   (`onUnclaimed`), so an approval nobody collected does not leave a credential behind.
 * - **Memory only**, like the sessions: a restart ends every request.
 * - **It says when the waiting list changed** (protocol 2.106): `onChange` listeners hear that a
 *   request was made, approved, denied, voided, replaced or ended, and nothing about which, so the
 *   `dashboard.signin.changed` push built on it carries no code. A request ends at a known time,
 *   so the table keeps one unref'd timer for the earliest end and sweeps then: an expiry is heard
 *   when it happens, not at the next call that happens to sweep.
 *
 * The table issues nothing and opens no session: the owner method (`owner.ts`) issues the
 * credential and the route (`routes.ts`) makes the session, so the session is made exactly as a
 * pasted credential's is.
 */
import { createHash, randomBytes, randomInt, timingSafeEqual } from "node:crypto";
import {
  DASHBOARD_SIGNIN_CODE_ALPHABET,
  DASHBOARD_SIGNIN_CODE_LENGTH,
  DASHBOARD_SIGNIN_LIMITS,
  normalizeSignInCode,
} from "@orrery/protocol";
import type { DashboardListener } from "./options.js";

/** A pre-session cookie value the daemon issued: 32 random bytes, base64url, no padding. */
const PENDING_VALUE = /^[A-Za-z0-9_-]{43}$/;

export interface SignInLimits {
  readonly ttlMs: number;
  readonly maxWaiting: number;
  readonly maxWrongAnswers: number;
}

/** One request, as the daemon holds it. Neither the cookie value nor a token is ever kept. */
export interface SignInRequest {
  /** The code, normalized: 8 characters, no hyphen. */
  readonly code: string;
  readonly listener: DashboardListener;
  readonly remote?: string | undefined;
  readonly createdAt: number;
  readonly expiresAt: number;
  /** `approving` while the owner's approval issues its credential. */
  state: "waiting" | "approving" | "approved";
  wrong: number;
  /** The credential issued for it, once approved. Its token was never kept. */
  credentialId?: string;
}

/** Why a request left the table without being claimed. */
export type SignInEnd = "expired" | "denied" | "voided" | "replaced";

export type StartResult =
  | { ok: true; value: string; request: SignInRequest; replaced?: SignInRequest | undefined }
  | { ok: false; reason: "full" };

export type WaitLookup =
  { ok: true; request: SignInRequest } | { ok: false; reason: "malformed" | "unknown" | "listener" | "expired" };

function digest(value: string): string {
  return createHash("sha256").update(value, "utf8").digest("hex");
}

/** A new code: each character drawn uniformly (`randomInt` has no modulo bias). */
function drawCode(): string {
  let code = "";
  for (let i = 0; i < DASHBOARD_SIGNIN_CODE_LENGTH; i++)
    code += DASHBOARD_SIGNIN_CODE_ALPHABET[randomInt(DASHBOARD_SIGNIN_CODE_ALPHABET.length)];
  return code;
}

/** What a change listener hears: only when, by the table's clock. */
export interface SignInChange {
  readonly at: string;
}

export class DashboardSignIns {
  /** Keyed by the SHA-256 of the pre-session cookie value. */
  private readonly table = new Map<string, SignInRequest>();
  private readonly listeners = new Set<(change: SignInChange) => void>();
  /** The one timer, set for the earliest end of a request held. */
  private timer: { at: number; handle: ReturnType<typeof setTimeout> } | undefined;

  constructor(
    private readonly limits: SignInLimits = DASHBOARD_SIGNIN_LIMITS,
    private readonly now: () => number = Date.now,
    /** Told about every request that ends without being claimed, approved or not. */
    private readonly onEnd: (request: SignInRequest, why: SignInEnd) => void = () => {},
  ) {}

  /**
   * Hear every change to the waiting list (2.106): a request made, approved, denied, voided,
   * replaced or ended. The listener is told when, and nothing about the request. Returns the
   * detach.
   */
  onChange(listener: (change: SignInChange) => void): () => void {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }

  /** Stop the expiry timer: the daemon is closing. Requests already held stay until swept. */
  close(): void {
    if (this.timer) clearTimeout(this.timer.handle);
    this.timer = undefined;
  }

  /** Tell every listener; one that throws does not stop the rest or the caller. */
  private changed(): void {
    const change: SignInChange = { at: new Date(this.now()).toISOString() };
    for (const listener of [...this.listeners])
      try {
        listener(change);
      } catch {
        // A listener's failure is its own.
      }
  }

  /** Keep the timer on the earliest end of a request held, or none when nothing is held. */
  private schedule(): void {
    let earliest: number | undefined;
    for (const request of this.table.values())
      if (earliest === undefined || request.expiresAt < earliest) earliest = request.expiresAt;
    if (this.timer && this.timer.at === earliest) return;
    if (this.timer) clearTimeout(this.timer.handle);
    this.timer = undefined;
    if (earliest === undefined) return;
    const handle = setTimeout(
      () => {
        this.timer = undefined;
        this.sweep();
        this.schedule();
      },
      Math.max(0, earliest - this.now()),
    );
    // A request waiting must not be what keeps the process alive.
    handle.unref?.();
    this.timer = { at: earliest, handle };
  }

  /** Requests held now, waiting, approving or approved. */
  get size(): number {
    this.sweep();
    return this.table.size;
  }

  /**
   * Make a request on `listener` and return its pre-session cookie value, which is never stored.
   * `previous` is the cookie the browser already holds: its request, if any, is replaced, so one
   * browser holds one request. `full` when `maxWaiting` are already held.
   */
  start(listener: DashboardListener, remote: string | undefined, previous: string | undefined): StartResult {
    this.sweep();
    const replacedKey = previous !== undefined && PENDING_VALUE.test(previous) ? digest(previous) : undefined;
    const replaced = replacedKey ? this.table.get(replacedKey) : undefined;
    if (replaced && replacedKey) {
      this.table.delete(replacedKey);
      this.onEnd(replaced, "replaced");
    }
    if (this.table.size >= this.limits.maxWaiting) {
      if (replaced) this.moved();
      return { ok: false, reason: "full" };
    }
    const codes = new Set([...this.table.values()].map((held) => held.code));
    let code = drawCode();
    while (codes.has(code)) code = drawCode();
    const now = this.now();
    const request: SignInRequest = {
      code,
      listener,
      ...(remote ? { remote: remote.slice(0, 200) } : {}),
      createdAt: now,
      expiresAt: now + this.limits.ttlMs,
      state: "waiting",
      wrong: 0,
    };
    for (;;) {
      const value = randomBytes(32).toString("base64url");
      const key = digest(value);
      if (this.table.has(key)) continue;
      this.table.set(key, request);
      this.moved();
      return { ok: true, value, request, ...(replaced ? { replaced } : {}) };
    }
  }

  /** The request a pre-session cookie names on `listener`, or why there is none. Touches nothing. */
  lookup(value: string | undefined, listener: DashboardListener): WaitLookup {
    if (value === undefined || !PENDING_VALUE.test(value)) return { ok: false, reason: "malformed" };
    const key = digest(value);
    const request = this.table.get(key);
    if (!request) return { ok: false, reason: "unknown" };
    if (request.listener !== listener) return { ok: false, reason: "listener" };
    if (this.now() >= request.expiresAt) {
      this.table.delete(key);
      this.onEnd(request, "expired");
      this.moved();
      return { ok: false, reason: "expired" };
    }
    return { ok: true, request };
  }

  /**
   * Take the approved request `value` names out of the table, once: the caller makes the session.
   * `undefined` when it is not (or no longer) an approved request on `listener`.
   */
  claim(value: string, listener: DashboardListener): SignInRequest | undefined {
    const found = this.lookup(value, listener);
    if (!found.ok || found.request.state !== "approved") return undefined;
    this.table.delete(digest(value));
    // An approved request was already off the waiting list: only the timer moves.
    this.schedule();
    return found.request;
  }

  /** The waiting requests, the newest first. Approving and approved ones are not waiting. */
  waiting(): SignInRequest[] {
    this.sweep();
    return [...this.table.values()]
      .filter((request) => request.state === "waiting")
      .sort((a, b) => b.createdAt - a.createdAt);
  }

  /**
   * The owner's answer to `typed`: the waiting request it names, now marked `approving` (for an
   * approval) or removed (for a denial); or `undefined`, which counts one wrong answer against
   * every waiting request and voids any that reaches `maxWrongAnswers`.
   *
   * Every waiting request's code is compared, in constant time, whatever matched first.
   */
  answer(typed: string, approve: boolean): SignInRequest | undefined {
    this.sweep();
    const code = normalizeSignInCode(typed);
    const given = Buffer.from(code ?? "\0".repeat(DASHBOARD_SIGNIN_CODE_LENGTH), "utf8");
    let match: [string, SignInRequest] | undefined;
    for (const entry of this.table) {
      const held = Buffer.from(entry[1].code, "utf8");
      const same = given.length === held.length && timingSafeEqual(given, held);
      if (same && code !== undefined && entry[1].state === "waiting" && !match) match = entry;
    }
    if (!match) {
      let voided = false;
      for (const [key, request] of this.table) {
        if (request.state !== "waiting") continue;
        request.wrong += 1;
        if (request.wrong >= this.limits.maxWrongAnswers) {
          this.table.delete(key);
          this.onEnd(request, "voided");
          voided = true;
        }
      }
      // A wrong answer that voids nothing changes nothing `pending` shows.
      if (voided) this.moved();
      return undefined;
    }
    const [key, request] = match;
    if (approve) {
      request.state = "approving";
      this.changed();
    } else {
      this.table.delete(key);
      this.onEnd(request, "denied");
      this.moved();
    }
    return request;
  }

  /**
   * The approval of `request` issued `credentialId`. `false` when the request left the table
   * meanwhile (it expired while the credential was issued): the caller revokes the credential.
   */
  approved(request: SignInRequest, credentialId: string): boolean {
    this.sweep();
    if (![...this.table.values()].includes(request) || request.state !== "approving") return false;
    request.state = "approved";
    request.credentialId = credentialId;
    return true;
  }

  /** The approval of `request` failed to issue: it waits again, if it still lives. */
  failed(request: SignInRequest): void {
    if (request.state !== "approving") return;
    request.state = "waiting";
    if ([...this.table.values()].includes(request)) this.changed();
  }

  /** Remove every request that has ended. */
  sweep(): void {
    const now = this.now();
    let swept = false;
    for (const [key, request] of this.table) {
      if (now < request.expiresAt) continue;
      this.table.delete(key);
      this.onEnd(request, "expired");
      swept = true;
    }
    if (swept) this.moved();
  }

  /** The table lost or gained a request: move the timer and tell the listeners. */
  private moved(): void {
    this.schedule();
    this.changed();
  }
}
