/**
 * #1937: the observe hook dispatcher over the hook journal. Matching, lanes, limits, the launch
 * checks, the one way a command hook's answer is read (`requireAcceptedCompletion`, which nothing
 * passes until #2073), crash recovery with at most one redelivery, redaction, and nothing at all
 * with the flag off. Every wait is a deterministic injection point: a held runner, a manual
 * scheduler, a fake clock, a journal whose writes can be cut as a power cut would.
 */
import { createHash } from "node:crypto";
import { chmod, mkdir, mkdtemp, readFile, readdir, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  hookCompletionAccepted,
  hookContainment,
  hookProcessSlots,
  type HookCommandRequest,
  type HookCommandResult,
} from "@orrery/agents";
import {
  checkDeliverableHookEnvelope,
  FakeClock,
  hookCommandVariables,
  HookDefinitionSchema,
  hookRef,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type DeclaredHook,
  type HookOrigin,
  type OrreryEvent,
} from "@orrery/core";
import {
  InMemoryEventStore,
  InMemoryHookJournal,
  memoryStores,
  openHookJournal,
  type HookJournal,
  type HookTrustCheck,
} from "@orrery/store";
import {
  buildHookEnvelope,
  builtinExecutors,
  hookDeliveryId,
  hookGlobMatches,
  hookMatches,
  HookDispatcher,
  judgeHookCommandResult,
  LifecycleBus,
  LocalWorkspaceProvider,
  Orchestrator,
  replayLifecycle,
  type HookDispatcherOptions,
  type HookDispatchProblem,
  type HookEventScope,
  type LifecycleDelivery,
  type RawLifecycleEvent,
  hookRanEvent,
  type HookRan,
} from "../src/index.js";
import { created, RUN, runLog, scheduled, STEP } from "./lifecycle-fixtures.js";

