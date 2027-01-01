/**
 * `usage.summary` (#345) through the real transport and guard: runs are recorded as they end and
 * caught up when asked, a caller sums only the runs it may see, and what is unknown is said.
 */
import { rmSync } from "node:fs";
import { mkdtemp, readdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentSpecSchema, silentLogger, type OrreryEventInput } from "@orrery/core";
import { PROTOCOL_VERSION, UsageSummaryResultSchema, type UsageSummaryResult } from "@orrery/protocol";
import { ReadModel, startDaemon } from "@orrery/daemon";
import { UsageLedger } from "@orrery/store";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture, type Fixture } from "./fixture.js";

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "usage-ledger"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function place() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-usage-summary-"));
  closers.push(() => rm(dir, { recursive: true, force: true }));
  const fixture = emptyFixture();
  for (const [id, driver] of [
    ["claude", "claude-agent-sdk"],
    ["codex", "codex-app-server"],
    ["idle", "acp"],
  ] as const)
    fixture.orchestrator.agents.addAgent(
      AgentSpecSchema.parse({ id, type: "acp", hostId: "local", command: "agent", driver }),
    );
  return { dir, fixture };
}

async function serve(
  dir: string,
  { orchestrator, clock }: Fixture,
  options: { off?: boolean; readOnly?: boolean } = {},
) {
  const credentials = new CredentialStore();
  const token = async (workflows: "*" | string[], permissions: ("runs.read" | "agents.read")[]) =>
    (await credentials.issue({ principal: "p", permissions, scope: { workflows, runs: "all" } })).token;
  const tokens = {
    reader: await token("*", ["runs.read"]),
    build: await token(["build"], ["runs.read"]),
    none: await token("*", ["agents.read"]),
  };
  const ledger = new UsageLedger(dir, { clock });
  const daemon = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    reads: new ReadModel({ orchestrator }),
    source: orchestrator,
    ...(options.off
      ? {}
      : { usageSource: { orchestrator, ledger, logger: silentLogger, readOnly: options.readOnly === true } }),
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orchestrator) },
  });
  let closed: Promise<void> | undefined;
  const close = () => (closed ??= daemon.close());
  closers.push(close);
  const call = async (who: keyof typeof tokens, method: string, params: unknown = {}) => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${tokens[who]}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as { result?: Record<string, unknown>; error?: { code: string } };
  };
  const summary = async (params: unknown = {}, who: keyof typeof tokens = "reader"): Promise<UsageSummaryResult> => {
    const answer = await call(who, "usage.summary", params);
    expect(answer.error).toBeUndefined();
    return UsageSummaryResultSchema.parse(answer.result);
  };
  return { call, summary, ledger, close };
}

/** One run of one agent turn, which reports `input` tokens and, for `usd`, a cost. */
async function run(
  { stores, clock }: Fixture,
  runId: string,
  more: { workflowId?: string; agentId?: string; input?: number; usd?: number; end?: boolean },
) {
  const { workflowId = "build", agentId = "claude", input, usd, end = true } = more;
  const append = (e: Pick<OrreryEventInput, "type" | "payload">) =>
    stores.events.append({ ...e, runId } as OrreryEventInput);
  const at = { stepRunId: "s", sessionId: "a" };
  await append({
    type: "run.created",
    payload: { workflowId, workflowVersion: "1", workspace: { hostId: "local", cwd: "/w" }, vars: {} },
  });
  await append({ type: "step.scheduled", payload: { stepRunId: "s", nodeId: "code", nodeType: "agent", attempt: 1 } });
  await append({ type: "agent.session.opened", payload: { ...at, agentId, hostId: "local", cwd: "/w" } });
  await append({ type: "agent.turn.started", payload: { ...at, promptHash: "h", promptPreview: "p", followUp: 0 } });
  const report = (tokens: number | undefined, amount: number | undefined) =>
    append({
      type: "agent.update",
      payload: {
        ...at,
        update: {
          kind: "usage_update",
          ...(tokens === undefined ? {} : { tokens: { input: tokens, cachedInput: 0, output: 1 } }),
          ...(amount === undefined ? {} : { cost: { amount, currency: "USD" } }),
        },
      },
    });
  if (input !== undefined || usd !== undefined) await report(input, usd);
  const finish = async () => {
    await append({ type: "run.completed", payload: { outcome: "success" } });
    clock.advance(1000);
  };
  if (end) await finish();
  return { report, finish };
}

