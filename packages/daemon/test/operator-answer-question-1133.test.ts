/**
 * An agent's question (#1133) answered through the operator surface's live path: `operator.answer`
 * hands `inputs.answer` the exact target with kind "live", which matches a permission ask or an
 * agent question held by the turn, and nothing parked.
 */
import { randomUUID } from "node:crypto";
import { expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost, type AgentSession } from "@orrery/agents";
import {
  AgentSpecSchema,
  ELICITATION_DECLINE,
  encodeElicitationAnswer,
  parseWorkflow,
  TemplateRegistry,
  WorkflowRegistry,
  type ElicitationAnswer,
  type ElicitationForm,
} from "@orrery/core";
import { LiveHumanInput, LocalWorkspaceProvider, Orchestrator, type SessionFactory } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { ControlModel, ReadModel } from "@orrery/daemon";
import { LiveExecutionAuthorities } from "../src/live-input-authority.js";

const form: ElicitationForm = {
  message: "Which database?",
  fields: [{ key: "db", kind: "choice", required: true, options: [{ value: "pg", label: "Postgres" }] }],
};

async function fixture() {
  const port = new LiveHumanInput("boot-a");
  const executions = new LiveExecutionAuthorities(() => true, 60_000);
  const answers: (ElicitationAnswer | undefined)[] = [];
  const sessionFactory: SessionFactory = async (opts) => {
    const id = `session-${randomUUID()}`;
    const abort = new AbortController();
    let close!: () => void;
    const closed = new Promise<void>((resolve) => (close = resolve));
    const session: AgentSession = {
      id,
      agentId: opts.agent.id,
      hostId: opts.host.id,
      cwd: opts.cwd,
      acpSessionId: id,
      configOptions: [],
      closed,
      setConfigOption: async () => [],
      onUpdate: () => () => {},
      cancel: async () => abort.abort(),
      close: async () => {
        abort.abort();
        close();
      },
      prompt: async (_input, options) => {
        answers.push(
          await opts.askElicitation!(
            form,
            {
              sessionId: id,
              turnId: `turn-${randomUUID()}`,
              invocationId: `invocation-${randomUUID()}`,
              signal: AbortSignal.any([abort.signal, ...(options?.signal ? [options.signal] : [])]),
            },
            { toolCallId: "ask-1" },
          ),
        );
        return { stopReason: "end_turn", durationMs: 1 };
      },
    };
    return session;
  };
  const orc = new Orchestrator({
    stores: memoryStores(),
    agents: new AgentRegistry()
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "builder", command: "unused" })),
    workflows: new WorkflowRegistry().register(
      parseWorkflow(`
id: ask
name: ask
start: s
nodes:
  s: {type: start}
  work: {type: agent, agent: builder, prompt: Ask}
  end: {type: end}
edges: [{from: s, to: work}, {from: work, to: end}]
`),
    ),
    templates: new TemplateRegistry(),
    sessionFactory,
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    liveInput: { port, executionSignal: (id) => executions.signalFor(id) },
  });
  const reads = new ReadModel({ orchestrator: orc });
  const control = new ControlModel({ orchestrator: orc, reads });
  const runId = await orc.startRun({ workflowId: "ask" });
  executions.bind(runId, { principalId: "alice" });
  const done = orc.run(runId);
  void done.catch(() => undefined);
  await vi.waitFor(async () => expect((await reads.inputsList({ runId })).inputs).toHaveLength(1));
  const input = (await reads.inputsList({ runId })).inputs[0]!;
  const actor = { principalId: "alice" };
  // What `operator.answer` sends for a live decision.
  const answer = (optionId: string, kind: "live" | "decision" = "live") =>
    control.answerInput(
      { runId, requestId: input.id, optionId, live: input.live!.target, resume: true },
      actor,
      { actor, authorize: async () => {} },
      { runId, requestId: input.id, stepRunId: input.stepRunId, kind },
    );
  return {
    input,
    answer,
    done,
    answers,
    close: async () => {
      port.close();
      executions.close();
      await done.catch(() => undefined);
    },
  };
}

it("takes an answer that fits the question's form into the live turn", async () => {
  const f = await fixture();
  try {
    expect(f.input).toMatchObject({ kind: "question", live: { state: "pending" } });
    const content = encodeElicitationAnswer({ action: "accept", content: { db: "pg" } });
    await f.answer(content);
    expect((await f.done).run.status).toBe("completed");
    expect(f.answers).toEqual([{ action: "accept", content: { db: "pg" } }]);
  } finally {
    await f.close();
  }
});

it("takes a decline", async () => {
  const f = await fixture();
  try {
    await f.answer(ELICITATION_DECLINE);
    expect((await f.done).run.status).toBe("completed");
    expect(f.answers).toEqual([{ action: "decline" }]);
  } finally {
    await f.close();
  }
});

it("refuses content that does not fit the form, and a durable-decision target, leaving the question open", async () => {
  const f = await fixture();
  try {
    await expect(f.answer(encodeElicitationAnswer({ action: "accept", content: { db: "mysql" } }))).rejects.toThrow();
    await expect(f.answer(ELICITATION_DECLINE, "decision")).rejects.toMatchObject({ code: "RUN_STATE" });
    await f.answer(ELICITATION_DECLINE);
    expect(f.answers).toEqual([{ action: "decline" }]);
  } finally {
    await f.close();
  }
});