const CANARY = "canary-7f3e-not-for-hooks";
const DAEMON = { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.129" };

let base: string;
let storeDir: string;
let configDir: string;
let program: string;
let pinned: string;
const dirs: string[] = [];

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-dispatch-")));
  dirs.push(base);
  storeDir = join(base, "store");
  configDir = join(base, "config");
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await mkdir(join(base, "workspace"), { recursive: true });
  program = join(configDir, "hooks", "notify.sh");
  await writeFile(program, "#!/bin/sh\ncat > /dev/null\n");
  pinned = join(base, "pinned-notify");
  await writeFile(pinned, "#!/bin/sh\ncat > /dev/null\n");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

const sha = (bytes: string) => `sha256:${createHash("sha256").update(bytes).digest("hex")}`;

function hook(id: string, definition: Record<string, unknown>, origin: HookOrigin = { scope: "daemon" }): DeclaredHook {
  const parsed = HookDefinitionSchema.parse({
    id,
    command: { program: "${ORRERY_HOOKS_DIR}/notify.sh" },
    ...definition,
  });
  return {
    origin,
    sourceId: origin.scope === "daemon" ? "daemon" : "x",
    ref: hookRef(origin, id),
    definition: parsed,
  };
}

/** A run log of the events the tests deliver, with `CANARY` in text a run wrote. */
function log(runId = RUN): OrreryEvent[] {
  return runLog(
    [
      created,
      { type: "run.started", payload: {} },
      scheduled("build"),
      { type: "step.started", payload: { stepRunId: STEP, inputArtifactIds: [] } },
      { type: "step.waiting", payload: { stepRunId: STEP, on: "human", detail: `token ${CANARY} here` } },
      { type: "step.completed", payload: { stepRunId: STEP, result: { artifactIds: [], data: {} } } },
      { type: "run.completed", payload: { outcome: "success" } },
    ],
    runId,
  );
}

const redaction = {
  redactSecrets: <T>(value: T): T => (typeof value === "string" ? value.replaceAll(CANARY, "[REDACTED]") : value) as T,
};

function runContext(event: RawLifecycleEvent): HookEventScope["run"] {
  const ids = event as { runId?: string; stepRunId?: string };
  if (ids.runId === undefined) return undefined;
  return {
    run: { id: ids.runId, rootRunId: ids.runId, workflowId: "ai-sdlc", workflowVersion: "3" },
    ...(ids.stepRunId !== undefined
      ? {
          step: {
            id: ids.stepRunId,
            nodeId: "build",
            nodeType: "agent",
            attempt: 1,
            agentId: "claude",
            hostId: "local",
          },
        }
      : {}),
    secrets: redaction,
  };
}

type Result = HookCommandResult;
const observed = (extra: Partial<Result> = {}): Result => ({
  outcome: "ok",
  decision: "continue",
  exitCode: 0,
  signal: null,
  completion: "observed",
  stderr: "",
  scratchRemoved: true,
  durationMs: 5,
  ...extra,
});
const notStarted = (failure: NonNullable<Result["failure"]>): Result => ({
  outcome: "failed",
  decision: "continue",
  exitCode: null,
  signal: null,
  completion: "not-started",
  stderr: "",
  scratchRemoved: true,
  durationMs: 0,
  failure,
  message: `could not start: ${CANARY}`,
});

/** A runner that answers from `answer`, or holds each call until released. */
function runner(answer: (request: HookCommandRequest, n: number) => Result | Promise<Result> = () => observed()) {
  const calls: HookCommandRequest[] = [];
  const held: { request: HookCommandRequest; release: (result: Result) => void }[] = [];
  return {
    calls,
    held,
    run: async (request: HookCommandRequest): Promise<Result> => {
      calls.push(request);
      return answer(request, calls.length);
    },
    hold: (request: HookCommandRequest): Promise<Result> =>
      new Promise<Result>((release) => {
        calls.push(request);
        held.push({ request, release });
      }),
  };
}

/** A scheduler the test advances by hand. */
function scheduler(clock: FakeClock) {
  const timers: { at: number; wake: () => void }[] = [];
  return {
    timers,
    schedule: (ms: number, wake: () => void) => {
      const timer = { at: clock.now() + ms, wake };
      timers.push(timer);
      return () => {
        const i = timers.indexOf(timer);
        if (i >= 0) timers.splice(i, 1);
      };
    },
    /** Move the clock to the next timer and fire it. */
    next: () => {
      timers.sort((a, b) => a.at - b.at);
      const timer = timers.shift();
      if (!timer) return false;
      clock.advance(Math.max(0, timer.at - clock.now()));
      timer.wake();
      return true;
    },
  };
}

/** A journal whose writes fail once `cut` is set, as after a power cut. */
function cuttable(journal: HookJournal) {
  const state = { cut: false, cutOn: undefined as undefined | "open" | "start" | "settle" | "retry" };
  const guard = (op: "open" | "start" | "settle" | "retry") => {
    if (state.cutOn === op) state.cut = true;
    if (state.cut) throw new Error(`power cut before ${op}: ${CANARY}`);
  };
  const wrapped: HookJournal = {
    open: async (...args) => (guard("open"), journal.open(...args)),
    start: async (...args) => (guard("start"), journal.start(...args)),
    retry: async (...args) => (guard("retry"), journal.retry(...args)),
    settle: async (...args) => (guard("settle"), journal.settle(...args)),
    reopen: (...args) => journal.reopen(...args),
    read: (id) => journal.read(id),
    deliveries: (id) => journal.deliveries(id),
    list: () => journal.list(),
  };
  return { journal: wrapped, state };
}

const trustAll =
  (untrusted: Record<string, HookTrustCheck & { trusted: false }> = {}) =>
  async (h: DeclaredHook): Promise<HookTrustCheck> =>
    untrusted[h.ref] ?? {
      trusted: true,
      ref: h.ref,
      trustHash: sha("t"),
      program: pinned,
      programDigest: sha("p"),
    };

interface Harness {
  dispatcher: HookDispatcher;
  journal: HookJournal;
  problems: HookDispatchProblem[];
  deliveries: LifecycleDelivery[];
  events: InMemoryEventStore;
}

async function harness(
  hooks: DeclaredHook[],
  options: Partial<HookDispatcherOptions> & { events?: InMemoryEventStore; queuePerHook?: number } = {},
): Promise<Harness> {
  const events = options.events ?? new InMemoryEventStore();
  if (!options.events) for (const { id: _id, seq: _seq, at: _at, ...record } of log()) await events.append(record);
  const problems: HookDispatchProblem[] = [];
  const journal = options.journal ?? openHookJournal(storeDir);
  const dispatcher = new HookDispatcher({
    journal,
    trust: { check: trustAll() },
    scope: async (event) => ({
      hooks,
      variables: hookCommandVariables(configDir, "posix"),
      run: runContext(event),
      ...(options.queuePerHook !== undefined ? { queuePerHook: options.queuePerHook } : {}),
    }),
    writableRoots: async () => [{ source: "workspace.root", path: join(base, "workspace") }],
    replay: (l) => replayLifecycle({ events }, l),
    daemon: DAEMON,
    workspaceRoot: join(base, "workspace"),
    bootId: "boot-1",
    slots: hookProcessSlots(4),
    problem: (problem) => problems.push(problem),
    ...options,
  });
  const deliveries = await replayLifecycle({ events }, { source: "run", key: RUN });
  return { dispatcher, journal, problems, deliveries, events };
}

const named = (deliveries: readonly LifecycleDelivery[], name: string) =>
  deliveries.filter((d) => d.event.name === name);

async function storeBytes(): Promise<string> {
  const dir = join(storeDir, "hook-journal");
  const names = await readdir(dir).catch(() => [] as string[]);
  return (await Promise.all(names.filter((n) => n.endsWith(".jsonl")).map((n) => readFile(join(dir, n), "utf8")))).join(
    "",
  );
}

describe("with the flag off (#1937)", () => {
  it("refuses to construct a dispatcher, so nothing is matched, journaled or run", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const run = runner();
    await expect(harness([hook("notify", { event: "run.started" })], { runner: run.run })).rejects.toThrow(
      expect.objectContaining({ code: "NOT_SUPPORTED" }),
    );
    expect(run.calls).toEqual([]);
    await expect(readdir(storeDir)).rejects.toThrow();
  });
});

