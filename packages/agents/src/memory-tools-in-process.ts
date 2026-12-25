/**
 * Orrery's project memory tools (`orrery-memory`: `memory_search` #1398, marks and proposals #1401) on
 * the routes that answer Orrery's own tools in its process instead of over the ACP relay (#1815): the
 * Claude Agent SDK's `orrery` server and Codex app-server's `orrery` dynamic tools. The server is the
 * engine's, the same one the relay serves; this is what the two routes share:
 *
 * - `inProcessMemoryServer`: the server a session is given, holding only Orrery's memory tools.
 * - The policy decides a call as `orrery-memory: <tool>`, the owner's opt-in standing in for its
 *   default only (`decidePeerToolCall` with that server), so one rule covers every route. What a
 *   refused agent is told (`MEMORY_TOOL_POLICY_REFUSALS`) never reads like a search that found nothing.
 * - An allowed call is answered by `callLocalMcpTool`, as on the relay: bounded by the turn and the
 *   server's deadline, a failure is a tool error, and a write that lands is always told as landed.
 */
import { isOrreryMemoryTool, ORRERY_MEMORY_SERVER } from "./memory-tool-names.js";
import type { LocalMcpServer } from "./mcp-relay.js";
import type { PeerToolPolicyRefusal } from "./peer-tool-policy.js";

/** What the agent is told for each refusal: fixed texts, the same on both in-process routes. */
export const MEMORY_TOOL_POLICY_REFUSALS: Readonly<Record<PeerToolPolicyRefusal, string>> = {
  "no-turn": "Orrery answers its memory tools only during a live turn; nothing was searched or kept.",
  failed: "Orrery could not decide this memory tool call; nothing was searched or kept.",
  denied: "Orrery's permission policy denies this memory tool call; nothing was searched or kept.",
  protected: "Orrery's permission policy denies this memory tool call; nothing was searched or kept.",
  declined: "The person declined this memory tool call; nothing was searched or kept.",
  "no-answerer":
    "Orrery's permission policy asks a person about this memory tool call, and nobody can answer in this run; nothing was searched or kept.",
  unanswered: "Nobody answered Orrery's ask about this memory tool call; nothing was searched or kept.",
  changed: "Orrery's permission policy denies this memory tool call now; nothing was searched or kept.",
};

/**
 * The memory server among a session's local servers, with only Orrery's own memory tools, or undefined
 * when it has none. As on the relay, a server the agent configures under the same name keeps it, and
 * Orrery's is left out: one rule or record never stands for both.
 */
export function inProcessMemoryServer(
  servers: readonly LocalMcpServer[] | undefined,
  configured: readonly { readonly name: string }[] | undefined,
): LocalMcpServer | undefined {
  if (configured?.some((server) => server.name === ORRERY_MEMORY_SERVER)) return undefined;
  const server = servers?.find((s) => s.name === ORRERY_MEMORY_SERVER);
  const tools = server?.tools.filter((tool) => isOrreryMemoryTool(ORRERY_MEMORY_SERVER, tool.name)) ?? [];
  if (!server || tools.length === 0) return undefined;
  return { ...server, tools, call: (...args) => server.call(...args) };
}
