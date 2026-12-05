/**
 * Orrery roles as Claude subagents on the Claude Agent SDK route (#1141): each role is given to
 * Claude Code as a subagent with its prompt, tools and model; a tool call one of them makes is
 * held to its role's rules as well as the session agent's (the stricter wins) and asked about
 * under the role's name; a background one can be stopped while the turn that started it goes on.
 *
 * `claude` is the stand-in (fixtures/claude-sdk-stand-in.mjs): its `subagent` script starts a
 * role's subagent, which makes one tool call as Claude Code reports a subagent's; `bgsub` starts
 * one in the background and waits until it is stopped.
 */
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type * as acp from "@agentclientprotocol/sdk";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { PermissionPolicySchema, silentLogger } from "@orrery/core";
import {
  CLAUDE_SDK_UNATTRIBUTED,
  claudeSdkPermissionBridge,
  openClaudeSdkSession,
  type AgentSession,
  type ClaudeSdkSessionOptions,
  type ClaudeSdkSubagent,
  type SessionUpdateEvent,
} from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));

let dir: string;
let ws: string;
let claude: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-sub-")));
  ws = join(dir, "ws");
  await mkdir(ws, { recursive: true });
  claude = join(dir, "claude");
  await writeFile(claude, `#!/bin/sh\ncd "${ws}"\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

const policy = (p: unknown) => PermissionPolicySchema.parse(p);
const allowFetch = policy({
  rules: [{ match: { kind: "fetch", titlePattern: "^Fetch https://example\\.com/" }, decision: "allow" }],
});
const denyFetch = policy({ rules: [{ match: { kind: "fetch" }, decision: "deny" }] });
const none = policy({ rules: [] });

const reviewer = (
  permissions: ReturnType<typeof policy>,
  extra: Partial<ClaudeSdkSubagent> = {},
): ClaudeSdkSubagent => ({
  role: "reviewer",
  agentId: "review-agent",
  permissions,
  description: "Reviews a change",
  prompt: "You review changes.",
  tools: ["Read", "WebFetch"],
  model: "sonnet",
  ...extra,
});

async function open(extra: Partial<ClaudeSdkSessionOptions> = {}) {
  const asked: acp.RequestPermissionRequest[] = [];
  const decisions: { decision: string; subagent?: string }[] = [];
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000, permissions: allowFetch },
    hostId: "local",
    cwd: ws,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "" } },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    askPermission: async (request) => {
      asked.push(request);
      return "reject";
    },
    onPermission: (info) =>
      decisions.push({ decision: info.decision, ...(info.subagent ? { subagent: info.subagent } : {}) }),
    ...extra,
  });
  sessions.push(session);
  return { session, asked, decisions };
}

async function said(session: AgentSession, prompt: string): Promise<string[]> {
  const texts: string[] = [];
  const off = session.onUpdate((e: SessionUpdateEvent) => {
    if (e.summary.kind === "agent_message_chunk") texts.push(e.summary.text ?? "");
  });
  try {
    await session.prompt(prompt);
  } finally {
    off();
  }
  return texts;
}

const fetchCall = { name: "WebFetch", input: { url: "https://example.com/a", prompt: "p" }, asks: true };

async function viaSubagent(
  session: AgentSession,
  role: string,
  c = fetchCall,
  attribution?: "none" | "unknown" | "mismatch",
) {
  const texts = await said(session, `subagent ${JSON.stringify({ role, call: c, attribution })}`);
  return JSON.parse(texts.at(-1)!) as { ran: string; agents: Record<string, unknown> };
}

describe("Orrery roles as Claude subagents (#1141)", () => {
  it("gives Claude Code each role as a subagent with its prompt, tools and model", async () => {
    const { session } = await open({
      subagents: [
        reviewer(none),
        reviewer(none, { role: "planner", background: true, tools: undefined, model: undefined }),
      ],
    });
    const { agents } = await viaSubagent(session, "reviewer");
    expect(agents).toEqual({
      reviewer: {
        description: "Reviews a change",
        prompt: "You review changes.",
        tools: ["Read", "WebFetch"],
        model: "sonnet",
      },
      planner: { description: "Reviews a change", prompt: "You review changes.", background: true },
    });
  });

  it("holds a reviewer subagent's calls to the reviewer's rules and asks under its name", async () => {
    // The session agent allows the fetch; the reviewer's agent has no rule for it, so it is asked.
    const { session, asked, decisions } = await open({ subagents: [reviewer(none)] });
    expect((await viaSubagent(session, "reviewer")).ran).toBe("deny");
    expect(asked).toHaveLength(1);
    expect(asked[0]!.toolCall.title).toMatch(/^reviewer: Fetch https:\/\/example\.com\/a/);
    expect((asked[0]!.toolCall._meta as { claudeAgentSdk: Record<string, unknown> }).claudeAgentSdk).toMatchObject({
      subagentRole: "reviewer",
    });
    expect(decisions.at(-1)).toEqual({ decision: "ask:reject_once", subagent: "reviewer" });

    // The same call from the main thread follows the session agent's rules: allowed, nobody asked.
    const main = JSON.parse((await said(session, `call ${JSON.stringify(fetchCall)}`)).at(-1)!) as { ran: string };
    expect(main.ran).toBe("allow");
    expect(asked).toHaveLength(1);
    expect(decisions.at(-1)).toEqual({ decision: "allow" });
  });

  it("denies what the reviewer's rules deny, before Claude Code asks", async () => {
    const { session, asked, decisions } = await open({ subagents: [reviewer(denyFetch)] });
    expect((await viaSubagent(session, "reviewer")).ran).toBe("denied");
    expect(asked).toHaveLength(0);
    expect(decisions.at(-1)).toMatchObject({ decision: "gate:deny", subagent: "reviewer" });
  });

  it("never lets a role widen what the session agent's rules allow", async () => {
    const { session, asked } = await open({
      agent: { id: "claude-sdk", cancelGraceMs: 2_000, permissions: denyFetch },
      subagents: [reviewer(allowFetch)],
    });
    expect((await viaSubagent(session, "reviewer")).ran).toBe("denied");
    expect(asked).toHaveLength(0);
  });

  it("holds any other subagent to the session agent's rules alone", async () => {
    const { session, asked, decisions } = await open({ subagents: [reviewer(denyFetch)] });
    expect((await viaSubagent(session, "general-purpose")).ran).toBe("allow");
    expect(asked).toHaveLength(0);
    expect(decisions.at(-1)).toEqual({ decision: "allow" });
  });

  it("holds a caller it cannot place to every role's rules, never the broader policy", async () => {
    // The session agent allows the fetch; the reviewer's rules deny it. A role subagent is
    // running each time, so an unplaced call may be the reviewer's.
    for (const attribution of ["none", "unknown", "mismatch"] as const) {
      const { session, asked, decisions } = await open({
        subagents: [reviewer(denyFetch), reviewer(none, { role: "planner" })],
      });
      expect((await viaSubagent(session, "reviewer", fetchCall, attribution)).ran, attribution).toBe("denied");
      expect(asked, attribution).toHaveLength(0);
      expect(decisions.at(-1), attribution).toMatchObject({ subagent: "unattributed" });
      expect(decisions.at(-1)!.decision, attribution).toMatch(/deny/);
    }
  });

  it("never runs Orrery's own read beside roles it could not hold to their rules", async () => {
    await expect(open({ subagents: [reviewer(denyFetch)], orreryRead: true })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      message: expect.stringMatching(/cannot hold a role subagent's read/),
    });
  });

  it("stops one background subagent and leaves the turn that started it running", async () => {
    const { session } = await open({ subagents: [reviewer(none, { background: true })] });
    const texts: string[] = [];
    session.onUpdate((e) => {
      if (e.summary.kind === "agent_message_chunk") texts.push(e.summary.text ?? "");
    });
    const turn = session.prompt("bgsub reviewer");
    let running: { taskId: string } | undefined;
    for (let i = 0; i < 200 && !running; i++) {
      running = session.subagentTasks?.find((t) => t.status === "running");
      if (!running) await new Promise((r) => setTimeout(r, 10));
    }
    expect(session.subagentTasks).toEqual([
      expect.objectContaining({ taskId: running!.taskId, role: "reviewer", background: true, status: "running" }),
    ]);
    await expect(session.stopSubagent!("task-nobody-started")).rejects.toMatchObject({ code: "RUN_STATE" });
    await session.stopSubagent!(running!.taskId);
    // The turn was still running, and goes on to end by itself.
    expect((await turn).stopReason).toBe("end_turn");
    expect(texts.at(-1)).toBe("the turn went on after the subagent stopped");
    expect(session.subagentTasks).toEqual([expect.objectContaining({ taskId: running!.taskId, status: "stopped" })]);
    await expect(session.stopSubagent!(running!.taskId)).rejects.toMatchObject({ code: "RUN_STATE" });
  });

  it("refuses roles it cannot define as asked, before anything starts", async () => {
    for (const [subagents, why] of [
      [[reviewer(none, { role: "--agents" })], /letters, digits/],
      [[reviewer(none), reviewer(none)], /defined twice/],
      [[reviewer(none, { prompt: " " })], /needs a prompt/],
    ] as const)
      await expect(open({ subagents: [...subagents] })).rejects.toMatchObject({
        code: "CONFIG_INVALID",
        message: expect.stringMatching(why),
      });
  });

  it("has no stopSubagent when no role is defined", async () => {
    const { session } = await open();
    expect("stopSubagent" in session).toBe(false);
    expect(session.subagentTasks).toEqual([]);
  });
});

/**
 * The MCP relay's final authorization (#1141 review): with roles active, a relayed call no hook
 * or ask bound to a caller is held to every role's rules too. A fake relay call stands in for
 * the tool dispatch; nothing is sent to a server.
 */
describe("Orrery's MCP relay with role subagents (#1141)", () => {
  const denyTouch = policy({ rules: [{ match: { titlePattern: "^tools: touch$" }, decision: "deny" }] });
  const allowAllPolicy = policy({ default: "allow", rules: [] });
  const relayBridge = (withRoles: boolean) => {
    const decisions: { decision: string; subagent?: string }[] = [];
    const bridge = claudeSdkPermissionBridge({
      agent: { id: "claude-sdk", permissions: allowAllPolicy },
      sessionId: "sess_x",
      cwd: ws,
      liveTurn: () => ({ id: "turn-1", signal: new AbortController().signal }),
      parentOf: () => undefined,
      loadPolicy: () => Promise.resolve({ default: "allow", rules: [] }),
      onPermission: (info) =>
        decisions.push({ decision: info.decision, ...(info.subagent ? { subagent: info.subagent } : {}) }),
      ...(withRoles
        ? {
            subagents: {
              roles: new Map([["reviewer", { role: "reviewer", agentId: "review-agent", permissions: denyTouch }]]),
              taskType: () => undefined,
              roleRunning: () => false,
            },
          }
        : {}),
      logger: silentLogger,
    });
    const call = { server: "tools", method: "tools/call" as const, tool: "touch", arguments: {} };
    return { bridge, call, decisions };
  };

  it("holds a relayed call with no bound caller to every role's rules, and logs it unattributed", async () => {
    const { bridge, call, decisions } = relayBridge(true);
    const signal = new AbortController().signal;
    await expect(bridge.authorizeMcp(call, signal, { toolUseId: "toolu_unbound" })).rejects.toThrow(/policy denies/);
    await expect(bridge.authorizeMcp(call, signal)).rejects.toThrow(/policy denies/);
    expect(decisions).toEqual([
      { decision: "mcp:denied", subagent: CLAUDE_SDK_UNATTRIBUTED },
      { decision: "mcp:denied", subagent: CLAUDE_SDK_UNATTRIBUTED },
    ]);
  });

  it("allows the same relayed call when the session has no roles", async () => {
    const { bridge, call, decisions } = relayBridge(false);
    const dispatch = await bridge.authorizeMcp(call, new AbortController().signal, { toolUseId: "toolu_unbound" });
    expect(() => dispatch.dispatch()).not.toThrow();
    expect(decisions).toEqual([{ decision: "mcp:allow" }]);
  });
});
