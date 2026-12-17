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
 * One route can, experimentally and under conditions; the others never do:
 *
 * - `acp` (any ACP adapter): the agent runs its own tools in its own process; Orrery sees the
 *   calls it asks about, its `fs/*` requests and, with the experimental pre-tool hook, what that
 *   hook covers. None of that takes a tool away.
 * - `claude-agent-sdk` can (#1904) only with the `coordinator` incubating flag and the route's own
 *   experimental setting both on, and only on Orrery's own machine. Claude Code then starts with no
 *   built-in tools (the SDK's `tools: []`), no settings files, plugins or subagents, and only the
 *   session's in-process servers; those answer nothing until Claude Code's `system/init` has shown
 *   exactly them, every report is checked, and every other tool is denied per call
 *   (`claude-sdk/tool-only.ts`). The session reports `ownTools: "none"`. This is proven against a
 *   stand-in for Claude Code only; it is not a qualified host until the separate proof against an
 *   installed Claude Code passes.
 * - `codex-app-server`: Codex's shell and patch tools are built in. A sandbox narrows where they
 *   reach; it does not remove them.
 * - `orrery-daemon`: the steps run on another daemon's own agents, whose tools are not this
 *   daemon's to take away.
 */
import { OrreryError, type AgentSpec } from "@orrery/core";

/** `details.reason` of the refusal. */
export const TOOL_ONLY_UNAVAILABLE = "tool-only-unavailable";

/** What a route's tool-only session depends on beyond the route itself. Each defaults to off. */
export interface ToolOnlyConditions {
  /** The `coordinator` incubating flag is on. */
  coordinator?: boolean | undefined;
  /** The Claude Agent SDK route's experimental setting is on. */
  claudeSdk?: boolean | undefined;
  /** The agent runs on Orrery's own machine. */
  local?: boolean | undefined;
}

/**
 * Why `agent`'s route cannot open a session with no tools of its own under `conditions`, or
 * undefined when it can. With no conditions given, every route refuses.
 */
export function toolOnlyRefusal(
  agent: Pick<AgentSpec, "id" | "type" | "driver">,
  conditions: ToolOnlyConditions = {},
): OrreryError | undefined {
  const route = agent.type === "orrery-daemon" ? "orrery-daemon" : (agent.driver ?? "acp");
  let why: string;
  if (route === "claude-agent-sdk") {
    if (conditions.coordinator === true && conditions.claudeSdk === true && conditions.local === true) return undefined;
    why =
      conditions.coordinator !== true || conditions.claudeSdk !== true
        ? "the Claude Agent SDK route hosts one only with the coordinator incubating flag and the route's experimental setting both on"
        : "the Claude Agent SDK route hosts one only on Orrery's own machine";
  } else
    why =
      route === "orrery-daemon"
        ? "its steps run on another daemon's agents, whose own tools this daemon cannot take away"
        : route === "codex-app-server"
          ? "Codex's shell and patch tools are built in; a sandbox narrows them but does not take them away"
          : "an ACP agent runs its own tools in its own process, and a policy that denies their calls does not take them away";
  return new OrreryError(
    "NOT_SUPPORTED",
    `agent ${agent.id} cannot host a tool-only session: ${why}. Name an agent whose route removes its own tools in coordinator.agent.`,
    { reason: TOOL_ONLY_UNAVAILABLE, agentId: agent.id, route },
  );
}

/** The refusal for a route that never hosts a tool-only session (an ACP agent's, say). */
export function toolOnlyRefused(agent: Pick<AgentSpec, "id" | "type" | "driver">): OrreryError {
  return (
    toolOnlyRefusal(agent) ??
    new OrreryError("NOT_SUPPORTED", `agent ${agent.id} cannot host a tool-only session here`, {
      reason: TOOL_ONLY_UNAVAILABLE,
      agentId: agent.id,
    })
  );
}
