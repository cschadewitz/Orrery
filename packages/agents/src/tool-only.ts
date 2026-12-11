/**
 * Tool-only sessions (#1881): which routes can open an agent with no tools of its own, and the
 * refusal for those that cannot.
 *
 * The coordinator's host session (ADR 0014) must have no command, edit, read, search or network
 * of the agent's own: every tool its model has must be one Orrery serves it. That is a property of
 * the route, not of a policy. A deny-all permission policy decides only the calls a route lets
 * Orrery see (an ACP agent runs many of its tools without asking, and a hook covers what it
 * hooks), and an empty working directory still leaves the rest of the machine readable. So a
 * route qualifies only when it removes the agent's own tools at the agent itself, and says so on
 * the session it opened (`AgentSession.ownTools`).
 *
 * No route Orrery ships qualifies yet:
 *
 * - `acp` (any ACP adapter): the agent runs its own tools in its own process; Orrery sees the
 *   calls it asks about, its `fs/*` requests and, with the experimental pre-tool hook, what that
 *   hook covers. None of that takes a tool away.
 * - `claude-agent-sdk`: Claude Code can start with no built-in tools (the SDK's `tools: []`), so
 *   this is the first route that can qualify; it needs a coordinator tool transport to reach it
 *   first, in process (#1904) or through the shared stdio host (#1855).
 * - `codex-app-server`: Codex's shell and patch tools are built in. A sandbox narrows where they
 *   reach; it does not remove them.
 * - `orrery-daemon`: the steps run on another daemon's own agents, whose tools are not this
 *   daemon's to take away.
 */
import { OrreryError, type AgentSpec } from "@orrery/core";

/** `details.reason` of the refusal. */
export const TOOL_ONLY_UNAVAILABLE = "tool-only-unavailable";

/** Why `agent`'s route cannot open a session with no tools of its own. */
export function toolOnlyRefusal(agent: Pick<AgentSpec, "id" | "type" | "driver">): OrreryError {
  const route = agent.type === "orrery-daemon" ? "orrery-daemon" : (agent.driver ?? "acp");
  const why =
    route === "orrery-daemon"
      ? "its steps run on another daemon's agents, whose own tools this daemon cannot take away"
      : route === "claude-agent-sdk"
        ? "the Claude Agent SDK route can start Claude Code with no built-in tools, but no coordinator tool transport reaches it yet (#1904, #1855)"
        : route === "codex-app-server"
          ? "Codex's shell and patch tools are built in; a sandbox narrows them but does not take them away"
          : "an ACP agent runs its own tools in its own process, and a policy that denies their calls does not take them away";
  return new OrreryError(
    "NOT_SUPPORTED",
    `agent ${agent.id} cannot host a tool-only session: ${why}. Name an agent whose route removes its own tools in coordinator.agent.`,
    { reason: TOOL_ONLY_UNAVAILABLE, agentId: agent.id, route },
  );
}
