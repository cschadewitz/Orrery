/**
 * The audit trail of a Claude Agent SDK session (#1145): observe-only hooks for tool results,
 * denials, config changes, watched files, subagents, prompts and compactions, reported through
 * `onReport` beside the pre-tool hook's telemetry lines, only when the agent keeps tool calls.
 */
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AGENT_REPORT_INGRESS, type ConfiguredPermissionPolicy, type HookTelemetryLine } from "@orrery/core";
import {
  CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS,
  CLAUDE_SDK_AUDIT_EVENTS,
  CLAUDE_SDK_NOTICE_EVENTS,
  claudeSdkAuditNotice,
  claudeSdkAuditHooks,
  claudeSdkAuditReport,
  openClaudeSdkSession,
  type AgentReportInput,
  type AgentSession,
  type SessionUpdateEvent,
} from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
const SECRET = "s3cr3t-value-1145";

let dir: string;
let ws: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-audit-")));
  ws = join(dir, "ws");
  await mkdir(ws, { recursive: true });
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

const permissions: ConfiguredPermissionPolicy = { default: "allow", rules: [] };
const base = { session_id: "s", transcript_path: "", cwd: "/w" };

describe("audit reports from hook inputs (#1145)", () => {
  it("reads each audited event, and nothing else", () => {
    expect(
      claudeSdkAuditReport(
        {
          ...base,
          hook_event_name: "PostToolUse",
          tool_name: "Bash",
          tool_input: {},
          tool_response: { stdout: "hi" },
          tool_use_id: "t1",
          duration_ms: 4,
        },
        "turn-1",
      ),
    ).toEqual({
      kind: "tool-result",
      turnId: "turn-1",
      toolUseId: "t1",
      tool: "Bash",
      outcome: "succeeded",
      durationMs: 4,
      output: { stdout: "hi" },
    });
    expect(
      claudeSdkAuditReport({
        ...base,
        hook_event_name: "PostToolUseFailure",
        tool_name: "Bash",
        tool_input: {},
        tool_use_id: "t2",
        error: "stopped",
        is_interrupt: true,
      }),
    ).toMatchObject({ kind: "tool-result", outcome: "interrupted", output: "stopped" });
    expect(
      claudeSdkAuditReport({ ...base, hook_event_name: "PreCompact", trigger: "auto", custom_instructions: null }),
    ).toEqual({ kind: "compaction", phase: "pre", trigger: "auto" });
    expect(claudeSdkAuditReport({ ...base, hook_event_name: "ConfigChange", source: "skills" })).toEqual({
      kind: "config-change",
      source: "skills",
    });
    // Not audited, or not readable: no report.
    expect(
      claudeSdkAuditReport({ ...base, hook_event_name: "Stop", stop_hook_active: false } as never),
    ).toBeUndefined();
    expect(
      claudeSdkAuditReport({ ...base, hook_event_name: "FileChanged", file_path: "/a", event: "moved" } as never),
    ).toBeUndefined();
    expect(
      claudeSdkAuditReport({ ...base, hook_event_name: "PostToolUse", tool_name: "Bash" } as never),
    ).toBeUndefined();
  });

  it("answers nothing, whatever the report or its listener does", async () => {
    const { hooks, flush } = claudeSdkAuditHooks({
      report: () => {
        throw new Error("listener failed");
      },
      turnId: () => undefined,
    });
    expect(Object.keys(hooks).sort()).toEqual([...CLAUDE_SDK_AUDIT_EVENTS].sort());
    expect(Object.values(hooks).every((m) => m.every((x) => x.onFailure === undefined))).toBe(true);
    const signal = new AbortController().signal;
    for (const event of CLAUDE_SDK_AUDIT_EVENTS) {
      const callback = hooks[event]![0]!.hooks[0]!;
      expect(await callback({ ...base, hook_event_name: event } as never, undefined, { signal })).toEqual({});
    }
    const throwing = hooks.PostToolUse![0]!.hooks[0]!;
    expect(
      await throwing(
        { ...base, hook_event_name: "PostToolUse", tool_name: "x", tool_use_id: "t", tool_input: {}, tool_response: 1 },
        "t",
        { signal },
      ),
    ).toEqual({});
    expect(() => flush()).not.toThrow();
  });

  it("takes the session's secret values out of every text", () => {
    const got: AgentReportInput[] = [];
    const { hooks, flush } = claudeSdkAuditHooks({
      report: (r) => got.push(r),
      turnId: () => "t",
      secretValues: [SECRET],
    });
    void hooks.PermissionDenied![0]!.hooks[0]!(
      {
        ...base,
        hook_event_name: "PermissionDenied",
        tool_name: "Bash",
        tool_input: {},
        tool_use_id: "d",
        reason: `no ${SECRET}`,
      },
      "d",
      { signal: new AbortController().signal },
    );
    flush();
    expect(JSON.stringify(got)).not.toContain(SECRET);
    expect(got).toHaveLength(1);
  });
});

