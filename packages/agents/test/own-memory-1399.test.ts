/**
 * Each agent's own memory under project memory (#1399): the switch Orrery sets for Claude Code and
 * Codex, and what it records. The real agents are in `claude-own-memory-acceptance-1399.test.ts`
 * and `codex-own-memory-acceptance-1399.test.ts` (packages/cli); this is the logic around them.
 */
import { describe, expect, it } from "vitest";
import { AgentOwnMemoryRecordSchema, AgentSpecSchema } from "@orrery/core";
import {
  claudeOwnMemorySettings,
  codexOwnMemoryConfig,
  ownMemoryLaunch,
  ownMemoryRecord,
  OWN_MEMORY_ACCEPTANCE_PAIRS,
} from "../src/agent-profiles/own-memory.js";

const CLAUDE = { name: "@agentclientprotocol/claude-agent-acp", version: "0.109.1" };
const CODEX = { name: "@agentclientprotocol/codex-acp", version: "2.18.0" };
const GEMINI = { name: "gemini-cli", version: "0.40.0" };
const ext = async () => undefined;

const agent = (env: Record<string, unknown> = {}) => AgentSpecSchema.parse({ id: "a", command: "agent", env });

describe("Claude Code's switch", () => {
  it("sets the setting and the variable in the settings layer, both ways", () => {
    expect(claudeOwnMemorySettings("off")).toEqual({
      autoMemoryEnabled: false,
      env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1" },
    });
    expect(claudeOwnMemorySettings("on")).toEqual({
      autoMemoryEnabled: true,
      env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "0" },
    });
  });

  it("is added to Claude's session metadata beside what is already there", async () => {
    const launch = ownMemoryLaunch({ agent: agent(), mode: "off", local: true });
    const inner = async () => ({
      claudeCode: { options: { settingSources: [], settings: { hooks: { PreToolUse: [] } } } },
      other: 1,
    });
    expect(await launch.sessionMeta(inner)(CLAUDE, ext, 1)).toEqual({
      other: 1,
      claudeCode: {
        options: {
          settingSources: [],
          settings: {
            hooks: { PreToolUse: [] },
            autoMemoryEnabled: false,
            env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1" },
          },
        },
      },
    });
  });

  it("refuses the session rather than drop a setting another part of Orrery set", async () => {
    const launch = ownMemoryLaunch({ agent: agent(), mode: "off", local: true });
    const inner = async () => ({ claudeCode: { options: { settings: { env: { X: "1" } } } } });
    await expect(launch.sessionMeta(inner)(CLAUDE, ext, 1)).rejects.toThrow(/setting env is set twice/);
  });

  it("is not sent to an agent that is not Claude", async () => {
    const launch = ownMemoryLaunch({ agent: agent(), mode: "off", local: true });
    expect(await launch.sessionMeta(undefined)(CODEX, ext, 1)).toBeUndefined();
    expect(await launch.sessionMeta(undefined)(GEMINI, ext, 1)).toBeUndefined();
    expect(await launch.sessionMeta(undefined)(undefined, ext, 1)).toBeUndefined();
    const meta = { keep: true };
    expect(await launch.sessionMeta(async () => meta)(GEMINI, ext, 1)).toBe(meta);
  });
});

