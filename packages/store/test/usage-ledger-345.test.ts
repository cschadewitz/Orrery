/**
 * The usage ledger (#345): entries read from a run's log add up to the run's own figure, recording
 * again adds nothing, a late report corrects an entry and leaves the old one in the file, what a
 * provider charged stands over an estimate, and windows share no turn.
 */
import { appendFile, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  FakeClock,
  runUsageEntries,
  RunUsageFold,
  summarizeUsage,
  type AgentUpdateSummary,
  type OrreryEvent,
  type OrreryEventInput,
  type UsageEntry,
} from "@orrery/core";
import { InMemoryEventStore, UsageLedger } from "../src/index.js";

const RUN = "run_1";
const on = { env: { ORRERY_INCUBATING: "usage-ledger" } };
const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
async function ledger() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-usage-ledger-"));
  dirs.push(dir);
  const clock = new FakeClock(Date.parse("2026-12-31T23:59:59.000Z"));
  return { dir, clock, ledger: new UsageLedger(dir, { clock, features: on }) };
}

const created: OrreryEventInput = {
  type: "run.created",
  runId: RUN,
  payload: {
    workflowId: "build",
    workflowVersion: "1",
    workspace: { hostId: "local", cwd: "/w", repo: "acme/app" },
    vars: {},
  },
};
const scheduled = (stepRunId: string, nodeId: string): OrreryEventInput => ({
  type: "step.scheduled",
  runId: RUN,
  payload: { stepRunId, nodeId, nodeType: "agent", attempt: 1 },
});
const opened = (sessionId: string, fork?: { from: string }): OrreryEventInput => ({
  type: "agent.session.opened",
  runId: RUN,
  payload: {
    stepRunId: "s",
    sessionId,
    agentId: "claude",
    hostId: "local",
    cwd: "/w",
    model: "opus",
    ...(fork ? { fork: { fromStepRunId: "s", fromSessionId: fork.from, point: "end" as const } } : {}),
  },
});
const turn = (sessionId: string, stepRunId = "s"): OrreryEventInput => ({
  type: "agent.turn.started",
  runId: RUN,
  payload: { stepRunId, sessionId, promptHash: "h", promptPreview: "the secret prompt", followUp: 0 },
});
const said = (
  sessionId: string,
  usd: number | undefined,
  input?: number,
  more: Partial<AgentUpdateSummary["tokens"]> = {},
): OrreryEventInput => ({
  type: "agent.update",
  runId: RUN,
  payload: {
    stepRunId: "s",
    sessionId,
    update: {
      kind: "usage_update",
      ...(usd === undefined ? {} : { cost: { amount: usd, currency: "USD" } }),
      ...(input === undefined ? {} : { tokens: { input, cachedInput: 0, output: input / 10, ...more } }),
    },
  },
});
const log = (...inputs: OrreryEventInput[]): OrreryEvent[] =>
  inputs.map((e, seq) => ({ ...e, id: `e${seq}`, seq, at: new Date(Date.UTC(2026, 11, 1, 0, seq)).toISOString() }));
const entriesOf = (...inputs: OrreryEventInput[]) =>
  runUsageEntries(log(created, scheduled("s", "plan"), ...inputs), 99);

