/**
 * The session toolset endpoint (#1855): `POST /session-rpc`, the one place a session capability
 * token is taken. Table-driven: a token names its toolset, the toolset names its call method, and
 * `session.tools.list` lists its tools. Anything else (another method, a toolset this daemon does
 * not serve, a principal credential, a token that does not verify) is the same `AUTH_INVALID`.
 *
 * The transport rules are narrower than `/rpc`'s: a loopback peer only (a local agent, or one on
 * an SSH host through its tunnel) that is not a trusted proxy, no relay header, no `Origin`, the
 * token in `Authorization: Bearer` only, and a body of at most 64 KiB.
 *
 * Authority is checked for the whole call, not only at its start: the toolset runs under a signal
 * that aborts when the token is revoked, it is given `live` to check the same claims again at its
 * own durable writes (revocation by id and expiry included, which a signal alone does not see), and
 * its answer (result or error) is released only if the token is still live for the same claims
 * when the call returns. A provisional token (issued before its session opened, not bound to a
 * generation yet) lists tools and calls nothing. Otherwise the caller gets the same `AUTH_INVALID`
 * as for any token that does not verify, and nothing of the call's outcome.
 */
import type { IncomingMessage } from "node:http";
import { OrreryError, describeErrorForClient } from "@orrery/core";
import { isProtocolFault } from "@orrery/protocol";
import {
  ProtocolFault,
  RequestMessageSchema,
  SESSION_TOOLSETS,
  SESSION_TOOLS_LIST_METHOD,
  SessionToolCallParamsSchema,
  SessionToolsListParamsSchema,
  protocolError,
  type SessionToolCallParams,
  type SessionToolCallResult,
  type SessionToolDefinition,
  type SessionToolsetName,
} from "@orrery/protocol";
import type { AuditSink } from "./auth/audit.js";
import { AUTH_INVALID_MESSAGE } from "./auth/errors.js";
import { SessionTokenStore, type SessionTokenClaims } from "./auth/session-tokens.js";
import { carriesRelayHeaders, isLoopbackAddress } from "./auth/transport.js";

/** One toolset's server side: its tools for a subject, and one call. */
export interface SessionToolset {
  list(claims: SessionTokenClaims, signal: AbortSignal): Promise<readonly SessionToolDefinition[]>;
  /**
   * One call. `signal` aborts when the token is revoked or the request ends. `live` says whether
   * the token is still live for `claims` now (expiry included): a toolset that writes checks it at
   * the write itself, under its store's lock, and refuses the write when it is false.
   */
  call(
    claims: SessionTokenClaims,
    params: SessionToolCallParams,
    signal: AbortSignal,
    live: () => boolean,
  ): Promise<SessionToolCallResult>;
}

export type SessionToolsets = Partial<Record<SessionToolsetName, SessionToolset>>;

export interface SessionRpcOptions {
  readonly tokens: SessionTokenStore;
  readonly toolsets: SessionToolsets;
  readonly audit?: AuditSink | undefined;
}

export const SESSION_RPC_MAX_BODY = 64 * 1024;

export interface SessionRpcAnswer {
  readonly status: number;
  readonly body: unknown;
}

const invalid = (id: unknown = 0): SessionRpcAnswer => ({
  status: 401,
  body: { kind: "response", id, ok: false, error: protocolError("AUTH_INVALID", AUTH_INVALID_MESSAGE) },
});

/**
 * Refuse on headers alone, before the body is read. Undefined: go on and read it. The token is
 * for a process on this machine, so the request must not have been relayed: the tailnet ingress,
 * a peer that is a trusted proxy (a reverse proxy on loopback relays requests from elsewhere), and
 * any relay or client-address header are refused like a non-loopback peer.
 */
