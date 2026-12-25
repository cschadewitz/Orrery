/**
 * Dry runs over the daemon (#183, protocol 2.9): `workflowDrafts.dryRun` simulates the caller's
 * own draft and answers with the report, `runs.dryRunReport` reads it again, `runs.list` keeps
 * dry runs out of the work it lists unless asked, and a dry run its daemon never finished is
 * settled on the next start. A real interpreter over memory stores; the draft is a real file.
 */
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { AgentSpecSchema } from "@orrery/core";
import { FakeClock, OrreryError, TemplateRegistry, WorkflowRegistry, parseWorkflow, silentLogger } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput, runLeaseResource, startDryRun } from "@orrery/engine";
import {
  RunsDryRunReportResultSchema,
  RunsGetResultSchema,
  RunsListResultSchema,
  WorkflowDraftDryRunResultSchema,
} from "@orrery/protocol";
import { memoryStores } from "@orrery/store";
import { ConfigModel, ControlModel, ReadModel, dispatch, methodsFor, type MethodContext } from "@orrery/daemon";
import { WorkflowDraftService } from "../src/workflow-drafts.js";

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

const GATED = `id: gated
name: Gated
version: "1"
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [ship, hold] }
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'" }
  - { from: gate, to: held }
`;

/**
 * Two agent steps: the second's prompt quotes the note the first delivered, so text from a
 * fixture reaches a rendered prompt - what the caller may see, and nothing durable.
 */
const AGENTED = `id: agented
name: Agented
version: "1"
start: s
nodes:
  s: { type: start }
  draft:
    type: agent
    agent: { id: writer }
    prompt: "Draft a note."
    produces: [{ kind: note, path: "notes/note.md" }]
  edit:
    type: agent
    agent: { id: writer }
    inputs: [{ kind: note }]
    prompt: "Edit this note: {{ inputs.note.content }}"
  done: { type: end }
edges:
  - { from: s, to: draft }
  - { from: draft, to: edit }
  - { from: edit, to: done }
`;

/** One command step: its result is its own node's name in a fixture (#1809). */
const COMMANDED = `id: commanded
name: Commanded
version: "1"
start: s
nodes:
  s: { type: start }
  test: { type: agent, agent: { id: writer }, command: { run: [pnpm, test] } }
  done: { type: end }
edges:
  - { from: s, to: test }
  - { from: test, to: done }
`;

function orchestratorOver(stores = memoryStores(new FakeClock())) {
  const clock = new FakeClock();
  const sessionFactory = vi.fn(() => Promise.reject(new Error("a dry run opened a session")));
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry(clock)
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "writer", command: "x", hostId: "local" })),
    workflows: new WorkflowRegistry()
      .register(parseWorkflow(GATED))
      .register(parseWorkflow(AGENTED))
      .register(parseWorkflow(COMMANDED)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    humanInput: new PausingHumanInput(),
    sessionFactory: sessionFactory,
    logger: silentLogger,
    clock,
  });
  return { orchestrator, stores, sessionFactory };
}

async function harness() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-dry-run-methods-"));
  dirs.push(dir);
  await mkdir(join(dir, "workflows"));
  await writeFile(join(dir, "orrery.config.yaml"), "workflows: ['workflows/*.yaml']\ntemplates: []\n");
  await writeFile(join(dir, "workflows", "gated.yaml"), GATED);
  await writeFile(join(dir, "workflows", "agented.yaml"), AGENTED);
  await writeFile(join(dir, "workflows", "commanded.yaml"), COMMANDED);
  const config = new ConfigModel({ configDir: dir });
  const readConfig = async () => {
    const view = await config.get();
    return {
      ...view,
      generation: {
        savedRevision: view.config.revision,
        activeRevision: view.config.revision,
        activeGeneration: "11111111-1111-4111-8111-111111111111",
        state: "active" as const,
        restartRequired: [],
      },
    };
  };
  const drafts = new WorkflowDraftService({
    baseDir: dir,
    readConfig,
    exclusive: async (command) => command(),
    validationContext: () => ({}),
    applyLocked: async () => {
      throw new Error("not under test");
    },
  });
  const o = orchestratorOver();
  const reads = new ReadModel({ orchestrator: o.orchestrator });
  const control = new ControlModel({ orchestrator: o.orchestrator, reads });
  const ctx: MethodContext = {
    orreryVersion: "0.8.0-test",
    capabilities: ["runs.read", "runs.subscribe", "runs.control"],
    identity: { workspaceId: "w", instanceId: "i" },
    reads,
    control,
    config: { canApply: true, workflowDrafts: drafts } as never,
  };
  return { ...o, drafts, reads, control, ctx };
}