describe.runIf(process.platform !== "win32")("the audit trail on a session (#1145)", () => {
  const open = async (toolCallTelemetry: "off" | "keep" | undefined, log?: string) => {
    const claude = join(dir, "claude");
    await writeFile(
      claude,
      `#!/bin/sh\ncd "${ws}"\n${log ? `STAND_IN_LOG="${log}" ` : ""}exec "${process.execPath}" "${STAND_IN}" "$@"\n`,
    );
    await chmod(claude, 0o755);
    const session = await openClaudeSdkSession({
      agent: { id: "claude-sdk", cancelGraceMs: 2_000, permissions },
      hostId: "local",
      cwd: ws,
      preflight: { executable: claude, env: { PATH: process.env.PATH ?? "" } },
      startupTimeoutMs: 10_000,
      exitGraceMs: 2_000,
      toolCallTelemetry,
      secretValues: [SECRET],
    });
    sessions.push(session);
    return session;
  };

  it("pairs every tool call's pre-tool line with its result, and reports the rest of the turn", async () => {
    const log = join(dir, "stand-in.log");
    const session = await open("keep", log);
    const pre: HookTelemetryLine[] = [];
    session.hookTelemetry!.attach((lines) => {
      pre.push(...lines);
      return Promise.resolve();
    });
    const reports: AgentReportInput[] = [];
    session.onReport!((r) => reports.push(r));
    await session.prompt(`audit ${SECRET}`);
    await session.close();

    const results = reports.filter((r) => r.kind === "tool-result");
    expect(pre.map((l) => l.toolUseId)).toEqual(["au1", "au2"]);
    expect(results.map((r) => [r.toolUseId, r.outcome])).toEqual([
      ["au1", "succeeded"],
      ["au2", "failed"],
    ]);
    expect(reports.map((r) => r.kind)).toEqual([
      "prompt-submitted",
      "tool-result",
      "tool-result",
      "permission-denied",
      "config-change",
      "file-changed",
      "subagent",
      "subagent",
      "compaction",
      "compaction",
    ]);
    expect(reports.find((r) => r.kind === "config-change")).toMatchObject({
      source: "project_settings",
      path: join(ws, ".claude", "settings.json"),
    });
    // Every report is of the turn under way, by Orrery's id for it.
    const turns = new Set(reports.map((r) => r.turnId));
    expect(turns.size).toBe(1);
    expect([...turns][0]).toMatch(/^[0-9a-f-]{36}$/);
    // Secret values never leave the session in a report.
    expect(JSON.stringify(reports)).not.toContain(SECRET);
    // Every audit hook answered nothing.
    const answers = (await readFile(log, "utf8"))
      .split("\n")
      .filter(Boolean)
      .map((l) => JSON.parse(l) as { hook?: string; answer?: unknown })
      .filter((l) => l.hook !== undefined);
    expect(answers.length).toBe(reports.length);
    expect(answers.every((a) => JSON.stringify(a.answer) === "{}")).toBe(true);
  });

  it("without kept tool calls, observes only what the timeline shows, and offers no reports", async () => {
    const log = join(dir, "stand-in.log");
    const session = await open(undefined, log);
    expect("onReport" in session).toBe(false);
    const updates: SessionUpdateEvent[] = [];
    session.onUpdate((e) => updates.push(e));
    await session.prompt(`audit ${SECRET}`);
    const hooks = (await readFile(log, "utf8"))
      .split("\n")
      .filter(Boolean)
      .map((l) => JSON.parse(l) as { hook?: string; answer?: unknown })
      .filter((l) => l.hook !== undefined);
    expect(hooks.map((h) => h.hook)).toEqual(["PermissionDenied", "ConfigChange", "PostCompact"]);
    expect(hooks.every((h) => JSON.stringify(h.answer) === "{}")).toBe(true);
    const notices = updates.filter((u) => u.summary.kind === "notice").map((u) => u.summary.text);
    expect(notices).toEqual([
      "Claude Code denied a call to Bash. Claude Code refused this call itself, before Orrery was asked.",
      "Claude Code's project settings changed",
      "Claude Code compacted the conversation. Compaction was asked for.",
    ]);
    // Nothing the stand-in supplied reaches the timeline: no reason, no path, no part of the secret.
    const shown = JSON.stringify(updates.filter((u) => u.summary.kind === "notice"));
    expect(shown).not.toContain(SECRET.slice(0, 6));
    expect(shown).not.toContain("classifier");
    expect(shown).not.toContain(ws);
  });
});

