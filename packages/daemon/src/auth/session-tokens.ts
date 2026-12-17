/**
 * Session capability tokens (#1855; ADR 0013 "The stdio shim"): what lets a stdio MCP server
 * launched beside an agent (`orrery mcp --toolset <name>`) make one subject's tool calls and
 * nothing else. Generic: a peer participant is one subject kind; a coordinator session is another.
 *
 * A token is not a principal credential, and an agent still holds none:
 * - Bound to one subject (kind, id and generation) and one toolset. A subject's new generation
 *   revokes its older tokens; the subject's end revokes them all.
 * - Taken only on `SESSION_RPC_PATH`, from a loopback peer, for its toolset's methods. Any other
 *   use, and any token that is unknown, expired, revoked or for another toolset, is the same
 *   `AUTH_INVALID` with the same text, so a token reveals nothing about another.
 * - Short-lived (`SESSION_TOKEN_TTL_MS`), renewable while its subject lives.
 * - Handed to the stdio server by environment variable or an inherited file descriptor, never
 *   written to the workspace. This store keeps only the secret's digest, in memory: a daemon
 *   restart ends every token, as it ends the sessions that held them.
 * - Grants nothing by itself: every call still runs every check its toolset makes (for peers, the
 *   run owner's live `peers.use`, the participant's grant and generation).
 * - May be issued provisional (`pending`), before its subject's generation exists: until `bind`
 *   names the generation its subject actually took, it lists its toolset's tools (so the stdio
 *   server can start, and be seen to, while its session opens) and does nothing else, and it is
 *   revoked like any other. So a token handed to a process before a session opens speaks for exactly the generation
 *   that session was given, never one predicted from a snapshot.
 * - Holds for the whole of a call, not only its start: a call in flight runs under a `fence` whose
 *   signal aborts when the token is revoked, and its answer is released only if `isLive` still
 *   holds for the same claims when it is ready.
 */
import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import { newId } from "@orrery/core";
import {
  ProtocolFault,
  SESSION_TOKEN_PREFIX,
  SESSION_TOOLSETS,
  isSessionToolsetName,
  type SessionToolsetName,
} from "@orrery/protocol";
import type { AuditSink } from "./audit.js";
import { AUTH_INVALID_MESSAGE } from "./errors.js";

/** How long one token lives before it must be renewed. */
export const SESSION_TOKEN_TTL_MS = 10 * 60_000;
/** The most tokens one store holds at once: a bound, not a quota anyone should reach. */
export const SESSION_TOKENS_MAX = 4_096;

/** Whom a token speaks for. Attributes are ids for the toolset (a participant's scope and step run). */
export interface SessionSubject {
  readonly kind: string;
  readonly id: string;
  /** The subject's generation; 0 on a provisional token, until `bind` names it. */
  readonly generation: number;
  readonly attributes?: Readonly<Record<string, string>>;
}

/** Why a token stopped working, for the audit log. */
export type SessionTokenRevocation =
  "generation-advanced" | "subject-ended" | "expired" | "owner-revoked" | "daemon-stopped";

/** What the store keeps about a token it issued. Never the secret. */
export interface SessionTokenClaims {
  readonly tokenId: string;
  readonly toolset: SessionToolsetName;
  readonly subject: SessionSubject;
  /** ISO 8601. */
  readonly issuedAt: string;
  /** ISO 8601. */
  readonly expiresAt: string;
  /** Issued before its subject's generation was known, and not bound yet: it may only list tools. */
  readonly provisional?: true;
}

export interface SessionTokenIssue {
  readonly claims: SessionTokenClaims;
  /** For the stdio server's environment or file descriptor, and nowhere else. Never logged. */
  readonly secret: string;
}

interface Held {
  claims: SessionTokenClaims;
  readonly digest: Buffer;
  /** Provisional: issued before its subject's generation was known, and refused until `bind`. */
  pending: boolean;
}

const validGeneration = (generation: number) => Number.isSafeInteger(generation) && generation >= 1;

const digestOf = (secret: string) => createHash("sha256").update(secret, "utf8").digest();
const TOKEN_ID = /^stk_[0-9A-HJKMNP-TV-Z]{26}$/;

/** The one refusal for any token that does not verify, whatever the reason. */
export const sessionTokenInvalid = (): ProtocolFault => new ProtocolFault("AUTH_INVALID", AUTH_INVALID_MESSAGE);