async function call(ctx: MethodContext, method: string, params?: unknown) {
  const res = await dispatch(JSON.stringify({ kind: "request", id: 7, method, params }), methodsFor(ctx), ctx);
  return res as { ok: boolean; result?: unknown; error?: { code: string; message: string; details?: unknown } };
}

describe("workflowDrafts.dryRun", () => {
  it("takes a command's result by its name, and refuses a name it does not know before any run exists (#1809)", async () => {
    const h = await harness();
    const access = { principalId: "local", read: async () => {}, write: async () => {} };
    const draft = await h.drafts.open("commanded", access);
    const dryRun = (name: string) =>
      call(h.ctx, "workflowDrafts.dryRun", {
        workflowId: "commanded",
        expectedRevision: draft.revision,
        fixtures: { agents: { test: { artifacts: { [name]: '{ "exitCode": 0 }' } } } },
      });
    // A daemon from before #1809 answers this way to `test` itself, the name it did not know.
    const refused = await dryRun("unknown");
    expect(refused).toMatchObject({ ok: false, error: { code: "DRY_RUN_FIXTURE_INVALID" } });
    expect(await h.stores.events.listRuns()).toEqual([]);

    const taken = await dryRun("test");
    expect(taken.ok, JSON.stringify(taken.error)).toBe(true);
    expect(await h.stores.events.listRuns()).toHaveLength(1);
    expect(h.sessionFactory).not.toHaveBeenCalled();
  });

  it("simulates the caller's draft at the revision named, and answers with the report", async () => {
    const h = await harness();
    const draft = await h.drafts.open("gated", { principalId: "local", read: async () => {}, write: async () => {} });

    const res = await call(h.ctx, "workflowDrafts.dryRun", {
      workflowId: "gated",
      expectedRevision: draft.revision,
      fixtures: { choices: { gate: "hold" } },
    });
    expect(res.ok, JSON.stringify(res.error)).toBe(true);
    const result = WorkflowDraftDryRunResultSchema.parse(res.result);
    expect(result.run).toMatchObject({ id: result.runId, dryRun: { draftRevision: draft.revision } });
    expect(result.report).toMatchObject({ runId: result.runId, status: "completed", outcome: "failure" });
    expect(result.report.choices).toEqual([
      expect.objectContaining({ nodeId: "gate", choice: "hold", source: expect.stringMatching(/fixture/) }),
    ]);
    expect(result.report.unreachedNodes).toEqual([expect.objectContaining({ nodeIds: ["shipped"] })]);
    // No question was parked for anybody, and no agent was asked.
    expect(await h.orchestrator.pendingInputs(result.runId)).toEqual([]);
    expect(h.sessionFactory).not.toHaveBeenCalled();

    // The run reads like any other, from the definition it simulated rather than a stored version.
    const got = await call(h.ctx, "runs.get", { runId: result.runId });
    expect(got.ok, JSON.stringify(got.error)).toBe(true);
    expect(RunsGetResultSchema.parse(got.result).run.dryRun).toMatchObject({ draftRevision: draft.revision });

    // And the report reads back the same.
    const again = await call(h.ctx, "runs.dryRunReport", { runId: result.runId });
    expect(again.ok, JSON.stringify(again.error)).toBe(true);
    expect(RunsDryRunReportResultSchema.parse(again.result).report).toEqual(result.report);
  });

  it("returns each simulated prompt to its caller only, and persists none of it (#1380)", async () => {
    const h = await harness();
    const draft = await h.drafts.open("agented", { principalId: "local", read: async () => {}, write: async () => {} });
    const marker = "MARKER-7f3c-only-for-the-caller";

    const res = await call(h.ctx, "workflowDrafts.dryRun", {
      workflowId: "agented",
      expectedRevision: draft.revision,
      fixtures: { agents: { draft: { artifacts: { note: `A note about ${marker}.` } } } },
    });
    expect(res.ok, JSON.stringify(res.error)).toBe(true);
    const result = WorkflowDraftDryRunResultSchema.parse(res.result);
    const prompts = result.simulatedPrompts!;
    expect(prompts.omitted).toBe(0);
    expect(prompts.prompts.map((p) => [p.runId, p.nodeId])).toEqual([
      [result.runId, "draft"],
      [result.runId, "edit"],
    ]);
    // Composed as live: the task, then the paragraph and the deliverables block the engine appends.
    expect(prompts.prompts[0]!.text).toMatch(
      /^Draft a note\.\n\nUse only the explicitly supplied[\s\S]*## Deliverables/,
    );
    expect(prompts.prompts[1]!.text).toContain(`Edit this note: A note about ${marker}.`);
    expect(h.sessionFactory).not.toHaveBeenCalled();

    // Nothing durable holds the rendered text: not the report, not the event log, not a run view.
    expect(JSON.stringify(result.report)).not.toContain(marker);
    expect(JSON.stringify(await h.stores.events.read(result.runId))).not.toContain(marker);
    for (const [method, params] of [
      ["runs.get", { runId: result.runId }],
      ["runs.dryRunReport", { runId: result.runId }],
    ] as const) {
      const read = await call(h.ctx, method, params);
      expect(read.ok, JSON.stringify(read.error)).toBe(true);
      expect(JSON.stringify(read.result)).not.toContain(marker);
    }
  });

  it("refuses a revision the draft has moved past, and a workflow with no draft", async () => {
    const h = await harness();
    await h.drafts.open("gated", { principalId: "local", read: async () => {}, write: async () => {} });
    const stale = await call(h.ctx, "workflowDrafts.dryRun", { workflowId: "gated", expectedRevision: 3 });
    expect(stale.ok).toBe(false);
    expect(stale.error?.code).toBe("CONFIG_STALE");
    expect(await h.orchestrator.listRuns()).toEqual([]);
  });

  it("refuses a fixture that does not fit the draft, and starts nothing", async () => {
    const h = await harness();
    const draft = await h.drafts.open("gated", { principalId: "local", read: async () => {}, write: async () => {} });
    const res = await call(h.ctx, "workflowDrafts.dryRun", {
      workflowId: "gated",
      expectedRevision: draft.revision,
      fixtures: { choices: { gate: "maybe" } },
    });
    expect(res.ok).toBe(false);
    expect(res.error?.code).toBe("DRY_RUN_FIXTURE_INVALID");
  });

  it("is not offered by a read-only daemon", async () => {
    const h = await harness();
    const { control: _control, ...readOnly } = h.ctx;
    expect(Object.keys(methodsFor(readOnly))).not.toContain("workflowDrafts.dryRun");
    expect(Object.keys(methodsFor(readOnly))).toContain("runs.dryRunReport");
  });
});

