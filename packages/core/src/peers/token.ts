/**
 * Implemented generically by the daemon's session capability tokens
 * (`packages/daemon/src/auth/session-tokens.ts`): a peer participant is one subject kind
 * (`peer-participant`) of the `peers` toolset, served by `orrery mcp --toolset peers` over
 * `/session-rpc`. The token's secret goes in `ORRERY_SESSION_TOKEN` (`SESSION_TOKEN_ENV` in
 * `@orrery/protocol`); the shapes below describe the same rules.
 *
 * The participant capability token (#1855, ADR 0013 "The stdio shim"): what lets `orrery peers-mcp`,
 * a stdio MCP server launched beside an ACP agent that cannot take Orrery's tools over ACP, make
 * that participant's five peer tool calls and nothing else.
 *
 * It is not a principal credential, and agents still hold none (docs/daemon-security.md):
 * - Bound to one participant and one generation. A new generation (retry, replaced session) gets
 *   a new token, and the old one is refused from that moment.
 * - Scoped to the peer tool call only (`scope: "peer-tools"`). The daemon refuses it on every other
 *   method, exactly as an unknown credential.
 * - Short-lived (`PEER_TOKEN_TTL_MS`), renewed while the step runs, revoked when the step ends,
 *   the participant closes or the generation advances.
 * - Never written to the workspace: handed to the shim by environment variable or an inherited
 *   file descriptor. The daemon keeps only its digest, never the secret.
 * - Grants nothing by itself: every call still needs the run owner's live `peers.use` and the
 *   participant's own grant, checked at the call.
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";
import { PeerParticipantIdSchema, PeerScopeIdSchema, PeerTokenIdSchema } from "./ids.js";
import { PeerTimeSchema } from "./time.js";

/** The environment variable that hands the shim its token's secret. */
export const PEER_TOKEN_ENV = "ORRERY_SESSION_TOKEN";
/** Instead of `PEER_TOKEN_ENV`: the number of an inherited file descriptor to read the secret from, once. */
export const PEER_TOKEN_FD_ENV = "ORRERY_SESSION_TOKEN_FD";
/** How long one token lives before it must be renewed. */
export const PEER_TOKEN_TTL_MS = 10 * 60_000;
/** What a token may do: the five peer tool calls, nothing else. */
export const PEER_TOKEN_SCOPE = "peer-tools";

/** Why a token stopped working. Kept with the revoked token's id for the audit log. */
export const PeerTokenRevocationSchema = z.enum([
  "generation-advanced",
  "step-ended",
  "participant-closed",
  "expired",
  "owner-revoked",
]);
export type PeerTokenRevocation = z.infer<typeof PeerTokenRevocationSchema>;

/**
 * What the daemon keeps about a token it issued. Never the secret.
 *
 * Record validation only: a record whose times are malformed, reversed or further apart than
 * `PEER_TOKEN_TTL_MS` is refused here. Whether a token is live (the current time, its generation,
 * revocation and the owner's live grant) is still checked by the authority at every call.
 */
export const PeerTokenClaimsSchema = z
  .object({
    tokenId: PeerTokenIdSchema,
    scope: z.literal(PEER_TOKEN_SCOPE),
    scopeId: PeerScopeIdSchema,
    participantId: PeerParticipantIdSchema,
    generation: z.number().int().min(1),
    /** The step run of the attempt it was issued for. */
    stepRunId: z.string().min(1),
    issuedAt: PeerTimeSchema,
    /** After `issuedAt`, by at most `PEER_TOKEN_TTL_MS`. */
    expiresAt: PeerTimeSchema,
    /** sha256 hex of the secret. */
    secretDigest: z.string().regex(/^[0-9a-f]{64}$/),
  })
  .superRefine((claims, ctx) => {
    const lifetime = Date.parse(claims.expiresAt) - Date.parse(claims.issuedAt);
    if (!(lifetime > 0))
      ctx.addIssue({ code: "custom", path: ["expiresAt"], message: "expiresAt must be a time after issuedAt" });
    else if (lifetime > PEER_TOKEN_TTL_MS)
      ctx.addIssue({
        code: "custom",
        path: ["expiresAt"],
        message: `a token lives at most ${PEER_TOKEN_TTL_MS} ms after issuedAt`,
      });
  });
export type PeerTokenClaims = z.infer<typeof PeerTokenClaimsSchema>;

/** A token as issued: the claims, and the secret that goes to the shim and nowhere else. */
export interface PeerTokenIssue {
  readonly claims: PeerTokenClaims;
  /** Handed to the shim by `PEER_TOKEN_ENV` or `PEER_TOKEN_FD_ENV`. Never logged, stored or shown. */
  readonly secret: string;
}

/**
 * The daemon's token authority, implemented by workstream A (#1855). Every refusal is
 * `PEER_TOKEN_INVALID`, the same whatever the reason, so a token reveals nothing about another.
 */
export interface PeerTokenAuthority {
  issue(input: {
    scopeId: string;
    participantId: string;
    generation: number;
    stepRunId: string;
  }): Promise<PeerTokenIssue>;
  /** The claims of a live token, for one call of the peer tools; refuses any other use. */
  verify(secret: string, use: typeof PEER_TOKEN_SCOPE): Promise<PeerTokenClaims>;
  /** Revoke every token of a participant (or only those of an older generation than `below`). */
  revoke(input: { participantId: string; reason: PeerTokenRevocation; below?: number }): Promise<void>;
}
