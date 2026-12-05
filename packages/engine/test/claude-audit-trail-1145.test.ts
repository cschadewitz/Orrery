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
} from "@orrery/agents";
import {
  AGENT_REPORT_INGRESS,
  AGENT_REPORT_LIMITS,
  FakeClock,
  silentLogger,
  HOOK_TELEMETRY_LINE_VERSION,
  parseOrreryConfig,
  parseWorkflow,
  TemplateRegistry,
  WorkflowRegistry,
  type AgentReportTelemetry,
  type DiagnosticsRecord,
  type ToolCallTelemetry,
} from "@orrery/core";
import { agentReportRecords, attachAgentReports, LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

/** A dummy secret that JSON writes differently: a quote and a backslash. */
const VALUE = 'sk-ant-synthetic"audit\\secret-1145';
const SERIALIZED = JSON.stringify(VALUE).slice(1, -1);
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

/** A structured output with the secret nested as a value and as a key. */
const OUTPUT = { stdout: `token is ${VALUE}`, env: { [VALUE]: [`a ${VALUE} b`] } };
const REDACTED_OUTPUT = JSON.stringify({
  stdout: "token is [REDACTED]",
  env: { "[REDACTED]": ["a [REDACTED] b"] },
});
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
  const config = parseOrreryConfig({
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
    expect(first.output).toEqual({ sha256: sha(REDACTED_OUTPUT), length: REDACTED_OUTPUT.length });
    const prompt = records.find((r) => r.report.kind === "prompt-submitted")!.report as { prompt: unknown };
    expect(prompt.prompt).toEqual({ sha256: sha("do it with [REDACTED]"), length: "do it with [REDACTED]".length });
    expect(JSON.stringify(records)).not.toContain("token is");
    expect(JSON.stringify(records)).not.toContain(VALUE);
    expect(JSON.stringify(records)).not.toContain(SERIALIZED);
  });

  it("keeps a tool's output as redacted text only when the agent keeps outputs", async () => {
    const records = await run({ toolCalls: "keep", toolOutputs: "keep" });
    const reports = records.filter(isReport);
    const first = reports.find((r) => r.report.kind === "tool-result")!.report as {
      output: { text: { text: string } };
    };
    expect(first.output.text.text).toBe(REDACTED_OUTPUT);
    // A prompt and a summary stay fingerprints.
    expect(reports.find((r) => r.report.kind === "prompt-submitted")!.report).not.toHaveProperty("prompt.text");
    expect(reports.find((r) => r.report.kind === "compaction")!.report).not.toHaveProperty("summary.text");
    expect(JSON.stringify(records)).not.toContain(VALUE);
    expect(JSON.stringify(records)).not.toContain(SERIALIZED);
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

  it("leaves out an oversized or deep report's content at ingress, before redacting or hashing it", () => {
    /** The largest thing redaction was handed, by its JSON length. */
    let largest = 0;
    const redact = <T>(v: T): T => {
      largest = Math.max(largest, JSON.stringify(v)?.length ?? 0);
      return v;
    };
    let deep: unknown = "x";
    for (let i = 0; i < AGENT_REPORT_INGRESS.depth + 5; i++) deep = { d: deep };
    const huge = "y".repeat(AGENT_REPORT_INGRESS.chars + 1);
    const records = agentReportRecords(
      [
        { kind: "tool-result", toolUseId: "t1", tool: "Read", outcome: "succeeded", output: { lines: [huge] } },
        { kind: "tool-result", toolUseId: "t2", tool: "Read", outcome: "succeeded", output: deep as never },
        // A wide array is refused on its length, before any item is visited.
        {
          kind: "tool-result",
          toolUseId: "t3",
          tool: "Read",
          outcome: "succeeded",
          output: new Array(5_000_000).fill(0),
        },
        { kind: "prompt-submitted", prompt: huge },
        { kind: "permission-denied", toolUseId: "t4", tool: "Bash", reason: huge },
      ],
      { runId: "run_1", sessionId: "sess_1", agentId: "claude", stepRunId: undefined, retainDays: 1 },
      { firstSeq: 0, now: new Date(NOW), redact, keepOutputs: true },
    );
    expect(records.map((r) => (r.report as { output?: unknown }).output).slice(0, 3)).toEqual([
      { omitted: "too-large" },
      { omitted: "too-deep" },
      { omitted: "too-large" },
    ]);
    expect(records[3]!.report).toMatchObject({ prompt: { omitted: "too-large" } });
    expect(records[4]!.report).toMatchObject({
      reason: { text: `[left out: ${huge.length} characters]`, length: huge.length },
    });
    // Redaction only ever saw the short fields, never the left-out content.
    expect(largest).toBeLessThan(100);
    expect(JSON.stringify(records).length).toBeLessThan(10_000);
  });

  it("refuses a report into a full buffer before doing any work on it", async () => {
    const listeners = new Set<(r: AgentReportInput) => void>();
    let redactions = 0;
    const appended: unknown[] = [];
    const stop = attachAgentReports({
      session: { onReport: (l) => (listeners.add(l), () => void listeners.delete(l)) },
      store: { append: async (records: readonly unknown[]) => (appended.push(...records), records.length) } as never,
      scope: { runId: "run_1", sessionId: "sess_1", agentId: "claude", stepRunId: () => undefined, retainDays: 1 },
      redact: <T>(v: T): T => {
        redactions++;
        return v;
      },
      clock: new FakeClock(Date.parse(NOW)),
      logger: silentLogger,
      intervalMs: 60_000,
      buffer: { records: 1, chars: 1_000_000 },
    });
    const report: AgentReportInput = { kind: "prompt-submitted", prompt: "p" };
    for (const l of listeners) l(report);
    const after = redactions;
    expect(after).toBeGreaterThan(0);
    for (const l of listeners) l(report);
    for (const l of listeners) l(report);
    expect(redactions).toBe(after);
    await stop();
    expect(appended).toHaveLength(1);
  });
});
