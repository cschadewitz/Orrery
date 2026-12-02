/**
 * What an agent reports itself beside its tool calls, through a run (#1182): hook runs (a
 * failed pre-tool hook marked as failed open) and applied file diffs, kept only when the agent
 * keeps diagnostics, stamped by ORCA, redacted of the run's secret values, bounded, and marked
 * as agent-reported.
 */
import { describe, expect, it } from "vitest";
import { AgentRegistry, type AgentReportInput, type AgentSession, type OpenSessionOptions } from "@orca/agents";
import {
  AGENT_REPORT_LIMITS,
  FakeClock,
  parseOrcaConfig,
  parseWorkflow,
  TemplateRegistry,
  WorkflowRegistry,
  type AgentReportTelemetry,
  type DiagnosticsRecord,
} from "@orca/core";
import { agentReportRecords, LocalWorkspaceProvider, Orchestrator } from "@orca/engine";
import { memoryStores } from "@orca/store";

const VALUE = "ghp_agent-report-synthetic-secret-1182";
const NOW = "2026-12-02T10:00:00.000Z";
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

const REPORTS: AgentReportInput[] = [
  {
    kind: "hook-run",
    turnId: "turn_1",
    event: "preToolUse",
    status: "failed",
    statusMessage: `hook could not read ${VALUE}`,
    handler: "/h/.codex/hooks/check.sh",
    durationMs: 5,
    failedOpen: true,
  },
  {
    kind: "file-diff",
    turnId: "turn_1",
    itemId: "p1",
    path: "/w/.env",
    change: "update",
    diff: `@@ -1 +1 @@\n-TOKEN=old\n+TOKEN=${VALUE}\n`,
  },
];

function setup(diagnostics: Record<string, unknown> | undefined) {
  const config = parseOrcaConfig({
    agents: [{ id: "codex", command: "unused", roles: ["coder"], ...(diagnostics ? { diagnostics } : {}) }],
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
        onReport: (listener) => (listeners.add(listener), () => void listeners.delete(listener)),
        prompt: async () => {
          for (const r of REPORTS) for (const l of listeners) l(r);
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => close(),
      };
      return session;
    },
  });
  return { orchestrator, stores };
}

const isReport = (r: DiagnosticsRecord): r is AgentReportTelemetry => r.source === "agent-reported";

describe("agent-reported diagnostics through a run (#1182)", () => {
  it("keeps nothing unless the agent keeps diagnostics", async () => {
    for (const diagnostics of [undefined, { toolCalls: "off" }]) {
      const { orchestrator, stores } = setup(diagnostics);
      const { run } = await orchestrator.startAndRun({ workflowId: "single" });
      expect(run.status).toBe("completed");
      expect(await stores.toolTelemetry!.list({ runId: run.id }, AT)).toEqual([]);
    }
  });

  it("records a failed pre-tool hook as failed open and a file's diff, redacted and stamped by ORCA", async () => {
    const { orchestrator, stores } = setup({ toolCalls: "keep", retainDays: 7 });
    const { run } = await orchestrator.startAndRun({ workflowId: "single" });
    expect(run.status).toBe("completed");
    const records = (await stores.toolTelemetry!.list({ runId: run.id }, AT)).filter(isReport);
    expect(records.map((r) => [r.id, r.seq, r.report.kind])).toEqual([
      ["sess_1:report:0", 0, "hook-run"],
      ["sess_1:report:1", 1, "file-diff"],
    ]);
    const step = (await stores.events.read(run.id)).find((e) => e.type === "agent.session.opened")!;
    for (const r of records)
      expect(r).toMatchObject({
        runId: run.id,
        sessionId: "sess_1",
        stepRunId: (step.payload as { stepRunId: string }).stepRunId,
        agentId: "codex",
        source: "agent-reported",
        receivedAt: NOW,
        expiresAt: "2026-12-09T10:00:00.000Z",
      });
    expect(records[0]!.report).toMatchObject({
      kind: "hook-run",
      event: { text: "preToolUse" },
      status: "failed",
      failedOpen: true,
      statusMessage: { text: "hook could not read [REDACTED]" },
    });
    expect(records[1]!.report).toMatchObject({ kind: "file-diff", path: { text: "/w/.env" }, change: "update" });
    expect(JSON.stringify(records)).not.toContain(VALUE);
    // Nothing went into the run's log.
    expect(JSON.stringify(await stores.events.read(run.id))).not.toContain("TOKEN=");
  });

  it("cuts a long diff to its bound and keeps the length it had", () => {
    const diff = "+".repeat(AGENT_REPORT_LIMITS.diff + 10);
    const [record] = agentReportRecords(
      [{ kind: "file-diff", itemId: "p1", path: "/w/big", change: "add", diff }],
      { runId: "run_1", sessionId: "sess_1", agentId: "codex", stepRunId: undefined, retainDays: 1 },
      { firstSeq: 3, now: new Date(NOW), redact: (v) => v },
    );
    expect(record!.id).toBe("sess_1:report:3");
    expect(record!.report).toMatchObject({ diff: { length: diff.length } });
    expect((record!.report as { diff: { text: string } }).diff.text).toHaveLength(AGENT_REPORT_LIMITS.diff);
  });
});
