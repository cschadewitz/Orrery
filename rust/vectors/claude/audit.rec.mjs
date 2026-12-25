// What the audit trail reads in each hook input, from packages/agents/src/claude-sdk/audit-hooks.ts.
import {
  claudeSdkAuditNotice,
  claudeSdkAuditReport,
  redactAuditReport,
  secretNeedles,
} from "../../../packages/agents/src/claude-sdk/audit-hooks.js";

const base = { session_id: "s", transcript_path: "", cwd: "/w" };
const on = (hook_event_name, input = {}) => ({ ...base, hook_event_name, ...input });
const call = { tool_name: "Bash", tool_input: {}, tool_use_id: "t1" };
const SECRET = 'odd"secret\\value\n1145';
const inputs = [
  on("PostToolUse", { ...call, tool_response: { stdout: "hi", n: [1, null, 2.5] }, duration_ms: 4 }),
  on("PostToolUse", { ...call, tool_response: "text", duration_ms: -1 }),
  on("PostToolUse", { ...call, tool_response: null, duration_ms: "4" }),
  on("PostToolUse", call),
  on("PostToolUse", { ...call, tool_use_id: "" }),
  on("PostToolUse", { tool_name: "Bash" }),
  on("PostToolUseFailure", { ...call, error: "stopped", is_interrupt: true, duration_ms: 0 }),
  on("PostToolUseFailure", { ...call, error: `no ${SECRET}`, is_interrupt: "yes" }),
  on("PermissionDenied", { ...call, reason: "classifier" }),
  on("PermissionDenied", { ...call, tool_name: "mcp__srv__tool" }),
  on("PermissionDenied", { ...call, tool_name: "SomethingNew", reason: 3 }),
  on("PermissionDenied", { ...call, tool_name: 7 }),
  on("PermissionDenied"),
  ...["user_settings", "project_settings", "local_settings", "policy_settings", "skills", "elsewhere", "", 4].map(
    (source) => on("ConfigChange", { source, file_path: "/w/.claude/settings.json" }),
  ),
  on("ConfigChange", { source: "skills" }),
  on("ConfigChange"),
  ...["change", "add", "unlink", "moved", undefined].map((event) => on("FileChanged", { file_path: "/a", event })),
  on("FileChanged", { event: "add" }),
  on("SubagentStart", { agent_id: "a1", agent_type: "reviewer" }),
  on("SubagentStart", { agent_type: "reviewer" }),
  on("SubagentStop", { agent_id: "a1" }),
  on("UserPromptSubmit", { prompt: `say ${SECRET}`, source: "sdk" }),
  on("UserPromptSubmit", { prompt: "" }),
  on("UserPromptSubmit", { prompt: 1 }),
  ...["PreCompact", "PostCompact"].flatMap((event) =>
    ["manual", "auto", "other", undefined].map((trigger) => on(event, { trigger, compact_summary: "what was said" })),
  ),
  on("PostCompact", { trigger: "auto" }),
  on("Stop", { stop_hook_active: false }),
  { ...base },
];

export default {
  report: {
    run: ({ input, turnId }) => claudeSdkAuditReport(input, turnId),
    cases: inputs.map((input, i) => ({ input: i % 2 ? { input } : { input, turnId: `turn-${i}` } })),
  },
  notice: { run: (input) => claudeSdkAuditNotice(input), cases: inputs.map((input) => ({ input })) },
  redacted: {
    run: ({ input, secrets }) => redactAuditReport(claudeSdkAuditReport(input, "turn"), secretNeedles(secrets)),
    cases: [
      on("PostToolUse", {
        ...call,
        tool_response: {
          stdout: `line ${SECRET}`,
          nested: { [SECRET]: [{ deeper: SECRET }] },
          json: JSON.stringify({ token: SECRET }),
        },
      }),
      on("PostToolUseFailure", { ...call, tool_name: `mcp__${SECRET}`, error: `no ${SECRET}` }),
      on("PermissionDenied", { ...call, reason: `no ${SECRET}` }),
      on("ConfigChange", { source: "skills", file_path: `/w/${SECRET}` }),
      on("FileChanged", { file_path: `/w/${SECRET}`, event: "add" }),
      on("SubagentStop", { agent_id: SECRET, agent_type: `a ${SECRET}` }),
      on("UserPromptSubmit", { prompt: `say ${SECRET}`, source: "sdk" }),
      on("PostCompact", { trigger: "auto", compact_summary: SECRET }),
    ].flatMap((input) => [[SECRET], ["", SECRET, "sdk"], []].map((secrets) => ({ input: { input, secrets } }))),
  },
  needles: {
    run: (values) => secretNeedles(values),
    cases: [[], [""], ["plain"], [SECRET, "plain", SECRET]].map((input) => ({ input })),
  },
};