export class SessionTokenStore {
  private readonly tokens = new Map<string, Held>();
  /** The calls in flight on each token, aborted when it is revoked. */
  private readonly fences = new Map<string, Set<AbortController>>();
  /** Tokens whose stdio server listed its tools, and who waits to hear it did. */
  private readonly served = new Set<string>();
  private readonly servedWaiters = new Map<string, Set<(served: boolean) => void>>();
  private readonly now: () => number;
  /** How long a token lives from its issue or last renewal. */
  readonly ttlMs: number;
  private readonly onRevoke: ((claims: SessionTokenClaims, reason: SessionTokenRevocation) => void) | undefined;
  private readonly onIssue: ((claims: SessionTokenClaims) => void) | undefined;
  private readonly onBind: ((claims: SessionTokenClaims) => void) | undefined;

  constructor(
    options: {
      now?: () => number;
      ttlMs?: number;
      /** A token was issued (provisional or not): for the audit log. Claims only, never the secret. */
      onIssue?: (claims: SessionTokenClaims) => void;
      /** A provisional token was bound to its subject's generation: for the audit log. Claims only. */
      onBind?: (claims: SessionTokenClaims) => void;
      /** A token was revoked or expired: for the audit log. Claims only. */
      onRevoke?: (claims: SessionTokenClaims, reason: SessionTokenRevocation) => void;
    } = {},
  ) {
    this.now = options.now ?? Date.now;
    this.ttlMs = options.ttlMs ?? SESSION_TOKEN_TTL_MS;
    this.onRevoke = options.onRevoke;
    this.onIssue = options.onIssue;
    this.onBind = options.onBind;
  }

  /**
   * Issue a token for `subject` on `toolset`. Refuses a subject kind the toolset does not serve.
   * `pending`: a provisional token, whose subject's generation is not known yet (give 0); it is
   * refused everywhere until `bind`.
   */
  issue(input: { toolset: SessionToolsetName; subject: SessionSubject; pending?: boolean }): SessionTokenIssue {
    if (!isSessionToolsetName(input.toolset)) throw new Error(`unknown toolset ${String(input.toolset)}`);
    if (SESSION_TOOLSETS[input.toolset].subjectKind !== input.subject.kind)
      throw new Error(`toolset ${input.toolset} does not serve subject kind ${input.subject.kind}`);
    if (input.pending ? input.subject.generation !== 0 : !validGeneration(input.subject.generation))
      throw new Error(
        input.pending
          ? "a provisional session token's subject has no generation yet (0)"
          : "a session token's subject needs a generation of 1 or more",
      );
    this.purge();
    if (this.tokens.size >= SESSION_TOKENS_MAX) throw new Error("too many session tokens are live");
    const now = this.now();
    const tokenId = newId("stk", now);
    const secret = `${SESSION_TOKEN_PREFIX}.${tokenId}.${randomBytes(32).toString("base64url")}`;
    const claims: SessionTokenClaims = {
      tokenId,
      toolset: input.toolset,
      subject: {
        kind: input.subject.kind,
        id: input.subject.id,
        generation: input.subject.generation,
        ...(input.subject.attributes ? { attributes: { ...input.subject.attributes } } : {}),
      },
      issuedAt: new Date(now).toISOString(),
      expiresAt: new Date(now + this.ttlMs).toISOString(),
      ...(input.pending ? { provisional: true as const } : {}),
    };
    this.tokens.set(tokenId, { claims, digest: digestOf(secret), pending: input.pending === true });
    this.onIssue?.(claims);
    return { claims, secret };
  }

  /**
   * Bind a provisional token to the generation its subject took. Returns the live claims, or
   * undefined when the token is gone (revoked or expired meanwhile), or was bound already.
   */
  bind(tokenId: string, generation: number): SessionTokenClaims | undefined {
    if (!validGeneration(generation)) throw new Error("a session token's subject needs a generation of 1 or more");
    const held = this.tokens.get(tokenId);
    if (!held?.pending) return undefined;
    if (Date.parse(held.claims.expiresAt) <= this.now()) {
      this.drop(tokenId, "expired");
      return undefined;
    }
    held.pending = false;
    const { provisional: _provisional, ...claims } = held.claims;
    held.claims = { ...claims, subject: { ...claims.subject, generation } };
    this.onBind?.(held.claims);
    return held.claims;
  }

  /** Whether `presented` looks like a session token at all (and so is never a principal credential). */
  static looksLike(presented: string): boolean {
    return presented.startsWith(`${SESSION_TOKEN_PREFIX}.`);
  }

