/**
 * The Claude Agent SDK route's audit trail through a run (#1145): each tool call's pre-tool
 * record and its result are kept side by side, paired by tool use id; denials, config changes,
 * subagents, prompts and compactions beside them. Tool outputs, prompts and compaction summaries
 * are fingerprints of the redacted text unless the agent keeps outputs, and only outputs are ever
 * kept as text. No secret value reaches the store.
 */
import { createHash } from "node:crypto";
import { describe, expect, it } from "vitest";
import {
  AgentRegistry,
  inProcessHookTelemetry,
  type AgentReportInput,
  type AgentSession,
  type OpenSessionOptions,
} from "@orca/agents";
import {
  AGENT_REPORT_LIMITS,
  FakeClock,
  HOOK_TELEMETRY_LINE_VERSION,
  parseOrcaConfig,
  parseWorkflow,
  TemplateRegistry,
  WorkflowRegistry,
  type AgentReportTelemetry,
  type DiagnosticsRecord,
  type ToolCallTelemetry,
} from "@orca/core";
import { agentReportRecords, LocalWorkspaceProvider, Orchestrator } from "@orca/engine";
import { memoryStores } from "@orca/store";

const VALUE = "sk-ant-synthetic-audit-secret-1145";
const NOW = "2026-12-03T10:00:00.000Z";
const AT = { now: new Date(NOW) };

const single = `
id: single
name: Single
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { role: coder }, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`;

const OUTPUT = JSON.stringify({ stdout: `token is ${VALUE}` });
const REPORTS: AgentReportInput[] = [
  { kind: "prompt-submitted", turnId: "turn_1", source: "sdk", prompt: `do it with ${VALUE}` },
  {
    kind: "tool-result",
    turnId: "turn_1",
    toolUseId: "t1",
    tool: "Bash",
    outcome: "succeeded",
    durationMs: 2,
    output: OUTPUT,
  },
  {
    kind: "tool-result",
    turnId: "turn_1",
    toolUseId: "t2",
    tool: "Bash",
    outcome: "failed",
    output: `exit 1 ${VALUE}`,
  },
  { kind: "permission-denied", turnId: "turn_1", toolUseId: "t3", tool: "Bash", reason: `classifier saw ${VALUE}` },
  { kind: "config-change", turnId: "turn_1", source: "project_settings", path: "/w/.claude/settings.json" },
  { kind: "file-changed", turnId: "turn_1", path: "/w/.envrc", change: "change" },
  { kind: "subagent", turnId: "turn_1", phase: "start", agentId: "sub-1", agentType: "general-purpose" },
  { kind: "compaction", turnId: "turn_1", phase: "post", trigger: "auto", summary: `we used ${VALUE}` },
];

function setup(diagnostics: Record<string, unknown> | undefined) {
  const config = parseOrcaConfig({
    agents: [{ id: "claude", command: "unused", roles: ["coder"], ...(diagnostics ? { diagnostics } : {}) }],
  });
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(single));
  const stores = memoryStores();
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(config),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    secretUse: async () => {},
    clock: new FakeClock(Date.parse(NOW)),
    sessionFactory: async (o: OpenSessionOptions) => {
      o.onSecretValues?.([VALUE]);
      const listeners = new Set<(r: AgentReportInput) => void>();
      const telemetry = inProcessHookTelemetry();
      let close!: () => void;
      const closed = new Promise<void>((r) => (close = r));
      const session: AgentSession = {
        id: "sess_1",
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        setConfigOption: async () => [],
        hookTelemetry: telemetry,
        onReport: (listener) => (listeners.add(listener), () => void listeners.delete(listener)),
        prompt: async () => {
          for (const id of ["t1", "t2"])
            telemetry.record({
              v: HOOK_TELEMETRY_LINE_VERSION,
              at: NOW,
              tool: "Bash",
              toolUseId: id,
              input: { command: `echo ${VALUE}` },
              decision: "allow",
              rule: "policy",
              latencyMs: 1,
            });
          for (const r of REPORTS) for (const l of listeners) l(r);
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => {
          await telemetry.finish();
          close();
        },
      };
      return session;
    },
  });
  return { orchestrator, stores };
}