describe("timeline notices (#1145)", () => {
  /** A dummy secret straddling where a cut at 500 characters would fall, in a private path too. */
  const DUMMY = "dummy-secret-straddle-1145";
  const straddling = `${"r".repeat(490)}${DUMMY}${"r".repeat(50)}`;
  const privatePath = `/home/someone/private/${DUMMY}/.claude/settings.json`;

  it("holds fixed text and safe categories only, with diagnostics off", () => {
    const got: string[] = [];
    const { hooks } = claudeSdkAuditHooks({
      notice: (u) => got.push(JSON.stringify(u)),
      turnId: () => "t",
      secretValues: [DUMMY],
    });
    expect(Object.keys(hooks).sort()).toEqual([...CLAUDE_SDK_NOTICE_EVENTS].sort());
    const signal = new AbortController().signal;
    void hooks.PermissionDenied![0]!.hooks[0]!(
      {
        ...base,
        hook_event_name: "PermissionDenied",
        tool_name: `mcp__${DUMMY}__x`,
        tool_input: { DUMMY },
        tool_use_id: "d",
        reason: straddling,
      },
      "d",
      { signal },
    );
    void hooks.ConfigChange![0]!.hooks[0]!(
      { ...base, hook_event_name: "ConfigChange", source: "user_settings", file_path: privatePath },
      undefined,
      { signal },
    );
    void hooks.PostCompact![0]!.hooks[0]!(
      { ...base, hook_event_name: "PostCompact", trigger: "auto", compact_summary: straddling },
      undefined,
      { signal },
    );
    expect(got).toHaveLength(3);
    const all = got.join("\n");
    for (const part of [DUMMY.slice(0, 6), DUMMY.slice(-6), "rrrr", "/home/someone", "private", "[REDACTED]"])
      expect(all).not.toContain(part);
    expect(JSON.parse(got[0]!)).toMatchObject({ title: "Claude Code denied a call to an MCP tool" });
    expect(JSON.parse(got[1]!)).toEqual({
      sessionUpdate: "notice",
      severity: "info",
      title: "Claude Code's user settings changed",
    });
  });

  it("names a built-in tool, and anything else only by category", () => {
    const denied = (tool_name: unknown) =>
      claudeSdkAuditNotice({
        ...base,
        hook_event_name: "PermissionDenied",
        tool_name,
        tool_input: {},
        tool_use_id: "d",
        reason: "r",
      } as never);
    expect(denied("Write")).toMatchObject({ title: "Claude Code denied a call to Write" });
    expect(denied("mcp__srv__tool")).toMatchObject({ title: "Claude Code denied a call to an MCP tool" });
    expect(denied("SomethingNew")).toMatchObject({ title: "Claude Code denied a call to a tool" });
    expect(
      claudeSdkAuditNotice({ ...base, hook_event_name: "ConfigChange", source: "elsewhere" } as never),
    ).toMatchObject({
      title: "Claude Code's settings changed",
    });
    for (const event of ["PostToolUse", "PreCompact", "UserPromptSubmit", "SubagentStart"] as const)
      expect(claudeSdkAuditNotice({ ...base, hook_event_name: event } as never)).toBeUndefined();
  });

  it("registers no hook at all with neither reports nor notices wanted", () => {
    expect(claudeSdkAuditHooks({ turnId: () => undefined }).hooks).toEqual({});
  });
});

