/**
 * The session factory and each agent's own memory (#1399): with project memory off nothing
 * changes; with it on, every agent Orrery starts gets Codex's switch in its environment, Claude
 * gets its switch in its session metadata, and the opened session carries the record. The hooked
 * paths are in `claude-hook-wiring-704.test.ts`; the real agents in the `*-own-memory-acceptance`
 * suites.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, SshHostSchema } from "@orrery/core";
import { LocalHost, SshHost, type AgentHost, type AgentSession, type OpenSessionOptions } from "@orrery/agents";
import { makeSessionFactory } from "../src/bootstrap.js";

const CLAUDE = { name: "@agentclientprotocol/claude-agent-acp", version: "0.109.1" };
const CODEX = { name: "@agentclientprotocol/codex-acp", version: "2.18.0" };

const dirs: string[] = [];
// The daemon's own CODEX_CONFIG is what an agent inherits on its host; none here.
beforeEach(() => vi.stubEnv("CODEX_CONFIG", ""));
afterEach(async () => {
  vi.unstubAllEnvs();
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});

async function open(
  agentInfo: { name: string; version: string } | undefined,
  agent: Record<string, unknown> = {},
  opts: { host?: AgentHost; env?: Record<string, string> } = {},
) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-1399-wiring-"));
  dirs.push(dir);
  const seen: { options?: OpenSessionOptions; meta?: Record<string, unknown> | undefined } = {};
  const factory = makeSessionFactory({ configDir: dir, storeDir: ".orrery" }, async (options) => {
    seen.options = options;
    seen.meta = await options.sessionMeta?.(agentInfo, async () => undefined, 4242);
    return {
      closed: new Promise<void>(() => undefined),
      // Claude is pinned to Manual mode (claude-mode.ts); it is in it already.
      configOptions: [
        {
          id: "mode",
          name: "Mode",
          type: "select",
          currentValue: "default",
          options: [{ value: "default", name: "Manual" }],
        },
      ],
      close: async () => undefined,
    } as unknown as AgentSession;
  });
  const session = await factory({
    host: opts.host ?? new LocalHost({ id: "local", type: "local" }),
    agent: AgentSpecSchema.parse({ id: "agent", command: "agent-acp", ...agent }),
    cwd: join(dir, "work"),
    ...(opts.env ? { env: opts.env } : {}),
  });
  return { session, seen };
}

describe("with project memory off", () => {
  it("starts every agent as before, whatever ownMemory says", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    for (const [info, agent] of [
      [CLAUDE, { ownMemory: "on" }],
      [CODEX, {}],
      [undefined, { ownMemory: "off" }],
    ] as const) {
      const { session, seen } = await open(info, agent);
      expect(seen.options!.env).toBeUndefined();
      expect(seen.meta).toBeUndefined();
      expect(session.ownMemory).toBeUndefined();
    }
  });
});

describe("with project memory on", () => {
  it("switches Claude Code's own memory off, by default", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
    const { session, seen } = await open(CLAUDE, {}, { env: { KEEP: "1" } });
    expect(seen.meta).toEqual({
      claudeCode: {
        options: { settings: { autoMemoryEnabled: false, env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1" } } },
      },
    });
    // Codex's variable is set on every agent, since it is read before the agent says who it is.
    expect(seen.options!.env).toEqual({ KEEP: "1", CODEX_CONFIG: JSON.stringify({ features: { memories: false } }) });
    expect(session.ownMemory).toEqual({
      asked: "off",
      switch: "claude-code-settings",
      sent: "off",
      effect: "unknown",
      acceptanceCoveredAdapter: true,
      agentInfo: CLAUDE,
    });
  });

  it("has a session refuse Codex's title thread only where it switched Codex's memories off (#2507)", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
    const off = async (agent: Record<string, unknown>) => (await open(CODEX, agent)).seen.options!.codexOwnMemoryOff;
    expect(await off({})).toBe(true);
    expect(await off({ ownMemory: "off" })).toBe(true);
    expect(await off({ ownMemory: "on" })).toBeUndefined();
    // Orrery could not set the switch, and the session's record says so.
    expect(await off({ env: { CODEX_CONFIG: "not json" } })).toBeUndefined();
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    expect(await off({})).toBeUndefined();
  });

  it("switches it on when the agent asks, beside its own Claude settings", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
    const { session, seen } = await open(CLAUDE, { ownMemory: "on", claudeCode: { settingSources: ["project"] } });
    expect(seen.meta).toEqual({
      claudeCode: {
        options: {
          settingSources: ["project"],
          allowDangerouslySkipPermissions: false,
          settings: { autoMemoryEnabled: true, env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "0" } },
        },
      },
    });
    expect(session.ownMemory).toMatchObject({
      asked: "on",
      sent: "on",
      effect: "unknown",
      switch: "claude-code-settings",
    });
  });

  it("switches Codex's memories through its CODEX_CONFIG, keeping the agent's own", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
    const { session, seen } = await open(CODEX, { env: { CODEX_CONFIG: JSON.stringify({ model: "m" }) } });
    expect(JSON.parse(seen.options!.env!["CODEX_CONFIG"]!)).toEqual({ model: "m", features: { memories: false } });
    expect(seen.meta).toBeUndefined();
    expect(session.ownMemory).toEqual({
      asked: "off",
      switch: "codex-config",
      sent: "off",
      effect: "unknown",
      acceptanceCoveredAdapter: true,
      agentInfo: CODEX,
    });
  });

  it("assumes memory on for an agent it has no switch for, and starts it all the same", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
    const gemini = { name: "gemini-cli", version: "0.40.0" };
    const { session, seen } = await open(gemini);
    expect(seen.meta).toBeUndefined();
    expect(session.ownMemory).toEqual({
      asked: "off",
      switch: "none",
      effect: "assumed-on",
      acceptanceCoveredAdapter: false,
      agentInfo: gemini,
    });
  });

  it("does not set Codex's variable on another host from a guess", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
    const host = new SshHost(SshHostSchema.parse({ id: "box", type: "ssh", host: "box.example" }));
    const { session, seen } = await open(CODEX, {}, { host });
    expect(seen.options!.env).toBeUndefined();
    expect(session.ownMemory).toMatchObject({ switch: "none", effect: "assumed-on" });
  });
});