describe("ControlModel.dryRun's bound authority", () => {
  it("rechecks the caller before creating anything, and owns the root before it is driven", async () => {
    const h = await harness();
    const definition = parseWorkflow(GATED);
    await expect(
      h.control.dryRun(definition, 0, {}, undefined, {
        authorize: () => Promise.reject(new OrreryError("WORKFLOW_NOT_FOUND", "no")),
      }),
    ).rejects.toMatchObject({ code: "WORKFLOW_NOT_FOUND" });
    expect(await h.orchestrator.listRuns()).toEqual([]);

    const attributed: { runId: string; events: number }[] = [];
    const result = await h.control.dryRun(definition, 0, {}, undefined, {
      attributeStartedRun: async (runId) => {
        attributed.push({ runId, events: (await h.stores.events.read(runId)).length });
      },
    });
    // Called once, for the root, while its log held only `run.created`.
    expect(attributed).toEqual([{ runId: result.runId, events: 1 }]);
  });

  it("cancels the root undriven when ownership cannot be recorded", async () => {
    const h = await harness();
    await expect(
      h.control.dryRun(parseWorkflow(GATED), 0, {}, undefined, {
        attributeStartedRun: () => Promise.reject(new OrreryError("INTERNAL", "ownership could not be persisted")),
      }),
    ).rejects.toMatchObject({ code: "INTERNAL" });
    const [runId] = await h.orchestrator.listRuns();
    const state = await h.orchestrator.getState(runId!);
    expect(state.run.status).toBe("cancelled");
    expect(state.stepOrder).toEqual([]);
  });
});

