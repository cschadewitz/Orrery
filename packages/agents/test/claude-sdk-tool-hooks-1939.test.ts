/**
 * #1939 on the Claude Agent SDK route: the owner's `tool.pre` hooks are asked in Orrery's in-process
 * `PreToolUse` callback, after the policy and only when it did not deny. A hook's deny stops the
 * call with the hook named to Claude; a hook's ask sends an allowed call to Claude's ask, where a
 * person answers it, and the hooks are not asked about it twice.
 */
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type * as acp from "@agentclientprotocol/sdk";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { silentLogger } from "@orrery/core";
import {
  CLAUDE_SDK_DENIALS,
  claudeSdkPermissionBridge,
  openClaudeSdkSession,
  type AgentSession,
  type ClaudeSdkSessionOptions,
  type PermissionInvocation,
  type SessionUpdateEvent,
  type ToolHooks,
  type ToolPreAnswer,
} from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));

let dir: string;
let ws: string;
let claude: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-hooks-")));
  ws = join(dir, "ws");
  await mkdir(join(ws, "src"), { recursive: true });
  await mkdir(join(dir, "orrery"), { recursive: true });
  claude = join(dir, "claude");
  await writeFile(claude, `#!/bin/sh\ncd "${ws}"\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

type Asked = { request: acp.RequestPermissionRequest; invocation?: PermissionInvocation | undefined };

async function open(extra: Partial<ClaudeSdkSessionOptions> = {}) {
  const session = await openClaudeSdkSession({
    agent: { id: "claude-sdk", cancelGraceMs: 2_000 },
    hostId: "local",
    cwd: ws,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "" } },
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    ...extra,
  });
  sessions.push(session);
  return session;
}

/** Ask `answer` for every ask, keeping what was asked. */
function answerer(answer: (request: acp.RequestPermissionRequest) => string | undefined | Promise<string | undefined>) {
  const asked: Asked[] = [];
  return {
    asked,
    askPermission: async (request: acp.RequestPermissionRequest, invocation?: PermissionInvocation) => {
      asked.push({ request, invocation });
      return answer(request);
    },
  };
}

type CallResult = {
  ran: string;
  answer: {
    hook: string | null;
    behavior: string;
    message?: string;
    interrupt?: boolean;
    updatedPermissions?: unknown;
    updatedInput?: unknown;
  } | null;
};

/** One tool use through the stand-in; what the hook and the answer were. */
async function call(
  session: AgentSession,
  c: { name: string; input: Record<string, unknown>; asks?: boolean; extra?: Record<string, unknown>; parent?: string },
): Promise<CallResult> {
  const events: SessionUpdateEvent[] = [];
  const off = session.onUpdate((e) => events.push(e));
  try {
    await session.prompt(`call ${JSON.stringify(c)}`);
  } finally {
    off();
  }
  const text = events
    .filter((e) => e.summary.kind === "agent_message_chunk")
    .map((e) => e.summary.text ?? "")
    .at(-1)!;
  return JSON.parse(text) as CallResult;
}

const fetchCall = { name: "WebFetch", input: { url: "https://example.com/a", prompt: "p" }, asks: true };
const allowFetch = {
  id: "claude-sdk",
  cancelGraceMs: 2_000,
  permissions: {
    rules: [
      { match: { kind: "fetch" as const, titlePattern: "^Fetch https://example\\.com/" }, decision: "allow" as const },
    ],
  },
};
const GUARD = { hookRef: "daemon/guard", hookId: "guard" };

function hooks(answer: () => ToolPreAnswer): ToolHooks & { asked: string[] } {
  const asked: string[] = [];
  return {
    asked,
    deadlineMs: 2_000,
    toolPre: async (query) => {
      asked.push(`${query.tool}:${query.decision}`);
      return answer();
    },
  };
}

describe("owner tool.pre hooks on the Claude Agent SDK route (#1939)", () => {
  it("a hook's deny on an allowed call stops it, names the hook to Claude, and asks nobody", async () => {
    const people = answerer(() => "allow");
    const gate = hooks(() => ({ decision: "deny", hooks: [{ ...GUARD, decision: "deny" }] }));
    const decisions: { decision: string; hooks?: unknown }[] = [];
    const session = await open({
      agent: allowFetch,
      askPermission: people.askPermission,
      toolHooks: gate,
      onPermission: (info) => decisions.push({ decision: info.decision, hooks: info.rule?.hooks }),
    });
    const r = await call(session, fetchCall);
    // The PreToolUse deny: the tool never ran, and Claude never asked.
    expect(r).toEqual({ ran: "denied", answer: null });
    expect(people.asked).toHaveLength(0);
    expect(gate.asked).toEqual(["WebFetch:allow"]);
    expect(decisions).toContainEqual({ decision: "gate:deny:hook", hooks: [{ ...GUARD, decision: "deny" }] });
  });

  it("a hook's ask sends an allowed call to a person once, and the hook is asked once", async () => {
    const people = answerer(() => "allow");
    const gate = hooks(() => ({ decision: "ask", hooks: [{ ...GUARD, decision: "ask" }] }));
    const session = await open({ agent: allowFetch, askPermission: people.askPermission, toolHooks: gate });
    const r = await call(session, fetchCall);
    expect(r.answer).toMatchObject({ hook: "ask", behavior: "allow" });
    expect(r.answer).not.toHaveProperty("updatedPermissions");
    expect(people.asked).toHaveLength(1);
    expect(gate.asked).toEqual(["WebFetch:allow"]);
  });

  it("a policy deny runs no hook", async () => {
    const gate = hooks(() => {
      throw new Error("a user hook ran after a policy deny");
    });
    const session = await open({
      agent: {
        id: "claude-sdk",
        cancelGraceMs: 2_000,
        permissions: { rules: [{ match: { kind: "fetch" }, decision: "deny" as const }] },
      },
      toolHooks: gate,
    });
    expect(await call(session, fetchCall)).toEqual({ ran: "denied", answer: null });
    expect(gate.asked).toHaveLength(0);
  });

  it("a hook that fails denies", async () => {
    const gate: ToolHooks = { deadlineMs: 2_000, toolPre: () => Promise.reject(new Error("boom")) };
    const session = await open({ agent: allowFetch, toolHooks: gate });
    expect(await call(session, fetchCall)).toEqual({ ran: "denied", answer: null });
  });

  it("tells Claude which hook denied, by id only", async () => {
    const bridge = claudeSdkPermissionBridge({
      agent: allowFetch,
      sessionId: "sess_x",
      cwd: ws,
      toolHooks: hooks(() => ({ decision: "deny", hooks: [{ ...GUARD, decision: "deny" }] })),
      liveTurn: () => ({ id: "turn_1", signal: new AbortController().signal }),
      parentOf: () => undefined,
      logger: silentLogger,
    });
    const signal = new AbortController().signal;
    expect(
      await bridge.preToolUse(
        {
          hook_event_name: "PreToolUse",
          tool_name: "WebFetch",
          tool_input: fetchCall.input,
          tool_use_id: "t1",
          cwd: ws,
        } as never,
        "t1",
        { signal },
      ),
    ).toMatchObject({
      hookSpecificOutput: {
        permissionDecision: "deny",
        permissionDecisionReason: `${CLAUDE_SDK_DENIALS.hook} (hook guard)`,
      },
    });
  });
});
