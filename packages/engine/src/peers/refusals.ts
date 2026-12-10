/**
 * Unsupported peer collaboration combinations, refused closed (#376, ADR 0013 "Unsupported
 * combinations fail closed"; incubating flag `peer-collaboration`).
 *
 * A node's collaboration selection is checked against what its session can actually do, never
 * against the agent's name or configuration:
 *
 * - **At session open** (`peerSessionRefusal`): a node that may `send` or `discover` needs the peer
 *   tools; a session that was served none (an ACP agent without MCP over ACP, a spare Claude
 *   process, a resumed Codex thread without them) is refused, naming the node and the agent, before
 *   any prompt. A receive-only node on such a session is a `checkpoint` participant and goes ahead.
 *   Workflow validation (A3) refuses the same combination earlier, where the route is known.
 * - **Pooled sessions** (`peerSelectionKey`): a `per-run` session is reused only by a step with the
 *   same collaboration selection, so a session never carries one step's grant into another.
 * - **Direct `orrery run`** (`directRunPeerRefusal`): with no daemon there are no blocking waits or
 *   wake-ups to serve a mailbox, so a workflow that selects collaboration is refused at launch.
 */
import { OrreryError, type PeerAction, type PeerDeliveryMode } from "@orrery/core";

/** A node's collaboration selection, as the workflow states it (`collaboration` on an agent node). */
export interface PeerSelection {
  readonly group: string;
  readonly can: readonly PeerAction[];
  readonly steer?: boolean | undefined;
  readonly inboxTurns?: number | undefined;
}

/** The actions that need the peer tools: only receiving works at checkpoints. */
const NEEDS_TOOLS: readonly PeerAction[] = ["send", "discover"];

/**
 * The refusal for a session that cannot do what its node's selection asks, or undefined. `mode`
 * is `peerDeliveryMode` of the open session.
 */
export function peerSessionRefusal(input: {
  nodeId: string;
  agentId: string;
  can: readonly PeerAction[];
  mode: PeerDeliveryMode;
}): OrreryError | undefined {
  if (input.mode === "tools") return undefined;
  const needs = input.can.filter((action) => NEEDS_TOOLS.includes(action));
  if (needs.length === 0) return undefined;
  return new OrreryError(
    "PEER_UNSUPPORTED",
    `step ${input.nodeId} may ${needs.join(" and ")} in its collaboration group, but agent ${input.agentId}'s session ` +
      `cannot carry Orrery's peer tools (it receives only at prompt boundaries). Give the node only "receive", ` +
      `or use an agent that offers MCP over ACP, the Claude Agent SDK or Codex app-server.`,
    { nodeId: input.nodeId, agentId: input.agentId, needs },
  );
}

/** The part of a pooled session's key that keeps one collaboration selection from serving another. */
export function peerSelectionKey(selection: PeerSelection | undefined): string {
  if (!selection) return "peers:none";
  const can = [...new Set(selection.can)].sort().join(",");
  return `peers:${selection.group}:${can}:${selection.steer === true ? "steer" : "no-steer"}:${selection.inboxTurns ?? "default"}`;
}

/** The refusal for a direct run (no daemon) of a workflow whose nodes select collaboration, or undefined. */
export function directRunPeerRefusal(
  workflowId: string,
  nodes: readonly { readonly id: string; readonly collaboration?: PeerSelection | undefined }[],
): OrreryError | undefined {
  const selecting = nodes.filter((node) => node.collaboration !== undefined).map((node) => node.id);
  if (selecting.length === 0) return undefined;
  return new OrreryError(
    "PEER_UNSUPPORTED",
    `workflow ${workflowId} has steps in a collaboration group (${selecting.join(", ")}), which only a daemon can ` +
      `serve: start it with \`orrery submit\` against \`orrery serve\` instead of \`orrery run\`.`,
    { workflowId, nodes: selecting },
  );
}
