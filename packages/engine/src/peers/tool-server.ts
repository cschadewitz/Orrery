/**
 * A step session's peer tools (#376; incubating flag `peer-collaboration`): what the engine gives an
 * agent step that joins a collaboration group, over `PeerService`.
 *
 * - `peerSessionTools` builds the `orrery-peers` local server for one session (served by the ACP
 *   relay to an agent that offers MCP over ACP; the Claude Agent SDK and Codex app-server routes
 *   adapt the same handlers). Its binding is read from the step at every call, so a call from a
 *   session whose participant moved to a newer generation is refused by the service as stale, and
 *   one after the participant closed as closed.
 * - `peerDeliveryMode` says how the open session can actually receive: `tools` when it was served
 *   the peer server (or its route carries Orrery's tools in process), `checkpoint` otherwise, and
 *   `none` when the node does not grant `receive`. Never from the agent's name or configuration.
 *
 * The orchestrator (workstream A's `peers` seam) registers the participant, then passes
 * `peerSessionTools(...)` among the session's `localMcpServers` and reports the mode it read back.
 */
import {
  peerToolHandlers,
  peerToolsMcpServer,
  ORRERY_PEERS_SERVER,
  type AgentSession,
  type LocalMcpServer,
  type PeerToolBinding,
  type PeerToolCallRecord,
  type PeerToolHandlersWithReceipts,
} from "@orrery/agents";
import type { PeerAction, PeerDeliveryMode, PeerLimits, PeerService } from "@orrery/core";

/** The step's participant, as the engine holds it now. */
export interface StepPeerSeat extends PeerToolBinding {
  /** The node's grant (`collaboration.can`). */
  readonly can: readonly PeerAction[];
  /** It opted in to in-turn steering (`collaboration.steer`). */
  readonly steer: boolean;
}

export interface PeerSessionToolsOptions {
  service: PeerService;
  /** The participant now; undefined once the step let go of it. Read at every call. */
  seat: () => StepPeerSeat | undefined;
  /** The grant the session opens with: which tools are listed. */
  can: readonly PeerAction[];
  limits: PeerLimits;
  /** Whether a steer request could be tried in the recipient's turn (B7); absent: never. */
  steerAvailable?: (binding: PeerToolBinding) => boolean;
  /** Each call's outcome, for the step's record: ids and codes only. */
  onCall?: (record: PeerToolCallRecord) => void;
}

/** The handlers a session's routes adapt, bound to the step's participant. */
export function peerSessionHandlers(options: PeerSessionToolsOptions): PeerToolHandlersWithReceipts {
  return peerToolHandlers(options.service, {
    limits: options.limits,
    ...(options.steerAvailable ? { steerAvailable: options.steerAvailable } : {}),
    ...(options.onCall ? { onOutcome: options.onCall } : {}),
  });
}

/** `orrery-peers` for one step session, and its turn-end receipt boundary. */
export interface PeerSessionTools extends LocalMcpServer {
  /**
   * The session's turn ended: its open `inbox_read` batches go back as possibly delivered
   * (`PeerToolHandlersWithReceipts.settleReceipts`). The executor calls it after every turn.
   */
  settleReceipts(): Promise<void>;
}

/**
 * `orrery-peers` for one step session. The session is bound to the participant generation it
 * was enrolled with (the seat when this is called): a call from it after the participant moved to
 * a newer generation still names the old one, and the service refuses it as stale, never served
 * as the replacement. A seat that is gone, or is another participant's, has no binding.
 */
export function peerSessionTools(options: PeerSessionToolsOptions): PeerSessionTools {
  const handlers = peerSessionHandlers(options);
  const enrolled = options.seat();
  const binding = (): PeerToolBinding | undefined => {
    const seat = options.seat();
    if (!seat || !enrolled || seat.participantId !== enrolled.participantId) return undefined;
    const { can: _can, steer: _steer, ...current } = seat;
    return { ...current, generation: enrolled.generation };
  };
  return Object.assign(
    peerToolsMcpServer({
      handlers,
      binding,
      can: options.can,
      inboxWaitMaxMs: options.limits.inboxWaitMaxMs,
    }),
    {
      settleReceipts: () =>
        enrolled
          ? handlers.settleReceipts({
              scopeId: enrolled.scopeId,
              participantId: enrolled.participantId,
              generation: enrolled.generation,
            })
          : Promise.resolve(),
    },
  );
}

/**
 * How `session` can receive peer messages. `inProcessTools`: the route carries Orrery's tools in
 * its own process (the Claude Agent SDK's `orrery` server, Codex app-server's dynamic tools).
 */
export function peerDeliveryMode(
  session: Pick<AgentSession, "servedLocalMcpServers">,
  can: readonly PeerAction[],
  inProcessTools = false,
): PeerDeliveryMode {
  if (!can.includes("receive")) return "none";
  if (inProcessTools || session.servedLocalMcpServers?.includes(ORRERY_PEERS_SERVER)) return "tools";
  return "checkpoint";
}