describe("a command hook's answer is taken only through requireAcceptedCompletion (#1937)", () => {
  it("judges every completion: only a verified end, or a Job Object's, succeeds", () => {
    expect(judgeHookCommandResult(observed())).toEqual({
      state: "failed",
      reason: "completion-unverified",
      retry: false,
    });
    expect(judgeHookCommandResult(observed({ completion: "unknown", outcome: "timeout", failure: "timeout" }))).toEqual(
      {
        state: "failed",
        reason: "completion-unverified",
        retry: false,
      },
    );
    expect(judgeHookCommandResult(notStarted("spawn"))).toEqual({ state: "failed", reason: "spawn", retry: true });
    expect(judgeHookCommandResult(notStarted("refused"))).toEqual({ state: "failed", reason: "refused", retry: false });
    expect(judgeHookCommandResult(observed({ completion: "verified" }))).toEqual({ state: "succeeded" });
    expect(judgeHookCommandResult(observed({ assurance: "job" }))).toEqual({ state: "succeeded" });
  });

  it("counts a Windows answer, and records its end as job-scoped, never verified (#2073)", async () => {
    const ran: HookRan[] = [];
    const run = runner(() => observed({ containment: "job-object", assurance: "job" }));
    const { dispatcher, journal, deliveries } = await harness([hook("notify", { event: "run.started" })], {
      runner: run.run,
      ran: (final) => void ran.push(final),
    });
    await dispatcher.accept(named(deliveries, "run.started")[0]!);
    await dispatcher.settled();
    const [delivery] = await journal.deliveries((await journal.list())[0]!);
    expect(delivery).toMatchObject({ state: "succeeded", outcome: { completion: "observed", assurance: "job" } });
    expect(hookRanEvent(ran[0]!)?.payload).toMatchObject({
      outcome: "ok",
      completion: "observed",
      assurance: "job",
    });
  });

  it("records a started command delivery as failed: completion-unverified, never succeeded, never retried", async () => {
    const run = runner();
    const { dispatcher, journal, deliveries } = await harness([hook("notify", { event: "run.started" })], {
      runner: run.run,
    });
    for (const delivery of deliveries) await dispatcher.accept(delivery);
    await dispatcher.settled();
    expect(run.calls).toHaveLength(1);
    const [delivery] = await journal.deliveries((await journal.list())[0]!);
    expect(delivery).toMatchObject({
      state: "failed",
      reason: "completion-unverified",
      attempts: 1,
      outcome: { completion: "observed", exitCode: 0 },
    });
    expect((await storeBytes()).includes('"succeeded"')).toBe(false);
  });

  it("sends only the envelope builder's bytes: redacted, deliverable, for this hook and delivery", async () => {
    const run = runner();
    const notify = hook("notify", { event: "step.waiting" });
    const { dispatcher, deliveries } = await harness([notify], { runner: run.run });
    for (const delivery of deliveries) await dispatcher.accept(delivery);
    await dispatcher.settled();
    const [request] = run.calls;
    const waiting = named(deliveries, "step.waiting")[0]!;
    const deliveryId = hookDeliveryId(notify.ref, { source: "run", key: RUN, seq: waiting.cursor.seq, index: 0 });
    const expected = buildHookEnvelope(waiting.event, {
      hook: { id: "notify" },
      delivery: { id: deliveryId, redelivery: false },
      daemon: DAEMON,
      workspaceRoot: join(base, "workspace"),
      run: runContext(waiting.event),
    });
    expect(expected.ok).toBe(true);
    expect(request!.envelope).toEqual(expected.ok ? expected.bytes : undefined);
    expect(checkDeliverableHookEnvelope(request!.envelope).ok).toBe(true);
    expect(Buffer.from(request!.envelope).toString("utf8")).not.toContain(CANARY);
    expect(request).toMatchObject({ hookId: "notify", event: "step.waiting", deliveryId, timeoutSeconds: 30 });
    // Only the trust store's pinned copy, with the digest it was trusted with.
    expect(request!.program).toEqual({ path: pinned, digest: sha("p") });
  });
});

