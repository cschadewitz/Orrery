/**
 * Consolidation's per-request spend cap (#1402, `memory.consolidate.maxBudgetUsd`): each attempt's
 * agent step is capped at what earlier attempts left, counted from what the agent reported (a
 * session that reported nothing counts as its whole cap); a request with nothing left is never
 * tried again; an agent that cannot enforce a cap is refused before it starts. A stand-in agent
 * reports the spend, so nothing here calls a provider.
 */
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  LocalHost,
  summarizeUpdate,
  type AgentSession,
  type OpenSessionOptions,
  type SessionUpdateEvent,
} from "@orrery/agents";
import {
  AgentSpecSchema,
  loadTemplates,
  MEMORY_PROMOTION_DEFAULTS,
  memoryEntries,
  memorySessionPlace,
  OrreryError,
  parseDeliverablesBlock,
  parseOrreryConfig,
  parseWorkflow,
  RequestSchema,
  silentLogger,
  WorkflowRegistry,
  type Logger,
} from "@orrery/core";
import { memoryStores, type Stores } from "@orrery/store";
import {
  bindMemoryConsolidation,
  consolidationBudgetLeft,
  consolidationSettings,
  consolidationSpend,
  daemonOwnerPeople,
  LocalWorkspaceProvider,
  MemoryConsolidator,
  MemoryService,
  Orchestrator,
  type MemoryConsolidationSettings,
} from "../src/index.js";

const ROOT = resolve(__dirname, "../../..");
const WORKSPACE = "3c1e9a6b-2f4d-4b8e-9a0c-1d2e3f4a5b6c";
const OWNER = "local-owner";