describe("usage.summary", () => {
  it("catches up on runs from before it listened, and on one still going, and counts none twice", async () => {
    const { dir, fixture } = await place();
    await run(fixture, "run-1", { input: 100, usd: 0.5 });
    const going = await run(fixture, "run-2", { agentId: "codex", input: 10, end: false });
    const { summary, ledger } = await serve(dir, fixture);

    const first = await summary({ by: "agent" });
    expect(first.total).toMatchObject({ turns: 2, tokens: { input: 110, reported: 2, unknown: 0 } });
    expect(first.total.cost).toEqual({
      actual: [],
      estimated: [{ currency: "USD", amount: 0.5 }],
      actualTurns: 0,
      estimatedTurns: 1,
      carried: 0,
      unknown: 1,
    });
    expect(first.groups.map((g) => [g.key, g.turns, g.tokens.input])).toEqual([
      ["claude", 1, 100],
      ["codex", 1, 10],
    ]);
    expect(first.missingRuns).toBe(0);
    // Only the agents that ran, each with what its own route can say.
    expect(first.sources).toEqual([
      expect.objectContaining({ agentId: "claude", tokens: "reported", cost: "estimated", balance: "unavailable" }),
      expect.objectContaining({ agentId: "codex", tokens: "reported", cost: "unavailable", quota: "reported" }),
    ]);

    await going.report(30, undefined);
    expect((await summary()).total).toMatchObject({ turns: 2, tokens: { input: 130 } });
    await going.finish();
    expect((await summary()).total).toMatchObject({ turns: 2, tokens: { input: 130 } });
    const [entry] = (await ledger.entries()).filter((e) => e.runId === "run-2");
    expect(await ledger.history(entry!)).toHaveLength(2);
  });

  it("records a run as it ends, without being asked, and has done so when the daemon closes", async () => {
    const { dir, fixture } = await place();
    const { ledger, close } = await serve(dir, fixture);
    await run(fixture, "run-1", { input: 100 });
    await close();
    expect((await ledger.entries()).map((e) => e.runId)).toEqual(["run-1"]);
  });

  it("sums only the runs a restricted caller may see, and refuses one that may read none", async () => {
    const { dir, fixture } = await place();
    await run(fixture, "run-1", { input: 100 });
    await run(fixture, "run-2", { workflowId: "secret", agentId: "codex", input: 7 });
    const { summary, call } = await serve(dir, fixture);
    expect((await summary({ by: "workflow" })).groups.map((g) => g.key)).toEqual(["build", "secret"]);
    const seen = await summary({ by: "workflow" }, "build");
    expect(seen).toMatchObject({ total: { turns: 1, tokens: { input: 100 } }, groups: [{ key: "build" }] });
    expect(JSON.stringify(seen)).not.toMatch(/secret|codex/);
    expect((await call("none", "usage.summary")).error?.code).toBe("AUTH_FORBIDDEN");
  });

  it("does not take a run for recorded whose prefix was written after it had ended", async () => {
    const { dir, fixture } = await place();
    const { stores, clock } = fixture;
    const going = await run(fixture, "run-1", { input: 10, end: false });
    // A summary read this much and stalled. The run went on and ended, and whoever should record that failed.
    const prefix = await stores.events.readRange("run-1");
    await going.report(70, 0.5);
    await going.finish();
    await new UsageLedger(dir, { clock }).recordRun({ readRange: async () => prefix }, "run-1");

    const reader = await serve(dir, fixture, { readOnly: true });
    expect(await reader.summary()).toMatchObject({ total: { tokens: { input: 10 } }, missingRuns: 1 });
    await reader.close();
    const { summary, close } = await serve(dir, fixture);
    expect(await summary()).toMatchObject({ total: { turns: 1, tokens: { input: 70 } }, missingRuns: 0 });
    await close();
    const after = await serve(dir, fixture, { readOnly: true });
    expect(await after.summary()).toMatchObject({ total: { tokens: { input: 70 } }, missingRuns: 0 });
  });

  it("takes nothing recorded from another log for a run's own, and shows it to no caller limited to some", async () => {
    const { dir, fixture } = await place();
    await run(fixture, "run-1", { workflowId: "secret", agentId: "codex", input: 7 });
    const before = await serve(dir, fixture);
    expect(await before.summary()).toMatchObject({ total: { turns: 1 }, missingRuns: 0 });
    await before.close();

    // The same run id with another log, of a workflow that `build` may read: no turn yet, then as many as before.
    const replaced = emptyFixture();
    for (const agent of fixture.orchestrator.agents.listAgents()) replaced.orchestrator.agents.addAgent(agent);
    await run(replaced, "run-2", { input: 100 });
    const payload = { workflowId: "build", workflowVersion: "1", workspace: { hostId: "local", cwd: "/w" }, vars: {} };
    await replaced.stores.events.append({ type: "run.created", runId: "run-1", payload });
    const told = async () => {
      for (const readOnly of [false, true]) {
        const { summary, close } = await serve(dir, replaced, { readOnly });
        const seen = await summary({ by: "workflow" }, "build");
        expect(seen).toMatchObject({ total: { turns: 1, tokens: { input: 100 } }, missingRuns: 1 });
        expect(JSON.stringify(seen)).not.toMatch(/secret|codex/);
        // Who may see every run still sees what the old one used.
        expect(await summary()).toMatchObject({ total: { turns: 2, tokens: { input: 107 } }, missingRuns: 1 });
        await close();
      }
    };
    await told();
    const at = { stepRunId: "s", sessionId: "b" };
    for (const [type, more] of [
      ["step.scheduled", { stepRunId: "s", nodeId: "code", nodeType: "agent", attempt: 1 }],
      ["agent.session.opened", { ...at, agentId: "claude", hostId: "local", cwd: "/w" }],
      ["agent.turn.started", { ...at, promptHash: "h", promptPreview: "p", followUp: 0 }],
      ["run.completed", { outcome: "success" }],
    ] as const)
      await replaced.stores.events.append({ type, runId: "run-1", payload: more } as OrreryEventInput);
    await told();
  });

  it("finishes a run whose recording was cut short between two months, and says it is missing until then", async () => {
    const { dir, fixture } = await place();
    const { stores, clock } = fixture;
    const { finish } = await run(fixture, "run-1", { input: 10, end: false });
    clock.advance(40 * 24 * 3600 * 1000);
    const at = { stepRunId: "s", sessionId: "a" };
    await stores.events.append({
      type: "agent.turn.started",
      runId: "run-1",
      payload: { ...at, promptHash: "h", promptPreview: "p", followUp: 1 },
    });
    await finish();
    // The writer loses the ledger when it comes to the second month.
    const lock = join(dir, "usage", "record.lock");
    let asked = 0;
    const losing = Object.create(clock) as typeof clock;
    losing.isoNow = () => {
      if (++asked === 2) rmSync(lock, { recursive: true });
      return clock.isoNow();
    };
    const cut = new UsageLedger(dir, { clock: losing });
    await expect(cut.recordRun(stores.events, "run-1")).rejects.toMatchObject({ code: "STORE_LOCK_LOST" });

    const reader = await serve(dir, fixture, { readOnly: true });
    expect(await reader.summary()).toMatchObject({ total: { turns: 1 }, missingRuns: 1 });
    await reader.close();
    const { summary, close } = await serve(dir, fixture);
    expect(await summary()).toMatchObject({ total: { turns: 2, tokens: { unknown: 1 } }, missingRuns: 0 });
    await close();
    const after = await serve(dir, fixture, { readOnly: true });
    expect(await after.summary()).toMatchObject({ total: { turns: 2 }, missingRuns: 0 });
  });

  it("takes a window's start and leaves out its end", async () => {
    const { dir, fixture } = await place();
    const from = fixture.clock.isoNow();
    await run(fixture, "run-1", { input: 1 });
    const middle = fixture.clock.isoNow();
    await run(fixture, "run-2", { input: 10 });
    const { summary, call } = await serve(dir, fixture);
    expect((await summary({ from, to: middle })).total.tokens.input).toBe(1);
    expect((await summary({ from: middle })).total.tokens.input).toBe(10);
    expect((await call("reader", "usage.summary", { from: middle, to: from })).error).toBeDefined();
  });

  it("writes nothing on a read-only daemon, and says a run may be missing", async () => {
    const { dir, fixture } = await place();
    await run(fixture, "run-1", { input: 100 });
    const { summary } = await serve(dir, fixture, { readOnly: true });
    expect(await summary()).toMatchObject({ total: { turns: 0 }, missingRuns: 1 });
    expect(await readdir(dir)).toEqual([]);
  });

  it("is listed only with a ledger", async () => {
    const { dir, fixture } = await place();
    const methods = async (off: boolean) => {
      const { call } = await serve(dir, fixture, { off });
      return (await call("reader", "hello", { client: "test", protocol: PROTOCOL_VERSION })).result!.methods;
    };
    expect(await methods(false)).toContain("usage.summary");
    expect(await methods(true)).not.toContain("usage.summary");
  });
});