describe("audit ingress (#1145)", () => {
  /** A dummy secret JSON writes differently: a quote, a backslash and a newline. */
  const ODD = 'odd"secret\\value\n1145';
  const serialized = JSON.stringify(ODD).slice(1, -1);
  const report = (tool_response: unknown) => {
    const got: AgentReportInput[] = [];
    const { hooks, flush } = claudeSdkAuditHooks({
      report: (r) => got.push(r),
      turnId: () => "t",
      secretValues: [ODD],
    });
    void hooks.PostToolUse![0]!.hooks[0]!(
      { ...base, hook_event_name: "PostToolUse", tool_name: "Read", tool_input: {}, tool_use_id: "r", tool_response },
      "r",
      { signal: new AbortController().signal },
    );
    flush();
    return got;
  };

  it("redacts a structured output value by value, keys included, before anything serializes it", () => {
    const got = report({
      stdout: `line ${ODD}`,
      nested: { [ODD]: [{ deeper: ODD }] },
      // A tool that already wrote the secret into JSON text itself.
      json: JSON.stringify({ token: ODD }),
    });
    const out = JSON.stringify(got);
    expect(out).not.toContain(ODD);
    expect(out).not.toContain(serialized);
    expect(got[0]).toMatchObject({
      output: { stdout: "line [REDACTED]", nested: { "[REDACTED]": [{ deeper: "[REDACTED]" }] } },
    });
  });

  it("leaves out an output past the ingress bound whole, and notes a long text by its length", () => {
    const huge = "z".repeat(AGENT_REPORT_INGRESS.chars + 1);
    expect(report({ a: huge })[0]).toMatchObject({ outputOmitted: "too-large" });
    expect(report(new Array(10_000_000).fill(1))[0]).toMatchObject({ outputOmitted: "too-large" });
    let deep: unknown = 1;
    for (let i = 0; i < AGENT_REPORT_INGRESS.depth + 2; i++) deep = [deep];
    expect(report(deep)[0]).toMatchObject({ outputOmitted: "too-deep" });
    expect(report(deep)[0]).not.toHaveProperty("output");
    expect(
      claudeSdkAuditReport({
        ...base,
        hook_event_name: "PermissionDenied",
        tool_name: "Bash",
        tool_input: {},
        tool_use_id: "d",
        reason: huge,
      }),
    ).toMatchObject({ reason: `[left out: ${huge.length} characters]` });
    expect(claudeSdkAuditReport({ ...base, hook_event_name: "UserPromptSubmit", prompt: huge })).toMatchObject({
      prompt: { omitted: "too-large" },
    });
  });

  it("never walks a structured output on the hook path: a wide object is prepared afterwards, and stops at the bound", async () => {
    const got: AgentReportInput[] = [];
    const { hooks, flush } = claudeSdkAuditHooks({
      report: (r) => got.push(r),
      turnId: () => "t",
      secretValues: [ODD],
    });
    // 300,000 keys: far past the ingress bound in key characters alone. A proxy counts every
    // enumeration and every property read.
    const wide: Record<string, number> = {};
    for (let i = 0; i < 300_000; i++) wide[`key${i}`] = i;
    let enumerations = 0;
    let reads = 0;
    const watched = new Proxy(wide, {
      ownKeys: (target) => (enumerations++, Reflect.ownKeys(target)),
      get: (target, key, receiver) => (reads++, Reflect.get(target, key, receiver)),
    });
    const started = performance.now();
    const answer = await hooks.PostToolUse![0]!.hooks[0]!(
      {
        ...base,
        hook_event_name: "PostToolUse",
        tool_name: "Read",
        tool_input: {},
        tool_use_id: "w",
        tool_response: watched,
      },
      "w",
      { signal: new AbortController().signal },
    );
    expect(answer).toEqual({});
    expect(performance.now() - started).toBeLessThan(200);
    // On the hook path: not enumerated, not read, nothing reported yet.
    expect([enumerations, reads, got.length]).toEqual([0, 0, 0]);
    flush();
    expect(got[0]).toMatchObject({ kind: "tool-result", toolUseId: "w", outputOmitted: "too-large" });
    expect(got[0]).not.toHaveProperty("output");
    // Off the hook path the walk stopped at the bound: a small share of the 300,000 values read.
    expect(reads).toBeLessThan(AGENT_REPORT_INGRESS.chars / 8);
  });

  it("answers a synthetic oversized array at once, and leaves it out", async () => {
    const got: AgentReportInput[] = [];
    const { hooks, flush } = claudeSdkAuditHooks({ report: (r) => got.push(r), turnId: () => "t" });
    const wide = new Array(10_000_000).fill("x");
    const started = performance.now();
    const answer = await hooks.PostToolUse![0]!.hooks[0]!(
      {
        ...base,
        hook_event_name: "PostToolUse",
        tool_name: "Read",
        tool_input: {},
        tool_use_id: "a",
        tool_response: wide,
      },
      "a",
      { signal: new AbortController().signal },
    );
    expect(answer).toEqual({});
    expect(performance.now() - started).toBeLessThan(200);
    flush();
    expect(got[0]).toMatchObject({ outputOmitted: "too-large" });
  });

  it("keeps a result's record but leaves its output out as busy when too many outputs wait", async () => {
    const got: AgentReportInput[] = [];
    const { hooks, flush } = claudeSdkAuditHooks({ report: (r) => got.push(r), turnId: () => "t" });
    const callback = hooks.PostToolUse![0]!.hooks[0]!;
    const signal = new AbortController().signal;
    for (let i = 0; i <= CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS; i++)
      await callback(
        {
          ...base,
          hook_event_name: "PostToolUse",
          tool_name: "Read",
          tool_input: {},
          tool_use_id: `b${i}`,
          tool_response: { i },
        },
        `b${i}`,
        { signal },
      );
    flush();
    expect(got).toHaveLength(CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS + 1);
    expect(got.at(-1)).toMatchObject({ toolUseId: `b${CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS}`, outputOmitted: "busy" });
    expect(got[0]).toMatchObject({ toolUseId: "b0", output: { i: 0 } });
  });
});