const dirs: string[] = [];
const services: MemoryService[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory"));
afterEach(async () => {
  for (const service of services.splice(0)) service.close();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});

/** A request whose program run (by the owner) ended after the owner corrected the agent twice. */
async function endedRequest(stores: Stores, id = "req_b") {
  const runId = `run_${id}`;
  await stores.execution.putInputs({
    runId,
    workflowId: "program",
    workflowVersion: "1",
    vars: {},
    sensitiveNames: [],
    secrets: [],
  });
  await stores.events.append({
    type: "run.created",
    runId,
    payload: {
      workflowId: "program",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/w" },
      vars: {},
      actor: { principalId: OWNER, credentialId: `cred-${OWNER}` },
    },
  });
  const answers: string[] = [];
  for (const [i, note] of ["Use pnpm, not npm.", "Again: Use pnpm, not npm."].entries()) {
    await stores.events.append({
      type: "human.requested",
      runId,
      payload: {
        stepRunId: `s${i}`,
        requestId: `hr${i}`,
        kind: "decision",
        question: "Approve the plan?",
        options: [
          { id: "approve", label: "Approve" },
          { id: "reject", label: "Reject" },
        ],
        context: {},
      },
    });
    const answered = await stores.events.append({
      type: "human.answered",
      runId,
      payload: { stepRunId: `s${i}`, requestId: `hr${i}`, answer: "reject", note, actor: { principalId: OWNER } },
    });
    answers.push(answered.id);
  }
  const request = RequestSchema.parse({
    id,
    title: "Add CI",
    body: "Add a CI workflow.",
    status: "completed",
    programRunId: runId,
    createdAt: "2026-12-02T00:00:00.000Z",
    updatedAt: new Date().toISOString(),
  });
  await stores.requests.put(request);
  return { request, answers };
}

/** What the stand-in agent does on its turn: report a spend, then answer, or fail. */
interface Turn {
  /** The session's spend so far, as a `usage_update` reports it; none reported when absent. */
  reports?: number;
  /** Write the answer (the default), hit the cap Orrery set, or fail some other way. */
  then?: "answer" | "cap" | "crash" | "until-cancelled";
  /** Wait for this before answering. */
  hold?: Promise<void>;
  /** Run this when the prompt arrives. */
  meanwhile?: () => void;
}

async function fixture(turns: Turn[], settings: Partial<MemoryConsolidationSettings>, driver = true) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-consolidation-budget-"));
  dirs.push(dir);
  const stores = memoryStores();
  const memory = new MemoryService({
    journal: stores.memory!,
    events: stores.events,
    execution: stores.execution,
    workspace: WORKSPACE,
    people: daemonOwnerPeople(OWNER, [OWNER]),
  });
  services.push(memory);
  const workflows = new WorkflowRegistry().register(
    parseWorkflow(await readFile(join(ROOT, "workflows/memory-consolidate.yaml"), "utf8")),
  );
  const templates = await loadTemplates(["templates/memory/*.md"], ROOT);
  const answers: { current: string[] } = { current: [] };
  const opened: OpenSessionOptions[] = [];
  const orchestrator = new Orchestrator({
    stores,
    logger: silentLogger,
    agents: new AgentRegistry()
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(
        AgentSpecSchema.parse(
          driver
            ? { id: "keeper", driver: "claude-agent-sdk", hostId: "local" }
            : { id: "keeper", command: "unused", hostId: "local" },
        ),
      ),
    workflows,
    templates,
    workspaceProvider: new LocalWorkspaceProvider(dir),
    sessionFactory: async (options) => {
      opened.push(options);
      const turn = turns[opened.length - 1] ?? {};
      const id = `session_${opened.length}`;
      const listeners = new Set<(e: SessionUpdateEvent) => void>();
      let cancelled!: () => void;
      const cancelledTurn = new Promise<void>((r) => (cancelled = r));
      const session: AgentSession = {
        id,
        agentId: options.agent.id,
        hostId: "local",
        cwd: dir,
        acpSessionId: "fake",
        configOptions: [],
        setConfigOption: async () => [],
        closed: new Promise(() => {}),
        terminated: Promise.resolve(),
        onUpdate: (listener) => {
          listeners.add(listener);
          return () => listeners.delete(listener);
        },
        close: async () => {},
        cancel: async () => cancelled(),
        prompt: async (input, promptOptions) => {
          promptOptions?.signal?.addEventListener("abort", () => cancelled(), { once: true });
          const text = input as string;
          if (turn.reports !== undefined) {
            const raw = {
              sessionUpdate: "usage_update" as const,
              used: 1000,
              size: 200_000,
              cost: { amount: turn.reports, currency: "USD" },
            };
            for (const listener of listeners) listener({ sessionId: id, raw, summary: summarizeUpdate(raw), at: 0 });
          }
          if (turn.then === "cap") {
            const cap = options.agent.claudeCode?.maxBudgetUsd ?? 0;
            throw new OrreryError("AGENT_CAP_REACHED", "agent keeper: Claude reached the budget cap", {
              agentId: "keeper",
              reason: "budget-cap",
              maxBudgetUsd: cap,
              turns: 1,
              costUsd: cap + 0.05,
            });
          }
          turn.meanwhile?.();
          if (turn.then === "until-cancelled") {
            await cancelledTurn;
            return { stopReason: "cancelled", durationMs: 1 };
          }
          if (turn.hold) await turn.hold;
          if (turn.then === "crash") throw new OrreryError("AGENT_TRANSPORT", "agent keeper: the process went away");
          const path = parseDeliverablesBlock(text)[0]?.path;
          if (!path) return { stopReason: "end_turn", durationMs: 1 };
          await mkdir(dirname(path), { recursive: true });
          await writeFile(path, `---\n${JSON.stringify({ candidates: candidates(answers.current) })}\n---\nDone.\n`);
          return { stopReason: "end_turn", durationMs: 1 };
        },
      };
      return session;
    },
  });
  const infos: { message: string; info: unknown }[] = [];
  const logger: Logger = { ...silentLogger, info: (message, info) => infos.push({ message, info }) };
  const launched: string[] = [];
  const consolidator = new MemoryConsolidator({
    memory,
    stores,
    logger,
    place: () => memorySessionPlace(WORKSPACE),
    // `off: true` on the settings turns consolidation off (or pauses learning) in the live config.
    settings: () =>
      (settings as { off?: boolean }).off
        ? undefined
        : {
            workflow: "memory-consolidate",
            agent: "keeper",
            evidenceChars: 24_000,
            admission: "ask" as const,
            promotion: MEMORY_PROMOTION_DEFAULTS,
            ...settings,
          },
    launch: async ({ workflowId, vars, overrides }) => {
      const runId = await orchestrator.startRun({ workflowId, vars, ...(overrides ? { overrides } : {}) });
      launched.push(runId);
      const state = await orchestrator.run(runId);
      return { runId, status: state.run.status };
    },
  });
  bindMemoryConsolidation(orchestrator.executors, consolidator.source, logger);
  orchestrator.consolidationBudget = consolidator.budget;
  const caps = () => opened.map((o) => o.agent.claudeCode?.maxBudgetUsd);
  const status = async (i: number) => (await orchestrator.getState(launched[i]!)).run;
  return { stores, memory, orchestrator, workflows, consolidator, answers, opened, caps, launched, status, infos };
}

