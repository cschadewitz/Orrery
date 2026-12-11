/**
 * The `peers` session toolset (#1855; incubating flag `peer-collaboration`): the five peer tools
 * for `orrery mcp --toolset peers`, the stdio server an ACP agent without MCP over ACP is given.
 *
 * The token names the participant and its generation; nothing in a call's arguments does. Each
 * call runs the same `PeerToolHandlers` as every other route (workstream B's, over the one
 * `PeerService`), so the participant's grant, generation and the run owner's live `peers.use`
 * are checked at the call exactly as on the relay. The token adds no authority of its own.
 *
 * A call is tied to what it started with: the token's participant and generation, and the turn
 * live when it arrived. The handlers get the token fence's signal (a revoked token aborts a wait),
 * and an answer is withheld when the step's turn changed while the call ran. Every durable write
 * the call causes is held to the same two things at the write itself: the handlers run inside a
 * peer write fence (`withPeerWriteFence`) that the peer service checks under the journal's lock, so
 * a write already under way appends nothing once the token is revoked (by id, subject or generation)
 * or expires, or the captured turn is no longer the live one.
 */
import {
  PEER_TOOL_REFUSALS,
  peerRefusal,
  peerToolDefinitions,
  type PeerToolBinding,
  type PeerToolHandlers,
} from "@orrery/agents";
import {
  isPeerToolName,
  OrreryError,
  PEER_TOOL_ARGS,
  type PeerAction,
  type PeerToolArgs,
  type PeerToolName,
} from "@orrery/core";
import { withPeerWriteFence } from "@orrery/engine";
import type { SessionToolCallParams, SessionToolCallResult, SessionToolDefinition } from "@orrery/protocol";
import type { SessionSubject, SessionTokenClaims, SessionTokenStore } from "./auth/session-tokens.js";
import type { SessionToolset } from "./session-rpc.js";

/** The subject kind of a peer participant's token. */
export const PEER_PARTICIPANT_SUBJECT = "peer-participant";

/** Which tools a grant lists, as the relay's `orrery-peers` server lists them. */
const TOOLS_FOR: Readonly<Record<PeerToolName, PeerAction>> = {
  peers_list: "discover",
  peer_send: "send",
  inbox_read: "receive",
  inbox_wait: "receive",
  inbox_ack: "receive",
};

/** A participant at one generation, as a token's subject. */
export function peerParticipantSubject(binding: PeerToolBinding, can: readonly PeerAction[]): SessionSubject {
  return {
    kind: PEER_PARTICIPANT_SUBJECT,
    id: binding.participantId,
    generation: binding.generation,
    attributes: {
      scopeId: binding.scopeId,
      runId: binding.runId,
      stepRunId: binding.stepRunId,
      delegationId: binding.delegationId,
      can: [...can].sort().join(","),
    },
  };
}

/** The binding a peer token speaks for, read back from its claims. */
export function peerBindingOf(claims: SessionTokenClaims): PeerToolBinding | undefined {
  const { subject } = claims;
  const a = subject.attributes ?? {};
  if (subject.kind !== PEER_PARTICIPANT_SUBJECT || !a.scopeId || !a.runId || !a.stepRunId || !a.delegationId)
    return undefined;
  return {
    scopeId: a.scopeId,
    participantId: subject.id,
    generation: subject.generation,
    runId: a.runId,
    stepRunId: a.stepRunId,
    delegationId: a.delegationId,
  };
}

const grantOf = (claims: SessionTokenClaims): PeerAction[] =>
  (claims.subject.attributes?.can ?? "").split(",").filter((a): a is PeerAction => a.length > 0);

/**
 * Revoke a participant's tokens as the peer service reports its lifecycle: a new generation
 * revokes the older ones, a close revokes all.
 */