describe("skips, with their reasons (#1937)", () => {
  it("records an untrusted, a disabled and an http hook as skipped and runs none of them", async () => {
    const run = runner();
    const untrusted = hook("untrusted", { event: "run.started" });
    const edited = hook("edited", { event: "run.started" });
    const disabled = hook("disabled", { event: "run.started", enabled: false });
    const http = hook("http", { event: "run.started", command: undefined, http: { url: "https://h.example.com/x" } });
    const { dispatcher, journal, deliveries } = await harness([untrusted, edited, disabled, http], {
      runner: run.run,
      trust: {
        check: trustAll({
          [untrusted.ref]: { trusted: false, ref: untrusted.ref, reason: "untrusted" },
          [edited.ref]: { trusted: false, ref: edited.ref, reason: "program-changed" },
        }),
      },
    });
    for (const delivery of deliveries) await dispatcher.accept(delivery);
    await dispatcher.settled();
    expect(run.calls).toEqual([]);
    const states = (await journal.deliveries((await journal.list())[0]!)).map((d) => [d.hook.id, d.state, d.reason]);
    expect(states).toEqual([
      ["untrusted", "skipped", "untrusted"],
      ["edited", "skipped", "program-changed"],
      ["disabled", "skipped", "disabled"],
      ["http", "skipped", "handler-unavailable"],
    ]);
  });

  it("rechecks every writable root at launch, a directory a session added since included", async () => {
    const run = runner();
    let roots = [{ source: "workspace.root", path: join(base, "workspace") }];
    const { dispatcher, journal, deliveries } = await harness(
      [hook("notify", { event: ["run.started", "step.started"] })],
      {
        runner: run.run,
        writableRoots: async () => roots,
      },
    );
    await dispatcher.accept(named(deliveries, "run.started")[0]!);
    await dispatcher.settled();
    expect(run.calls).toHaveLength(1);
    // A session adds the hooks directory: the next launch is refused.
    roots = [...roots, { source: "additionalDirectories[0]", path: join(configDir, "hooks") }];
    await dispatcher.accept(named(deliveries, "step.started")[0]!);
    await dispatcher.settled();
    expect(run.calls).toHaveLength(1);
    const last = (await journal.deliveries((await journal.list())[0]!)).at(-1);
    expect(last).toMatchObject({ state: "skipped", reason: "program-in-writable-root", attempts: 0 });
  });

  it("asks the trust store at launch, so a revocation after the delivery opened is honoured", async () => {
    const run = runner();
    const notify = hook("notify", { event: "run.started" });
    let revoked = false;
    const { dispatcher, journal, deliveries } = await harness([notify], {
      runner: run.run,
      trust: {
        check: async (h) => (revoked ? { trusted: false, ref: h.ref, reason: "untrusted" } : trustAll()(h)),
      },
      scope: async (event) => {
        revoked = true; // revoked between the open (first scope) and the launch (trust check)
        return { hooks: [notify], variables: hookCommandVariables(configDir, "posix"), run: runContext(event) };
      },
    });
    await dispatcher.accept(named(deliveries, "run.started")[0]!);
    await dispatcher.settled();
    expect(run.calls).toEqual([]);
    expect((await journal.deliveries((await journal.list())[0]!))[0]).toMatchObject({
      state: "skipped",
      reason: "untrusted",
    });
  });
});

describe("matching (#1937)", () => {
  it("globs with * only, literally otherwise", () => {
    expect(hookGlobMatches("report.*", "report.md")).toBe(true);
    expect(hookGlobMatches("report.*", "reportXmd")).toBe(false);
    expect(hookGlobMatches("*psql*", "/usr/bin/psql -h prod")).toBe(true);
    expect(hookGlobMatches("a*b*c", "abc")).toBe(true);
    expect(hookGlobMatches("a*b*c", "acb")).toBe(false);
    expect(hookGlobMatches("ab*ba", "aba")).toBe(false);
    expect(hookGlobMatches("*", "")).toBe(true);
  });

  it("matches context and payload fields, and a node's hook only on its own node", async () => {
    const { deliveries } = await harness([]);
    const waiting = named(deliveries, "step.waiting")[0]!;
    const context = runContext(waiting.event);
    expect(hookMatches(hook("a", { event: "step.waiting", match: { node: "bu*" } }), waiting.event, context)).toBe(
      true,
    );
    expect(hookMatches(hook("b", { event: "step.waiting", match: { node: ["x", "y"] } }), waiting.event, context)).toBe(
      false,
    );
    expect(
      hookMatches(
        hook("c", { event: "step.waiting" }, { scope: "node", workflowId: "ai-sdlc", nodeId: "build" }),
        waiting.event,
        context,
      ),
    ).toBe(true);
    expect(
      hookMatches(
        hook("d", { event: "step.waiting" }, { scope: "node", workflowId: "ai-sdlc", nodeId: "review" }),
        waiting.event,
        context,
      ),
    ).toBe(false);
    expect(
      hookMatches(
        hook("e", { event: "step.waiting" }, { scope: "workflow", workflowId: "other" }),
        waiting.event,
        context,
      ),
    ).toBe(false);
    const finished = named(deliveries, "run.finished")[0]!;
    expect(
      hookMatches(
        hook("f", { event: "run.finished", match: { outcome: "success" } }),
        finished.event,
        runContext(finished.event),
      ),
    ).toBe(true);
    expect(
      hookMatches(
        hook("g", { event: "run.finished", match: { outcome: "failure" } }),
        finished.event,
        runContext(finished.event),
      ),
    ).toBe(false);
  });

  it("gives a delivery one id however often its event is seen", () => {
    const cursor = { source: "run" as const, key: RUN, seq: 3, index: 0 };
    expect(hookDeliveryId("daemon/a", cursor)).toMatch(/^hd_[0-9A-HJKMNP-TV-Z]{26}$/);
    expect(hookDeliveryId("daemon/a", { ...cursor })).toBe(hookDeliveryId("daemon/a", cursor));
    expect(hookDeliveryId("daemon/b", cursor)).not.toBe(hookDeliveryId("daemon/a", cursor));
    expect(hookDeliveryId("daemon/a", { ...cursor, index: 1 })).not.toBe(hookDeliveryId("daemon/a", cursor));
  });
});