const candidates = (answers: string[]) =>
  answers.length
    ? [
        {
          action: "add",
          kind: "convention",
          text: "Use pnpm, not npm.",
          citations: answers.map((event) => ({ event, kind: "human.answered", quote: "Use pnpm, not npm" })),
        },
      ]
    : [];

const learned = async (stores: Stores) =>
  memoryEntries(await stores.memory!.state(WORKSPACE)).filter((e) => e.text === "Use pnpm, not npm.");

/** Start the consolidator again, as a daemon start does, and let it finish. */
async function restart(f: Awaited<ReturnType<typeof fixture>>) {
  await f.consolidator.catchUp();
  await f.consolidator.idle();
}

describe("consolidation's per-request spend cap (#1402)", () => {
  it("caps the agent step at the per-request budget and records the grant with the run", async () => {
    const f = await fixture([{ reports: 0.12 }], { maxBudgetUsd: 0.5 });
    const { request, answers } = await endedRequest(f.stores);
    f.answers.current = answers;
    f.consolidator.settled(request);
    await f.consolidator.idle();
    expect((await f.status(0)).status).toBe("completed");
    expect(f.caps()).toEqual([0.5]);
    const created = (await f.stores.events.readRange(f.launched[0]!, { limit: 1 }))[0]!;
    expect(created.type === "run.created" && created.payload.vars.consolidation).toMatchObject({
      requestId: request.id,
      maxBudgetUsd: 0.5,
    });
    expect(await learned(f.stores)).toHaveLength(1);
    // What it spent is kept as a number in its record, and counted.
    expect(await consolidationSpend(f.stores.events, request.id, 0.5)).toEqual({
      spentUsd: 0.12,
      attempts: 1,
      unreported: 0,
    });
  });

  it("gives a retry only what the failed attempt left", async () => {
    const f = await fixture([{ reports: 0.3, then: "crash" }, { reports: 0.1 }], { maxBudgetUsd: 1 });
    const { request, answers } = await endedRequest(f.stores);
    f.answers.current = answers;
    f.consolidator.settled(request);
    await f.consolidator.idle();
    expect((await f.status(0)).status).toBe("failed");
    expect(await learned(f.stores)).toEqual([]);
    await restart(f);
    expect(f.launched).toHaveLength(2);
    expect((await f.status(1)).status).toBe("completed");
    expect(f.caps()[1]).toBeCloseTo(0.7, 10);
    expect(await learned(f.stores)).toHaveLength(1);
  });

  it("never tries a request again once a cap ended it, and writes nothing", async () => {
    const f = await fixture([{ reports: 0.2, then: "cap" }], { maxBudgetUsd: 0.25 });
    const { request, answers } = await endedRequest(f.stores);
    f.answers.current = answers;
    f.consolidator.settled(request);
    await f.consolidator.idle();
    const run = await f.status(0);
    expect(run.status).toBe("failed");
    expect(await learned(f.stores)).toEqual([]);
    // The cap failure's spend (above the cap: the call that crosses it is spent) is counted.
    expect((await consolidationSpend(f.stores.events, request.id, 0.25)).spentUsd).toBeCloseTo(0.3, 10);
    await restart(f);
    f.consolidator.settled(request);
    await f.consolidator.idle();
    expect(f.launched).toHaveLength(1);
    expect(f.opened).toHaveLength(1);
    expect(f.infos.map((i) => i.message)).toContain(
      "memory consolidation of this request spent its budget; it is not tried again",
    );
  });

  it("counts a session that reported no spend as its whole cap", async () => {
    const f = await fixture([{ then: "crash" }], { maxBudgetUsd: 0.4 });
    const { request, answers } = await endedRequest(f.stores);
    f.answers.current = answers;
    f.consolidator.settled(request);
    await f.consolidator.idle();
    expect(await consolidationSpend(f.stores.events, request.id, 0.4)).toEqual({
      spentUsd: 0.4,
      attempts: 1,
      unreported: 1,
    });
    await restart(f);
    expect(f.launched).toHaveLength(1);
  });

  it("refuses the step before it starts when the cap shrank below what was spent, and asks each step", async () => {
    // The first attempt failed after spending 0.3 under a cap of 1; the owner then lowered the cap.
    const settings: { -readonly [K in keyof MemoryConsolidationSettings]?: MemoryConsolidationSettings[K] } = {
      maxBudgetUsd: 1,
    };
    const f = await fixture([{ reports: 0.3, then: "crash" }], settings);
    const { request, answers } = await endedRequest(f.stores);
    f.answers.current = answers;
    f.consolidator.settled(request);
    await f.consolidator.idle();
    // Started by hand past the consolidator's own check, as a lowered cap that landed between its
    // check and the step would be: the step asks again, and nothing opens.
    settings.maxBudgetUsd = 0.2;
    const runId = await f.orchestrator.startRun({
      workflowId: "memory-consolidate",
      vars: { consolidation: { requestId: request.id, runId: request.programRunId, maxBudgetUsd: 0.7 } },
      overrides: { roles: { reviewer: "keeper" } },
    });
    const state = await f.orchestrator.run(runId);
    expect(state.run.status).toBe("failed");
    expect(JSON.stringify(state.steps)).toContain("has spent or reserved all of its budget");
    expect(f.opened).toHaveLength(1);
  });

  it("refuses an agent that cannot enforce the cap before it starts: nothing spent, nothing written", async () => {
    const f = await fixture([{ reports: 0.1 }], { maxBudgetUsd: 0.5 }, false);
    const { request, answers } = await endedRequest(f.stores);
    f.answers.current = answers;
    f.consolidator.settled(request);
    await f.consolidator.idle();
    const run = await f.status(0);
    expect(run.status).toBe("failed");
    expect(JSON.stringify(await f.orchestrator.getState(f.launched[0]!))).toMatch(
      /only an agent with driver: claude-agent-sdk/,
    );
    expect(f.opened).toEqual([]);
    expect(await learned(f.stores)).toEqual([]);
    expect(await consolidationSpend(f.stores.events, request.id, 0.5)).toEqual({
      spentUsd: 0,
      attempts: 1,
      unreported: 0,
    });
  });

  it("leaves an uncapped consolidation as it was: no cap reaches the agent, none is recorded", async () => {
    const f = await fixture([{ reports: 3 }], {}, false);
    const { request, answers } = await endedRequest(f.stores);
    f.answers.current = answers;
    f.consolidator.settled(request);
    await f.consolidator.idle();
    expect((await f.status(0)).status).toBe("completed");
    expect(f.caps()).toEqual([undefined]);
    const created = (await f.stores.events.readRange(f.launched[0]!, { limit: 1 }))[0]!;
    expect(created.type === "run.created" && created.payload.vars.consolidation).not.toHaveProperty("maxBudgetUsd");
  });
});

