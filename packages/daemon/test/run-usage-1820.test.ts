/**
 * What a run's agents reported spending (#1820): one figure per session, forks that carry their
 * source's total at the fork point, sessions that said nothing, a long persisted run read once
 * and then only from where the last read ended, and `runs.get` holding its own watermark.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { AgentRegistry } from "@orrery/agents";
import {
  FakeClock,
  RunUsageFold,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type OrreryEvent,
  type OrreryEventInput,
} from "@orrery/core";
import { Orchestrator } from "@orrery/engine";
import { RunOperationsViewSchema } from "@orrery/protocol";
import { fileStores, memoryStores, sqliteStores, type EventRange, type Stores } from "@orrery/store";
import { ReadModel } from "../src/index.js";
import { RunUsageReader } from "../src/run-usage.js";
import { START } from "./fixture.js";

const RUN = "r";
interface ForkOf {
  from: string;
  step?: string;
  point?: "start" | "end";
  empty?: true;
}
const opened = (sessionId: string, fork?: ForkOf): OrreryEventInput => ({
  type: "agent.session.opened",
  runId: RUN,
  payload: {
    stepRunId: "s",
    sessionId,
    agentId: "claude",
    hostId: "local",
    cwd: "/work",
    ...(fork
      ? {
          fork: {
            fromStepRunId: fork.step ?? "s",
            fromSessionId: fork.from,
            ...(fork.point ? { point: fork.point } : {}),
            ...(fork.empty ? { empty: true as const } : {}),
          },
        }
      : {}),
  },
});
const turn = (sessionId: string, stepRunId = "s"): OrreryEventInput => ({
  type: "agent.turn.started",
  runId: RUN,
  payload: { stepRunId, sessionId, promptHash: "h", promptPreview: "p", followUp: 0 },
});
const cost = (sessionId: string, amount: number, stepRunId = "s", currency = "USD"): OrreryEventInput => ({
  type: "agent.update",
  runId: RUN,
  payload: { stepRunId, sessionId, update: { kind: "usage_update", cost: { amount, currency } } },
});
const text = (sessionId: string, body: string): OrreryEventInput => ({
  type: "agent.update",
  runId: RUN,
  payload: { stepRunId: "s", sessionId, update: { kind: "agent_message_chunk", text: body } },
});
const tokens = (
  sessionId: string,
  input: number,
  output: number,
  { step = "s", ...more }: { step?: string; cachedInput?: number; cacheWrite?: number; partial?: true } = {},
): OrreryEventInput => ({
  type: "agent.update",
  runId: RUN,
  payload: {
    stepRunId: step,
    sessionId,
    update: { kind: "usage_update", tokens: { input, cachedInput: 0, output, ...more } },
  },
});
const fold = (...events: OrreryEventInput[]) => {
  const all = new RunUsageFold();
  events.forEach((e, seq) => all.add({ ...e, id: `e${seq}`, seq, at: "2026-03-01T09:00:00.000Z" }));
  return { ...all.spend(), childRuns: 0 };
};

describe("RunUsageFold", () => {
  it("counts a session once, at its highest running total, and sums sessions", () => {
    const usage = fold(opened("a"), turn("a"), cost("a", 0.25), cost("a", 0.5), opened("b"), turn("b"), cost("b", 1));
    expect(usage).toEqual({ costs: [{ currency: "USD", amount: 1.5 }], sessions: 2, counted: 2, childRuns: 0 });
    // A crashed turn can end with a zeroed total; what was spent stays spent.
    expect(fold(turn("a"), cost("a", 0.5), cost("a", 0)).costs).toEqual([{ currency: "USD", amount: 0.5 }]);
  });

  it("keeps not reported apart from zero", () => {
    expect(fold(opened("a"), turn("a"))).toMatchObject({ costs: [], sessions: 1, counted: 0 });
    expect(fold(opened("a"), turn("a"), cost("a", 0))).toMatchObject({
      costs: [{ currency: "USD", amount: 0 }],
      sessions: 1,
      counted: 1,
    });
    // A session that never took a turn had nothing to report.
    expect(fold(opened("a"))).toMatchObject({ costs: [], sessions: 0, counted: 0 });
  });

  it("never adds two currencies together", () => {
    expect(fold(turn("a"), cost("a", 1), turn("b"), cost("b", 2, "s", "EUR")).costs).toEqual([
      { currency: "USD", amount: 1 },
      { currency: "EUR", amount: 2 },
    ]);
  });

  describe("a fork", () => {
    // One session two steps used: planning had cost 1 when `build` began, and 2 when it ended.
    const source = [
      opened("a"),
      turn("a", "plan"),
      cost("a", 1, "plan"),
      turn("a", "build"),
      cost("a", 1.5, "build"),
      cost("a", 2, "build"),
    ];
    const forked = (fork: Omit<ForkOf, "from">, ...events: OrreryEventInput[]) =>
      fold(...source, opened("f", { from: "a", ...fork }), turn("f", "review"), ...events);
    const usd = (amount: number) => [{ currency: "USD", amount }];

    it("from a step's start takes off only what the session had spent by then", () => {
      // 2 for the source, 0.5 of the fork's own.
      expect(forked({ step: "build", point: "start" }, cost("f", 1.5, "review"))).toMatchObject({
        costs: usd(2.5),
        sessions: 2,
        counted: 2,
      });
    });

    it("from a step's end takes off what the session had spent by that step's end", () => {
      expect(forked({ step: "build", point: "end" }, cost("f", 2.25, "review")).costs).toEqual(usd(2.25));
      // The end of the earlier step is not the end of the session.
      expect(forked({ step: "plan", point: "end" }, cost("f", 1.25, "review")).costs).toEqual(usd(2.25));
    });

    it("grows from its first report, and each fork of one source is its own", () => {
      const at = { step: "build", point: "start" } as const;
      expect(
        forked(
          at,
          cost("f", 1.25, "review"),
          cost("f", 3, "review"),
          opened("g", { from: "a", ...at }),
          turn("g", "test"),
          cost("g", 1.25, "test"),
        ).costs,
      ).toEqual(usd(2 + 2 + 0.25));
    });

    it("counts whole when it carried nothing", () => {
      expect(
        forked({ step: "build", point: "start" }, cost("f", 0.25, "review"), cost("f", 3, "review")).costs,
      ).toEqual(usd(5));
      expect(forked({ step: "plan", point: "start", empty: true }, cost("f", 1.5, "review")).costs).toEqual(usd(3.5));
      // A crashed first turn's zero does not say it carried nothing.
      expect(forked({ step: "build", point: "start" }, cost("f", 0, "review"), cost("f", 1.5, "review")).costs).toEqual(
        usd(2.5),
      );
    });

    it("is left out, and said to be, when what it carried is not settled", () => {
      const left = { costs: usd(2), sessions: 2, counted: 1 };
      // Past both the total at the fork point and the source's later one.
      expect(forked({ step: "build", point: "start" }, cost("f", 2.25, "review"))).toMatchObject(left);
      // The log does not say which end, or which step.
      expect(forked({ step: "build" }, cost("f", 2.25, "review"))).toMatchObject(left);
      expect(forked({ step: "gone", point: "end" }, cost("f", 2.25, "review"))).toMatchObject(left);
      // The source's last turn before the fork point reported nothing.
      expect(
        fold(
          opened("a"),
          turn("a", "plan"),
          opened("f", { from: "a", step: "plan", point: "end" }),
          turn("f", "review"),
          cost("f", 1, "review"),
        ),
      ).toMatchObject({ costs: [], sessions: 2, counted: 0 });
    });
  });
});

describe("RunUsageFold tokens (#345)", () => {
  it("counts a session once, at its highest totals, beside a cost it may not have", () => {
    expect(
      fold(
        turn("a"),
        tokens("a", 100, 10, { cachedInput: 60, cacheWrite: 5 }),
        tokens("a", 300, 30, { cachedInput: 200, cacheWrite: 9 }),
        cost("a", 0.5),
        turn("b"),
        tokens("b", 1000, 50, { partial: true }),
        turn("c"),
      ),
    ).toEqual({
      costs: [{ currency: "USD", amount: 0.5 }],
      sessions: 3,
      counted: 1,
      childRuns: 0,
      tokens: { input: 1300, cachedInput: 200, cacheWrite: 9, output: 80, counted: 2, partial: 1 },
    });
  });

  it("keeps not reported apart from zero", () => {
    expect(fold(turn("a"), cost("a", 1))).not.toHaveProperty("tokens");
    expect(fold(turn("a"), tokens("a", 0, 0)).tokens).toEqual({
      input: 0,
      cachedInput: 0,
      output: 0,
      counted: 1,
      partial: 0,
    });
  });

  describe("a fork", () => {
    const source = [turn("a", "plan"), tokens("a", 1000, 50, { step: "plan" }), turn("a", "build")];
    const at = (step: string, point: "start" | "end") => opened("f", { from: "a", step, point });

    it("takes off what its source had used at the fork point", () => {
      const usage = fold(
        ...source,
        tokens("a", 2000, 100, { step: "build" }),
        at("build", "end"),
        turn("f", "review"),
        tokens("f", 3000, 150, { step: "review" }),
      );
      expect(usage.tokens).toMatchObject({ input: 3000, output: 150, counted: 2 });
    });

    it("counts whole when any total is below what it would have carried", () => {
      // A long first prompt of its own is past the source's input, but its output is not.
      const usage = fold(...source, at("plan", "end"), turn("f", "review"), tokens("f", 5000, 20, { step: "review" }));
      expect(usage.tokens).toMatchObject({ input: 6000, output: 70, counted: 2 });
    });

    it("is left out of tokens alone when only its tokens are not settled", () => {
      const usage = fold(
        turn("a", "plan"),
        cost("a", 1, "plan"),
        at("plan", "end"),
        turn("f", "review"),
        cost("f", 1.5, "review"),
        tokens("f", 500, 5, { step: "review" }),
      );
      expect(usage).toMatchObject({ costs: [{ currency: "USD", amount: 1.5 }], sessions: 2, counted: 2 });
      expect(usage).not.toHaveProperty("tokens");
    });

    describe("that says its cache writes only later", () => {
      const cached = [turn("a", "plan"), tokens("a", 1000, 50, { step: "plan", cacheWrite: 400 }), at("plan", "end")];
      const review = (input: number, output: number, cacheWrite?: number) =>
        tokens("f", input, output, { step: "review", ...(cacheWrite === undefined ? {} : { cacheWrite }) });
      const used = (...events: OrreryEventInput[]) => fold(...events).tokens;

      it("keeps a count of its own whole, also where they pass its source's", () => {
        for (const cacheWrite of [30, 400, 900])
          expect(used(...cached, turn("f", "review"), review(200, 20), review(2000, 90, cacheWrite))).toEqual({
            input: 3000,
            cachedInput: 0,
            cacheWrite: 400 + cacheWrite,
            output: 140,
            counted: 2,
            partial: 0,
          });
      });

      it("takes its source's off when its first report showed it carried them", () => {
        expect(
          used(...cached, turn("f", "review"), review(1500, 60), review(1800, 70, 450), review(1900, 80, 500)),
        ).toMatchObject({ input: 1900, output: 80, cacheWrite: 500, counted: 2 });
      });

      it("still tells the two apart when its source went on after the fork point", () => {
        const later = [turn("a", "build"), tokens("a", 5000, 250, { step: "build", cacheWrite: 900 })];
        const branched = [...cached.slice(0, 2), ...later, at("plan", "end"), turn("f", "review")];
        // Judged alone, cache writes past both of the source's totals would leave the fork out.
        expect(used(...branched, review(1500, 60), review(1800, 70, 950))).toMatchObject({
          input: 5800,
          output: 270,
          cacheWrite: 900 + 550,
          counted: 2,
        });
        expect(used(...branched, review(6000, 300), review(7000, 350, 950))).toMatchObject({ input: 5000, counted: 1 });
      });

      it("leaves out only the cache writes when what it carried of them is not known", () => {
        // Below what it carried, though the rest showed that it did.
        expect(used(...cached, turn("f", "review"), review(1500, 60), review(1800, 70, 100))).toMatchObject({
          input: 1800,
          output: 70,
          cacheWrite: 400,
          counted: 2,
        });
        // Its source used tokens and never said how many were cache writes.
        const unsaid = used(...source, at("plan", "end"), turn("f", "review"), review(1500, 60), review(1800, 70, 100));
        expect(unsaid).toMatchObject({ input: 1800, output: 70, counted: 2 });
        expect(unsaid).not.toHaveProperty("cacheWrite");
      });

      it("does not take a zeroed report for the first", () => {
        expect(used(...cached, turn("f", "review"), review(0, 0, 0), review(1500, 60), review(1800, 70, 450))).toEqual(
          used(...cached, turn("f", "review"), review(1500, 60), review(1800, 70, 450)),
        );
      });
    });
  });

  it("still judges each currency of a fork at its own first report", () => {
    const costs = (...events: OrreryEventInput[]) =>
      fold(
        turn("a", "plan"),
        cost("a", 1, "plan"),
        cost("a", 10, "plan", "EUR"),
        opened("f", { from: "a", step: "plan", point: "end" }),
        turn("f", "review"),
        ...events,
      ).costs;
    expect(costs(cost("f", 0.5, "review"), cost("f", 12, "review", "EUR"))).toEqual([
      { currency: "USD", amount: 1.5 },
      { currency: "EUR", amount: 12 },
    ]);
  });
});

const dirs: string[] = [];
const open: Stores[] = [];
afterEach(async () => {
  for (const stores of open.splice(0)) stores.close?.();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

describe.each(["memory", "file", "sqlite"] as const)("RunUsageReader on %s stores", (kind) => {
  async function run() {
    const clock = new FakeClock(START);
    const dir = await mkdtemp(join(tmpdir(), "orrery-usage-"));
    dirs.push(dir);
    const stores =
      kind === "memory" ? memoryStores(clock) : kind === "file" ? fileStores(dir, clock) : sqliteStores(dir, { clock });
    open.push(stores);
    let last = -1;
    const append = async (...events: OrreryEventInput[]) => {
      for (const e of events) last = (await stores.events.append(e)).seq;
      return last;
    };
    await append({
      type: "run.created",
      runId: RUN,
      payload: { workflowId: "wf", workflowVersion: "1", workspace: { hostId: "local", cwd: "/work" }, vars: {} },
    });
    // What each read asked for and what came back.
    const reads: { range: EventRange; got: OrreryEvent[] }[] = [];
    const events = {
      readRange: async (runId: string, range: EventRange = {}) => {
        const got = await stores.events.readRange(runId, range);
        reads.push({ range, got });
        return got;
      },
    };
    return { append, events, reads };
  }

  it("never brings back output of a long run, and after the first read only what is new", async () => {
    const { append, events, reads } = await run();
    await append(opened("a"), turn("a"));
    // Output that quotes a cost is still output.
    for (let i = 0; i < 400; i++)
      await append(text("a", `{"cost":{"amount":${i},"currency":"USD"}} ${"x".repeat(200)}`));
    let last = await append(cost("a", 0.5));
    const reader = new RunUsageReader(events);
    expect((await reader.read(RUN, last, 0))!.costs).toEqual([{ currency: "USD", amount: 0.5 }]);
    expect(reads[0]!.got.map((e) => e.type)).toEqual(["agent.session.opened", "agent.turn.started", "agent.update"]);

    // Nothing new: nothing read.
    await reader.read(RUN, last, 0);
    expect(reads).toHaveLength(1);

    const seen = last;
    for (let i = 0; i < 50; i++) await append(text("a", "more"));
    last = await append(cost("a", 0.75));
    expect((await reader.read(RUN, last, 0))!.costs).toEqual([{ currency: "USD", amount: 0.75 }]);
    expect(reads[1]!.range).toMatchObject({ since: seen, before: last + 1 });
    expect(reads[1]!.got.map((e) => e.seq)).toEqual([last]);

    // A snapshot from before is answered as of then, and does not disturb what is kept.
    expect((await reader.read(RUN, seen, 0))!.costs).toEqual([{ currency: "USD", amount: 0.5 }]);
    expect((await reader.read(RUN, last, 0))!.costs).toEqual([{ currency: "USD", amount: 0.75 }]);
    expect(reads).toHaveLength(3);
  });

  it("gives concurrent reads of one run the figure of their own watermark", async () => {
    const { append, events } = await run();
    const first = await append(turn("a"), cost("a", 1));
    const second = await append(cost("a", 2));
    const reader = new RunUsageReader(events);
    const amounts = (await Promise.all([first, second, first, second].map((seq) => reader.read(RUN, seq, 0)))).map(
      (u) => u!.costs[0]!.amount,
    );
    expect(amounts).toEqual([1, 2, 1, 2]);
  });

  it("holds one limit for a run, whether read cold or step by step, and keeps every snapshot before it", async () => {
    const { append, events, reads } = await run();
    await append(turn("a"));
    const seqs: number[] = [];
    // Output between the reports, so a watermark is not always a usage event.
    for (const amount of [1, 2, 3, 4, 5]) {
      seqs.push(await append(cost("a", amount)));
      seqs.push(await append(text("a", "output")));
    }
    const last = seqs.at(-1)!;
    const figure = async (reader: RunUsageReader, seq: number) => (await reader.read(RUN, seq, 0))?.costs[0]!.amount;
    // The turn and three reports fit; the report of 4 is the first past the limit.
    const want = [1, 1, 2, 2, 3, 3, undefined, undefined, undefined, undefined];

    const warm = new RunUsageReader(events, 4);
    const gradual = [];
    for (const seq of seqs) gradual.push(await figure(warm, seq));
    expect(gradual).toEqual(want);
    for (const [i, seq] of seqs.entries()) expect(await figure(new RunUsageReader(events, 4), seq)).toBe(want[i]);

    // Overflow first, from nothing and from a kept fold; then every smaller snapshot, in any order.
    for (const start of [[last], [seqs[0]!, last]]) {
      const reader = new RunUsageReader(events, 4);
      for (const seq of start) await reader.read(RUN, seq, 0);
      for (const i of [5, 2, 4, 0, 7, 3]) expect(await figure(reader, seqs[i]!)).toBe(want[i]);
      // Past the limit nothing is read again.
      const tried = reads.length;
      expect(await figure(reader, await append(cost("a", 9)))).toBeUndefined();
      expect(reads).toHaveLength(tried);
    }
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
    await append(tokens("a", 1000, 50, { cachedInput: 800 }));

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
      counted: 1,
      childRuns: 0,
      tokens: { input: 1000, cachedInput: 800, output: 50, counted: 1, partial: 0 },
    });
    // An older client's schema takes only this value here.
    expect(operations.facets.usage).toEqual({ state: "unavailable", reason: "not-collected" });

    // A list row leaves it out: it would have to read the agent output.
    const [row] = (await reads.runsList({ operations: true, limit: 10, offset: 0 })).runs;
    expect(row!.operations).toBeDefined();
    expect(row!.operations!.usage).toBeUndefined();
  });
});