export function sessionRpcRefusal(
  req: IncomingMessage,
  options: { viaIngress: boolean; viaTrustedProxy?: boolean },
): SessionRpcAnswer | undefined {
  if (options.viaIngress || options.viaTrustedProxy === true || !isLoopbackAddress(req.socket.remoteAddress))
    return invalid();
  if (carriesRelayHeaders(req)) return invalid();
  if (req.headers.origin !== undefined) return invalid();
  if (/[?#]/.test(req.url ?? "")) return invalid();
  return undefined;
}

/** The bearer token of a session request, or undefined. */
export function sessionBearer(req: IncomingMessage): string | undefined {
  const m = /^Bearer ([^\s,]+)$/.exec((req.headers.authorization ?? "").trim());
  return m?.[1];
}

/** Answer one session request. */
export async function sessionRpc(
  presented: string | undefined,
  body: string,
  options: SessionRpcOptions,
  signal: AbortSignal,
): Promise<SessionRpcAnswer> {
  const audit = (claims: SessionTokenClaims | undefined, outcome: "succeeded" | "denied" | "failed", extra: object) =>
    options.audit?.record({
      at: new Date().toISOString(),
      event: "session.tool",
      transport: "http",
      ...(claims ? { target: { tokenId: claims.tokenId, toolset: claims.toolset, subject: claims.subject.id } } : {}),
      outcome,
      ...extra,
    });
  if (!presented || !SessionTokenStore.looksLike(presented)) {
    audit(undefined, "denied", { code: "AUTH_INVALID", reason: presented ? "not-a-session-token" : "missing" });
    return invalid();
  }
  let claims: SessionTokenClaims;
  try {
    // A provisional token (its session still opening) is taken here for listing tools only.
    claims = options.tokens.identify(presented, { provisional: true });
  } catch {
    audit(undefined, "denied", { code: "AUTH_INVALID", reason: "token-invalid" });
    return invalid();
  }
  const toolset = options.toolsets[claims.toolset];
  if (!toolset) {
    audit(claims, "denied", { code: "AUTH_INVALID", reason: "toolset-not-served" });
    return invalid();
  }
  if (Buffer.byteLength(body) > SESSION_RPC_MAX_BODY)
    return {
      status: 413,
      body: { kind: "response", id: 0, ok: false, error: protocolError("PROTOCOL_MESSAGE", "too large") },
    };
  let request: { id: string | number; method: string; params?: unknown };
  try {
    const parsed = RequestMessageSchema.safeParse(JSON.parse(body));
    if (!parsed.success) throw new Error("not a request");
    request = parsed.data;
  } catch {
    return {
      status: 400,
      body: { kind: "response", id: 0, ok: false, error: protocolError("PROTOCOL_MESSAGE", "not a request") },
    };
  }
  const respond = (result: unknown): SessionRpcAnswer => ({
    status: 200,
    body: { kind: "response", id: request.id, ok: true, result },
  });
  const fail = (error: unknown): SessionRpcAnswer => ({
    status: 200,
    body: {
      kind: "response",
      id: request.id,
      ok: false,
      error: isProtocolFault(error) ? error.toJSON() : describeErrorForClient(error),
    },
  });
  const fence = options.tokens.fence(claims.tokenId);
  const callSignal = AbortSignal.any([signal, fence.signal]);
  let answer: SessionRpcAnswer | undefined;
  let outcome: (() => void) | undefined;
  let listed = false;
  try {
    if (request.method === SESSION_TOOLS_LIST_METHOD) {
      if (!SessionToolsListParamsSchema.safeParse(request.params ?? {}).success)
        throw new ProtocolFault("PROTOCOL_MESSAGE", "invalid params");
      answer = respond({ tools: await toolset.list(claims, callSignal) });
      listed = true;
    } else if (request.method === SESSION_TOOLSETS[claims.toolset].callMethod && !claims.provisional) {
      const params = SessionToolCallParamsSchema.safeParse(request.params);
      if (!params.success) throw new ProtocolFault("PROTOCOL_MESSAGE", "invalid params");
      const live = () => !callSignal.aborted && options.tokens.isLive(claims);
      const result = await toolset.call(claims, params.data, callSignal, live);
      outcome = () =>
        audit(claims, result.isError ? "failed" : "succeeded", { operation: `${claims.toolset}.${params.data.tool}` });
      answer = respond(result);
    }
  } catch (error) {
    outcome = () =>
      audit(claims, "failed", {
        code: error instanceof OrreryError || error instanceof ProtocolFault ? error.code : "INTERNAL",
      });
    answer = fail(error);
  } finally {
    fence.release();
  }
  if (answer === undefined) {
    // A method outside the token's toolset, or a call on a token not bound yet: as if it were unknown.
    audit(claims, "denied", {
      code: "AUTH_INVALID",
      reason: claims.provisional ? "token-not-bound" : "method-outside-toolset",
    });
    return invalid(request.id);
  }
  // The token was revoked, its subject moved on, or it expired while the call ran: release nothing.
  if (!options.tokens.isLive(claims)) {
    audit(claims, "denied", { code: "AUTH_INVALID", reason: "revoked-in-flight" });
    return invalid(request.id);
  }
  outcome?.();
  // A process holding the token listed the tools here: readiness the launching session may act on.
  // It says nothing of which process that was.
  if (listed) options.tokens.markServed(claims.tokenId);
  return answer;
}