describe("a cancelled consolidation (#1402)", () => {
  it("leaves memory unchanged and is retried at the next start, within what the cancelled attempt left", async () => {
    // The first attempt reports a spend, then the run is cancelled while its agent's turn is open.
    const f: Awaited<ReturnType<typeof fixture>> = await fixture(
      [
        {
          reports: 0.15,
          then: "until-cancelled",
          meanwhile: () => void setTimeout(() => void f.orchestrator.cancel(f.launched[0]!, "stopped by hand"), 10),
        },
        { reports: 0.05 },
      ],
      { maxBudgetUsd: 0.5 },
    );
    const { request, answers } = await endedRequest(f.stores);
    f.answers.current = answers;
    const journal = async () => JSON.stringify(await f.stores.memory!.read(WORKSPACE));
    const before = await journal();
    f.consolidator.settled(request);
    await f.consolidator.idle();
    expect((await f.status(0)).status).toBe("cancelled");
    // Nothing reached memory: no proposal, no consolidation event, no confirmation.
    expect(await journal()).toBe(before);
    expect(await learned(f.stores)).toEqual([]);
    // What the cancelled attempt spent stays counted.
    expect(await consolidationSpend(f.stores.events, request.id, 0.5)).toMatchObject({ attempts: 1, unreported: 0 });
    expect((await consolidationSpend(f.stores.events, request.id, 0.5)).spentUsd).toBeCloseTo(0.15, 10);
    // The next start retries it, capped at what is left, and this time it is written.
    await restart(f);
    expect(f.launched).toHaveLength(2);
    expect((await f.status(1)).status).toBe("completed");
    expect(f.caps()).toEqual([0.5, expect.closeTo(0.35, 10)]);
    expect(await learned(f.stores)).toMatchObject([{ status: "proposed" }]);
    // And once written, a later start has nothing left to do for it.
    await restart(f);
    expect(f.launched).toHaveLength(2);
  });
});

