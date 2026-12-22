/**
 * What a run's agents reported spending (#1820): one figure per session, forks that carry their
 * source's total, sessions that said nothing, and `runs.get` sending it up to its own watermark.
 */
import { describe, expect, it } from "vitest";
import { AgentRegistry } from "@orrery/agents";
import {
  FakeClock,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type OrreryEvent,
  type OrreryEventInput,
} from "@orrery/core";
import { Orchestrator } from "@orrery/engine";
import { RunOperationsViewSchema } from "@orrery/protocol";
import { memoryStores } from "@orrery/store";
import { ReadModel } from "../src/index.js";
import { runUsage } from "../src/run-usage.js";
import { START } from "./fixture.js";

const RUN = "r";
const opened = (sessionId: string, fork?: { from: string; empty?: true }): OrreryEventInput => ({
  type: "agent.session.opened",
  runId: RUN,
  payload: {
    stepRunId: "s",
    sessionId,
    agentId: "claude",
    hostId: "local",
    cwd: "/work",
    ...(fork
      ? { fork: { fromStepRunId: "s", fromSessionId: fork.from, ...(fork.empty ? { empty: true as const } : {}) } }
      : {}),
  },
});
const turn = (sessionId: string): OrreryEventInput => ({
  type: "agent.turn.started",
  runId: RUN,
  payload: { stepRunId: "s", sessionId, promptHash: "h", promptPreview: "p", followUp: 0 },
});
const cost = (sessionId: string, amount: number, currency = "USD"): OrreryEventInput => ({
  type: "agent.update",
  runId: RUN,
  payload: { stepRunId: "s", sessionId, update: { kind: "usage_update", cost: { amount, currency } } },
});
const fold = (...events: OrreryEventInput[]) =>
  runUsage(
    events.map((e, seq) => ({ ...e, seq, at: "2026-03-01T09:00:00.000Z" }) as OrreryEvent),
    0,
  );

describe("runUsage", () => {
  it("counts a session once, at its highest running total, and sums sessions", () => {
    const usage = fold(opened("a"), turn("a"), cost("a", 0.25), cost("a", 0.5), opened("b"), turn("b"), cost("b", 1));
    expect(usage).toEqual({ costs: [{ currency: "USD", amount: 1.5 }], sessions: 2, reported: 2, childRuns: 0 });
    // A crashed turn can end with a zeroed total; what was spent stays spent.
    expect(fold(turn("a"), cost("a", 0.5), cost("a", 0)).costs).toEqual([{ currency: "USD", amount: 0.5 }]);
  });

  it("keeps not reported apart from zero", () => {
    expect(fold(opened("a"), turn("a"))).toMatchObject({ costs: [], sessions: 1, reported: 0 });
    expect(fold(opened("a"), turn("a"), cost("a", 0))).toMatchObject({
      costs: [{ currency: "USD", amount: 0 }],
      sessions: 1,
      reported: 1,
    });
    // A session that never took a turn had nothing to report.
    expect(fold(opened("a"))).toMatchObject({ costs: [], sessions: 0, reported: 0 });
  });

  it("never adds two currencies together", () => {
    expect(fold(turn("a"), cost("a", 1), turn("b"), cost("b", 2, "EUR")).costs).toEqual([
      { currency: "USD", amount: 1 },
      { currency: "EUR", amount: 2 },
    ]);
  });

  it("takes the source's total off a fork that carries it, and only then", () => {
    const source = [opened("a"), turn("a"), cost("a", 1)];
    const spent = (...events: OrreryEventInput[]) => fold(...source, ...events).costs[0]!.amount;
    // 1 for the source, 0.5 of the fork's own.
    expect(spent(opened("f", { from: "a" }), turn("f"), cost("f", 1.25), cost("f", 1.5))).toBe(1.5);
    // Two forks of one source each carry it.
    expect(
      spent(opened("f", { from: "a" }), cost("f", 1.5), opened("g", { from: "a" }), turn("g"), cost("g", 1.25)),
    ).toBe(1.75);
    // First report below the source's total: a fresh count, even once it passes it.
    expect(spent(opened("f", { from: "a" }), turn("f"), cost("f", 0.25), cost("f", 2))).toBe(3);
    // An empty fork started with no history.
    expect(spent(opened("f", { from: "a", empty: true }), turn("f"), cost("f", 1.5))).toBe(2.5);
  });
});

describe("runs.get operations.usage", () => {
  it("sends what was reported up to the snapshot's own watermark, and only when asked", async () => {
    const clock = new FakeClock(START);
    const stores = memoryStores(clock);
    const append = (e: OrreryEventInput) => stores.events.append(e);
    await append({
      type: "run.created",
      runId: RUN,
      payload: {
        workflowId: "wf",
        workflowVersion: "1",
        workspace: { hostId: "local", cwd: "/work", repo: "orrery", branch: "main" },
        vars: {},
      },
    });
    await append({ type: "run.started", runId: RUN, payload: {} });
    await append({
      type: "step.scheduled",
      runId: RUN,
      payload: { stepRunId: "s", nodeId: "n", nodeType: "agent", attempt: 1 },
    });
    await append({ type: "step.started", runId: RUN, payload: { stepRunId: "s", inputArtifactIds: [] } });
    await append(opened("a"));
    await append(turn("a"));
    await append(cost("a", 0.5));

    const reads = new ReadModel({
      orchestrator: new Orchestrator({
        stores,
        clock,
        agents: new AgentRegistry(),
        workflows: new WorkflowRegistry(),
        templates: new TemplateRegistry(),
        logger: silentLogger,
      }),
      clock,
    });
    expect((await reads.runsGet({ runId: RUN })).run.operations).toBeUndefined();

    // More is spent after the projection is read and before the usage is.
    const readRange = stores.events.readRange.bind(stores.events);
    let armed = true;
    stores.events.readRange = async (runId, range) => {
      if (armed) {
        armed = false;
        await append(cost("a", 9));
      }
      return readRange(runId, range);
    };
    const got = await reads.runsGet({ runId: RUN, operations: true });
    expect(armed).toBe(false);
    const operations = RunOperationsViewSchema.parse(got.run.operations);
    expect(operations.usage).toEqual({
      costs: [{ currency: "USD", amount: 0.5 }],
      sessions: 1,
      reported: 1,
      childRuns: 0,
    });
    // An older client's schema takes only this value here.
    expect(operations.facets.usage).toEqual({ state: "unavailable", reason: "not-collected" });

    // A list row leaves it out: it would have to read the agent output.
    const [row] = (await reads.runsList({ operations: true, limit: 10, offset: 0 })).runs;
    expect(row!.operations).toBeDefined();
    expect(row!.operations!.usage).toBeUndefined();
  });
});
