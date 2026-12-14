/**
 * Deriving peer ids and digests (ADR 0013): a scope's id from its root run, a participant's address
 * from its scope and delegation, a message's content hash, and the idempotency key the tool layer
 * derives when an agent gives none.
 *
 * Deterministic on purpose: the same inputs always give the same id, so a retried registration or a
 * replayed tool call converges on one record instead of writing two. Uses `node:crypto`, so it is
 * exported from the package root only, not from `@orrery/core/schemas`.
 */
import { createHash } from "node:crypto";
import { keyedId } from "../ids.js";
import type { PeerArtifactRef, PeerIntent, PeerMessageKind, PeerPriority } from "./envelope.js";

/** The scope of the `run` kind: one root run and every run under it. */
export function peerRunScopeId(rootRunId: string): string {
  return keyedId("psc", "run", rootRunId);
}

/**
 * A step participant's address: stable for the step visit, because `delegationId`
 * (`TurnContext.delegationId`) is the first attempt's step run id and every retry shares it.
 */
export function peerParticipantId(scopeId: string, delegationId: string): string {
  return keyedId("ppt", scopeId, "step", delegationId);
}

/**
 * A principal participant's address (#1890): one per scope, principal and coordinator thread, so a
 * thread that joins again converges on its own participant, and no thread, nor any other principal,
 * can name its way into another's.
 */
export function principalPeerParticipantId(scopeId: string, principalId: string, threadId: string): string {
  return keyedId("ppt", scopeId, "principal", principalId, threadId);
}

/** A participant mirrored from a delegated remote run into its home scope (the bridge, #376). */
export function bridgedPeerParticipantId(
  scopeId: string,
  remoteWorkspaceId: string,
  remoteParticipantId: string,
): string {
  return keyedId("ppt", scopeId, "bridged", remoteWorkspaceId, remoteParticipantId);
}

/** What a message's content hash covers: everything the sender chose, nothing the service adds. */
export interface PeerContent {
  readonly recipients: readonly string[];
  readonly kind: PeerMessageKind;
  readonly priority: PeerPriority;
  readonly intent: PeerIntent;
  readonly body: string;
  readonly inReplyTo?: string;
  readonly threadId?: string;
  readonly artifactRefs: readonly PeerArtifactRef[];
}

/**
 * sha256 hex of the canonical content. Recipients are compared as a set, so the same message to the
 * same peers in another order is the same content; artifact references keep their order.
 */
export function peerContentHash(content: PeerContent): string {
  const canonical = JSON.stringify([
    [...new Set(content.recipients)].sort(),
    content.kind,
    content.priority,
    content.intent,
    content.body,
    content.inReplyTo ?? null,
    content.threadId ?? null,
    content.artifactRefs.map((ref) => [ref.artifactId, ref.runId ?? null]),
  ]);
  return createHash("sha256").update(canonical).digest("hex");
}

/**
 * The idempotency key for a `peer_send` that names none: one per participant, generation, turn and
 * tool call, so a repeated transport call of the same tool call cannot send twice.
 *
 * `toolCallId` must be unique within its turn on every route. A route whose only id is a
 * per-connection counter (an MCP JSON-RPC request id, say) can repeat it across a reconnect or a
 * follow-up turn of the same session; with `turnId` in the derivation such a repeat in another
 * turn is a new key, not a replay of the earlier send or an idempotency conflict. Every route
 * passes the turn it bound the call to (`PeerToolCallContext.turnId`); the three-argument form is
 * kept only for callers that have no turn.
 */
export function derivedPeerIdempotencyKey(
  participantId: string,
  generation: number,
  toolCallId: string,
  turnId?: string,
): string {
  const parts = [participantId, String(generation), toolCallId, ...(turnId === undefined ? [] : [turnId])];
  const digest = createHash("sha256").update(parts.join("\u0000")).digest("hex");
  return `tool-call:${digest}`;
}