describe("consolidation's spend cap, reserved and remembered (#1402 review)", () => {
  it("keeps what earlier attempts spent when the configured workflow changes", async () => {
    const settings: { -readonly [K in keyof MemoryConsolidationSettings]?: MemoryConsolidationSettings[K] } = {
      maxBudgetUsd: 1,
    };
    const f = await fixture([{ reports: 0.3, then: "crash" }, { reports: 0.1 }], settings);
    const { request, answers } = await endedRequest(f.stores);
    f.answers.current = answers;
    f.consolidator.settled(request);
    await f.consolidator.idle();
    expect((await f.status(0)).status).toBe("failed");
    // The owner points consolidation at another workflow: the request's earlier spend still counts.
    const yaml = await readFile(join(ROOT, "workflows/memory-consolidate.yaml"), "utf8");
    f.workflows.register(parseWorkflow(yaml.replace("id: memory-consolidate", "id: memory-consolidate-v2")));
    settings.workflow = "memory-consolidate-v2";
    await restart(f);
    expect(f.launched).toHaveLength(2);
    const second = await f.orchestrator.getState(f.launched[1]!);
    expect(second.run.workflowId).toBe("memory-consolidate-v2");
    expect(second.run.status).toBe("completed");
    expect(f.caps()[1]).toBeCloseTo(0.7, 10);
  });

  it("reserves the grant for one step: a second step running beside it gets nothing and opens nothing", async () => {
    let open!: () => void;
    const hold = new Promise<void>((r) => (open = r));
    const f = await fixture([{ reports: 0.1, hold }, { reports: 0.1 }], { maxBudgetUsd: 0.5 });
    const { request } = await endedRequest(f.stores);
    f.workflows.register(
      parseWorkflow(`
id: consolidate-pair
name: Two capped steps side by side
version: "1"
start: s
nodes:
  s: { type: start }
  pair:
    type: parallel
    concurrency: 2
    failFast: false
    branches:
      a: { graph: { start: s, nodes: { s: { type: start }, w: { type: agent, agent: { id: keeper }, prompt: "a" }, e: { type: end } }, edges: [{ from: s, to: w }, { from: w, to: e }] } }
      b: { graph: { start: s, nodes: { s: { type: start }, w: { type: agent, agent: { id: keeper }, prompt: "b" }, e: { type: end } }, edges: [{ from: s, to: w }, { from: w, to: e }] } }
  e: { type: end }
edges: [{ from: s, to: pair }, { from: pair, to: e }]
`),
    );
    // Both steps ask before the first one's turn ends (or, should they not, the test goes on).
    const asked: (number | undefined)[] = [];
    const budget = f.consolidator.budget;
    f.orchestrator.consolidationBudget = async (c) => {
      const reservation = await budget(c);
      asked.push(reservation?.maxBudgetUsd);
      if (asked.length === 2) open();
      return reservation;
    };
    setTimeout(open, 3000).unref();
    const runId = await f.orchestrator.startRun({
      workflowId: "consolidate-pair",
      vars: { consolidation: { requestId: request.id, runId: request.programRunId, maxBudgetUsd: 0.5 } },
    });
    const state = await f.orchestrator.run(runId);
    expect(asked).toHaveLength(2);
    expect(asked.sort()).toEqual([0, 0.5]);
    expect(f.caps()).toEqual([0.5]);
    const children = Object.values(state.steps).flatMap((step) => step.childRunIds);
    const refused = await Promise.all(children.map(async (id) => JSON.stringify(await f.orchestrator.getState(id))));
    expect(refused.filter((child) => child.includes("has spent or reserved all of its budget"))).toHaveLength(1);
    // Released when the first step ended: what it spent is the record's from then on.
    expect(await consolidationBudgetLeft(f.stores.events, { ...settings0, maxBudgetUsd: 0.5 }, request.id)).toBeCloseTo(
      0.4,
      10,
    );
  });
});

