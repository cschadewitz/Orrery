/**
 * An agent's own memory under project memory (#1399, incubating flag `project-memory`): the
 * memory an agent product keeps for itself between sessions (Claude Code's auto memory, Codex's
 * memories), as opposed to what ORCA remembers (#1387). With project memory on, ORCA is the
 * source of truth, so it switches the agent's own memory off where the agent has a switch ORCA
 * knows, unless the agent's config asks for it on (`agents[].ownMemory`).
 *
 * What ORCA did is recorded on the session's `agent.session.opened` event, so a run says for
 * each session whether the agent's own memory was off. The switches themselves are per agent
 * product, in `@orca/agents` (`agent-profiles/own-memory.ts`); the agents and versions they
 * were observed on are in `docs/agent-support.md`.
 */
import { z } from "zod";

/** What project memory asks of an agent's own memory. */
export const AgentOwnMemoryModeSchema = z.enum(["off", "on"]);
export type AgentOwnMemoryMode = z.infer<typeof AgentOwnMemoryModeSchema>;

/**
 * The switch ORCA set: Claude Code's settings layer that ORCA passes in `session/new`
 * (`claude-code-settings`), Codex's `CODEX_CONFIG` (`codex-config`), or none, when the agent is
 * one ORCA has no switch for or the switch could not be set.
 */
export const AgentOwnMemorySwitchSchema = z.enum(["claude-code-settings", "codex-config", "none"]);
export type AgentOwnMemorySwitch = z.infer<typeof AgentOwnMemorySwitchSchema>;

/** What ORCA did about a session's own agent memory (`agent.session.opened`'s `ownMemory`). */
export const AgentOwnMemoryRecordSchema = z.strictObject({
  /** What project memory asked for: the agent's `ownMemory`, `off` when it sets none. */
  asked: AgentOwnMemoryModeSchema,
  switch: AgentOwnMemorySwitchSchema,
  /**
   * `off` only when ORCA set the agent's switch to off. Anything else is `on`: with no switch
   * set, whatever memory the agent keeps for itself is taken to be on.
   */
  state: AgentOwnMemoryModeSchema,
  /**
   * Whether the agent's adapter, at the version it reported at `initialize`, is one ORCA's
   * acceptance run observed the switch on. A switch set on another version is still set, but
   * not observed to hold.
   */
  observed: z.boolean(),
  /** The adapter's name and version from `initialize`; absent when it reported none. */
  agentInfo: z.strictObject({ name: z.string().max(200), version: z.string().max(100) }).optional(),
});
export type AgentOwnMemoryRecord = z.infer<typeof AgentOwnMemoryRecordSchema>;
