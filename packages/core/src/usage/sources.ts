/**
 * What each way of running an agent can say about its use (#345). There is no usage API that every
 * provider has, so each route declares its own, and a reader says "not available" instead of zero.
 */
import { z } from "zod";
import type { AgentSpec } from "../model/agent.js";

/**
 * - `reported`: the provider's or agent's own figure.
 * - `estimated`: the agent works it out from token counts and list prices.
 * - `if-sent`: only where this agent chooses to send it, so it is known once a turn has a figure.
 * - `at-limit`: said only as a sign-in nears or reaches its limit.
 * - `unavailable`: Orrery has no way to know it on this route.
 */
export const UsageAvailabilitySchema = z.enum(["reported", "estimated", "if-sent", "at-limit", "unavailable"]);
export type UsageAvailability = z.infer<typeof UsageAvailabilitySchema>;

export const UsageSourceSchema = z.object({
  tokens: UsageAvailabilitySchema,
  cost: UsageAvailabilitySchema,
  /** Money or credit left on the account. */
  balance: UsageAvailabilitySchema,
  /** How much of a plan's allowance is used. */
  quota: UsageAvailabilitySchema,
  /** When that allowance starts again. */
  resetTime: UsageAvailabilitySchema,
});
export type UsageSource = z.infer<typeof UsageSourceSchema>;

const NOTHING: UsageSource = {
  tokens: "unavailable",
  cost: "unavailable",
  balance: "unavailable",
  quota: "unavailable",
  resetTime: "unavailable",
};

const BY_DRIVER: Record<NonNullable<AgentSpec["driver"]>, UsageSource> = {
  // Claude Code's result message has both; its limit events come with a claude.ai sign-in only.
  "claude-agent-sdk": {
    ...NOTHING,
    tokens: "reported",
    cost: "estimated",
    quota: "at-limit",
    resetTime: "at-limit",
  },
  // `thread/tokenUsage/updated`, and `account/rateLimits/read` for a ChatGPT sign-in. No cost.
  "codex-app-server": { ...NOTHING, tokens: "reported", quota: "reported", resetTime: "reported" },
  // ACP's `usage_update` has an optional cost and no token totals.
  acp: { ...NOTHING, cost: "if-sent" },
};

/** What `agent`'s route can say. A delegated agent's use is in the ledger of the daemon that ran it. */
export function usageSourceOf(agent: Pick<AgentSpec, "type" | "driver">): UsageSource {
  return agent.type === "orrery-daemon" ? NOTHING : BY_DRIVER[agent.driver ?? "acp"];
}