describe("runs.list and runs.dryRunReport", () => {
  it("leaves dry runs out of the work it lists unless asked", async () => {
    const h = await harness();
    const live = await h.orchestrator.startAndRun({ workflowId: "gated" });
    const dry = await startDryRun(h.orchestrator, { definition: parseWorkflow(GATED) });
    await dry.done;

    const list = async (params: Record<string, unknown>) => {
      const res = await call(h.ctx, "runs.list", params);
      expect(res.ok, JSON.stringify(res.error)).toBe(true);
      return RunsListResultSchema.parse(res.result).runs.map((r) => r.id);
    };
    expect(await list({})).toEqual([live.run.id]);
    expect(await list({ dryRuns: "exclude" })).toEqual([live.run.id]);
    expect(await list({ dryRuns: "only" })).toEqual([dry.runId]);
    expect((await list({ dryRuns: "include" })).sort()).toEqual([live.run.id, dry.runId].sort());
    // Naming a run asks for it, dry or not.
    expect(await list({ runIds: [dry.runId] })).toEqual([dry.runId]);
  });

  it("refuses to report on a run that is not a dry run", async () => {
    const h = await harness();
    const live = await h.orchestrator.startAndRun({ workflowId: "gated" });
    const res = await call(h.ctx, "runs.dryRunReport", { runId: live.run.id });
    expect(res.ok).toBe(false);
    const missing = await call(h.ctx, "runs.dryRunReport", { runId: "run_nope" });
    expect(missing.ok).toBe(false);
  });
});

describe("settleInterruptedDryRuns", () => {
  it("cancels a dry run a stopped daemon left unfinished, and leaves finished and live runs alone", async () => {
    // A dry run as a daemon that died mid-run leaves it: the log up to its first step.
    const first = orchestratorOver();
    const dry = await startDryRun(first.orchestrator, { definition: parseWorkflow(GATED) });
    await dry.done;
    const events = await first.stores.events.read(dry.runId);
    const cut = events.findIndex((e) => e.type === "step.started");
    expect(cut).toBeGreaterThan(0);

    const h = await harness();
    for (const e of events.slice(0, cut + 1))
      await h.stores.events.append({ type: e.type, runId: e.runId, payload: e.payload } as never);
    const finished = await startDryRun(h.orchestrator, { definition: parseWorkflow(GATED) });
    await finished.done;
    const live = await h.orchestrator.startAndRun({ workflowId: "gated" });
    expect(live.run.status).toBe("paused");

    expect(await h.control.settleInterruptedDryRuns(0)).toEqual([dry.runId]);
    expect((await h.orchestrator.getState(dry.runId)).run.status).toBe("cancelled");
    expect((await h.orchestrator.getState(live.run.id)).run.status).toBe("paused");
    // Once settled there is nothing left to do.
    expect(await h.control.settleInterruptedDryRuns(0)).toEqual([]);
  });

  it("never cancels a new dry run whose ownership write overlaps the sweep's retry", async () => {
    const h = await harness();
    // An orphan the stopped daemon still holds the lease on, so the sweep must try again later.
    const orphan = orchestratorOver(h.stores);
    const left = await startDryRun(orphan.orchestrator, { definition: parseWorkflow(GATED) });
    await left.done;
    const leftover = (await h.stores.events.read(left.runId)).slice(0, 2);
    const orphanId = "run_orphan_dry";
    for (const e of leftover)
      await h.stores.events.append({ type: e.type, runId: orphanId, payload: e.payload } as never);
    const lease = await h.stores.leases.acquire({
      resource: runLeaseResource(orphanId),
      holder: "gone",
      ttlMs: 60_000,
    });
    expect(await h.control.settleInterruptedDryRuns(5)).toEqual([]);

    // A new dry run of this process, parked in its ownership write while the retry fires.
    let attributed!: () => void;
    const held = new Promise<void>((resolve) => (attributed = resolve));
    let created!: (runId: string) => void;
    const root = new Promise<string>((resolve) => (created = resolve));
    const fresh = h.control.dryRun(parseWorkflow(GATED), 0, {}, undefined, {
      attributeStartedRun: async (runId) => {
        created(runId);
        await held;
      },
    });
    const freshId = await root;
    await h.stores.leases.release(lease);
    await vi.waitFor(async () => expect((await h.orchestrator.getState(orphanId)).run.status).toBe("cancelled"));
    // A later sweep does not pick it up either.
    expect(await h.control.settleInterruptedDryRuns(0)).toEqual([]);
    expect((await h.orchestrator.getState(freshId)).run.status).toBe("created");

    attributed();
    const result = await fresh;
    expect(result.runId).toBe(freshId);
    expect(result.report.status).toBe("completed");
  });
});
