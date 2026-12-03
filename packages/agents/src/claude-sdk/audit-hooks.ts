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
 * Ingress is bounded before anything else is done (`AGENT_REPORT_INGRESS`): a text past the
 * bound is replaced by a note of its length without being read, and a tool's output is taken as
 * plain JSON data only while it stays within the bound, otherwise left out whole and marked so.
 * The work one report costs here, and in the engine after it, is bounded by those limits, never
 * by what Claude Code sent.
 *
 * A tool's output stays structured: it is redacted value by value, keys included, and only the
 * engine serializes it, after its own redaction. Serializing first could change how a secret
 * value is written (escaped quotes, backslashes, control characters) so that a redactor looking
 * for the value no longer finds it.
 */
import type { HookCallback, HookCallbackMatcher, HookEvent, HookInput } from "@anthropic-ai/claude-agent-sdk";
import { boundedReportText, boundedReportValue, redactSecretValues } from "@orca/core";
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

/** A short text field within the ingress bound, or a note of its length, read only when within it. */
function shortText(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const bounded = boundedReportText(value);
  return "value" in bounded ? bounded.value : `[left out: ${value.length} characters]`;
}

const duration = (value: unknown): number | undefined =>
  typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;

/**
 * The report for one hook input, or undefined when it is not one the audit trail reads.
 * Bounded (see the module comment), not yet redacted.
 */
export function claudeSdkAuditReport(input: HookInput, turnId?: string): AgentReportInput | undefined {
  const turn = turnId !== undefined ? { turnId } : {};
  const i = input as HookInput & Record<string, unknown>;
  switch (input.hook_event_name) {
    case "PostToolUse":
    case "PostToolUseFailure": {
      const toolUseId = shortText(i.tool_use_id);
      const tool = shortText(i.tool_name);
      if (!toolUseId || !tool) return undefined;
      const failed = input.hook_event_name === "PostToolUseFailure";
      const raw = failed ? i.error : i.tool_response;
      const bounded = raw === undefined ? undefined : boundedReportValue(raw);
      const ms = duration(i.duration_ms);
      return {
        kind: "tool-result",
        ...turn,
        toolUseId,
        tool,
        outcome: failed ? (i.is_interrupt === true ? "interrupted" : "failed") : "succeeded",
        ...(ms !== undefined ? { durationMs: ms } : {}),
        ...(bounded === undefined
          ? {}
          : "value" in bounded
            ? { output: bounded.value }
            : { outputOmitted: bounded.omitted }),
      };
    }
    case "PermissionDenied": {
      const toolUseId = shortText(i.tool_use_id);
      const tool = shortText(i.tool_name);
      if (!toolUseId || !tool) return undefined;
      return { kind: "permission-denied", ...turn, toolUseId, tool, reason: shortText(i.reason) ?? "" };
    }
    case "ConfigChange": {
      const source = shortText(i.source);
      if (!source) return undefined;
      const path = shortText(i.file_path);
      return { kind: "config-change", ...turn, source, ...(path !== undefined ? { path } : {}) };
    }
    case "FileChanged": {
      const path = shortText(i.file_path);
      const change = i.event;
      if (!path || (change !== "change" && change !== "add" && change !== "unlink")) return undefined;
      return { kind: "file-changed", ...turn, path, change };
    }
    case "SubagentStart":
    case "SubagentStop": {
      const agentId = shortText(i.agent_id);
      if (!agentId) return undefined;
      return {
        kind: "subagent",
        ...turn,
        phase: input.hook_event_name === "SubagentStart" ? "start" : "stop",
        agentId,
        agentType: shortText(i.agent_type) ?? "",
      };
    }
    case "UserPromptSubmit": {
      if (typeof i.prompt !== "string") return undefined;
      const prompt = boundedReportText(i.prompt);
      const source = shortText(i.source);
      return {
        kind: "prompt-submitted",
        ...turn,
        ...(source !== undefined ? { source } : {}),
        prompt: "value" in prompt ? prompt.value : prompt,
      };
    }
    case "PreCompact":
    case "PostCompact": {
      const trigger = i.trigger;
      if (trigger !== "manual" && trigger !== "auto") return undefined;
      const summary =
        input.hook_event_name === "PostCompact" && typeof i.compact_summary === "string"
          ? boundedReportText(i.compact_summary)
          : undefined;
      return {
        kind: "compaction",
        ...turn,
        phase: input.hook_event_name === "PreCompact" ? "pre" : "post",
        trigger,
        ...(summary !== undefined ? { summary: "value" in summary ? summary.value : summary } : {}),
      };
    }
    default:
      return undefined;
  }
}

/**
 * The needles a session's secret values are looked for as: each value, and each as it reads
 * inside a JSON string, for a value a tool already put into JSON text itself.
 */
export function secretNeedles(values: readonly string[]): string[] {
  const out = new Set<string>();
  for (const v of values) {
    if (!v) continue;
    out.add(v);
    const inJson = JSON.stringify(v).slice(1, -1);
    if (inJson && inJson !== v) out.add(inJson);
  }
  return [...out];
}

/**
 * The report with the session's secret values taken out: every string, and in a structured
 * output every string value and key, before anything serializes it.
 */
export function redactAuditReport(report: AgentReportInput, needles: readonly string[]): AgentReportInput {
  if (needles.length === 0) return report;
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(report))
    out[key] = key === "kind" || typeof value === "number" ? value : redactSecretValues(value, needles);
  return out as AgentReportInput;
}

/** The hooks to give the SDK beside `PreToolUse`: one observe-only callback per audited event. */
export function claudeSdkAuditHooks(options: ClaudeSdkAuditOptions): Partial<Record<HookEvent, HookCallbackMatcher[]>> {
  const needles = secretNeedles(options.secretValues ?? []);
  const observe: HookCallback = (input) => {
    try {
      const report = claudeSdkAuditReport(input, options.turnId());
      if (report) options.report(redactAuditReport(report, needles));
    } catch {
      // Dropped: the audit trail never changes what Claude Code does.
    }
    return Promise.resolve({});
  };
  const hooks: Partial<Record<HookEvent, HookCallbackMatcher[]>> = {};
  for (const event of CLAUDE_SDK_AUDIT_EVENTS) hooks[event] = [{ hooks: [observe] }];
  return hooks;
}
