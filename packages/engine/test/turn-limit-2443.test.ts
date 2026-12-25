/**
 * A run's turn limit (#2443, incubating `one-off-workflows`), through whole runs: every prompt of a
 * run and its child runs draws on one count, the run asks a person before the prompt that would pass
 * it, "go on" adds exactly the stated turns once, "stop" ends the whole tree, an unattended run never
 * passes it, and another process reads the same count from the store.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, type AgentSession, type OpenSessionOptions } from "@orrery/agents";
import { parseOrreryConfig, parseWorkflow, TemplateRegistry, WorkflowRegistry, type RunState } from "@orrery/core";
import { fileStores, memoryStores, type Stores } from "@orrery/store";
import {
  autoHumanInput,
  builtinExecutors,
  completed,
  LocalWorkspaceProvider,
  Orchestrator,
  PausingHumanInput,
  type HumanInputPort,
} from "../src/index.js";

const dirs: string[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_INCUBATING", "one-off-workflows");
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

const agent = (prompt: string, rest = "") => `{ type: agent, agent: { role: coder }, prompt: "${prompt}"${rest} }`;

/** Edges that lead back without end. */
const ENDLESS = `
id: w
name: W
start: s
nodes:
  s: { type: start }
  a: ${agent("a")}
  b: ${agent("b")}
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: a }]
`;

/** `branches` children that each prompt without end. */
const fanOut = (branches: number) => `
id: w
name: W
start: s
nodes:
  s: { type: start }
  p:
    type: parallel
    concurrency: ${branches}
    branches:
${Array.from(
  { length: branches },
  (_, i) => `      b${i}:
        graph:
          start: s
          nodes: { s: { type: start }, a: ${agent(`b${i}`)} }
          edges: [{ from: s, to: a }, { from: a, to: a }]
`,
).join("")}
  e: { type: end }
edges: [{ from: s, to: p }, { from: p, to: e }]
`;

interface Options {
  stores?: Stores;
  humanInput?: HumanInputPort;
  /** Runs inside each prompt. */
  during?: (prompts: string[]) => Promise<void>;
  executors?: ReturnType<typeof builtinExecutors>;
  prompts?: string[];
}

function engine(workflow: string, options: Options = {}) {
  const config = parseOrreryConfig({ agents: [{ id: "fake", command: "unused", roles: ["coder"] }] });
  const prompts = options.prompts ?? [];
  const stores = options.stores ?? memoryStores();
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(config),
    workflows: new WorkflowRegistry().register(parseWorkflow(workflow)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    humanInput: options.humanInput ?? new PausingHumanInput(),
    ...(options.executors ? { executors: options.executors } : {}),
    sessionFactory: async (o: OpenSessionOptions) => {
      let close!: () => void;
      const closed = new Promise<void>((r) => (close = r));
      const session: AgentSession = {
        id: "sess",
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        setConfigOption: async () => [],
        prompt: async (input) => {
          prompts.push(typeof input === "string" ? input.split("\n")[0]! : "");
          await options.during?.(prompts);
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => close(),
      };
      return session;
    },
  });
  return { orchestrator, prompts, stores };
}

const childrenOf = (state: RunState) => Object.values(state.steps).flatMap((s) => s.childRunIds);

