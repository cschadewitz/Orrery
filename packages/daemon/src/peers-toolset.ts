/**
 * The `peers` session toolset (#1855; experimental flag `peer-collaboration`): the five peer tools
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
import {
  SESSION_DAEMON_URL_ENV,
  SESSION_TOKEN_ENV,
  type SessionToolCallParams,
  type SessionToolCallResult,
  type SessionToolDefinition,
} from "@orrery/protocol";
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
  /**
   * The peer tool handlers every route shares (workstream B's `peerToolHandlers`), or, per call, the
   * handlers behind the step session's own `orrery-peers` server (`PeerStepSeam.handlersOf`), so a
   * shim call is held to the node's limits and its receipts settle at that session's turn end.
   * Undefined for a binding whose step holds no session here: the call is refused as outside a turn.
   */
  readonly handlers: PeerToolHandlers | ((binding: PeerToolBinding) => PeerToolHandlers | undefined);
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
      const handlers = typeof options.handlers === "function" ? options.handlers(binding) : options.handlers;
      if (!handlers) return { text: PEER_TOOL_REFUSALS.noTurn, isError: true };
      // Checked under the journal's lock before each event the call writes: the captured token,
      // still live for the same claims, and the captured turn, still the live one.
      const fence = () => {
        if (signal.aborted || !live())
          throw new OrreryError("PEER_TOKEN_INVALID", "the session token is no longer live for this call");
        if (options.turnId(binding) !== context.turnId)
          throw new OrreryError("PEER_STALE", "the turn this call belongs to is over");
      };
      const tool = params.tool;
      const outcome = await withPeerWriteFence(fence, () => callHandler(handlers, tool, parsed.data, context));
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

export interface PeerShimLauncherOptions {
  readonly tokens: SessionTokenStore;
  /** The daemon's loopback URL, once it listens. Undefined: no shim (the daemon is not serving yet). */
  readonly endpoint: () => string | undefined;
  /** How to start the CLI: the node binary and the CLI entry, as this daemon was started. */
  readonly command: string;
  readonly args: readonly string[];
  /** Variables the shim needs besides its own (the experimental flag it serves). Never a credential. */
  readonly env?: Readonly<Record<string, string>>;
}

/** One shim launch, for one session about to open (the engine's `PeerShimLaunch`). */
export interface PeerShimLauncherLaunch {
  readonly command: string;
  readonly args: string[];
  readonly env: Record<string, string>;
  /** The session opened and its participant took `generation`: the token speaks for that one. */
  bind(generation: number): boolean;
  /**
   * A call authenticated with the token listed the tools within `timeoutMs`: readiness. It shows a
   * process holding the token reached the daemon, not that the shim was that process.
   */
  served(timeoutMs: number): Promise<boolean>;
  /** This launch will not be the participant's session: its token is revoked. Idempotent. */
  release(): void;
}

/**
 * The engine's `shim` for a peer participant (#1855): `orrery mcp --toolset peers`, with a session
 * token in the stdio server's environment only. The token is issued provisional, before the
 * session opens, and works only once `bind` names the generation the open actually reserved for
 * this participant (never one predicted from a snapshot); before that it can only list the
 * tools, and such a listing is what `served` waits for (readiness, not proof of which process
 * listed). Renewed while it lives once bound; revoked when the participant advances or closes,
 * or by `release`: when the open fails, and when the step puts the session back or lets go of its
 * participant (`PeerStepParticipant`), so it never outlives the session it was issued for.
 */
export function peerShimLauncher(options: PeerShimLauncherOptions) {
  return async (input: {
    seat: PeerToolBinding & { readonly can: readonly PeerAction[] };
  }): Promise<PeerShimLauncherLaunch | undefined> => {
    const endpoint = options.endpoint();
    if (!endpoint) return undefined;
    const { can, ...binding } = input.seat;
    const { tokens } = options;
    const { claims, secret } = tokens.issue({
      toolset: "peers",
      subject: peerParticipantSubject({ ...binding, generation: 0 }, can),
      pending: true,
    });
    let timer: ReturnType<typeof setInterval> | undefined;
    let released = false;
    return {
      command: options.command,
      args: [...options.args, "mcp", "--toolset", "peers"],
      env: { ...(options.env ?? {}), [SESSION_DAEMON_URL_ENV]: endpoint, [SESSION_TOKEN_ENV]: secret },
      served: (timeoutMs) => (released ? Promise.resolve(false) : tokens.whenServed(claims.tokenId, timeoutMs)),
      bind(generation) {
        if (released || !tokens.bind(claims.tokenId, generation)) return false;
        // Renewed while the participant holds this generation: an advance or close revokes the
        // token, the next renewal finds it gone, and the timer stops.
        timer = setInterval(
          () => {
            if (!tokens.renew(claims.tokenId)) clearInterval(timer);
          },
          Math.max(1, Math.floor(tokens.ttlMs / 2)),
        );
        timer.unref?.();
        return true;
      },
      release() {
        if (released) return;
        released = true;
        if (timer) clearInterval(timer);
        tokens.revoke(claims.tokenId, "subject-ended");
      },
    };
  };
}
