/**
 * A keyed cancel's guard (#474): its check runs at the mutation boundary and its operation id
 * is recorded on the named run's `run.cancelled`, whether the run is driven here (carried by
 * the live context to the event its interpreter writes) or parked (appended under the lease).
 */
import { describe, expect, it } from "vitest";
import { AgentRegistry, type AgentSession, type OpenSessionOptions } from "@orrery/agents";
import { OrreryError, parseOrreryConfig, parseWorkflow, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

const workflow = `
id: turn
name: Turn
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { role: coder }, prompt: "go" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`;

const asking = `
id: asking
name: Asking
start: s
nodes:
  s: { type: start }
  gate: { type: decision, source: { kind: human, question: "Which?" }, options: [a, b] }
  e: { type: end }
edges: [{ from: s, to: gate }, { from: gate, to: e }]
`;

const parent = `
id: parent
name: Parent
start: s
nodes:
  s: { type: start }
  child: { type: subworkflow, workflow: asking }
  e: { type: end }
edges: [{ from: s, to: child }, { from: child, to: e }]
`;

function setup() {
  const workflows = new WorkflowRegistry();
  for (const source of [workflow, asking, parent]) workflows.register(parseWorkflow(source));
  const stores = memoryStores();
  let started!: () => void;
  const running = new Promise<void>((r) => (started = r));
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(
      parseOrreryConfig({ agents: [{ id: "codex", command: "unused", roles: ["coder"] }] }),
    ),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    humanInput: new PausingHumanInput(),
    sessionFactory: async (o: OpenSessionOptions) => {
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
        // A turn that runs until it is cancelled.
        prompt: (_input, options) => {
          started();
          return new Promise((_resolve, reject) =>
            options?.signal?.addEventListener("abort", () => reject(new OrreryError("CANCELLED", "stopped"))),
          );
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => close(),
      };
      return session;
    },
  });
  const cancelled = async (runId: string) =>
    (await stores.events.read(runId)).filter((e) => e.type === "run.cancelled");
  return { orchestrator, running, cancelled };
}

describe("a keyed cancel's guard (#474)", () => {
  it("checks before a live run's abort and records its operation id on the interpreter's run.cancelled", async () => {
    const { orchestrator, running, cancelled } = setup();
    const runId = await orchestrator.startRun({ workflowId: "turn" });
    const done = orchestrator.run(runId);
    await running;
    const checks: string[] = [];
    await orchestrator.cancel(runId, "operator", undefined, {
      commandId: "op_synthetic",
      beforeCancel: async () => {
        checks.push("checked");
      },
    });
    // A second cancel of the same live run is a no-op: it neither checks nor takes the marker.
    await orchestrator.cancel(runId, "again", undefined, {
      commandId: "op_other",
      beforeCancel: async () => {
        checks.push("again");
      },
    });
    expect((await done).run.status).toBe("cancelled");
    expect(checks).toEqual(["checked"]);
    expect(await cancelled(runId)).toHaveLength(1);
    expect((await cancelled(runId))[0]).toMatchObject({ payload: { commandId: "op_synthetic" } });
  });

  it("refuses a live run's cancel whose check fails, with no abort", async () => {
    const { orchestrator, running, cancelled } = setup();
    const runId = await orchestrator.startRun({ workflowId: "turn" });
    const done = orchestrator.run(runId);
    await running;
    await expect(
      orchestrator.cancel(runId, "operator", undefined, {
        commandId: "op_revoked",
        beforeCancel: () => Promise.reject(new OrreryError("RUN_STATE", "revoked")),
      }),
    ).rejects.toMatchObject({ code: "RUN_STATE", message: "revoked" });
    expect(await cancelled(runId)).toHaveLength(0);
    await orchestrator.cancel(runId, "operator");
    expect((await done).run.status).toBe("cancelled");
    expect((await cancelled(runId))[0]!.payload).not.toHaveProperty("commandId");
  });

  it("checks before each run of a parked tree, children first, and a refusal cancels none of them", async () => {
    const { orchestrator, cancelled } = setup();
    const parent = await orchestrator.startAndRun({ workflowId: "parent" });
    expect(parent.run.status).toBe("paused");
    const [child] = Object.values(parent.steps).flatMap((step) => step.childRunIds);
    const runs = [parent.run.id, child!];
    await expect(
      orchestrator.cancel(parent.run.id, "operator", undefined, {
        beforeCancel: () => Promise.reject(new OrreryError("RUN_STATE", "revoked")),
      }),
    ).rejects.toMatchObject({ message: "revoked" });
    for (const runId of runs) {
      expect(await cancelled(runId)).toHaveLength(0);
      expect((await orchestrator.getState(runId)).run.status).toBe("paused");
    }

    let checks = 0;
    await orchestrator.cancel(parent.run.id, "operator", undefined, {
      commandId: "op_tree",
      beforeCancel: async () => void checks++,
    });
    expect(checks).toBe(2);
    expect((await cancelled(parent.run.id))[0]).toMatchObject({ payload: { commandId: "op_tree" } });
    // The marker is the named run's alone.
    expect((await cancelled(child!))[0]!.payload).not.toHaveProperty("commandId");
  });
});