  /**
   * The claims of a live token for `toolset`, or `AUTH_INVALID`. A provisional token verifies only
   * where the caller says it may (`provisional`: listing tools), and its claims say so.
   */
  verify(presented: string, toolset: SessionToolsetName, options: { provisional?: boolean } = {}): SessionTokenClaims {
    const [prefix, tokenId, secret, ...rest] = presented.split(".");
    if (prefix !== SESSION_TOKEN_PREFIX || !tokenId || !secret || rest.length || !TOKEN_ID.test(tokenId))
      throw sessionTokenInvalid();
    const held = this.tokens.get(tokenId);
    if (!held) throw sessionTokenInvalid();
    const presentedDigest = digestOf(presented);
    if (!timingSafeEqual(presentedDigest, held.digest)) throw sessionTokenInvalid();
    if (Date.parse(held.claims.expiresAt) <= this.now()) {
      this.drop(tokenId, "expired");
      throw sessionTokenInvalid();
    }
    if ((held.pending && !options.provisional) || held.claims.toolset !== toolset) throw sessionTokenInvalid();
    return held.claims;
  }

  /** The claims of a live token, whichever its toolset, or `AUTH_INVALID`: to find which toolset it is for. */
  identify(presented: string, options: { provisional?: boolean } = {}): SessionTokenClaims {
    const tokenId = presented.split(".")[1] ?? "";
    const held = TOKEN_ID.test(tokenId) ? this.tokens.get(tokenId) : undefined;
    if (!held) throw sessionTokenInvalid();
    return this.verify(presented, held.claims.toolset, options);
  }

  /**
   * A bearer-authenticated listing was made with the token: some process holding it reached this
   * daemon's endpoint and listed the toolset's tools. Evidence of readiness only: it does not say
   * which process made the call (the shim, or anything else the token was visible to), nor that the
   * shim is isolated. Resolves whoever waits in `whenServed`.
   */
  markServed(tokenId: string): void {
    if (!this.tokens.has(tokenId) || this.served.has(tokenId)) return;
    this.served.add(tokenId);
    for (const resolve of this.servedWaiters.get(tokenId) ?? []) resolve(true);
    this.servedWaiters.delete(tokenId);
  }

  /**
   * Whether a bearer-authenticated listing was made with the token (`markServed`): true at once if
   * one was, otherwise as soon as one is; false after `timeoutMs`, or when the token is revoked.
   * Readiness, not the identity of the process that listed.
   */
  whenServed(tokenId: string, timeoutMs: number): Promise<boolean> {
    if (this.served.has(tokenId)) return Promise.resolve(true);
    if (!this.tokens.has(tokenId)) return Promise.resolve(false);
    return new Promise<boolean>((resolve) => {
      let waiters = this.servedWaiters.get(tokenId);
      if (!waiters) this.servedWaiters.set(tokenId, (waiters = new Set()));
      const settle = (value: boolean) => {
        clearTimeout(timer);
        this.servedWaiters.get(tokenId)?.delete(settle);
        resolve(value);
      };
      const timer = setTimeout(() => settle(false), Math.max(0, timeoutMs));
      timer.unref?.();
      waiters.add(settle);
    });
  }

  /**
   * Whether the token `claims` came from is still live for the same subject, generation and
   * toolset: checked again before a call's answer is released, since a call can outlive the token.
   */
  isLive(claims: SessionTokenClaims): boolean {
    const held = this.tokens.get(claims.tokenId);
    // A provisional token is live (for listing tools) only while it is still provisional.
    if (!held || held.pending !== (claims.provisional === true)) return false;
    if (Date.parse(held.claims.expiresAt) <= this.now()) {
      this.drop(claims.tokenId, "expired");
      return false;
    }
    const a = held.claims.subject;
    const b = claims.subject;
    return (
      held.claims.toolset === claims.toolset && a.kind === b.kind && a.id === b.id && a.generation === b.generation
    );
  }