describe("runUsageEntries", () => {
  it("gives each turn how far the session's totals rose, and names no prompt", () => {
    const [first, second, ...rest] = entriesOf(
      opened("a"),
      turn("a"),
      said("a", 1, 100),
      turn("a"),
      said("a", 1.5, 250),
      said("a", 3, 300),
    );
    expect(rest).toEqual([]);
    expect(first).toEqual({
      id: "run_1#3",
      at: "2026-12-01T00:03:00.000Z",
      observedAt: "2026-12-01T00:04:00.000Z",
      throughSeq: 99,
      runId: RUN,
      workflowId: "build",
      project: "acme/app",
      stepRunId: "s",
      nodeId: "plan",
      sessionId: "a",
      agentId: "claude",
      hostId: "local",
      model: "opus",
      tokens: { state: "reported", input: 100, cachedInput: 0, output: 10 },
      cost: { state: "estimated", method: "agent", costs: [{ currency: "USD", amount: 1 }] },
    });
    expect(second).toMatchObject({ tokens: { input: 200, output: 20 }, cost: { costs: [{ amount: 2 }] } });
  });

  it("keeps an interrupted turn unknown, and carries it once the session reports again", () => {
    const interrupted = [opened("a"), turn("a"), said("a", 1, 100), turn("a")];
    expect(entriesOf(...interrupted)[1]).toMatchObject({
      tokens: { state: "unknown", reason: "not-reported" },
      cost: { state: "unknown", reason: "not-reported" },
    });
    const later = entriesOf(...interrupted, turn("a"), said("a", 4, 400));
    expect(later[1]).toMatchObject({ tokens: { state: "carried", to: later[2]!.id }, cost: { state: "carried" } });
    expect(later[2]).toMatchObject({ tokens: { input: 300 }, cost: { costs: [{ amount: 3 }] } });
    // A crashed turn's zeroed totals are not a report.
    expect(entriesOf(...interrupted, said("a", 0, 0))[1]).toMatchObject({
      tokens: { state: "unknown" },
      cost: { state: "unknown" },
    });
  });

  it("keeps the two figures apart: tokens without a cost, and a lower bound", () => {
    expect(entriesOf(opened("a"), turn("a"), said("a", undefined, 100, { partial: true }))).toMatchObject([
      { tokens: { state: "reported", partial: true }, cost: { state: "unknown", reason: "not-reported" } },
    ]);
  });

  it("leaves a fork whose own part is not settled unknown, and says why", () => {
    const fork = entriesOf(opened("a"), turn("a"), opened("f", { from: "a" }), turn("f"), said("f", 5, 500))[1];
    expect(fork).toMatchObject({ tokens: { reason: "fork-unsettled" }, cost: { reason: "fork-unsettled" } });
  });

  it("puts no turn down to a model after the model was switched", () => {
    const switched: OrreryEventInput = {
      type: "agent.session.controlled",
      runId: RUN,
      payload: { stepRunId: "s", sessionId: "a", control: "model", record: "model switched" },
    };
    const [before, after] = entriesOf(opened("a"), turn("a"), said("a", 1), switched, turn("a"), said("a", 2));
    expect(before!.model).toBe("opus");
    expect(after).not.toHaveProperty("model");
    expect(after!.cost).toMatchObject({ costs: [{ amount: 1 }] });
  });

  it("adds up to the run's own figure", () => {
    const events = log(
      created,
      opened("a"),
      turn("a"),
      said("a", 1, 100),
      turn("a"),
      opened("f", { from: "a" }),
      turn("f"),
      said("f", 2, 150),
      turn("a"),
      said("a", 2.5, 300),
      opened("b"),
      turn("b"),
      said("b", undefined, 40),
    );
    const fold = new RunUsageFold();
    for (const e of events) fold.add(e);
    const run = fold.spend();
    const { total } = summarizeUsage(runUsageEntries(events, 99), {});
    expect(total.cost.estimated).toEqual(run.costs);
    expect(total.tokens).toMatchObject({ input: run.tokens!.input, output: run.tokens!.output });
  });
});

