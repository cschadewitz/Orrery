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
import type * as acp from "@agentclientprotocol/sdk";
import type { HookCallback, HookCallbackMatcher, HookEvent, HookInput } from "@anthropic-ai/claude-agent-sdk";
import { boundedReportText, boundedReportValue, redactSecretValues } from "@orrery/core";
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

/**
 * The events the run's timeline is told about (#1145), whether or not the agent keeps
 * diagnostics: a call Claude Code denied itself, a settings change, a compaction. Each becomes
 * an ACP `notice` in the session's updates, so the run log keeps it as an `agent.update` and the
 * app shows it as a row of its own.
 *
 * The run log is durable and kept with diagnostics off, so a notice holds only fixed text and
 * safe categories, never text Claude Code supplied: no denial reason, no file path, no summary,
 * and a tool named only when it is one of Claude Code's own built-in tools. What the source
 * said is in the diagnostics record (`permission-denied`, `config-change`), kept only when the
 * agent keeps tool calls.
 */
export const CLAUDE_SDK_NOTICE_EVENTS = [
  "PermissionDenied",
  "ConfigChange",
  "PostCompact",
] as const satisfies readonly HookEvent[];

/** Claude Code's built-in tools: the only tool names a notice repeats. */
const BUILT_IN_TOOLS: ReadonlySet<string> = new Set([
  "Agent",
  "Bash",
  "BashOutput",
  "Edit",
  "ExitPlanMode",
  "Glob",
  "Grep",
  "KillShell",
  "MultiEdit",
  "NotebookEdit",
  "Read",
  "Task",
  "TodoWrite",
  "WebFetch",
  "WebSearch",
  "Write",
]);

/** How a notice names a tool: a built-in by its name, anything else by category only. */
function toolCategory(name: unknown): string {
  if (typeof name === "string" && BUILT_IN_TOOLS.has(name)) return name;
  if (typeof name === "string" && name.startsWith("mcp__")) return "an MCP tool";
  return "a tool";
}

const SETTINGS_SOURCES: Readonly<Record<string, string>> = {
  user_settings: "user settings",
  project_settings: "project settings",
  local_settings: "local settings",
  policy_settings: "managed policy settings",
  skills: "skills",
};

/** The timeline notice for one hook input, or undefined for an event it does not show. Fixed text only. */
export function claudeSdkAuditNotice(input: HookInput): acp.SessionUpdate | undefined {
  const i = input as HookInput & Record<string, unknown>;
  switch (input.hook_event_name) {
    case "PermissionDenied":
      return {
        sessionUpdate: "notice",
        severity: "warning",
        title: `Claude Code denied a call to ${toolCategory(i.tool_name)}`,
        description: "Claude Code refused this call itself, before Orrery was asked.",
      };
    case "ConfigChange": {
      const source = typeof i.source === "string" ? SETTINGS_SOURCES[i.source] : undefined;
      return {
        sessionUpdate: "notice",
        severity: "info",
        title: source ? `Claude Code's ${source} changed` : "Claude Code's settings changed",
      };
    }
    case "PostCompact": {
      const trigger = i.trigger;
      if (trigger !== "manual" && trigger !== "auto") return undefined;
      return {
        sessionUpdate: "notice",
        severity: "info",
        title: "Claude Code compacted the conversation",
        description: trigger === "auto" ? "It ran out of room and compacted on its own." : "Compaction was asked for.",
      };
    }
    default:
      return undefined;
  }
}