  /**
   * A fence for one call in flight on a token: its signal aborts when the token is revoked (its
   * subject moved on or ended, or it was revoked by id), so a long call such as a wait stops
   * rather than going on for a session whose authority ended. Already aborted for a token that is
   * gone. `release` when the call ends.
   */
  fence(tokenId: string): { readonly signal: AbortSignal; release(): void } {
    const controller = new AbortController();
    if (!this.tokens.has(tokenId)) {
      controller.abort(sessionTokenInvalid());
      return { signal: controller.signal, release: () => undefined };
    }
    let calls = this.fences.get(tokenId);
    if (!calls) this.fences.set(tokenId, (calls = new Set()));
    calls.add(controller);
    return {
      signal: controller.signal,
      release: () => {
        const set = this.fences.get(tokenId);
        set?.delete(controller);
        if (set?.size === 0) this.fences.delete(tokenId);
      },
    };
  }

  /**
   * Extend a live token's life by one TTL from now. Returns the new claims, or undefined when it is
   * gone or still provisional.
   */
  renew(tokenId: string): SessionTokenClaims | undefined {
    const held = this.tokens.get(tokenId);
    // A provisional token lives one TTL at most: renewal starts once it is bound.
    if (!held || held.pending) return undefined;
    if (Date.parse(held.claims.expiresAt) <= this.now()) {
      this.drop(tokenId, "expired");
      return undefined;
    }
    held.claims = { ...held.claims, expiresAt: new Date(this.now() + this.ttlMs).toISOString() };
    return held.claims;
  }

  /**
   * Revoke a subject's tokens: all of them, or only those of a generation below `below` (the
   * subject moved on; a provisional token has no generation yet and is kept: `bind` names it).
   * Returns how many it revoked.
   */
  revokeSubject(input: { kind: string; id: string; below?: number; reason: SessionTokenRevocation }): number {
    let revoked = 0;
    for (const [tokenId, held] of [...this.tokens]) {
      const { subject } = held.claims;
      if (subject.kind !== input.kind || subject.id !== input.id) continue;
      if (input.below !== undefined && (held.pending || subject.generation >= input.below)) continue;
      this.drop(tokenId, input.reason);
      revoked++;
    }
    return revoked;
  }

  revoke(tokenId: string, reason: SessionTokenRevocation): boolean {
    if (!this.tokens.has(tokenId)) return false;
    this.drop(tokenId, reason);
    return true;
  }

  /** Every token, at the daemon's stop. */
  revokeAll(reason: SessionTokenRevocation = "daemon-stopped"): void {
    for (const tokenId of [...this.tokens.keys()]) this.drop(tokenId, reason);
  }

  /** Live tokens, for tests and diagnostics: claims only. */
  get size(): number {
    this.purge();
    return this.tokens.size;
  }

  private purge(): void {
    const now = this.now();
    for (const [tokenId, held] of [...this.tokens])
      if (Date.parse(held.claims.expiresAt) <= now) this.drop(tokenId, "expired");
  }

  private drop(tokenId: string, reason: SessionTokenRevocation): void {
    const held = this.tokens.get(tokenId);
    if (!held) return;
    this.tokens.delete(tokenId);
    this.served.delete(tokenId);
    for (const settle of this.servedWaiters.get(tokenId) ?? []) settle(false);
    this.servedWaiters.delete(tokenId);
    const calls = this.fences.get(tokenId);
    this.fences.delete(tokenId);
    for (const controller of calls ?? []) controller.abort(sessionTokenInvalid());
    this.onRevoke?.(held.claims, reason);
  }
}

/**
 * The audit hooks for a store (`session.token` records): each token's issue, its binding to a
 * generation and its end, with the reason. Identifiers only: the token id, toolset, subject kind,
 * id and generation. Never the secret, which the store never hands to these hooks.
 */
export function sessionTokenAudit(audit: AuditSink): {
  onIssue: (claims: SessionTokenClaims) => void;
  onBind: (claims: SessionTokenClaims) => void;
  onRevoke: (claims: SessionTokenClaims, reason: SessionTokenRevocation) => void;
} {
  const record = (claims: SessionTokenClaims, operation: string, reason?: string) =>
    audit.record({
      at: new Date().toISOString(),
      event: "session.token",
      transport: "engine",
      operation,
      target: {
        tokenId: claims.tokenId,
        toolset: claims.toolset,
        subjectKind: claims.subject.kind,
        subject: claims.subject.id,
        generation: String(claims.subject.generation),
        ...(claims.provisional ? { provisional: "true" } : {}),
      },
      outcome: "succeeded",
      ...(reason ? { reason } : {}),
    });
  return {
    onIssue: (claims) => record(claims, "session.token.issue"),
    onBind: (claims) => record(claims, "session.token.bind"),
    onRevoke: (claims, reason) => record(claims, "session.token.revoke", reason),
  };
}
