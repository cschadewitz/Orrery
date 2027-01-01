/**
 * The usage ledger (#345): entries read from a run's log add up to the run's own figure, recording
 * again adds nothing, a late report corrects an entry and leaves the old one in the file, what a
 * provider charged stands over an estimate, and windows share no turn.
 */
import { createHash } from "node:crypto";
import { readdirSync, rmSync } from "node:fs";
import { appendFile, mkdtemp, readdir, readFile, rename, rm, writeFile } from "node:fs/promises";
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
const entriesOf = (...inputs: OrreryEventInput[]) => runUsageEntries(log(created, scheduled("s", "plan"), ...inputs));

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
      throughSeq: 7,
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
    // In the sums of a window or group that has only the first of the two, it is said to be elsewhere.
    expect(summarizeUsage(later.slice(0, 2), {}).total).toMatchObject({
      turns: 2,
      tokens: { input: 100, reported: 1, carried: 1, unknown: 0 },
      cost: { estimatedTurns: 1, carried: 1, unknown: 0 },
    });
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

  it("is read through the last event of its own session that can change a figure", () => {
    const events = [opened("a"), turn("a"), said("a", 1), opened("b"), turn("b")];
    expect(entriesOf(...events).map((e) => e.throughSeq)).toEqual([4, 6]);
    expect(entriesOf(...events, turn("a"), said("b", 2)).map((e) => e.throughSeq)).toEqual([7, 8, 7]);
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
    const { total } = summarizeUsage(runUsageEntries(events), {});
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
      carried: 0,
      unknown: 0,
    });
  });

  it("keeps how far a turn was read when its figures did not change, so no older reading replaces it", async () => {
    const { dir, ledger: l } = await ledger();
    const other = { tokens: { state: "unknown" as const, reason: "not-reported" as const } };
    expect(await l.record([entry({ throughSeq: 5 })])).toBe(1);
    expect(await l.record([entry({ throughSeq: 100 })])).toBe(0);
    // Another process, which fell behind.
    expect(await new UsageLedger(dir, { features: on }).record([entry({ throughSeq: 75, ...other })])).toBe(0);
    expect(await l.entries()).toEqual([entry({ throughSeq: 100 })]);
    expect(await l.record([entry({ throughSeq: 100 })])).toBe(0);
    expect(await l.record([entry({ throughSeq: 101, ...other })])).toBe(1);
    expect((await l.history(base)).map((r) => [r.revision, r.entry.throughSeq])).toEqual([
      [1, 5],
      [1, 100],
      [2, 101],
    ]);
  });

  it("refuses an entry that is not of the turn its id names, in any month, and writes nothing", async () => {
    const { dir, ledger: l } = await ledger();
    await l.record([base]);
    const file = join(dir, "usage", "2026-12.jsonl");
    const before = await readFile(file, "utf8");
    const other = entry({ id: `${RUN}#9` });
    const moved: Partial<UsageEntry>[] = [
      { at: "2027-01-01T00:00:00.000Z" },
      { at: "2026-12-02T00:00:00.000Z" },
      { workflowId: "other" },
      { stepRunId: "other" },
      { nodeId: "other" },
      { sessionId: "other" },
      { agentId: "other" },
      { hostId: "other" },
      { project: "other" },
      { runId: "other" },
      { id: "other" },
    ];
    for (const more of moved) {
      const field = "id" in more ? "runId" : Object.keys(more)[0];
      const refused = { code: "USAGE_INVALID", details: { field } };
      await expect(l.record([other, entry({ throughSeq: 200, ...more })])).rejects.toMatchObject(refused);
    }
    // Nor twice at once, before either is written.
    await expect(l.record([other, { ...other, at: "2027-01-01T00:00:00.000Z" }])).rejects.toMatchObject({
      details: { id: other.id, field: "at" },
    });
    const january = { ...other, at: "2027-01-01T00:00:00.000Z" };
    const again = new UsageLedger(dir, { features: on });
    const both = await Promise.allSettled([l.record([other]), again.record([january])]);
    expect(both.map((r) => r.status).sort()).toEqual(["fulfilled", "rejected"]);
    expect(await l.entries()).toHaveLength(2);
    expect((await readFile(file, "utf8")).startsWith(before)).toBe(true);
  });

  it("writes nothing more once the ledger's lock is another's, though it holds the month's own", async () => {
    const { dir } = await ledger();
    const usage = join(dir, "usage");
    // Asked for the time under both locks, after the ledger was searched for the turns and before a write.
    let asked = 0;
    let loseAt = 0;
    class Losing extends FakeClock {
      override isoNow(): string {
        if (++asked === loseAt) {
          const lock = join(usage, "record.lock");
          for (const token of readdirSync(lock)) rmSync(join(lock, token));
          expect(readdirSync(usage).filter((n) => /^\d.*\.lock$/.test(n))).toHaveLength(1);
        }
        return super.isoNow();
      }
    }
    const l = new UsageLedger(dir, { clock: new Losing(Date.parse("2027-01-02T00:00:00.000Z")), features: on });
    await l.record([base]);
    const file = join(usage, "2026-12.jsonl");
    await appendFile(file, '{"v":1,"revi');
    const before = await readFile(file, "utf8");
    const batch = [entry({ id: `${RUN}#8` }), entry({ id: `${RUN}#9`, at: "2027-01-01T00:00:00.000Z" })];
    const lost = { code: "STORE_LOCK_LOST", details: { path: join(usage, "record.lock") } };

    loseAt = asked + 1;
    await expect(l.record(batch)).rejects.toMatchObject(lost);
    expect(await readFile(file, "utf8")).toBe(before);
    await rm(join(usage, "record.lock"), { recursive: true, force: true });
    // Between two months: the first stands, and the second is not written.
    loseAt = asked + 2;
    await expect(l.record(batch)).rejects.toMatchObject(lost);
    expect((await l.entries()).map((e) => e.id)).toEqual([base.id, `${RUN}#8`]);
    await rm(join(usage, "record.lock"), { recursive: true, force: true });
    // Recorded again, the rest follows.
    expect(await l.record(batch)).toBe(1);
  });

  it("has a receipt for how far a run was read, which holds only for that log and with all its records", async () => {
    const { dir, ledger: l } = await ledger();
    const store = () => new InMemoryEventStore(new FakeClock(Date.parse("2026-12-01T00:00:00.000Z")));
    const events = store();
    const recorded = async (log = events) => {
      const receipt = (await l.receipts()).get(RUN);
      return receipt !== undefined && (await l.recorded(log, receipt));
    };
    await expect(l.recordRun(events, RUN)).rejects.toMatchObject({ code: "RUN_NOT_FOUND" });
    // A run no agent has worked in uses nothing, and that is known too.
    await events.append(created);
    expect(await l.recordRun(events, RUN)).toBe(0);
    expect((await l.receipts()).get(RUN)).toMatchObject({ seq: 0, digest: createHash("sha256").digest("hex") });
    expect(await recorded()).toBe(true);
    for (const e of [opened("a"), turn("a")]) await events.append(e);
    expect(await recorded()).toBe(false);
    await l.recordRun(events, RUN);
    // What no entry is made from changes nothing.
    await events.append({ type: "run.completed", runId: RUN, payload: { outcome: "success" } });
    expect(await recorded()).toBe(true);
    const file = join(dir, "usage", "runs.jsonl");
    const receipts = await readFile(file, "utf8");
    await l.recordRun(events, RUN);
    expect(await readFile(file, "utf8")).toBe(receipts);
    await events.append(said("a", 1, 100));
    expect(await recorded()).toBe(false);
    await l.recordRun(events, RUN);
    expect(await recorded()).toBe(true);

    // A log that took the place of this one, just as long.
    const other = store();
    for (const e of [created, opened("a"), turn("a"), turn("a"), said("a", 2, 200)]) await other.append(e);
    expect(await recorded(other)).toBe(false);
    const all = await readFile(join(dir, "usage", "2026-12.jsonl"), "utf8");
    const refused = { code: "USAGE_INVALID", details: { runId: RUN } };
    await expect(l.recordRun(other, RUN)).rejects.toMatchObject(refused);
    // Nor with no receipt to tell it by: a log with no turn, one that ends before the turn was last read.
    await rename(file, `${file}.away`);
    const shorter = store();
    await shorter.append(created);
    await expect(l.recordRun(shorter, RUN)).rejects.toMatchObject(refused);
    for (const e of [opened("a"), turn("a")]) await shorter.append(e);
    await expect(l.recordRun(shorter, RUN)).rejects.toMatchObject(refused);
    await rename(`${file}.away`, file);
    expect(await readFile(join(dir, "usage", "2026-12.jsonl"), "utf8")).toBe(all);
    expect(await recorded()).toBe(true);
    // A row nobody read from the log, in the place of one that was or beside it.
    const [held] = await l.entries();
    const more = { ...held!, tokens: { state: "reported", input: 7, cachedInput: 0, output: 7 } } as UsageEntry;
    await l.record([more]);
    expect(await recorded()).toBe(false);
    await l.recordRun(events, RUN);
    expect(await recorded()).toBe(true);
    expect((await l.entries())[0]!.tokens).toEqual(held!.tokens);
    // A month that was moved away, or a part of it.
    const month = join(dir, "usage", "2026-12.jsonl");
    const lines = (await readFile(month, "utf8")).split("\n");
    await writeFile(month, lines[0] + "\n");
    expect(await recorded()).toBe(false);
    await rm(month);
    expect(await recorded()).toBe(false);
    await l.recordRun(events, RUN);
    expect(await recorded()).toBe(true);

    await appendFile(file, '{"v":1,"run');
    expect(await recorded()).toBe(true);
    await appendFile(file, "\n");
    await expect(l.receipts()).rejects.toMatchObject({ code: "USAGE_INVALID", details: { line: expect.any(Number) } });
  });

  it("sums a window by its first and last instant, across months, by group", async () => {
    const { dir, ledger: l } = await ledger();
    const at = (id: string, when: string, more: Partial<UsageEntry> = {}) => entry({ id, at: when, ...more });
    await l.record([
      at(`${RUN}#1`, "2026-11-30T23:59:59.999Z"),
      at(`${RUN}#2`, "2026-12-01T00:00:00.000Z", {
        agentId: "codex",
        cost: { state: "unknown", reason: "not-reported" },
      }),
      at(`${RUN}#3`, "2027-01-01T00:00:00.000Z", { account: "work" }),
    ]);
    expect((await readdir(join(dir, "usage"))).filter((n) => n.endsWith(".jsonl")).sort()).toEqual([
      "2026-11.jsonl",
      "2026-12.jsonl",
      "2027-01.jsonl",
    ]);
    const december = { from: "2026-12-01T00:00:00.000Z", to: "2027-01-01T00:00:00.000Z" };
    expect((await l.entries(december)).map((e) => e.id)).toEqual([`${RUN}#2`]);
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
    await l.record([entry({ id: `${RUN}#9` })]);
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