describe("a reservation released while what is left is read (#1402 review)", () => {
  it("counts the released step once: by its reservation in that read, by its spend after", async () => {
    const stores = memoryStores();
    // The history read can be paused: `listRuns` waits on `gate` once `pause` is set.
    let pause = false;
    let reached!: () => void;
    const paused = new Promise<void>((r) => (reached = r));
    let resume!: () => void;
    const gate = new Promise<void>((r) => (resume = r));
    const events = Object.assign(Object.create(stores.events) as Stores["events"], {
      listRuns: async () => {
        if (pause) {
          reached();
          await gate;
        }
        return stores.events.listRuns();
      },
    });
    const consolidator = new MemoryConsolidator({
      memory: undefined as unknown as MemoryService,
      stores: { requests: stores.requests, events },
      logger: silentLogger,
      place: () => memorySessionPlace(WORKSPACE),
      settings: () => ({ ...settings0, maxBudgetUsd: 0.5 }),
      launch: () => Promise.reject(new Error("not here")),
    });
    const launch = { requestId: "req_r", runId: "run_req_r", maxBudgetUsd: 0.5 };
    await stores.events.append({
      type: "run.created",
      runId: "run_c",
      payload: {
        workflowId: "memory-consolidate",
        workflowVersion: "1",
        workspace: { hostId: "local", cwd: "/w" },
        vars: { consolidation: launch },
      },
    });
    const ask = (stepRunId: string) => consolidator.budget({ runId: "run_c", stepRunId, launch, admitted: undefined });
    const first = (await ask("st_1"))!;
    expect(first.maxBudgetUsd).toBe(0.5);
    // The first step runs and reports what it spent.
    await stores.events.append({
      type: "agent.turn.started",
      runId: "run_c",
      payload: { stepRunId: "st_1", sessionId: "sess_1", promptHash: "h", promptPreview: "p", followUp: 0 },
    });
    await stores.events.append({
      type: "agent.update",
      runId: "run_c",
      payload: {
        stepRunId: "st_1",
        sessionId: "sess_1",
        update: { kind: "usage_update", cost: { amount: 0.2, currency: "USD" } },
      },
    });
    // A second step asks; while its read of the record is paused, the first step settles.
    pause = true;
    const second = ask("st_2");
    await paused;
    first.release();
    resume();
    // The first step's reservation (0.5) is counted, and its 0.2 is not counted beside it.
    expect((await second)!.maxBudgetUsd).toBe(0);
    pause = false;
    (await second)!.release();
    // From then on the record counts what it spent, once.
    expect((await ask("st_3"))!.maxBudgetUsd).toBeCloseTo(0.3, 10);
  });
});