describe("lanes, attempts and limits (#1937)", () => {
  it("runs one hook's deliveries for one run serially and in log order, and other hooks alongside", async () => {
    const run = runner();
    const slow = hook("slow", { event: ["run.started", "step.started"] });
    const fast = hook("fast", { event: ["run.started", "step.started"] });
    const { dispatcher, deliveries } = await harness([slow, fast], {
      runner: (request) => (request.hookId === "slow" ? run.hold(request) : run.run(request)),
    });
    for (const delivery of deliveries) await dispatcher.accept(delivery);
    // The slow hook's first delivery holds its lane; the fast hook has run both of its own.
    await vi.waitUntil(() => run.calls.filter((c) => c.hookId === "fast").length === 2);
    expect(run.calls.filter((c) => c.hookId === "slow").map((c) => c.event)).toEqual(["run.started"]);
    run.held[0]!.release(observed());
    await vi.waitUntil(() => run.held.length === 2);
    expect(run.calls.filter((c) => c.hookId === "slow").map((c) => c.event)).toEqual(["run.started", "step.started"]);
    run.held[1]!.release(observed());
    await dispatcher.settled();
  });

  it("retries a launch that did not start with backoff, five attempts at most, later ones as redeliveries", async () => {
    const clock = new FakeClock(Date.UTC(2026, 11, 10, 21));
    const timers = scheduler(clock);
    const run = runner(() => notStarted("spawn"));
    const { dispatcher, journal, deliveries } = await harness([hook("notify", { event: "run.started" })], {
      runner: run.run,
      clock,
      schedule: timers.schedule,
    });
    await dispatcher.accept(named(deliveries, "run.started")[0]!);
    for (;;) {
      await dispatcher.settled();
      if (!timers.next()) break;
    }
    expect(run.calls).toHaveLength(5);
    const redelivery = run.calls.map((c) => JSON.parse(Buffer.from(c.envelope).toString("utf8")).redelivery);
    expect(redelivery).toEqual([false, true, true, true, true]);
    expect(new Set(run.calls.map((c) => c.deliveryId)).size).toBe(1);
    const [delivery] = await journal.deliveries((await journal.list())[0]!);
    expect(delivery).toMatchObject({ state: "failed", reason: "spawn", attempts: 5 });
    const retried = (await journal.read((await journal.list())[0]!)).filter((r) => r.type === "hook.delivery.retried");
    expect(retried.map((r) => (r as { notBefore: string }).notBefore)).toEqual([
      "2026-12-10T21:00:01.000Z",
      "2026-12-10T21:00:05.000Z",
      "2026-12-10T21:00:21.000Z",
      "2026-12-10T21:01:21.000Z",
    ]);
  });

  it("records every delivery past queuePerHook as skipped: backlog, raises attention once, and drops none", async () => {
    const run = runner();
    const attention: unknown[] = [];
    const notify = hook("notify", {
      event: ["run.started", "step.started", "step.waiting", "step.finished", "run.finished"],
    });
    const { dispatcher, journal, deliveries } = await harness([notify], {
      runner: (request) => run.hold(request),
      queuePerHook: 2,
      attention: (item) => attention.push(item),
    });
    for (const delivery of deliveries) await dispatcher.accept(delivery);
    const journalId = (await journal.list())[0]!;
    const all = await journal.deliveries(journalId);
    expect(all.map((d) => [d.event, d.state, d.reason])).toEqual([
      ["run.started", "running", undefined],
      ["step.started", "pending", undefined],
      ["step.waiting", "skipped", "backlog"],
      ["step.finished", "skipped", "backlog"],
      ["run.finished", "skipped", "backlog"],
    ]);
    expect(attention).toEqual([{ hookRef: notify.ref, queuePerHook: 2 }]);
    run.held[0]!.release(observed());
    await vi.waitUntil(() => run.held.length === 2);
    run.held[1]!.release(observed());
    await dispatcher.settled();
    expect((await journal.deliveries(journalId)).every((d) => ["failed", "skipped"].includes(d.state))).toBe(true);
  });
});