const isReport = (r: DiagnosticsRecord): r is AgentReportTelemetry => r.source === "agent-reported";
const isCall = (r: DiagnosticsRecord): r is ToolCallTelemetry => r.source === "hook-reported";
const sha = (text: string) => createHash("sha256").update(text, "utf8").digest("hex");

async function run(diagnostics: Record<string, unknown>) {
  const { orchestrator, stores } = setup(diagnostics);
  const { run } = await orchestrator.startAndRun({ workflowId: "single" });
  expect(run.status).toBe("completed");
  return stores.toolTelemetry!.list({ runId: run.id }, AT);
}

describe("the Claude Agent SDK audit trail through a run (#1145)", () => {
  it("keeps a result beside each pre-tool record, and the rest of the turn", async () => {
    const records = await run({ toolCalls: "keep" });
    const calls = records.filter(isCall);
    const reports = records.filter(isReport);
    const results = reports.flatMap((r) => (r.report.kind === "tool-result" ? [r.report] : []));
    expect(calls.map((c) => c.toolUseId?.text)).toEqual(["t1", "t2"]);
    expect(results.map((r) => [r.toolUseId.text, r.outcome])).toEqual([
      ["t1", "succeeded"],
      ["t2", "failed"],
    ]);
    expect(reports.map((r) => r.report.kind)).toEqual([
      "prompt-submitted",
      "tool-result",
      "tool-result",
      "permission-denied",
      "config-change",
      "file-changed",
      "subagent",
      "compaction",
    ]);
    expect(reports.find((r) => r.report.kind === "config-change")!.report).toMatchObject({
      source: { text: "project_settings" },
      path: { text: "/w/.claude/settings.json" },
    });
    expect(reports.find((r) => r.report.kind === "permission-denied")!.report).toMatchObject({
      reason: { text: "classifier saw [REDACTED]" },
    });
  });

  it("keeps outputs, prompts and summaries as fingerprints of the redacted text by default", async () => {
    const records = (await run({ toolCalls: "keep" })).filter(isReport);
    const first = records.find((r) => r.report.kind === "tool-result")!.report as { output: unknown };
    const redacted = OUTPUT.replace(VALUE, "[REDACTED]");
    expect(first.output).toEqual({ sha256: sha(redacted), length: redacted.length });
    const prompt = records.find((r) => r.report.kind === "prompt-submitted")!.report as { prompt: unknown };
    expect(prompt.prompt).toEqual({ sha256: sha("do it with [REDACTED]"), length: "do it with [REDACTED]".length });
    expect(JSON.stringify(records)).not.toContain("token is");
    expect(JSON.stringify(records)).not.toContain(VALUE);
  });

  it("keeps a tool's output as redacted text only when the agent keeps outputs", async () => {
    const records = await run({ toolCalls: "keep", toolOutputs: "keep" });
    const reports = records.filter(isReport);
    const first = reports.find((r) => r.report.kind === "tool-result")!.report as {
      output: { text: { text: string } };
    };
    expect(first.output.text.text).toBe(OUTPUT.replace(VALUE, "[REDACTED]"));
    // A prompt and a summary stay fingerprints.
    expect(reports.find((r) => r.report.kind === "prompt-submitted")!.report).not.toHaveProperty("prompt.text");
    expect(reports.find((r) => r.report.kind === "compaction")!.report).not.toHaveProperty("summary.text");
    expect(JSON.stringify(records)).not.toContain(VALUE);
  });

  it("keeps nothing unless the agent keeps tool calls", async () => {
    expect(await run({ toolCalls: "off", toolOutputs: "keep" })).toEqual([]);
  });

  it("cuts a kept output to its bound and keeps the length it had", () => {
    const output = "x".repeat(AGENT_REPORT_LIMITS.output + 10);
    const [record] = agentReportRecords(
      [{ kind: "tool-result", toolUseId: "t", tool: "Read", outcome: "succeeded", output }],
      { runId: "run_1", sessionId: "sess_1", agentId: "claude", stepRunId: undefined, retainDays: 1 },
      { firstSeq: 0, now: new Date(NOW), redact: (v) => v, keepOutputs: true },
    );
    expect(record!.report).toMatchObject({
      output: { sha256: sha(output), length: output.length, text: { length: output.length } },
    });
    expect((record!.report as { output: { text: { text: string } } }).output.text.text).toHaveLength(
      AGENT_REPORT_LIMITS.output,
    );
  });
});