describe("a consolidation turned off after it was admitted (#1402 review)", () => {
  it("opens no further agent: off is refused, never run without the cap", async () => {
    const settings: Partial<MemoryConsolidationSettings> & { off?: boolean } = { maxBudgetUsd: 0.5 };
    // The owner turns consolidation off (or pauses learning) while the first step runs.
    const f = await fixture([{ reports: 0.1, meanwhile: () => (settings.off = true) }, { reports: 0.1 }], settings);
    const { request } = await endedRequest(f.stores);
    f.workflows.register(
      parseWorkflow(`
id: consolidate-two
name: Two capped steps in a row
version: "1"
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { id: keeper }, prompt: "a" }
  b: { type: agent, agent: { id: keeper }, prompt: "b" }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: e }]
`),
    );
    const runId = await f.orchestrator.startRun({
      workflowId: "consolidate-two",
      vars: { consolidation: { requestId: request.id, runId: request.programRunId, maxBudgetUsd: 0.5 } },
    });
    const state = await f.orchestrator.run(runId);
    expect(state.run.status).toBe("failed");
    expect(f.caps()).toEqual([0.5]);
    const b = Object.values(state.steps).find((step) => step.nodeId === "b")!;
    expect(b.error).toMatchObject({ code: "NOT_SUPPORTED", details: { reason: "consolidation-off" } });
  });
});

const settings0: MemoryConsolidationSettings = {
  workflow: "memory-consolidate",
  evidenceChars: 24_000,
  admission: "ask",
  promotion: MEMORY_PROMOTION_DEFAULTS,
};

describe("consolidationSettings' spend cap", () => {
  const memory = (maxBudgetUsd?: number) =>
    parseOrreryConfig({
      memory: { consolidate: { enabled: true, ...(maxBudgetUsd !== undefined ? { maxBudgetUsd } : {}) } },
    }).memory;

  it("holds the lower cap of the live and the admitted configuration, and a cap either one sets", () => {
    expect(consolidationSettings(memory(0.5), { memory: memory(2) })?.maxBudgetUsd).toBe(0.5);
    expect(consolidationSettings(memory(2), { memory: memory(0.5) })?.maxBudgetUsd).toBe(0.5);
    expect(consolidationSettings(memory(), { memory: memory(0.5) })?.maxBudgetUsd).toBe(0.5);
    expect(consolidationSettings(memory(0.5), { memory: memory() })?.maxBudgetUsd).toBe(0.5);
    expect(consolidationSettings(memory(), { memory: memory() })).not.toHaveProperty("maxBudgetUsd");
  });

  it("takes only a positive, finite cap of at most $100", () => {
    for (const bad of [0, -1, 101, Number.POSITIVE_INFINITY])
      expect(() => parseOrreryConfig({ memory: { consolidate: { maxBudgetUsd: bad } } })).toThrow();
  });
});