describe("crash recovery: one final state, at most one redelivery (#1937)", () => {
  async function crashAt(point: "start" | "during" | "settle" | "after") {
    const notify = hook("notify", { event: "run.started" });
    const real = openHookJournal(storeDir);
    const cut = cuttable(real);
    const first = runner();
    const a = await harness([notify], {
      journal: cut.journal,
      runner: (request) => first.hold(request),
      ...(point === "start" ? {} : {}),
    });
    if (point === "start") cut.state.cutOn = "start";
    if (point === "settle") cut.state.cutOn = "settle";
    await a.dispatcher.accept(named(a.deliveries, "run.started")[0]!);
    if (point !== "start") {
      await vi.waitUntil(() => first.held.length === 1);
      // The daemon dies while the hook runs: nothing it does afterwards reaches the disk.
      if (point === "during") cut.state.cut = true;
      first.held[0]!.release(observed());
    }
    await a.dispatcher.settled();
    const crashed = await real.deliveries((await real.list())[0]!);

    // A new daemon over the same store.
    const second = runner();
    const b = await harness([notify], {
      journal: openHookJournal(storeDir),
      runner: second.run,
      bootId: "boot-2",
      events: a.events,
    });
    await b.dispatcher.recover();
    await b.dispatcher.settled();
    const after = await real.deliveries((await real.list())[0]!);
    const records = await real.read((await real.list())[0]!);
    return { crashed, after, records, first: first.calls, second: second.calls };
  }

  it("before the hook ran: delivers it once, not as a redelivery", async () => {
    const { crashed, after, records, first, second } = await crashAt("start");
    expect(crashed[0]).toMatchObject({ state: "pending", attempts: 0 });
    expect(first).toEqual([]);
    expect(second).toHaveLength(1);
    expect(JSON.parse(Buffer.from(second[0]!.envelope).toString()).redelivery).toBe(false);
    expect(after).toMatchObject([{ state: "failed", reason: "completion-unverified", attempts: 1, redeliveries: 0 }]);
    expect(records.filter((r) => r.type === "hook.delivery.settled")).toHaveLength(1);
  });

  for (const point of ["during", "settle"] as const)
    it(`${point === "during" ? "during" : "after"} the hook ran, before its end was recorded: redelivers it once, same id`, async () => {
      const { crashed, after, records, first, second } = await crashAt(point);
      expect(crashed[0]).toMatchObject({ state: "running", attempts: 1 });
      expect(second).toHaveLength(1);
      expect(second[0]!.deliveryId).toBe(first[0]!.deliveryId);
      expect(JSON.parse(Buffer.from(second[0]!.envelope).toString()).redelivery).toBe(true);
      expect(after).toMatchObject([{ state: "failed", reason: "completion-unverified", attempts: 2, redeliveries: 1 }]);
      expect(records.map((r) => r.type)).toEqual([
        "hook.delivery.opened",
        "hook.delivery.started",
        "hook.delivery.retried",
        "hook.delivery.started",
        "hook.delivery.settled",
      ]);
      expect(records[2]).toMatchObject({ reason: "interrupted" });
    });

  it("after its end was recorded: runs nothing again", async () => {
    const notify = hook("notify", { event: "run.started" });
    const first = runner();
    const a = await harness([notify], { runner: first.run });
    await a.dispatcher.accept(named(a.deliveries, "run.started")[0]!);
    await a.dispatcher.settled();
    const second = runner();
    const b = await harness([notify], { runner: second.run, bootId: "boot-2", events: a.events });
    await b.dispatcher.recover({ logs: [{ source: "run", key: RUN }] });
    await b.dispatcher.settled();
    expect(first.calls).toHaveLength(1);
    expect(second.calls).toEqual([]);
    expect(await b.journal.read((await b.journal.list())[0]!)).toHaveLength(3);
  });

  it("matches after a restart what a followed log made durable while the daemon was down", async () => {
    const notify = hook("notify", { event: ["run.started", "run.finished"] });
    const first = runner();
    const a = await harness([notify], { runner: first.run });
    await a.dispatcher.accept(named(a.deliveries, "run.started")[0]!);
    await a.dispatcher.settled();
    // run.finished was durable but never reached the dispatcher before the crash.
    const second = runner();
    const b = await harness([notify], { runner: second.run, bootId: "boot-2", events: a.events });
    await b.dispatcher.recover();
    await b.dispatcher.settled();
    expect(second.calls.map((c) => c.event)).toEqual(["run.finished"]);
  });

  it("keeps a daemon record whole, so it is delivered after a restart though it has no log", async () => {
    const hello = hook("hello", { event: "daemon.started" });
    const bus = new LifecycleBus({ events: new InMemoryEventStore() });
    const cut = cuttable(openHookJournal(storeDir));
    cut.state.cutOn = "start";
    const a = await harness([hello], { journal: cut.journal, runner: runner().run });
    bus.subscribe(a.dispatcher.consumer());
    bus.publishDaemon({ type: "daemon.started", at: "2026-12-10T21:00:00.000Z" });
    await bus.settled();
    await a.dispatcher.settled();
    const second = runner();
    const b = await harness([hello], { runner: second.run, bootId: "boot-2" });
    await b.dispatcher.recover();
    await b.dispatcher.settled();
    expect(second.calls.map((c) => c.event)).toEqual(["daemon.started"]);
    expect(await b.journal.list()).toEqual(["daemon"]);
    expect((await b.journal.deliveries("daemon"))[0]).toMatchObject({
      state: "failed",
      cursor: { source: "daemon", key: "boot-1", seq: 0, index: 0 },
    });
  });
});