describe("UsageLedger", () => {
  const base = entriesOf(opened("a"), turn("a"), said("a", 1, 100))[0]!;
  const entry = (more: Partial<UsageEntry>): UsageEntry => ({ ...base, ...more });

  it("records a run once however often it is read, and a late report as a traceable correction", async () => {
    const { ledger: l } = await ledger();
    const events = new InMemoryEventStore(new FakeClock(Date.parse("2026-12-01T00:00:00.000Z")));
    for (const e of [created, opened("a"), turn("a")]) await events.append(e);
    expect(await l.recordRun(events, RUN)).toBe(1);
    expect(await l.recordRun(events, RUN)).toBe(0);
    await events.append(said("a", 1, 100));
    const both = await Promise.all([l.recordRun(events, RUN), l.recordRun(events, RUN)]);
    expect(both.sort()).toEqual([0, 1]);

    const entries = await l.entries();
    expect(entries).toHaveLength(1);
    expect(summarizeUsage(entries, {}).total).toMatchObject({ turns: 1, tokens: { input: 100, unknown: 0 } });
    expect((await l.history(entries[0]!)).map((r) => [r.revision, r.entry.tokens.state])).toEqual([
      [1, "unknown"],
      [2, "reported"],
    ]);
  });

  it("keeps an actual charge over an estimate read again, and never goes back to an older reading", async () => {
    const { ledger: l } = await ledger();
    await l.record([base]);
    const actual = { state: "actual" as const, costs: [{ currency: "USD", amount: 0.8 }] };
    expect(await l.record([entry({ cost: actual })])).toBe(1);
    expect(await l.record([entry({ throughSeq: 120 })])).toBe(0);
    expect(await l.record([entry({ throughSeq: 5, tokens: { state: "unknown", reason: "not-reported" } })])).toBe(0);
    const { total } = summarizeUsage(await l.entries(), {});
    expect(total.cost).toEqual({
      actual: [{ currency: "USD", amount: 0.8 }],
      estimated: [],
      actualTurns: 1,
      estimatedTurns: 0,
      unknown: 0,
    });
  });

  it("sums a window by its first and last instant, across months, by group", async () => {
    const { dir, ledger: l } = await ledger();
    const at = (id: string, when: string, more: Partial<UsageEntry> = {}) => entry({ id, at: when, ...more });
    await l.record([
      at("1", "2026-11-30T23:59:59.999Z"),
      at("2", "2026-12-01T00:00:00.000Z", { agentId: "codex", cost: { state: "unknown", reason: "not-reported" } }),
      at("3", "2027-01-01T00:00:00.000Z", { account: "work" }),
    ]);
    expect((await readdir(join(dir, "usage"))).filter((n) => n.endsWith(".jsonl")).sort()).toEqual([
      "2026-11.jsonl",
      "2026-12.jsonl",
      "2027-01.jsonl",
    ]);
    const december = { from: "2026-12-01T00:00:00.000Z", to: "2027-01-01T00:00:00.000Z" };
    expect((await l.entries(december)).map((e) => e.id)).toEqual(["2"]);
    const all = await l.entries();
    const by = summarizeUsage(all, {}, "agent");
    expect(by.total.turns).toBe(3);
    expect(by.groups.map((g) => [g.key, g.turns, g.cost.unknown])).toEqual([
      ["claude", 2, 0],
      ["codex", 1, 1],
    ]);
    // Turns that do not say are a group of their own, not left out.
    expect(summarizeUsage(all, {}, "account").groups.map((g) => [g.key, g.turns])).toEqual([
      ["work", 1],
      [undefined, 2],
    ]);
    expect(summarizeUsage(all, {}, "step").groups.map((g) => g.key)).toEqual(["build/plan"]);
  });

  it("holds no prompt, drops an unfinished last line, and refuses a damaged file", async () => {
    const { dir, ledger: l } = await ledger();
    await l.record([base]);
    const file = join(dir, "usage", "2026-12.jsonl");
    expect(await readFile(file, "utf8")).not.toContain("secret");
    await appendFile(file, '{"v":1,"revi');
    expect(await l.entries()).toHaveLength(1);
    await l.record([entry({ id: "2" })]);
    expect(await l.entries()).toHaveLength(2);
    await writeFile(file, "not a record\n" + (await readFile(file, "utf8")));
    await expect(l.entries()).rejects.toMatchObject({ code: "USAGE_INVALID", details: { month: "2026-12", line: 1 } });
    await expect(l.record([base])).rejects.toMatchObject({ code: "USAGE_INVALID" });
  });

  it("does nothing while its flag is off, and a read makes no directory", async () => {
    const { dir, ledger: l } = await ledger();
    const off = new UsageLedger(dir, { features: { env: {} } });
    await expect(off.record([base])).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(off.entries()).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    expect(await l.entries()).toEqual([]);
    expect(await readdir(dir)).toEqual([]);
  });
});
