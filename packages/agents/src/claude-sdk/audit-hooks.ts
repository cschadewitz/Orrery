/**
 * The audit trail of a Claude Agent SDK session (#1145): observe-only in-process hooks for what
 * Claude Code reports beside the pre-tool decision, handed to the engine as agent reports
 * (`AgentSession.onReport`, the shape #1182 keeps for Codex) and stored with the session's
 * tool-call telemetry when the agent keeps it (`diagnostics.toolCalls: keep`).
 *
 * Every callback here answers `{}`, at once and whatever happens: it never decides, blocks,
 * adds context or changes input. Only `PreToolUse` decides (`permission-bridge.ts`). A report
 * that cannot be built, or a listener that throws, is dropped; the answer is already `{}`.
 *
 * What a report carries is what Claude Code says, as it says it. Text that could hold anything
 * (a tool's output, a prompt, a compaction summary) is handed over raw for the engine to redact
 * and fingerprint; the session's own secret values are taken out here first as well.
 */
import type { HookCallback, HookCallbackMatcher, HookEvent, HookInput } from "@anthropic-ai/claude-agent-sdk";
import { redactSecretValues } from "@orca/core";
import type { AgentReportInput } from "../session.js";

/** The events the audit trail observes, in the order the SDK lists them. */
export const CLAUDE_SDK_AUDIT_EVENTS = [
  "PostToolUse",
  "PostToolUseFailure",
  "UserPromptSubmit",
  "SubagentStart",
  "SubagentStop",
  "PreCompact",
  "PostCompact",
  "PermissionDenied",
  "ConfigChange",
  "FileChanged",
] as const satisfies readonly HookEvent[];

export interface ClaudeSdkAuditOptions {
  /** Receives each report. Its failure drops that report and nothing else. */
  report: (report: AgentReportInput) => void;
  /** ORCA's id of the turn under way, if any. */
  turnId: () => string | undefined;
  /** The values the session's secret references were delivered: taken out of every text. */
  secretValues?: readonly string[] | undefined;
}

/** JSON text of a tool's response, or its own text when it is a string. */
function outputText(value: unknown): string | undefined {
  if (value === undefined) return undefined;
  if (typeof value === "string") return value;
  try {
    return JSON.stringify(value);
  } catch {
    return "[unencodable output]";
  }
}

const str = (value: unknown): string | undefined => (typeof value === "string" ? value : undefined);
const duration = (value: unknown): number | undefined =>
  typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;

/** The report for one hook input, or undefined when it is not one the audit trail reads. */
export function claudeSdkAuditReport(input: HookInput, turnId?: string): AgentReportInput | undefined {
  const turn = turnId !== undefined ? { turnId } : {};
  const i = input as HookInput & Record<string, unknown>;
  switch (input.hook_event_name) {
    case "PostToolUse":
    case "PostToolUseFailure": {
      const toolUseId = str(i.tool_use_id);
      const tool = str(i.tool_name);
      if (!toolUseId || !tool) return undefined;
      const failed = input.hook_event_name === "PostToolUseFailure";
      const output = failed ? str(i.error) : outputText(i.tool_response);
      const ms = duration(i.duration_ms);
      return {
        kind: "tool-result",
        ...turn,
        toolUseId,
        tool,
        outcome: failed ? (i.is_interrupt === true ? "interrupted" : "failed") : "succeeded",
        ...(ms !== undefined ? { durationMs: ms } : {}),
        ...(output !== undefined ? { output } : {}),
      };
    }
    case "PermissionDenied": {
      const toolUseId = str(i.tool_use_id);
      const tool = str(i.tool_name);
      if (!toolUseId || !tool) return undefined;
      return { kind: "permission-denied", ...turn, toolUseId, tool, reason: str(i.reason) ?? "" };
    }
    case "ConfigChange": {
      const source = str(i.source);
      if (!source) return undefined;
      const path = str(i.file_path);
      return { kind: "config-change", ...turn, source, ...(path !== undefined ? { path } : {}) };
    }
    case "FileChanged": {
      const path = str(i.file_path);
      const change = i.event;
      if (!path || (change !== "change" && change !== "add" && change !== "unlink")) return undefined;
      return { kind: "file-changed", ...turn, path, change };
    }
    case "SubagentStart":
    case "SubagentStop": {
      const agentId = str(i.agent_id);
      if (!agentId) return undefined;
      return {
        kind: "subagent",
        ...turn,
        phase: input.hook_event_name === "SubagentStart" ? "start" : "stop",
        agentId,
        agentType: str(i.agent_type) ?? "",
      };
    }
    case "UserPromptSubmit": {
      const prompt = str(i.prompt);
      if (prompt === undefined) return undefined;
      const source = str(i.source);
      return { kind: "prompt-submitted", ...turn, ...(source !== undefined ? { source } : {}), prompt };
    }
    case "PreCompact":
    case "PostCompact": {
      const trigger = i.trigger;
      if (trigger !== "manual" && trigger !== "auto") return undefined;
      const summary = input.hook_event_name === "PostCompact" ? str(i.compact_summary) : undefined;
      return {
        kind: "compaction",
        ...turn,
        phase: input.hook_event_name === "PreCompact" ? "pre" : "post",
        trigger,
        ...(summary !== undefined ? { summary } : {}),
      };
    }
    default:
      return undefined;
  }
}

/** Every string in the report with the session's secret values taken out. */
function redactReport(report: AgentReportInput, values: readonly string[]): AgentReportInput {
  if (values.length === 0) return report;
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(report))
    out[key] = typeof value === "string" && key !== "kind" ? redactSecretValues(value, values) : value;
  return out as AgentReportInput;
}

/** The hooks to give the SDK beside `PreToolUse`: one observe-only callback per audited event. */
export function claudeSdkAuditHooks(options: ClaudeSdkAuditOptions): Partial<Record<HookEvent, HookCallbackMatcher[]>> {
  const values = [...(options.secretValues ?? [])].filter((v) => v.length > 0);
  const observe: HookCallback = (input) => {
    try {
      const report = claudeSdkAuditReport(input, options.turnId());
      if (report) options.report(redactReport(report, values));
    } catch {
      // Dropped: the audit trail never changes what Claude Code does.
    }
    return Promise.resolve({});
  };
  const hooks: Partial<Record<HookEvent, HookCallbackMatcher[]>> = {};
  for (const event of CLAUDE_SDK_AUDIT_EVENTS) hooks[event] = [{ hooks: [observe] }];
  return hooks;
}