describe("an attempt is launched only when this dispatcher newly claimed it (#1937)", () => {
  /**
   * A synthetic journal over an in-memory one. With `replayStart` set, every start is first
   * recorded by "someone else" and then proposed again, so the dispatcher's own start is the
   * replay of an already recorded one (`fresh: false`).
   */
  function synthetic(replayStart: boolean) {
    const inner = new InMemoryHookJournal();
    const starts: { attempt: number; fresh: boolean }[] = [];
    const claimed: { records?: string } = {};
    const journal: HookJournal = {
      open: (...args) => inner.open(...args),
      reopen: (...args) => inner.reopen(...args),
      start: async (journalId, deliveryId, attempt, options) => {
        if (replayStart) {
          // Another owner claimed this attempt and is still running it.
          await inner.start(journalId, deliveryId, attempt);
          claimed.records = JSON.stringify(await inner.read(journalId));
        }
        const written = await inner.start(journalId, deliveryId, attempt, options);
        starts.push({ attempt, fresh: written.fresh });
        return written;
      },
      retry: (...args) => inner.retry(...args),
      settle: (...args) => inner.settle(...args),
      read: (id) => inner.read(id),
      deliveries: (id) => inner.deliveries(id),
      list: () => inner.list(),
    };
    return { journal, starts, claimed };
  }

  async function dispatch(replayStart: boolean) {
    const { journal, starts, claimed } = synthetic(replayStart);
    const launches = runner();
    const { dispatcher, deliveries, problems } = await harness([hook("notify", { event: "run.started" })], {
      journal,
      runner: launches.run,
    });
    await dispatcher.accept(named(deliveries, "run.started")[0]!);
    await dispatcher.settled();
    const journalId = (await journal.list())[0]!;
    return {
      launches: launches.calls,
      starts,
      problems,
      after: await journal.deliveries(journalId),
      records: await journal.read(journalId),
      claimed: claimed.records,
    };
  }

  it("launches exactly once on a fresh start", async () => {
    const { launches, starts, after } = await dispatch(false);
    expect(starts).toEqual([{ attempt: 1, fresh: true }]);
    expect(launches).toHaveLength(1);
    expect(after).toMatchObject([{ state: "failed", reason: "completion-unverified", attempts: 1 }]);
  });

  it("launches nothing on a replayed start and leaves the owner's in-flight attempt unchanged", async () => {
    const { launches, starts, after, records, claimed, problems } = await dispatch(true);
    expect(starts).toEqual([{ attempt: 1, fresh: false }]);
    expect(launches).toEqual([]);
    // Not settled by the replay: still the owner's running attempt, byte for byte as the owner left it.
    expect(after).toMatchObject([{ state: "running", attempts: 1, redeliveries: 0 }]);
    expect(after[0]!.outcome).toBeUndefined();
    expect(records.map((r) => r.type)).toEqual(["hook.delivery.opened", "hook.delivery.started"]);
    expect(JSON.stringify(records)).toBe(claimed);
    expect(problems).toEqual([]);
  });
});

describe("what is kept (#1937)", () => {
  it("keeps no secret, stdout, stderr or message in the journal or the problem reports", async () => {
    const run = runner((_, n) =>
      n === 1
        ? observed({ stderr: `leak ${CANARY}`, message: `msg ${CANARY}`, outcome: "failed", failure: "exit-code" })
        : notStarted("refused"),
    );
    const cut = cuttable(openHookJournal(storeDir));
    const { dispatcher, problems, deliveries } = await harness(
      [hook("notify", { event: ["step.waiting", "run.finished"] })],
      {
        runner: run.run,
        journal: cut.journal,
      },
    );
    for (const delivery of deliveries) await dispatcher.accept(delivery);
    await dispatcher.settled();
    cut.state.cut = true; // a failing journal's error text never reaches a report either
    await dispatcher.accept(named(deliveries, "run.started")[0]!);
    const bytes = await storeBytes();
    expect(bytes).not.toContain(CANARY);
    expect(bytes).not.toContain("leak");
    expect(bytes).toContain("completion-unverified");
    expect(JSON.stringify(problems)).not.toContain(CANARY);
    for (const call of run.calls) expect(Buffer.from(call.envelope).toString("utf8")).not.toContain(CANARY);
  });
});