describe("Codex's switch", () => {
  it("sets features.memories and keeps the rest of the config", () => {
    expect(JSON.parse(codexOwnMemoryConfig(undefined, "off")!)).toEqual({ features: { memories: false } });
    expect(JSON.parse(codexOwnMemoryConfig("", "on")!)).toEqual({ features: { memories: true } });
    expect(
      JSON.parse(
        codexOwnMemoryConfig(JSON.stringify({ model: "m", features: { other: true, memories: true } }), "off")!,
      ),
    ).toEqual({ model: "m", features: { other: true, memories: false } });
  });

  it("leaves a config it cannot merge alone", () => {
    for (const base of ["{", "[]", "null", '"text"', "3", JSON.stringify({ features: [] })])
      expect(codexOwnMemoryConfig(base, "off")).toBeUndefined();
  });

  it("builds on the session's override, then the agent's value, then the daemon's on its own host", () => {
    const merged = (launch: { env: Readonly<Record<string, string>> }) => JSON.parse(launch.env["CODEX_CONFIG"]!);
    const daemonEnv = { CODEX_CONFIG: JSON.stringify({ from: "daemon" }) };
    expect(
      merged(
        ownMemoryLaunch({
          agent: agent({ CODEX_CONFIG: JSON.stringify({ from: "agent" }) }),
          mode: "off",
          local: true,
          env: { CODEX_CONFIG: JSON.stringify({ from: "session" }) },
          daemonEnv,
        }),
      ),
    ).toEqual({ from: "session", features: { memories: false } });
    expect(
      merged(
        ownMemoryLaunch({
          agent: agent({ CODEX_CONFIG: JSON.stringify({ from: "agent" }) }),
          mode: "off",
          local: true,
          daemonEnv,
        }),
      ),
    ).toEqual({ from: "agent", features: { memories: false } });
    expect(merged(ownMemoryLaunch({ agent: agent(), mode: "off", local: true, daemonEnv }))).toEqual({
      from: "daemon",
      features: { memories: false },
    });
    expect(merged(ownMemoryLaunch({ agent: agent(), mode: "on", local: true, daemonEnv: {} }))).toEqual({
      features: { memories: true },
    });
  });

  it("does not guess another host's environment, or read a secret", () => {
    expect(ownMemoryLaunch({ agent: agent(), mode: "off", local: false, daemonEnv: {} }).env).toEqual({});
    expect(
      ownMemoryLaunch({ agent: agent({ CODEX_CONFIG: { secret: "codex-config" } }), mode: "off", local: true }).env,
    ).toEqual({});
    // An agent on another host that sets the variable itself is still switched.
    expect(
      ownMemoryLaunch({ agent: agent({ CODEX_CONFIG: "{}" }), mode: "off", local: false }).env["CODEX_CONFIG"],
    ).toBe(JSON.stringify({ features: { memories: false } }));
  });
});

describe("the record", () => {
  it("says what Orrery sent, never that it took effect, and names the acceptance coverage apart", async () => {
    const launch = ownMemoryLaunch({ agent: agent(), mode: "off", local: true, daemonEnv: {} });
    await launch.sessionMeta(undefined)(CLAUDE, ext, 1);
    expect(launch.record()).toEqual({
      asked: "off",
      switch: "claude-code-settings",
      sent: "off",
      effect: "unknown",
      acceptanceCoveredAdapter: true,
      agentInfo: CLAUDE,
    });
    expect(ownMemoryRecord("on", CODEX, true)).toEqual({
      asked: "on",
      switch: "codex-config",
      sent: "on",
      effect: "unknown",
      acceptanceCoveredAdapter: true,
      agentInfo: CODEX,
    });
    expect(ownMemoryRecord("off", { ...CODEX, version: "2.10.0" }, true)).toMatchObject({
      switch: "codex-config",
      sent: "off",
      effect: "unknown",
      acceptanceCoveredAdapter: false,
    });
  });

  it("assumes memory on where Orrery set no switch", () => {
    expect(ownMemoryRecord("off", GEMINI, true)).toEqual({
      asked: "off",
      switch: "none",
      effect: "assumed-on",
      acceptanceCoveredAdapter: false,
      agentInfo: GEMINI,
    });
    expect(ownMemoryRecord("off", CODEX, false)).toMatchObject({ switch: "none", effect: "assumed-on" });
    expect(ownMemoryRecord("off", undefined, true)).toEqual({
      asked: "off",
      switch: "none",
      effect: "assumed-on",
      acceptanceCoveredAdapter: false,
    });
    // Before the agent has said who it is.
    expect(ownMemoryLaunch({ agent: agent(), mode: "off", local: true }).record()).toMatchObject({ switch: "none" });
  });

  it("is what the event schema accepts", () => {
    for (const record of [ownMemoryRecord("off", CLAUDE, false), ownMemoryRecord("on", undefined, false)])
      expect(AgentOwnMemoryRecordSchema.parse(record)).toEqual(record);
  });

  it("lists the pairs the acceptance runs pin", () => {
    expect(OWN_MEMORY_ACCEPTANCE_PAIRS.map((o) => `${o.adapter}@${o.version}`)).toEqual([
      "@agentclientprotocol/claude-agent-acp@0.109.1",
      "@agentclientprotocol/codex-acp@2.18.0",
      // The Claude Agent SDK route, run by claude-sdk-acceptance.yml (#1585).
      "@anthropic-ai/claude-agent-sdk@0.3.357",
    ]);
  });
});