describe("a run's turn limit (#2443)", () => {
  it("pauses a graph that loops without end, and going on allows exactly the stated number more", async () => {
    const { orchestrator, prompts } = engine(ENDLESS);
    const { run } = await orchestrator.startAndRun({ workflowId: "w", turnLimit: { max: 3 } });
    expect(run.status).toBe("paused");
    expect(prompts).toEqual(["a", "b", "a"]);
    expect(await orchestrator.turnLimitState(run.id)).toEqual({ max: 3, allowed: 3, used: 3, stopped: false });
    const [asked, ...others] = await orchestrator.pendingInputs();
    expect(others).toEqual([]);
    expect(asked).toMatchObject({
      kind: "decision",
      question:
        "This run has used all 3 of the agent turns it may take. Let it go on for up to 3 more, or stop it here?",
      options: [
        { id: "continue", label: "Go on for up to 3 more turns" },
        { id: "stop", destructive: true },
      ],
      context: { turnLimit: { used: 3, allowed: 3, more: 3 } },
    });

    await orchestrator.answer(asked!.id, "continue");
    expect((await orchestrator.resume(run.id)).run.status).toBe("paused");
    expect(prompts).toEqual(["a", "b", "a", "b", "a", "b"]);
    expect(await orchestrator.turnLimitState(run.id)).toMatchObject({ allowed: 6, used: 6 });

    // Resuming without an answer only asks again.
    expect((await orchestrator.resume(run.id)).run.status).toBe("paused");
    expect(prompts).toHaveLength(6);

    const [again] = await orchestrator.pendingInputs();
    await orchestrator.answer(again!.id, "stop");
    const stopped = await orchestrator.resume(run.id);
    expect(stopped.run.status).toBe("cancelled");
    expect(prompts).toHaveLength(6);
    expect(await orchestrator.pendingInputs()).toEqual([]);
  });

  it("holds concurrent branches to one count, and one answer lets them all go on", async () => {
    // Every branch is inside its first prompt at once, so they race for the turns that are left.
    let open!: () => void;
    const all = new Promise<void>((r) => (open = r));
    const { orchestrator, prompts } = engine(fanOut(4), {
      during: async (sent) => {
        if (sent.length === 4) open();
        await all;
      },
    });
    const { run } = await orchestrator.startAndRun({ workflowId: "w", turnLimit: { max: 6 } });
    expect(run.status).toBe("paused");
    expect(prompts).toHaveLength(6);
    const asked = await orchestrator.pendingInputs();
    expect(asked).toHaveLength(4);
    expect(new Set(asked.map((h) => h.runId)).size).toBe(4);

    await orchestrator.answer(asked[0]!.id, "continue");
    expect((await orchestrator.resume(asked[0]!.runId)).run.id).toBe(run.id);
    expect(prompts).toHaveLength(12);
    // Every branch asks at the new limit; saying "go on" on two of them adds the turns once.
    const next = await orchestrator.pendingInputs();
    expect(next).toHaveLength(4);
    await orchestrator.answer(next[0]!.id, "continue");
    await orchestrator.answer(next[1]!.id, "continue");
    await orchestrator.resume(run.id);
    expect(prompts).toHaveLength(18);
    expect(await orchestrator.turnLimitState(run.id)).toMatchObject({ allowed: 18, used: 18 });
  });

  it("ends the whole tree when one branch's question is answered with stop, whatever the others say", async () => {
    const { orchestrator, prompts } = engine(fanOut(3));
    const { run } = await orchestrator.startAndRun({ workflowId: "w", turnLimit: { max: 5 } });
    const asked = await orchestrator.pendingInputs();
    expect(asked).toHaveLength(3);
    await orchestrator.answer(asked[0]!.id, "stop");
    const ended = await orchestrator.resume(asked[0]!.runId);
    expect(ended.run).toMatchObject({ id: run.id, status: "cancelled" });
    for (const child of childrenOf(ended)) expect((await orchestrator.getState(child)).run.status).toBe("cancelled");
    expect(prompts).toHaveLength(5);
  });

  it("does not carry on past a stop in a loop that tolerates failed iterations", async () => {
    const { orchestrator, prompts } = engine(`
id: w
name: W
start: s
nodes:
  s: { type: start }
  l:
    type: loop
    mode: forEach
    items: "[1, 2, 3, 4, 5]"
    maxIterations: 5
    breakOnFailure: false
    body:
      graph:
        start: s
        nodes: { s: { type: start }, a: ${agent("x")}, e: { type: end } }
        edges: [{ from: s, to: a }, { from: a, to: e }]
  e: { type: end }
edges: [{ from: s, to: l }, { from: l, to: e }]
`);
    const { run } = await orchestrator.startAndRun({ workflowId: "w", turnLimit: { max: 2 } });
    expect(run.status).toBe("paused");
    const [asked] = await orchestrator.pendingInputs();
    await orchestrator.answer(asked!.id, "stop");
    const ended = await orchestrator.resume(run.id);
    expect(ended.run.status).toBe("cancelled");
    // Two iterations ran and the third asked; the stop starts no fourth.
    expect(new Set(childrenOf(ended)).size).toBe(3);
    expect(prompts).toHaveLength(2);
  });

  it("reads the same count, and an answer given before a restart, in another process", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-turn-limit-"));
    dirs.push(dir);
    const first = engine(fanOut(2), { stores: fileStores(dir) });
    const { run } = await first.orchestrator.startAndRun({ workflowId: "w", turnLimit: { max: 4 } });
    const before = await first.orchestrator.turnLimitState(run.id);
    expect(before).toEqual({ max: 4, allowed: 4, used: 4, stopped: false });

    const second = engine(fanOut(2), { stores: fileStores(dir), prompts: first.prompts });
    expect(await second.orchestrator.turnLimitState(run.id)).toEqual(before);
    await second.orchestrator.resume(run.id);
    expect(first.prompts).toHaveLength(4);
    const [asked] = await second.orchestrator.pendingInputs();
    await second.orchestrator.answer(asked!.id, "continue");

    const third = engine(fanOut(2), { stores: fileStores(dir), prompts: first.prompts });
    await third.orchestrator.resume(run.id);
    expect(first.prompts).toHaveLength(8);
    expect(await third.orchestrator.turnLimitState(run.id)).toMatchObject({ allowed: 8, used: 8 });
  });

  it("holds two processes driving runs of one tree to the same count", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-turn-limit-"));
    dirs.push(dir);
    const first = engine(fanOut(2), { stores: fileStores(dir) });
    const { run } = await first.orchestrator.startAndRun({ workflowId: "w", turnLimit: { max: 5 } });
    const [asked] = await first.orchestrator.pendingInputs();
    await first.orchestrator.answer(asked!.id, "continue");
    const [left, right] = childrenOf(await first.orchestrator.getState(run.id));
    const second = engine(fanOut(2), { stores: fileStores(dir), prompts: first.prompts });
    // Each child is driven by its own process; the answered one's grant reaches both, or the other
    // asks again, and together they never pass it.
    await first.orchestrator.run(asked!.runId);
    await Promise.all([first.orchestrator.run(left!), second.orchestrator.run(right!)]);
    expect(first.prompts).toHaveLength(10);
    expect(await second.orchestrator.turnLimitState(run.id)).toMatchObject({ allowed: 10, used: 10 });
  });

  it.each([
    ["with its default answer", autoHumanInput()],
    ["even when it is told to answer `continue`", autoHumanInput("continue")],
  ])("stops an unattended run at the limit %s", async (_what, humanInput) => {
    const { orchestrator, prompts } = engine(fanOut(2), { humanInput });
    const { run } = await orchestrator.startAndRun({ workflowId: "w", turnLimit: { max: 3 } });
    expect(run.status).toBe("cancelled");
    expect(prompts.length).toBeLessThanOrEqual(3);
    expect(await orchestrator.turnLimitState(run.id)).toMatchObject({ allowed: 3, stopped: true });
  });

  it("counts follow-ups and retries, and starts the step over when it is stopped between them", async () => {
    const { orchestrator, prompts } = engine(`
id: w
name: W
start: s
nodes:
  s: { type: start }
  a: ${agent("a", ', produces: [{ kind: spec, path: "never-written.md" }], completion: { maxFollowUps: 2, maxAttempts: 1 }')}
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
`);
    const { run } = await orchestrator.startAndRun({ workflowId: "w", turnLimit: { max: 2 } });
    expect(run.status).toBe("paused");
    expect(prompts).toHaveLength(2);
    const [asked] = await orchestrator.pendingInputs();
    expect(asked!.question).toContain("The step that needs the next turn starts over if it goes on.");
    await orchestrator.answer(asked!.id, "continue");
    await orchestrator.resume(run.id);
    expect(prompts).toHaveLength(4);
    expect(prompts[2]).toBe("a");
  });

  it("counts a prompt an executor of another node type sends", async () => {
    const executors = builtinExecutors().register({
      type: "custom:ask",
      execute: async (ctx) => {
        const { session, release } = await ctx.openSession({ role: "coder" });
        try {
          await session.prompt("custom");
        } finally {
          await release();
        }
        return completed();
      },
    });
    const { orchestrator, prompts } = engine(
      `
id: w
name: W
start: s
nodes: { s: { type: start }, a: { type: "custom:ask" } }
edges: [{ from: s, to: a }, { from: a, to: a }]
`,
      { executors },
    );
    const { run } = await orchestrator.startAndRun({ workflowId: "w", turnLimit: { max: 2 } });
    expect(run.status).toBe("paused");
    expect(prompts).toEqual(["custom", "custom"]);
  });

  it("goes on with the source's count in a checkpoint attempt, and stopping one attempt leaves the next able to ask", async () => {
    let fail = true;
    const { orchestrator, prompts } = engine(
      `
id: w
name: W
start: s
nodes:
  s: { type: start }
  a: ${agent("a")}
  b: ${agent("b", ", completion: { maxAttempts: 1 }")}
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: b }]
`,
      {
        during: async (sent) => {
          if (fail && sent.at(-1) === "b") throw new Error("agent crashed");
        },
      },
    );
    const source = await orchestrator.startAndRun({ workflowId: "w", turnLimit: { max: 3 } });
    expect(source.run.status).toBe("failed");
    fail = false;
    await orchestrator.reviewEffect(source.run.id, source.stepOrder.at(-1)!, "run-again");
    const attempt = await orchestrator.run(await orchestrator.startCheckpointAttempt({ runId: source.run.id }));
    expect(attempt.run.status).toBe("paused");
    expect(prompts).toEqual(["a", "b", "b"]);
    const [asked] = await orchestrator.pendingInputs();
    await orchestrator.answer(asked!.id, "stop");
    expect((await orchestrator.resume(attempt.run.id)).run.status).toBe("cancelled");

    const next = await orchestrator.run(await orchestrator.startCheckpointAttempt({ runId: source.run.id }));
    expect(next.run.status).toBe("paused");
    expect(prompts).toHaveLength(3);
  });

  it("changes nothing for a run without a limit, with the flag on or off", async () => {
    const workflow = `
id: w
name: W
start: s
nodes: { s: { type: start }, a: ${agent("a")}, e: { type: end } }
edges: [{ from: s, to: a }, { from: a, to: e }]
`;
    for (const flag of ["one-off-workflows", ""]) {
      vi.stubEnv("ORRERY_INCUBATING", flag);
      const { orchestrator, prompts, stores } = engine(workflow);
      const put = vi.spyOn(stores.execution, "putGeneration");
      const { run } = await orchestrator.startAndRun({ workflowId: "w" });
      expect(run.status).toBe("completed");
      expect(prompts).toEqual(["a"]);
      expect(put).not.toHaveBeenCalled();
      expect(await orchestrator.turnLimitState(run.id)).toBeUndefined();
    }
  });

  it("refuses a limit without its flags, out of range, or on a child run, before anything is written", async () => {
    const { orchestrator } = engine(ENDLESS);
    for (const max of [0, -1, 1.5, 1001])
      await expect(orchestrator.startRun({ workflowId: "w", turnLimit: { max } })).rejects.toMatchObject({
        code: "RUN_STATE",
      });
    await expect(
      orchestrator.startRun({ workflowId: "w", turnLimit: { max: 3 }, parentRunId: "run_x" }),
    ).rejects.toMatchObject({
      code: "RUN_STATE",
    });
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    await expect(orchestrator.startRun({ workflowId: "w", turnLimit: { max: 3 } })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
    vi.stubEnv("ORRERY_INCUBATING", "");
    await expect(orchestrator.startRun({ workflowId: "w", turnLimit: { max: 3 } })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    expect(await orchestrator.listRuns()).toEqual([]);
  });
});