describe("a hung observe hook (#1937)", () => {
  it("does not delay the run's next step: the run finishes while the hook still runs", async () => {
    const stores = memoryStores();
    const workspace = join(base, "workspace");
    const orc = new Orchestrator({
      stores,
      agents: new AgentRegistry(),
      workflows: new WorkflowRegistry().register(
        parseWorkflow(`
id: flow
name: Flow
version: "1"
start: s
nodes:
  s: { type: start }
  a: { type: set, vars: { stage: a } }
  b: { type: set, vars: { stage: b } }
  e: { type: end, outcome: success }
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: e }]
`),
      ),
      templates: new TemplateRegistry(),
      executors: builtinExecutors(),
      workspaceProvider: new LocalWorkspaceProvider(workspace),
      logger: silentLogger,
    });
    const bus = new LifecycleBus({ events: stores.events }).start();
    const run = runner();
    const notify = hook("notify", { event: "step.started" });
    const dispatcher = new HookDispatcher({
      journal: openHookJournal(storeDir),
      trust: { check: trustAll() },
      scope: async (event) => {
        const ids = event as { runId?: string; stepRunId?: string };
        const state = await orc.getState(ids.runId!);
        const step = ids.stepRunId ? state.steps[ids.stepRunId] : undefined;
        return {
          hooks: [notify],
          variables: hookCommandVariables(configDir, "posix"),
          run: {
            run: { id: state.run.id, rootRunId: state.run.id, workflowId: "flow", workflowVersion: "1" },
            ...(step ? { step: { id: step.id, nodeId: step.nodeId, nodeType: "set", attempt: step.attempt } } : {}),
            secrets: redaction,
          },
        };
      },
      writableRoots: async () => [{ source: "workspace.root", path: workspace }],
      replay: (l) => bus.replay(l),
      daemon: DAEMON,
      workspaceRoot: workspace,
      bootId: "boot-1",
      slots: hookProcessSlots(4),
      runner: (request) => run.hold(request), // the hook sleeps until released
    });
    bus.subscribe(dispatcher.consumer());

    const state = await orc.startAndRun({ workflowId: "flow", vars: {} });
    expect(state.run.status).toBe("completed");
    await bus.settled();
    // Every step ran; the hook is still on its first delivery, the rest wait in its lane.
    expect(run.held).toHaveLength(1);
    const journalId = (await openHookJournal(storeDir).list())[0]!;
    expect((await openHookJournal(storeDir).deliveries(journalId)).map((d) => d.state)).toEqual([
      "running",
      "pending",
      "pending",
      "pending",
    ]);
    for (let i = 0; i < 4; i++) {
      // Each start waits on the journal's writes, which a busy Windows runner can hold past the default 1 s.
      await vi.waitUntil(() => run.held.length === i + 1, { timeout: 10_000 });
      run.held[i]!.release(observed());
    }
    await dispatcher.settled();
    expect((await openHookJournal(storeDir).deliveries(journalId)).map((d) => [d.state, d.reason, d.attempts])).toEqual(
      Array.from({ length: 4 }, () => ["failed", "completion-unverified", 1]),
    );
    await dispatcher.close();
    bus.close();
  });
});

/** What this host's containment can show (#2073): a pid namespace's `verified` end counts, and a Job Object's `observed` one with `assurance: job`. */
const HOST = hookContainment();
const BEST = HOST.containment?.best;
const ASSURANCE = HOST.containment?.assurance;
const COUNTS = BEST !== undefined && hookCompletionAccepted({ completion: BEST, assurance: ASSURANCE });

describe("with the real runner (#1937)", () => {
  // Every host runs this (#1948): where command hooks are refused, the delivery fails closed.
  it(
    BEST === undefined
      ? `starts nothing and records failed: refused (${HOST.refusal?.code})`
      : `launches the pinned copy, and records ${COUNTS ? "succeeded" : "failed: completion-unverified"} (${HOST.containment?.kind})`,
    async () => {
      const out = join(base, "out.json");
      // Windows runs no `#!` line: there Node is the interpreter the hook was trusted with.
      const windows = process.platform === "win32";
      const body = windows
        ? `process.stdin.pipe(require("node:fs").createWriteStream(${JSON.stringify(out)}));\n`
        : `#!/bin/sh\ncat > "${out}"\n`;
      await writeFile(pinned, body);
      await chmod(pinned, 0o700);
      const { dispatcher, journal, deliveries } = await harness([hook("notify", { event: "run.started" })], {
        trust: {
          check: async (h) => ({
            trusted: true,
            ref: h.ref,
            trustHash: sha("t"),
            program: pinned,
            programDigest: sha(body),
            ...(windows ? { interpreter: process.execPath } : {}),
          }),
        },
      });
      await dispatcher.accept(named(deliveries, "run.started")[0]!);
      await dispatcher.settled();
      if (BEST === undefined) {
        expect(await readFile(out, "utf8").catch(() => undefined)).toBeUndefined();
        const [refused] = await journal.deliveries((await journal.list())[0]!);
        expect(refused).toMatchObject({ state: "failed", reason: "refused", attempts: 1 });
        return;
      }
      const sent = JSON.parse(await readFile(out, "utf8")) as { event: string; redelivery: boolean };
      expect(sent).toMatchObject({ event: "run.started", redelivery: false });
      const [delivery] = await journal.deliveries((await journal.list())[0]!);
      // An end that counts (pid namespace, Job Object) settles the delivery; a cgroup leaf's never does.
      expect(delivery).toMatchObject(
        COUNTS
          ? { state: "succeeded", outcome: { completion: BEST, ...(ASSURANCE ? { assurance: ASSURANCE } : {}) } }
          : { state: "failed", reason: "completion-unverified", outcome: { completion: "observed" } },
      );
    },
  );
});
