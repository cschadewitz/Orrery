/**
 * The record of what Orrery did about an agent's own memory (#1399) on `agent.session.opened`,
 * and its description in `docs/agent-support.md`: what Orrery sent is kept apart from what it
 * can know (never that a switch took effect) and from the historical acceptance coverage of
 * the adapter version.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { AgentOwnMemoryRecordSchema, OrreryEventSchema } from "../src/index.js";

const opened = (ownMemory: unknown) => ({
  id: "evt_1",
  seq: 1,
  runId: "run_1",
  at: "2026-12-02T00:00:00.000Z",
  type: "agent.session.opened",
  payload: { stepRunId: "step_1", sessionId: "sess_1", agentId: "claude", hostId: "local", cwd: "/w", ownMemory },
});

const SENT = {
  asked: "off",
  switch: "claude-code-settings",
  sent: "off",
  effect: "unknown",
  acceptanceCoveredAdapter: true,
  agentInfo: { name: "@agentclientprotocol/claude-agent-acp", version: "0.109.1" },
};
const NONE = { asked: "off", switch: "none", effect: "assumed-on", acceptanceCoveredAdapter: false };

describe("the ownMemory record", () => {
  it("is carried on agent.session.opened, and the event is valid without it", () => {
    expect(OrreryEventSchema.parse(opened(SENT)).payload).toMatchObject({ ownMemory: SENT });
    expect(OrreryEventSchema.parse(opened(NONE)).payload).toMatchObject({ ownMemory: NONE });
    const { ownMemory: _, ...without } = opened(SENT).payload;
    expect(OrreryEventSchema.parse({ ...opened(SENT), payload: without }).payload).not.toHaveProperty("ownMemory");
  });

  it("never records a sent switch as having taken effect", () => {
    for (const effect of ["assumed-on", "off", "on"])
      expect(AgentOwnMemoryRecordSchema.safeParse({ ...SENT, effect }).success).toBe(false);
    // The earlier shape, which read as an observation, is refused.
    expect(AgentOwnMemoryRecordSchema.safeParse({ ...SENT, state: "off", observed: true }).success).toBe(false);
  });

  it("assumes memory on where no switch was set, with no value sent and no coverage claimed", () => {
    expect(AgentOwnMemoryRecordSchema.safeParse({ ...NONE, effect: "unknown" }).success).toBe(false);
    expect(AgentOwnMemoryRecordSchema.safeParse({ ...NONE, sent: "off" }).success).toBe(false);
    expect(AgentOwnMemoryRecordSchema.safeParse({ ...NONE, acceptanceCoveredAdapter: true }).success).toBe(false);
    expect(AgentOwnMemoryRecordSchema.safeParse({ ...SENT, sent: undefined }).success).toBe(false);
  });

  it("is described field by field in agent-support.md, without calling a sent switch an observation", () => {
    const doc = readFileSync(fileURLToPath(new URL("../../../docs/agent-support.md", import.meta.url)), "utf8");
    const start = doc.indexOf("## Each agent's own memory under project memory");
    const section = doc.slice(start, doc.indexOf("\n## ", start + 1));
    expect(start).toBeGreaterThanOrEqual(0);
    for (const field of ["asked", "switch", "sent", "effect", "acceptanceCoveredAdapter"])
      expect(section).toContain(`\`${field}\``);
    expect(section).toContain("not evidence of what reached the model");
    expect(section).toContain("a sent `off` is never\n  recorded as off");
    expect(section).not.toMatch(/recorded as (not )?observed/);
  });
});
