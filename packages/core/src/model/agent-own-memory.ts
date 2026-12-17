/**
 * An agent's own memory under project memory (#1399, experimental flag `project-memory`): the
 * memory an agent product keeps for itself between sessions (Claude Code's auto memory, Codex's
 * memories), as opposed to what Orrery remembers (#1387). With project memory on, Orrery is the
 * source of truth, so it switches the agent's own memory off where the agent has a switch Orrery
 * knows, unless the agent's config asks for it on (`agents[].ownMemory`).
 *
 * What Orrery did is recorded on the session's `agent.session.opened` event, so a run says for
 * each session whether the agent's own memory was off. The switches themselves are per agent
 * product, in `@orrery/agents` (`agent-profiles/own-memory.ts`); the agents and versions they
 * were observed on are in `docs/agent-support.md`.
 */
import { z } from "zod";

/** What project memory asks of an agent's own memory. */
export const AgentOwnMemoryModeSchema = z.enum(["off", "on"]);
export type AgentOwnMemoryMode = z.infer<typeof AgentOwnMemoryModeSchema>;

/**
 * The switch Orrery set: Claude Code's settings layer that Orrery passes in `session/new`
 * (`claude-code-settings`), Codex's `CODEX_CONFIG` (`codex-config`), or none, when the agent is
 * one Orrery has no switch for or the switch could not be set.
 */
export const AgentOwnMemorySwitchSchema = z.enum(["claude-code-settings", "codex-config", "none"]);
export type AgentOwnMemorySwitch = z.infer<typeof AgentOwnMemorySwitchSchema>;

/** What Orrery did about a session's own agent memory (`agent.session.opened`'s `ownMemory`). */
export const AgentOwnMemoryRecordSchema = z
  .strictObject({
    /** What project memory asked for: the agent's `ownMemory`, `off` when it sets none. */
    asked: AgentOwnMemoryModeSchema,
    /** The agent's switch Orrery set, or `none`. */
    switch: AgentOwnMemorySwitchSchema,
    /**
     * The value Orrery sent in that switch: what it requested, not what took effect. Absent with
     * `switch: none`.
     */
    sent: AgentOwnMemoryModeSchema.optional(),
    /**
     * What Orrery can say about the agent's own memory in this session, which it never observes:
     * `assumed-on` when it set no switch (whatever memory the agent keeps for itself is taken to
     * be on), `unknown` when it sent one, since something Orrery does not read can still overrule
     * it (Claude Code's managed policy settings, say). Neither value is evidence of what reached
     * the model; nothing in this record is.
     */
    effect: z.enum(["assumed-on", "unknown"]),
    /**
     * Historical evidence, not an observation of this session: whether the adapter name and
     * version reported at `initialize` are a pair Orrery's acceptance probes ran the switch on
     * (`OWN_MEMORY_ACCEPTANCE_PAIRS` in `@orrery/agents`). Taken from what the adapter says of
     * itself; the agent runtime behind the adapter, and its version, are not checked.
     */
    acceptanceCoveredAdapter: z.boolean(),
    /** The adapter's name and version from `initialize`; absent when it reported none. */
    agentInfo: z.strictObject({ name: z.string().max(200), version: z.string().max(100) }).optional(),
  })
  // A record says one thing: a switch sent has a value and an unknown effect; no switch has
  // neither and is assumed on.
  .refine((r) => (r.switch === "none") === (r.sent === undefined), {
    message: "sent is the value of the switch Orrery set, and only that",
    path: ["sent"],
  })
  .refine((r) => (r.switch === "none") === (r.effect === "assumed-on"), {
    message: "effect is assumed-on exactly when Orrery set no switch, and unknown when it sent one",
    path: ["effect"],
  })
  .refine((r) => r.switch !== "none" || !r.acceptanceCoveredAdapter, {
    message: "acceptance coverage is of a switch; with none there is nothing it covers",
    path: ["acceptanceCoveredAdapter"],
  });
export type AgentOwnMemoryRecord = z.infer<typeof AgentOwnMemoryRecordSchema>;