export interface ClaudeSdkAuditOptions {
  /**
   * Receives each report, when the agent keeps diagnostics. Without it only the notice events
   * are observed, and nothing is reported. Its failure drops that report and nothing else.
   */
  report?: ((report: AgentReportInput) => void) | undefined;
  /** Receives each timeline notice (#1145), redacted. Its failure drops that notice. */
  notice?: ((update: acp.SessionUpdate) => void) | undefined;
  /** Orrery's id of the turn under way, if any. */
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

/** How many structured outputs may wait to be prepared; past it a result's output is `busy`. */
export const CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS = 32;
/** How many reports may wait in all; past it a report is dropped and counted. */
export const CLAUDE_SDK_AUDIT_QUEUE = 1_000;

export interface ClaudeSdkAudit {
  /** The hooks to give the SDK beside `PreToolUse`: one observe-only callback per audited event. */
  hooks: Partial<Record<HookEvent, HookCallbackMatcher[]>>;
  /** Prepare and hand over every report still waiting, now. The session calls it as it closes. */
  flush: () => void;
}

/**
 * The observe-only hooks, and the queue their reports wait in.
 *
 * On the hook path only work whose size is already known is done: reading the event's fields,
 * checking each text's length. A structured tool output (an object or an array, whose size is
 * not known without walking it) is never touched there: the hook keeps a reference to it, answers
 * `{}`, and the output is prepared afterwards, off the hook path, by a bounded walk that stops at
 * `AGENT_REPORT_INGRESS` (`boundedReportValue`). At most {@link CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS}
 * outputs wait at once; a result arriving past that keeps its record, with its output left out as
 * `busy`, and nothing of it held. Reports are handed over in the order the hooks ran.
 */
export function claudeSdkAuditHooks(
  options: ClaudeSdkAuditOptions & {
    /** Told how many reports were dropped because the queue was full. */
    onDropped?: ((count: number) => void) | undefined;
  },
): ClaudeSdkAudit {
  const needles = secretNeedles(options.secretValues ?? []);
  const queue: { report: AgentReportInput; structured?: unknown }[] = [];
  let deferred = 0;
  let dropped = 0;
  let scheduled = false;

  const deliver = (report: AgentReportInput) => {
    try {
      options.report?.(redactAuditReport(report, needles));
    } catch {
      // Dropped: the audit trail never changes what Claude Code does.
    }
  };
  const flush = () => {
    scheduled = false;
    while (queue.length) {
      const { report, structured } = queue.shift()!;
      if (structured !== undefined) {
        deferred--;
        try {
          const bounded = boundedReportValue(structured);
          if (report.kind === "tool-result") {
            if ("value" in bounded) report.output = bounded.value;
            else report.outputOmitted = bounded.omitted;
          }
        } catch {
          if (report.kind === "tool-result") report.outputOmitted = "too-large";
        }
      }
      deliver(report);
    }
    if (dropped) {
      const count = dropped;
      dropped = 0;
      try {
        options.onDropped?.(count);
      } catch {
        // Reporting the drop is not the audit trail's to fail.
      }
    }
  };

  const observe: HookCallback = (input) => {
    // The timeline's notice first: small, its texts cut, and never waiting on the queue.
    if (options.notice)
      try {
        const notice = claudeSdkAuditNotice(input);
        // Fixed text only, so nothing to redact; it goes through the redactor anyway.
        if (notice) options.notice(redactSecretValues(notice, needles));
      } catch {
        // Dropped: the audit trail never changes what Claude Code does.
      }
    if (!options.report) return Promise.resolve({});
    try {
      if (queue.length >= CLAUDE_SDK_AUDIT_QUEUE) dropped++;
      else {
        const i = input as HookInput & Record<string, unknown>;
        const isResult = input.hook_event_name === "PostToolUse" || input.hook_event_name === "PostToolUseFailure";
        const raw = isResult ? (input.hook_event_name === "PostToolUse" ? i.tool_response : i.error) : undefined;
        const structured = typeof raw === "object" && raw !== null ? raw : undefined;
        // Without its structured output: that is prepared off the hook path.
        const report = claudeSdkAuditReport(
          structured === undefined
            ? input
            : ({ ...input, tool_response: undefined, error: undefined } as unknown as HookInput),
          options.turnId(),
        );
        if (report) {
          if (structured === undefined || report.kind !== "tool-result") queue.push({ report });
          else if (deferred >= CLAUDE_SDK_AUDIT_DEFERRED_OUTPUTS)
            queue.push({ report: { ...report, outputOmitted: "busy" } });
          else {
            deferred++;
            queue.push({ report, structured });
          }
          if (!scheduled) {
            scheduled = true;
            setImmediate(flush);
          }
        }
      }
    } catch {
      // Dropped: the audit trail never changes what Claude Code does.
    }
    return Promise.resolve({});
  };
  const hooks: Partial<Record<HookEvent, HookCallbackMatcher[]>> = {};
  const events: readonly HookEvent[] = options.report
    ? CLAUDE_SDK_AUDIT_EVENTS
    : options.notice
      ? CLAUDE_SDK_NOTICE_EVENTS
      : [];
  for (const event of events) hooks[event] = [{ hooks: [observe] }];
  return { hooks, flush };
}
