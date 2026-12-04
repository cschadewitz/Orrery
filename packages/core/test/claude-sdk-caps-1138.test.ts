/**
 * The config for hard caps (#1138): `claudeCode.maxTurns` / `maxBudgetUsd` on an agent with
 * `driver: claude-agent-sdk` only, and a step's `limits` with at least one cap.
 */
import { describe, expect, it } from "vitest";
import { AgentNodeSchema, AgentSpecSchema } from "../src/index.js";

const sdk = { id: "claude", driver: "claude-agent-sdk" };
const acp = { id: "claude", command: "npx", args: ["@agentclientprotocol/claude-agent-acp"] };

describe("caps config (#1138)", () => {
  it("takes caps on a driver: claude-agent-sdk agent", () => {
    expect(AgentSpecSchema.parse({ ...sdk, claudeCode: { maxTurns: 3, maxBudgetUsd: 0.5 } }).claudeCode).toEqual({
      maxTurns: 3,
      maxBudgetUsd: 0.5,
    });
  });

  it("refuses caps on any other agent, which would not enforce them", () => {
    for (const claudeCode of [{ maxTurns: 3 }, { maxBudgetUsd: 1 }]) {
      const r = AgentSpecSchema.safeParse({ ...acp, claudeCode });
      expect(r.success).toBe(false);
      expect(r.error?.issues[0]?.message).toMatch(/applies only to driver: claude-agent-sdk/);
    }
  });

  it("refuses caps that are not positive", () => {
    for (const claudeCode of [{ maxTurns: 0 }, { maxTurns: 1.5 }, { maxBudgetUsd: 0 }, { maxBudgetUsd: -1 }])
      expect(AgentSpecSchema.safeParse({ ...sdk, claudeCode }).success).toBe(false);
  });

  it("takes a step's limits with at least one cap, and nothing else", () => {
    const node = { type: "agent", agent: { role: "coder" }, prompt: "p" };
    expect(AgentNodeSchema.parse({ ...node, limits: { maxTurns: 2 } }).limits).toEqual({ maxTurns: 2 });
    expect(AgentNodeSchema.safeParse({ ...node, limits: {} }).success).toBe(false);
    expect(AgentNodeSchema.safeParse({ ...node, limits: { maxTurns: 2, other: 1 } }).success).toBe(false);
    expect(AgentNodeSchema.safeParse({ ...node, limits: { maxBudgetUsd: Number.POSITIVE_INFINITY } }).success).toBe(
      false,
    );
  });
});