export function peerTokenLifecycle(tokens: SessionTokenStore) {
  return (event: { kind: "generation" | "closed"; participantId: string; generation: number }): void => {
    if (event.kind === "generation")
      tokens.revokeSubject({
        kind: PEER_PARTICIPANT_SUBJECT,
        id: event.participantId,
        below: event.generation,
        reason: "generation-advanced",
      });
    else tokens.revokeSubject({ kind: PEER_PARTICIPANT_SUBJECT, id: event.participantId, reason: "subject-ended" });
  };
}

export interface PeersToolsetOptions {
  /** The peer tool handlers every route shares (workstream B's `peerToolHandlers`). */
  readonly handlers: PeerToolHandlers;
  /**
   * The participant's live turn, for the handlers' "only during a live turn" rule. Undefined when
   * its step has no turn running: every call is then refused as outside a turn.
   */
  readonly turnId: (binding: PeerToolBinding) => string | undefined;
}

const text = (value: unknown): string => JSON.stringify(value);

export function peersToolset(options: PeersToolsetOptions): SessionToolset {
  return {
    async list(claims): Promise<SessionToolDefinition[]> {
      if (!peerBindingOf(claims)) return [];
      const can = grantOf(claims);
      return peerToolDefinitions().filter((tool) => can.includes(TOOLS_FOR[tool.name]));
    },
    async call(claims, params: SessionToolCallParams, signal, live): Promise<SessionToolCallResult> {
      const binding = peerBindingOf(claims);
      if (!binding) return { text: PEER_TOOL_REFUSALS.notParticipant, isError: true };
      if (!isPeerToolName(params.tool) || !grantOf(claims).includes(TOOLS_FOR[params.tool]))
        return { text: peerRefusal("PEER_FORBIDDEN").text, isError: true };
      const parsed = PEER_TOOL_ARGS[params.tool].safeParse(params.arguments);
      if (!parsed.success) return { text: peerRefusal("PEER_BAD_INPUT").text, isError: true };
      const context = {
        binding,
        toolCallId: `shim:${claims.tokenId}:${params.callId}`,
        turnId: options.turnId(binding),
        signal,
      };
      if (signal.aborted) return { text: PEER_TOOL_REFUSALS.tokenInvalid, isError: true };
      // Checked under the journal's lock before each event the call writes: the captured token,
      // still live for the same claims, and the captured turn, still the live one.
      const fence = () => {
        if (signal.aborted || !live())
          throw new OrreryError("PEER_TOKEN_INVALID", "the session token is no longer live for this call");
        if (options.turnId(binding) !== context.turnId)
          throw new OrreryError("PEER_STALE", "the turn this call belongs to is over");
      };
      const tool = params.tool;
      const outcome = await withPeerWriteFence(fence, () => callHandler(options.handlers, tool, parsed.data, context));
      // Checked against the turn captured at the start: an answer goes only to the turn that asked.
      // A send that went through stays deduplicated under its idempotency key if it is retried.
      if (options.turnId(binding) !== context.turnId) return { text: PEER_TOOL_REFUSALS.noTurn, isError: true };
      return outcome.refused ? { text: outcome.text, isError: true } : { text: text(outcome.value), isError: false };
    },
  };
}

/** One handler by name, called on its object. The arguments were parsed by that tool's own schema. */
function callHandler(
  handlers: PeerToolHandlers,
  tool: PeerToolName,
  args: unknown,
  context: Parameters<PeerToolHandlers["peers_list"]>[1],
): Promise<{ refused: false; value: unknown } | { refused: true; text: string }> {
  switch (tool) {
    case "peers_list":
      return handlers.peers_list(args as PeerToolArgs["peers_list"], context);
    case "peer_send":
      return handlers.peer_send(args as PeerToolArgs["peer_send"], context);
    case "inbox_read":
      return handlers.inbox_read(args as PeerToolArgs["inbox_read"], context);
    case "inbox_wait":
      return handlers.inbox_wait(args as PeerToolArgs["inbox_wait"], context);
    case "inbox_ack":
      return handlers.inbox_ack(args as PeerToolArgs["inbox_ack"], context);
  }
}