describe("consolidationSpend", () => {
  const created = (runId: string, vars: Record<string, unknown>, extra: Record<string, unknown> = {}) => ({
    type: "run.created" as const,
    runId,
    payload: {
      workflowId: "memory-consolidate",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/w" },
      vars,
      ...extra,
    },
  });
  const turn = (runId: string, stepRunId: string, sessionId: string) => ({
    type: "agent.turn.started" as const,
    runId,
    payload: { stepRunId, sessionId, promptHash: "h", promptPreview: "p", followUp: 0 },
  });
  const spent = (runId: string, stepRunId: string, sessionId: string, amount: number, currency = "USD") => ({
    type: "agent.update" as const,
    runId,
    payload: { stepRunId, sessionId, update: { kind: "usage_update", cost: { amount, currency } } },
  });

  it("counts the runs below a consolidation, and only Orrery's consolidations of that request", async () => {
    const stores = memoryStores();
    const mine = { consolidation: { requestId: "req_1", maxBudgetUsd: 0.5 } };
    await stores.events.append(created("run_root", mine));
    await stores.events.append(turn("run_root", "st_a", "sess_a"));
    await stores.events.append(spent("run_root", "st_a", "sess_a", 0.05));
    await stores.events.append(spent("run_root", "st_a", "sess_a", 0.1)); // cumulative: the most counts
    await stores.events.append(created("run_child", mine, { parentRunId: "run_root" }));
    await stores.events.append(turn("run_child", "st_b", "sess_b"));
    await stores.events.append(spent("run_child", "st_b", "sess_b", 0.2));
    await stores.events.append(created("run_grandchild", {}, { parentRunId: "run_child" }));
    await stores.events.append(turn("run_grandchild", "st_c", "sess_c")); // reported nothing: the root's grant
    // A session that never took a turn spent nothing; a cost in another currency is not dollars.
    await stores.events.append(spent("run_root", "st_x", "sess_x", 9));
    await stores.events.append(turn("run_root", "st_e", "sess_e"));
    await stores.events.append(spent("run_root", "st_e", "sess_e", 0.01, "EUR"));
    // Counted: an attempt under a workflow configured earlier.
    await stores.events.append({
      ...created("run_older", mine),
      payload: { ...created("run_older", mine).payload, workflowId: "consolidate-v1" },
    });
    await stores.events.append(turn("run_older", "st_o", "sess_o"));
    await stores.events.append(spent("run_older", "st_o", "sess_o", 0.04));
    // Not counted here: a step holding a reservation (the caller counts the reservation).
    await stores.events.append(turn("run_root", "st_held", "sess_held"));
    // Not counted: another request's, a person's run.
    await stores.events.append(created("run_other", { consolidation: { requestId: "req_2" } }));
    await stores.events.append(turn("run_other", "st_d", "sess_d"));
    await stores.events.append(
      created("run_person", mine, { actor: { principalId: OWNER, credentialId: `cred-${OWNER}` } }),
    );
    await stores.events.append(turn("run_person", "st_f", "sess_f"));
    const spend = await consolidationSpend(stores.events, "req_1", 7, new Set(["st_held"]));
    expect(spend.attempts).toBe(2);
    expect(spend.unreported).toBe(2);
    expect(spend.spentUsd).toBeCloseTo(0.1 + 0.2 + 0.5 + 0.5 + 0.04, 10);
    // Without the reservation, the held step's silent session counts as its run's whole grant.
    expect((await consolidationSpend(stores.events, "req_1", 7)).unreported).toBe(3);
    // A run started without a cap counts an unreported session at the cap asked about.
    const uncapped = await consolidationSpend(stores.events, "req_2", 7);
    expect(uncapped).toEqual({ spentUsd: 7, attempts: 1, unreported: 1 });
  });
});
