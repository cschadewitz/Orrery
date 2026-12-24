/**
 * Unsupported peer collaboration combinations, refused closed (#376, ADR 0013 "Unsupported
 * combinations fail closed"; experimental flag `peer-collaboration`).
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
 *   same effective collaboration (the A3 resolver's `ResolvedNodeCollaboration`: groups, grant,
 *   steering, inbox turns and effective limits), so a session never carries one step's grant or
 *   bounds into another.
 * - **Direct `orrery run`** (`directRunPeerRefusal`): with no daemon there are no blocking waits or
 *   wake-ups to serve a mailbox, so a workflow that selects collaboration is refused at launch.
 *
 * **Unwired:** these are helpers for the session-open and direct-run call sites (workstream A's
 * orchestrator seam and the CLI). Nothing refuses anything until those call sites use them.
 */
import { createHash } from "node:crypto";
import { OrreryError, type PeerAction, type PeerDeliveryMode, type PeerLimits } from "@orrery/core";

/**
 * A node's effective collaboration, as the resolver settled it: structurally the A3 resolver's
 * `ResolvedNodeCollaboration`, so its value is passed as it is, never rebuilt from the workflow.
 */
export interface PeerSelection {
  readonly groups: readonly string[];
  readonly can: readonly PeerAction[];
  readonly steer: boolean;
  readonly inboxTurns: number;
  /** The effective limits (defaults, workspace, node). */
  readonly limits: PeerLimits;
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

/**
 * The part of a pooled session's key that keeps one effective collaboration from serving another:
 * a digest of the canonical selection (groups and grant as sets, every effective limit), so
 * equivalent selections share it and any difference, a bound included, does not.
 */
export function peerSelectionKey(selection: PeerSelection | undefined): string {
  if (!selection) return "peers:none";
  const canonical = JSON.stringify([
    [...new Set(selection.groups)].sort(),
    [...new Set(selection.can)].sort(),
    selection.steer,
    selection.inboxTurns,
    Object.entries(selection.limits).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)),
  ]);
  return `peers:${createHash("sha256").update(canonical).digest("hex").slice(0, 32)}`;
}

/** The refusal for a direct run (no daemon) of a workflow whose nodes select collaboration, or undefined. */
export function directRunPeerRefusal(
  workflowId: string,
  nodes: readonly { readonly id: string; readonly collaboration?: unknown }[],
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
