/**
 * Evals over the daemon (#2474, protocol 2.174 to 2.176): the `evals.*` methods and `evals.changed`
 * through the real transport and guard, over real runs of a scripted agent, with the execution
 * authority `orrery serve` gives a token daemon. Synthetic credentials only.
 */
import { randomUUID } from "node:crypto";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import { AgentRegistry } from "@orrery/agents";
import {
  newId,
  parseEvalSuite,
  parseOrreryConfig,
  parsePromptTemplate,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type EvalJudgeAsk,
} from "@orrery/core";
import { ControlModel, daemonExecutionRuntime, ReadModel, startDaemon, type EvalsSource } from "@orrery/daemon";
import {
  ConfigurationGenerations,
  createExperiment,
  LocalWorkspaceProvider,
  Orchestrator,
  prepareExperiment,
} from "@orrery/engine";
import {
  EVALS_CHANGED,
  EVALS_READ_METHODS,
  EVALS_WRITE_METHODS,
  EvalsChangedParamsSchema,
  EvalsExperimentsGetResultSchema,
  EvalsExperimentsListResultSchema,
  EvalsPlanResultSchema,
  EvalsStartResultSchema,
  EvalsSuitesListResultSchema,
  EvalsTrialsListResultSchema,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import { fileStores, JsonlExperimentJournal } from "@orrery/store";
import { scriptedAgentSpec, type PlaybookInput } from "@orrery/testing";
import { bindPrincipal, type RequestMeta } from "../src/auth/guard.js";
import {
  credentialSecretUse,
  CredentialStore,
  LOCAL_PRINCIPAL,
  MemoryAuditSink,
  orchestratorResolver,
  OwnershipStore,
} from "../src/auth/index.js";
import { evalsCaller, mayReadExperiment, mayRunExperiment } from "../src/evals/access.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; message: string; details?: Record<string, unknown> };
};

const closers: (() => Promise<unknown> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "evals"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const workflow = (id: string, more = "") =>
  parseWorkflow(`
id: ${id}
name: ${id}
version: '1'
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: Write the note.
    completion: { maxAttempts: 1 }
    produces: [{ kind: note, path: ".orrery/note.md" }${more}]
  done: { type: end }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
`);

const TEMPLATE = parsePromptTemplate("---\nid: ask\nproduces: note\n---\nAnswer this: {{ vars.question }}");
const promptSuite = (vars = "{ question: Why? }") => `
id: prompt
target: { template: ask, agent: { role: builder } }
cases: [{ id: a, vars: ${vars} }]
repeats: 1
workspace: shared
graders: [{ id: good, type: text, artifact: note, contains: good }]
`;

const QUICK: PlaybookInput = { kinds: { note: [{ body: "good note" }] } };
const SLOW: PlaybookInput = { kinds: { note: [{ body: "good note", delayMs: 60_000 }] } };
const suite = (id: string, target = "writes", repeats = 2) => `
id: ${id}
target: { workflow: ${target} }
cases: [{ id: a }]
variants: [{ id: old }, { id: new, overrides: { roles: { builder: second } } }]
repeats: ${repeats}
workspace: shared
graders:
  - { id: ended, type: outcome }
  - { id: good, type: text, artifact: note, contains: good }
`;

interface Options {
  dir?: string;
  playbook?: PlaybookInput;
  readOnly?: boolean;
  noAuth?: boolean;
  judge?: EvalJudgeAsk;
  judgeWith?: EvalsSource["judge"];
  pickUp?: boolean;
  credentials?: CredentialStore;
  /** More of the judge's environment, which nothing in a plan shows. */
  criticEnv?: Record<string, string>;
  /** The first agent is given this configured secret. */
  secret?: boolean;
}

async function setup(options: Options = {}) {
  let { dir } = options;
  if (!dir) {
    const made = await mkdtemp(join(tmpdir(), "orrery-evals-daemon-"));
    dir = made;
    closers.push(() => rm(made, { recursive: true, force: true, maxRetries: 5 }));
    await mkdir(join(dir, "repo"));
    await mkdir(join(dir, "evals"));
  }
  const at = dir;
  // An agent's place in its playbook is its own daemon's.
  const boot = randomUUID();
  const agent = (id: string, playbook: PlaybookInput) => ({
    ...scriptedAgentSpec({
      playbookJson: playbook,
      stateFile: join(at, `${id}-${boot}.json`),
      promptLog: join(at, `${id}.log`),
    }),
    id,
    permissions: { default: "allow" as const },
  });
  const first = agent("first", options.playbook ?? QUICK);
  const critic = agent("critic", QUICK);
  const cfg = parseOrreryConfig({
    hosts: [{ id: "local", type: "local" }],
    ...(options.secret ? { secrets: { token: { host: "local", provider: "env", name: "ORRERY_EVALS_TOKEN" } } } : {}),
    agents: [
      options.secret ? { ...first, env: { ...first.env, TOKEN: { secret: "token" } } } : first,
      agent("second", { kinds: { note: [{ body: "poor note" }] } }),
      { ...critic, env: { ...critic.env, ...options.criticEnv }, defaultModel: "strict-1" },
    ],
    roles: { builder: "first", critic: "critic" },
  });
  const stores = fileStores(join(dir, "store"));
  const workflows = [
    workflow("writes"),
    workflow("other"),
    workflow("pair", ', { kind: diary, path: ".orrery/diary.md" }'),
  ];
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(cfg),
    workflows: workflows.reduce((all, one) => all.register(one), new WorkflowRegistry()),
    templates: new TemplateRegistry().register(TEMPLATE),
    logger: silentLogger,
    workspaceProvider: new LocalWorkspaceProvider(join(dir, "repo")),
  });
  const generations = new ConfigurationGenerations({
    store: stores.execution,
    workflows: stores.workflows,
    loadAssets: async () => ({ workflows, templates: [TEMPLATE] }),
    admission: {
      validateStartRun: (opts, material) => orchestrator.validateStartRun(opts, material),
      startRun: (opts, material) => orchestrator.startRun(opts, material),
    },
  });
  await generations.initialize(cfg, "test");
  orchestrator.generations = generations;

  const credentials = options.credentials ?? new CredentialStore();
  const ownership = new OwnershipStore(join(dir, "ownership.json"));
  const audit = new MemoryAuditSink();
  const runtime = options.noAuth
    ? undefined
    : daemonExecutionRuntime({ instanceId: "boot", orchestrator, credentials, ownership });
  if (runtime) {
    orchestrator.secretUse = credentialSecretUse({
      resolver: orchestratorResolver(orchestrator),
      ownership,
      credentials,
      audit,
    });
    orchestrator.liveInput = runtime;
    orchestrator.runtimeActivity = runtime.activity;
  }
  const journal = new JsonlExperimentJournal(join(dir, "store"));
  const evalsSource: EvalsSource = {
    orchestrator,
    generations,
    journal,
    configDir: dir,
    tickMs: 50,
    ...(options.judge ? { judge: () => options.judge! } : {}),
    ...(options.judgeWith ? { judge: options.judgeWith } : {}),
    ...(options.pickUp !== undefined ? { pickUp: options.pickUp } : {}),
  };
  const reads = new ReadModel({ orchestrator });
  const daemon = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    reads,
    source: orchestrator,
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator, reads }) }),
    evalsSource,
    maintenanceToken: undefined,
    auth: options.noAuth
      ? { mode: "loopback-unauthenticated" }
      : { mode: "token", credentials, ownership, resolver: orchestratorResolver(orchestrator), audit },
  });
  const stopEvals = async () => void (await daemon.stopEvals?.());
  const close = async () => {
    await stopEvals();
    runtime?.close();
    await daemon.close();
  };
  closers.push(close);
  const call = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const listen = async (token: string) => {
    const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    await new Promise<void>((resolve, reject) => socket.once("open", resolve).once("error", reject));
    closers.push(() => socket.close());
    const heard: unknown[] = [];
    await new Promise<void>((resolve) => {
      socket.on("message", (bytes: Buffer) => {
        const frame = JSON.parse(bytes.toString("utf8")) as { id?: number; method?: string; params?: unknown };
        if (frame.id === 1) resolve();
        if (frame.method === EVALS_CHANGED) heard.push(frame.params);
      });
      socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params: {} }));
    });
    return { heard, socket };
  };
  const issue = async (principal: string, preset: "owner" | "operator" | "viewer" | "client") =>
    await credentials.issue({ principal, preset });
  return {
    dir,
    call,
    listen,
    issue,
    credentials,
    audit,
    journal,
    ownership,
    orchestrator,
    generations,
    stopEvals,
    close,
    write: (name: string, text: string) => writeFile(join(at, "evals", name), text),
    /** The reads and the plan, as the schema the wire promises parses them. */
    plan: async (token: string, suiteId: string) => {
      const answer = await call(token, "evals.plan", { suiteId });
      expect(answer.error).toBeUndefined();
      return EvalsPlanResultSchema.parse(answer.result);
    },
    start: async (token: string, suiteId: string) => {
      const answer = await call(token, "evals.start", await shown(call, token, suiteId));
      expect(answer.error).toBeUndefined();
      return EvalsStartResultSchema.parse(answer.result).experiment;
    },
    get: async (token: string, experimentId: string) => {
      const answer = await call(token, "evals.experiments.get", { experimentId });
      expect(answer.error).toBeUndefined();
      return EvalsExperimentsGetResultSchema.parse(answer.result);
    },
  };
}
type World = Awaited<ReturnType<typeof setup>>;

/** What a person who looked at the plan sends back. */
async function shown(call: World["call"], token: string, suiteId: string) {
  const { result } = await call(token, "evals.plan", { suiteId });
  const { experimentId, suiteRevision, trials, planRevision } = EvalsPlanResultSchema.parse(result);
  return { experimentId, suiteId, suiteRevision, trials, planRevision };
}

const until = <T>(look: () => Promise<T | undefined | false>): Promise<T> =>
  vi.waitFor(
    async () => {
      const found = await look();
      if (!found) throw new Error("not yet");
      return found;
    },
    { timeout: 30_000, interval: 25 },
  );
const ended = (w: World, token: string, id: string) =>
  until(async () => {
    const got = await w.get(token, id);
    return got.experiment.state !== "running" && got;
  });
const working = (w: World, id: string) =>
  until(async () => {
    const runId = (await w.journal.state(id))?.trials.find((t) => t.runId)?.runId;
    if (!runId) return undefined;
    const turns = await w.orchestrator.stores.events.readTypes(runId, ["agent.turn.started"]);
    return turns.length > 0 ? { runId } : undefined;
  });

/**
 * A closed daemon in this process is not a process that is gone: a run it was just handing over can
 * still take its lease, and then keeps it. What this answers makes it one: `w` takes no lease any more,
 * and those it has are freed, as the lapsed ones of a dead process are. For a store only `w` uses yet.
 */
function endingProcess(w: World): () => Promise<void> {
  const { leases } = w.orchestrator.stores;
  const acquire = leases.acquire.bind(leases);
  const taking = new Set<Promise<unknown>>();
  let over = false;
  vi.spyOn(leases, "acquire").mockImplementation(async (request) => {
    if (over) throw new Error("the process is gone");
    const taken = acquire(request);
    taking.add(taken);
    return await taken.finally(() => taking.delete(taken));
  });
  return async () => {
    over = true;
    await Promise.allSettled(taking);
    for (const { resource } of await leases.list()) await leases.forceRelease(resource);
  };
}

describe("the evals flag", () => {
  const methods = async (w: World, token: string) =>
    (await w.call(token, "hello", { client: "test", protocol: PROTOCOL_VERSION })).result!["methods"] as string[];

  it("lists no method and answers none while it is off", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    expect((await methods(w, token)).filter((m) => m.startsWith("evals."))).toEqual([]);
    expect((await w.call(token, "evals.suites.list")).error?.code).toBe("PROTOCOL_METHOD");
  });

  it("lists the reads alone on a daemon that may not write", async () => {
    const w = await setup({ readOnly: true });
    const { token } = await w.issue("laptop", "owner");
    expect((await methods(w, token)).filter((m) => m.startsWith("evals."))).toEqual([...EVALS_READ_METHODS]);
  });

  it("lists everything when it is on", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    expect(await methods(w, token)).toEqual(expect.arrayContaining([...EVALS_READ_METHODS, ...EVALS_WRITE_METHODS]));
  });
});

describe("evals.suites.list", () => {
  it("shows each suite with what is wrong with it, a page at a time", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    await w.write("one.yaml", suite("one"));
    await w.write("two.yaml", suite("two", "nowhere"));
    await w.write("three.yaml", "id: [");
    const list = async (params: object) =>
      EvalsSuitesListResultSchema.parse((await w.call(token, "evals.suites.list", params)).result);
    const first = await list({ limit: 2 });
    expect(first.suites.map((s) => s.file)).toEqual(["one.yaml", "three.yaml"]);
    expect(first.suites[0]).toMatchObject({
      suite: { id: "one", trials: 4, repeats: 2, cases: 1, variants: ["old", "new"], workspace: "shared" },
      problems: [],
    });
    expect(first.suites[1]!.suite).toBeUndefined();
    expect(first.suites[1]!.problems[0]!.message).toContain("cannot be read");
    const second = await list({ cursor: first.nextCursor });
    expect(second.suites).toHaveLength(1);
    expect(second.suites[0]!.problems[0]!.message).toContain("nowhere");
    expect(second.nextCursor).toBeUndefined();
  });
});

describe("evals.start", () => {
  it("runs what was shown to its end, with the connection gone, and reports it", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    await w.write("one.yaml", suite("one"));
    const plan = await w.plan(token, "one");
    expect(plan).toMatchObject({ trials: 4, repeats: 2, cases: 1, canCompare: false, judges: [], warnings: [] });
    expect(plan.variants[0]).toMatchObject({ variantId: "old", workflow: { id: "writes", version: "1" } });

    // Over a socket that closes as soon as the start is answered.
    const { socket } = await w.listen(token);
    const { experimentId, suiteId, suiteRevision, trials, planRevision } = plan;
    const params = { experimentId, suiteId, suiteRevision, trials, planRevision };
    await new Promise<void>((resolve) => {
      socket.on("message", (bytes: Buffer) => {
        if ((JSON.parse(bytes.toString("utf8")) as { id?: number }).id === 2) resolve();
      });
      socket.send(JSON.stringify({ kind: "request", id: 2, method: "evals.start", params }));
    });
    socket.close();

    const { experiment, report } = await ended(w, token, experimentId);
    expect(experiment).toMatchObject({
      state: "completed",
      startedBy: "laptop",
      suiteId: "one",
      counts: { planned: 4, passed: 2, failed: 2, unfinished: 0 },
    });
    expect(experiment.held).toBeUndefined();
    expect(report).toMatchObject({ complete: true, variants: [{ passRate: 1 }, { passRate: 0 }] });
    expect(report.comparisons[0]!.text).toContain("Not clear");

    const page = async (p: object) =>
      EvalsTrialsListResultSchema.parse((await w.call(token, "evals.trials.list", { experimentId, ...p })).result);
    const first = await page({ limit: 3 });
    expect(first.trials.map((t) => t.trialId)).toEqual(["a.old.1", "a.new.1", "a.new.2"]);
    expect(first.total).toBe(4);
    expect((await page({ cursor: first.nextCursor })).trials.map((t) => t.trialId)).toEqual(["a.old.2"]);
    const failing = await page({ verdict: "fail" });
    expect(failing.trials.map((t) => t.variantId)).toEqual(["new", "new"]);
    expect(failing.trials[0]!.grades).toMatchObject([
      { graderId: "ended", verdict: "pass", required: true, reason: expect.any(String) as string },
      { graderId: "good", verdict: "fail" },
    ]);
    // Its trials are the starter's own runs.
    expect(w.ownership.owner(failing.trials[0]!.runId!)).toBe("laptop");
    expect(w.audit.records).toContainEqual(
      expect.objectContaining({ operation: "evals.start", target: { experimentId, suiteId: "one" } }),
    );
  });

  it("starts nothing once the suite, the count or a judge has changed", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    const judged = `${suite("one")}  - { id: kind, type: judge, agent: { role: critic }, rubric: Kind?, artifacts: [note] }\n`;
    await w.write("one.yaml", judged);
    expect((await w.plan(token, "one")).judges).toEqual([
      { graderId: "kind", agentId: "critic", model: "strict-1", artifacts: ["note"] },
    ]);
    const params = await shown(w.call, token, "one");
    const refusal = async (p: object) => (await w.call(token, "evals.start", { ...params, ...p })).error;
    expect(await refusal({ trials: 5 })).toMatchObject({
      code: "REVISION_STALE",
      details: { changed: ["trials"], trials: 4 },
    });
    // The person saw another judge than the configuration now gives.
    expect(await refusal({ planRevision: `sha256:${"0".repeat(64)}` })).toMatchObject({
      code: "REVISION_STALE",
      details: { changed: ["planRevision"] },
    });
    await w.write("one.yaml", judged.replace("Kind?", "Very kind?"));
    expect(await refusal({})).toMatchObject({
      code: "REVISION_STALE",
      details: { changed: ["suiteRevision", "planRevision"] },
    });
    expect(await w.journal.list()).toEqual([]);
    expect(await w.orchestrator.listRuns()).toEqual([]);
  });

  it("starts nothing once a judge's agent runs another way under the same name and model", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    await w.write(
      "one.yaml",
      `${suite("one")}  - { id: kind, type: judge, agent: { role: critic }, rubric: Kind?, artifacts: [note] }\n`,
    );
    const before = await w.plan(token, "one");
    const params = await shown(w.call, token, "one");
    await w.close();
    // An agent's own settings change only with a restart of the daemon.
    const next = await setup({ dir: w.dir, credentials: w.credentials, criticEnv: { ACCOUNT: "another" } });
    expect((await next.plan(token, "one")).judges).toEqual(before.judges);
    expect((await next.call(token, "evals.start", params)).error).toMatchObject({
      code: "REVISION_STALE",
      details: { changed: ["planRevision"] },
    });
    expect(await next.journal.list()).toEqual([]);
    expect(await next.orchestrator.listRuns()).toEqual([]);
  });

  it("answers a repeated start with the experiment it made", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    await w.write("one.yaml", suite("one"));
    const params = await shown(w.call, token, "one");
    const answers = await Promise.all([1, 2, 3].map(() => w.call(token, "evals.start", params)));
    expect(answers.map((a) => a.error)).toEqual([undefined, undefined, undefined]);
    await ended(w, token, params.experimentId);
    // Even when the file has moved on, since the start is over.
    await w.write("one.yaml", suite("one", "writes", 3));
    expect((await w.call(token, "evals.start", params)).ok).toBe(true);
    expect(await w.journal.list()).toEqual([params.experimentId]);
    expect(await w.orchestrator.listRuns()).toHaveLength(4);
    const other = await w.issue("desk", "owner");
    expect((await w.call(other.token, "evals.start", params)).error?.details).toMatchObject({ reason: "exists" });
  });

  it("is a person's: a bot, a viewer, a coordinator and a hook start, stop and grade nothing", async () => {
    const w = await setup();
    const owner = await w.issue("laptop", "owner");
    await w.write("one.yaml", suite("one"));
    const params = await shown(w.call, owner.token, "one");
    const { experimentId } = params;
    // A trigger's credential and another daemon's are this shape too: they see their own runs only.
    const bot = await w.issue("bot", "client");
    const viewer = await w.issue("viewer", "viewer");
    const regrade = { experimentId, trials: [{ trialId: "a.old.1", round: 1 }] };
    for (const { token } of [bot, viewer])
      for (const [method, p] of [
        ["evals.plan", { suiteId: "one" }],
        ["evals.start", params],
        ["evals.cancel", { experimentId }],
        ["evals.regrade", regrade],
      ] as const)
        expect((await w.call(token, method, p)).error?.code, method).toBe("AUTH_FORBIDDEN");
    expect(await w.journal.list()).toEqual([]);

    const as = (meta: RequestMeta) =>
      evalsCaller(
        bindPrincipal({ orreryVersion: "test", capabilities: [] }, LOCAL_PRINCIPAL, meta),
        () => LOCAL_PRINCIPAL,
      );
    expect(() => as({ transport: "socket" }).requireRun(["writes"])).not.toThrow();
    const via = { route: "coordinator", threadId: "thr_1", actionId: "act_1" } as never;
    for (const meta of [
      { transport: "coordinator" },
      { transport: "hook" },
      { transport: "dashboard" },
      { transport: "http", via },
    ] as const)
      expect(() => as(meta).requirePerson(), meta.transport).toThrow(
        expect.objectContaining({ code: "AUTH_FORBIDDEN" }),
      );
  });

  it("is refused while an update waits for the daemon", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    await w.write("one.yaml", suite("one"));
    const params = await shown(w.call, token, "one");
    await w.call(token, "maintenance", { action: "prepare", token: "t".repeat(43) });
    expect((await w.call(token, "evals.start", params)).error?.message).toContain("admission is closed");
    expect(await w.journal.list()).toEqual([]);
  });
});

describe("who sees what", () => {
  it("holds a credential for some workflows to suites and experiments on those", async () => {
    const w = await setup();
    const owner = await w.issue("laptop", "owner");
    const some = await w.credentials.issue({
      principal: "some",
      permissions: ["runs.read", "runs.start", "runs.control"],
      scope: { workflows: ["other"], runs: "all" },
    });
    await w.write("one.yaml", suite("one"));
    await w.write("two.yaml", suite("two", "other"));
    await w.write("three.yaml", "id: [");
    // On a workflow it has, against one it has not.
    await w.write("mixed.yaml", suite("mixed", "other").replace("{ id: new,", "{ id: new, workflow: { id: writes },"));
    const hidden = await w.start(owner.token, "one");
    const mine = await w.start(some.token, "two");
    await ended(w, owner.token, hidden.experimentId);
    await ended(w, some.token, mine.experimentId);

    const suites = EvalsSuitesListResultSchema.parse((await w.call(some.token, "evals.suites.list")).result);
    expect(suites.suites.map((s) => s.file)).toEqual(["two.yaml"]);
    const list = async (token: string) =>
      EvalsExperimentsListResultSchema.parse((await w.call(token, "evals.experiments.list")).result);
    expect((await list(some.token)).experiments.map((e) => e.experimentId)).toEqual([mine.experimentId]);
    expect((await list(owner.token)).experiments.map((e) => e.experimentId)).toEqual([
      mine.experimentId,
      hidden.experimentId,
    ]);
    // What it may not see answers as what is not there.
    const absent = "exp_00000000000000000000000000";
    const error = async (method: string, experimentId: string) =>
      JSON.stringify((await w.call(some.token, method, { experimentId })).error).replaceAll(experimentId, "it");
    for (const method of ["evals.experiments.get", "evals.trials.list", "evals.cancel"])
      expect(await error(method, hidden.experimentId), method).toBe(await error(method, absent));
    for (const suiteId of ["one", "mixed", "three", "none"])
      expect((await w.call(some.token, "evals.plan", { suiteId })).error, suiteId).toMatchObject({
        code: "EVAL_INVALID",
        message: `there is no suite "${suiteId}" in evals/`,
      });
    // Without `artifacts.read`, a grade says how it went and not why.
    const { trials } = EvalsTrialsListResultSchema.parse(
      (await w.call(some.token, "evals.trials.list", { experimentId: mine.experimentId })).result,
    );
    expect(trials[0]!.grades[0]).toEqual({ graderId: "ended", verdict: "pass", required: true });
  });

  it("names a damaged experiment only to someone who may see every one, and shows the rest", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    const bot = await w.issue("bot", "client");
    await w.write("one.yaml", suite("one", "writes", 1));
    const { experimentId } = await w.start(token, "one");
    await ended(w, token, experimentId);
    const damaged = "exp_00000000000000000000000001";
    await writeFile(join(w.dir, "store", "evals", `${damaged}.jsonl`), "nonsense\n");
    const list = async (t: string) =>
      EvalsExperimentsListResultSchema.parse((await w.call(t, "evals.experiments.list")).result);
    expect(await list(token)).toMatchObject({ experiments: [{ experimentId }], unreadable: [damaged] });
    expect(await list(bot.token)).toEqual({ experiments: [], unreadable: [] });
    expect((await w.call(token, "evals.experiments.get", { experimentId: damaged })).error?.details).toMatchObject({
      reason: "damaged",
    });
    expect((await w.call(bot.token, "evals.experiments.get", { experimentId: damaged })).error?.details).toMatchObject({
      reason: "missing",
    });
  });

  it("tells of changes only those who may see the experiment", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    const viewer = await w.issue("viewer", "viewer");
    const other = await w.credentials.issue({
      principal: "other",
      permissions: ["runs.read"],
      scope: { workflows: ["other"], runs: "all" },
    });
    const [seeing, blind] = [await w.listen(viewer.token), await w.listen(other.token)];
    await w.write("one.yaml", suite("one"));
    const { experimentId } = await w.start(token, "one");
    await ended(w, token, experimentId);
    await until(async () => seeing.heard.length > 0);
    expect(EvalsChangedParamsSchema.strict().parse(seeing.heard[0]).experimentId).toBe(experimentId);
    expect(blind.heard).toEqual([]);
  });
});

describe("a suite that tests a prompt template", () => {
  it("runs for a person who may run every workflow", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    await w.write("prompt.yaml", promptSuite());
    expect((await w.plan(token, "prompt")).target).toEqual({ template: "ask", agent: { role: "builder" } });
    const { experimentId } = await w.start(token, "prompt");
    expect((await ended(w, token, experimentId)).experiment.counts).toMatchObject({ passed: 1 });
    // A value the template reads and no case gives is a problem in the list, before anybody plans it.
    await w.write("prompt.yaml", promptSuite("{}"));
    const listed = EvalsSuitesListResultSchema.parse((await w.call(token, "evals.suites.list")).result);
    expect(JSON.stringify(listed.suites[0])).toContain("question");
  });

  it("is hidden from a credential for some workflows, and does nothing for it", async () => {
    const w = await setup();
    const { token } = await w.issue("laptop", "owner");
    await w.write("prompt.yaml", promptSuite());
    const params = await shown(w.call, token, "prompt");
    const { experimentId } = await w.start(token, "prompt");
    await ended(w, token, experimentId);
    const made = Object.values((await w.journal.state(experimentId))!.pins.workflows).map(({ id }) => id);
    expect(made).toHaveLength(1);
    // Naming the workflow Orrery made for it gives no more, and neither does being the same person.
    for (const workflows of [["writes"], made])
      for (const principal of ["other", "laptop"]) {
        const some = await w.credentials.issue({
          principal,
          permissions: ["runs.read", "runs.start", "runs.control"],
          scope: { workflows, runs: "all" },
        });
        const ask = (method: string, p: object = {}) => w.call(some.token, method, p);
        expect((await ask("evals.suites.list")).result).toMatchObject({ suites: [] });
        expect((await ask("evals.experiments.list")).result).toMatchObject({ experiments: [] });
        for (const [method, p] of [
          ["evals.experiments.get", { experimentId }],
          ["evals.trials.list", { experimentId }],
          ["evals.plan", { suiteId: "prompt" }],
          ["evals.start", { ...params, experimentId: `${params.experimentId.slice(0, -1)}0` }],
          ["evals.cancel", { experimentId }],
          ["evals.regrade", { experimentId, trials: [{ trialId: "a.baseline.1", round: 1 }] }],
        ] as const)
          expect((await ask(method, p)).ok, method).toBe(false);
      }
    expect(await w.journal.list()).toEqual([experimentId]);
    expect((await w.journal.state(experimentId))!.trials[0]!.round).toBe(1);
    expect(await w.orchestrator.listRuns()).toHaveLength(1);
  });

  it("allows nobody anything by an empty list of workflows", () => {
    const some = { ...LOCAL_PRINCIPAL, scope: { workflows: ["writes"], runs: "all" as const } };
    for (const none of [[], undefined]) {
      expect(mayReadExperiment(some, none, undefined)).toBe(false);
      expect(mayRunExperiment(some, none)).toBe(false);
      expect(mayRunExperiment(LOCAL_PRINCIPAL, none)).toBe(true);
    }
    expect(mayRunExperiment(some, ["writes"])).toBe(true);
  });
});

describe("evals.cancel", () => {
  it("stops the trials under way, says who asked, and can be asked again", async () => {
    const w = await setup({ playbook: SLOW });
    const { token } = await w.issue("laptop", "owner");
    const other = await w.issue("desk", "operator");
    await w.write("one.yaml", suite("one"));
    const { experimentId } = await w.start(token, "one");
    const { runId } = await working(w, experimentId);
    const answer = await w.call(other.token, "evals.cancel", { experimentId });
    expect(answer.result).toMatchObject({ experiment: { state: "cancelled" } });
    expect((await w.orchestrator.getState(runId)).run.status).toBe("cancelled");
    expect((await w.journal.read(experimentId)).at(-1)).toMatchObject({ actor: { principalId: "desk" } });
    expect(await w.orchestrator.listRuns()).toHaveLength(1);
    expect((await w.call(token, "evals.cancel", { experimentId })).result).toMatchObject({
      experiment: { state: "cancelled" },
    });
  });
});

describe("an experiment outlives what started it", () => {
  it("is picked up by the next daemon, which does no finished trial again", async () => {
    const w = await setup();
    const end = endingProcess(w);
    const { token } = await w.issue("laptop", "owner");
    await w.write("one.yaml", suite("one"));
    const { experimentId } = await w.start(token, "one");
    // Its first trial is done and its second is not yet.
    await until(async () => (await w.journal.state(experimentId))!.trials[0]!.round === 1);
    await w.close();
    const before = (await w.journal.state(experimentId))!;
    expect(before.ended).toBeUndefined();
    await end();

    const next = await setup({ dir: w.dir, credentials: w.credentials });
    const { experiment } = await ended(next, token, experimentId);
    expect(experiment.state).toBe("completed");
    const after = (await next.journal.state(experimentId))!;
    expect(after.trials[0]!.runId).toBe(before.trials[0]!.runId);
    expect(after.trials.every((t) => t.status !== undefined)).toBe(true);
  });

  it("waits while another process still has the run of a trial, and then goes on", async () => {
    const w = await setup({ playbook: SLOW });
    const { token } = await w.issue("laptop", "owner");
    await w.write("one.yaml", suite("one", "writes", 1));
    const { experimentId } = await w.start(token, "one");
    const { runId } = await working(w, experimentId);
    // Only the experiments stop: the first orchestrator is still driving that run, as another process
    // would be. One that closes its runtime writes nothing more (#2597).
    await w.stopEvals();
    const next = await setup({ dir: w.dir, credentials: w.credentials });
    const started = async () => (await next.journal.read(experimentId)).length;
    const before = await started();
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect((await next.get(token, experimentId)).experiment).toMatchObject({
      state: "running",
      held: "another-process",
    });
    expect(await started()).toBe(before);
    await w.orchestrator.cancel(runId);
    const { experiment } = await ended(next, token, experimentId);
    expect(experiment.state).toBe("completed");
    expect((await next.journal.state(experimentId))!.trials[0]!.runId).toBe(runId);
  });

  it("stays cancelled when the daemon stops before the cancel has finished", async () => {
    const w = await setup({ playbook: SLOW });
    const { token } = await w.issue("laptop", "owner");
    const other = await w.issue("desk", "operator");
    await w.write("one.yaml", suite("one"));
    const { experimentId } = await w.start(token, "one");
    await working(w, experimentId);
    // Nothing after the cancel itself reaches the journal, as when the process ends there.
    const append = w.journal.append.bind(w.journal);
    vi.spyOn(w.journal, "append").mockImplementation(async (id, event) => {
      if (event.type !== "experiment.cancelling") throw new Error("the process is gone");
      return await append(id, event);
    });
    const answer = await w.call(other.token, "evals.cancel", { experimentId });
    expect(answer.result).toMatchObject({ experiment: { state: "running", cancelling: true } });
    expect((await w.journal.read(experimentId)).at(-1)!.type).toBe("experiment.cancelling");
    await w.close();

    const next = await setup({ dir: w.dir, credentials: w.credentials });
    const { experiment } = await ended(next, token, experimentId);
    expect(experiment.state).toBe("cancelled");
    const events = await next.journal.read(experimentId);
    expect(events.filter((e) => e.type === "trial.started")).toHaveLength(1);
    expect(events.at(-1)).toMatchObject({ type: "experiment.ended", actor: { principalId: "desk" } });
    expect(await next.orchestrator.listRuns()).toHaveLength(1);
  });

  it("is held once its starter's credential ends, and nobody else's authority runs it", async () => {
    const w = await setup({ pickUp: false });
    const { token, credential } = await w.issue("laptop", "owner");
    const other = await w.issue("desk", "owner");
    await w.write("one.yaml", suite("one"));
    const params = await shown(w.call, token, "one");
    // Recorded, and then its credential ends before any trial has started.
    const prepared = await prepareExperiment(w, parseEvalSuite(suite("one")), {
      principalId: "laptop",
      credentialId: credential.id,
    });
    await createExperiment(w, prepared, params.experimentId);
    await w.credentials.revoke(credential.id);
    await w.close();
    const next = await setup({ dir: w.dir, credentials: w.credentials });
    await new Promise((resolve) => setTimeout(resolve, 300));
    const { experiment } = await next.get(other.token, params.experimentId);
    expect(experiment).toMatchObject({ state: "running", held: "starter-credential", counts: { unfinished: 4 } });
    expect(await next.orchestrator.listRuns()).toEqual([]);
    // It can still be ended.
    expect((await next.call(other.token, "evals.cancel", { experimentId: params.experimentId })).result).toMatchObject({
      experiment: { state: "cancelled" },
    });
  });

  it("starts no trial after its credential ends, and keeps the one that was going", async () => {
    const w = await setup({ playbook: { kinds: { note: [{ body: "good note", delayMs: 1_500 }] } } });
    const { token, credential } = await w.issue("laptop", "owner");
    const other = await w.issue("desk", "owner");
    await w.write("one.yaml", suite("one"));
    const { experimentId } = await w.start(token, "one");
    await working(w, experimentId);
    await w.credentials.revoke(credential.id);
    const held = await until(async () => {
      const { experiment } = await w.get(other.token, experimentId);
      return experiment.held && experiment;
    });
    expect(held).toMatchObject({ held: "starter-credential", counts: { passed: 1, unfinished: 3 } });
    expect(await w.orchestrator.listRuns()).toHaveLength(1);
  });
});

it("launches no trial whose starter lost access after it was recorded as started", async () => {
  const w = await setup();
  const { token, credential } = await w.issue("laptop", "owner");
  const other = await w.issue("desk", "owner");
  await w.write("one.yaml", suite("one"));
  const append = w.journal.append.bind(w.journal);
  vi.spyOn(w.journal, "append").mockImplementation(async (id, event) => {
    const appended = await append(id, event);
    if (event.type === "trial.started") await w.credentials.revoke(credential.id);
    return appended;
  });
  const { experimentId } = await w.start(token, "one");
  await until(async () => (await w.get(other.token, experimentId)).experiment.held === "starter-credential");
  const runs = await w.orchestrator.listRuns();
  expect(runs).toHaveLength(1);
  expect((await w.orchestrator.getState(runs[0]!)).run.status).toBe("cancelled");
  expect(await w.orchestrator.stores.events.readTypes(runs[0]!, ["agent.turn.started"])).toEqual([]);
  // It never ran, so it may still be run once access is back.
  const { trials } = (await w.journal.state(experimentId))!;
  expect(trials.map((t) => t.status)).toEqual(["not-run", undefined, undefined, undefined]);
});

describe("a trial whose agent is given a configured secret", () => {
  const secretUses = (w: Awaited<ReturnType<typeof setup>>) =>
    w.audit.records.filter((r) => r.event === "secret.use").map((r) => [r.outcome, r.actor?.principal]);
  const one = suite("one", "writes", 1).replace(/^variants:.*\n/m, "");

  it("may use it under the grant of the person who started the experiment", async () => {
    vi.stubEnv("ORRERY_EVALS_TOKEN", "synthetic-evals-secret");
    const w = await setup({ secret: true });
    const { token } = await w.issue("laptop", "owner");
    await w.write("one.yaml", one);
    const { experimentId } = await w.start(token, "one");
    expect((await ended(w, token, experimentId)).experiment.counts).toMatchObject({ passed: 1 });
    expect(secretUses(w)).toEqual([["succeeded", "laptop"]]);
    expect(JSON.stringify(await w.journal.read(experimentId))).not.toContain("synthetic-evals-secret");
  });

  it("is refused it when that person holds no grant, whoever else does", async () => {
    vi.stubEnv("ORRERY_EVALS_TOKEN", "synthetic-evals-secret");
    const w = await setup({ secret: true });
    const { token } = await w.issue("laptop", "operator");
    await w.issue("desk", "owner");
    await w.write("one.yaml", one);
    const { experimentId } = await w.start(token, "one");
    expect((await ended(w, token, experimentId)).experiment.counts).toMatchObject({ passed: 0 });
    const uses = secretUses(w);
    expect(uses.length).toBeGreaterThan(0);
    expect(uses.every(([outcome, who]) => outcome === "denied" && who === "laptop")).toBe(true);
  });
});

describe("a model judge", () => {
  const judged = (target: string) => `
id: one
target: { workflow: ${target} }
cases: [{ id: a, description: The case, expected: A good note }]
repeats: 1
workspace: shared
graders: [{ id: kind, type: judge, agent: { role: critic }, rubric: Kind?, artifacts: [note] }]
`;
  const passes = { agentId: "critic", usage: { costs: [], costComplete: false } };

  it("is the one the plan named, and is sent the artifacts it named and no other", async () => {
    const asked: { agentId: string; model: string | undefined; text: string }[] = [];
    const w = await setup({
      playbook: { kinds: { note: [{ body: "good note" }], diary: [{ body: "dear diary" }] } },
      judgeWith: (material) => async (selector, question, options) => {
        const { agent } = material.agents.resolve(selector);
        await options.beforeSend?.();
        asked.push({ agentId: agent.id, model: agent.defaultModel, text: question.text });
        return { ...passes, text: JSON.stringify({ verdict: "pass", score: null, reason: "because" }) };
      },
    });
    const { token } = await w.issue("laptop", "owner");
    await w.write("one.yaml", judged("pair"));
    const [shownJudge, ...others] = (await w.plan(token, "one")).judges;
    expect(others).toEqual([]);
    const { experimentId } = await w.start(token, "one");
    expect((await ended(w, token, experimentId)).experiment.counts).toMatchObject({ passed: 1 });
    expect(asked).toHaveLength(1);
    expect(asked[0]).toMatchObject({ agentId: shownJudge!.agentId, model: shownJudge!.model });
    const sent = JSON.parse(asked[0]!.text) as { artifacts: { name: string }[] };
    expect(sent.artifacts.map((a) => a.name)).toEqual(shownJudge!.artifacts);
    expect(Object.keys(sent).sort()).toEqual(["artifacts", "case", "expected"]);
    expect(asked[0]!.text).not.toContain("dear diary");
  });

  it("is sent nothing once the starter's credential has ended", async () => {
    let sent = 0;
    const w = await setup({
      judge: async (_agent, _question, { beforeSend }) => {
        await beforeSend?.();
        sent++;
        return { ...passes, text: JSON.stringify({ verdict: "pass", score: null, reason: "because" }) };
      },
    });
    const { token, credential } = await w.issue("laptop", "owner");
    const other = await w.issue("desk", "owner");
    await w.write("one.yaml", judged("writes"));
    const append = w.journal.append.bind(w.journal);
    vi.spyOn(w.journal, "append").mockImplementation(async (id, event) => {
      const appended = await append(id, event);
      if (event.type === "trial.finished") await w.credentials.revoke(credential.id);
      return appended;
    });
    const { experimentId } = await w.start(token, "one");
    await until(async () => (await w.get(other.token, experimentId)).experiment.held === "starter-credential");
    expect(sent).toBe(0);
    expect((await w.journal.state(experimentId))!.trials[0]).toMatchObject({ status: "finished", round: 0 });
  });
});

describe("an experiment whose record does not name its workflows", () => {
  it("runs and grades nothing more, for a full credential too, and can be read and cancelled", async () => {
    let sent = 0;
    const w = await setup({
      judge: async (_agent, _question, { beforeSend }) => {
        await beforeSend?.();
        sent++;
        return {
          agentId: "critic",
          text: JSON.stringify({ verdict: "pass", score: null, reason: "because" }),
          usage: { costs: [], costComplete: false },
        };
      },
    });
    const { token } = await w.issue("laptop", "owner");
    await w.write(
      "one.yaml",
      `
id: one
target: { workflow: writes }
cases: [{ id: a }]
repeats: 1
workspace: shared
graders: [{ id: kind, type: judge, agent: { role: critic }, rubric: Kind?, artifacts: [note] }]
`,
    );
    const { experimentId: whole } = await w.start(token, "one");
    await ended(w, token, whole);
    expect(sent).toBe(1);

    // The same journal without its pins, once as it ended and once as it was created.
    const [finished, open] = [newId("exp"), newId("exp")];
    const events = await w.journal.read(whole);
    for (const [id, copied] of [
      [finished, events],
      [open, events.slice(0, 1)],
    ] as const)
      for (const { v: _v, experimentId: _id, seq: _seq, at: _at, ...event } of copied)
        await w.journal.append(
          id,
          event.type === "experiment.created" ? { ...event, pins: { ...event.pins, workflows: {} } } : event,
        );
    const regrade = { experimentId: finished, trials: [{ trialId: "a.baseline.1", round: 1 }] };
    expect((await w.call(token, "evals.regrade", regrade)).error).toMatchObject({
      code: "EXPERIMENT_INVALID",
      details: { reason: "workflows" },
    });
    await w.close();

    const next = await setup({ dir: w.dir, credentials: w.credentials });
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect((await next.get(token, open)).experiment).toMatchObject({ state: "running", held: "stopped" });
    expect((await next.get(token, finished)).experiment.counts).toMatchObject({ passed: 1 });
    expect(await next.journal.read(open)).toHaveLength(1);
    expect(await next.journal.read(finished)).toHaveLength(events.length);
    expect(await next.orchestrator.listRuns()).toHaveLength(1);
    expect((await next.call(token, "evals.cancel", { experimentId: open })).result).toMatchObject({
      experiment: { state: "cancelled" },
    });
    expect(await next.orchestrator.listRuns()).toHaveLength(1);
    expect(sent).toBe(1);
  });
});

describe("evals.regrade", () => {
  it("asks the judges again once, from the round the person saw", async () => {
    let verdict = "fail";
    let asked = 0;
    const judge: EvalJudgeAsk = async () => {
      asked++;
      return {
        agentId: "critic",
        text: JSON.stringify({ verdict, score: null, reason: "because" }),
        usage: { costs: [], costComplete: false },
      };
    };
    const w = await setup({ judge });
    const { token } = await w.issue("laptop", "owner");
    await w.write(
      "one.yaml",
      `
id: one
target: { workflow: writes }
cases: [{ id: a }]
repeats: 1
workspace: shared
graders: [{ id: kind, type: judge, agent: { role: critic }, rubric: Kind?, artifacts: [note] }]
`,
    );
    const { experimentId } = await w.start(token, "one");
    expect((await ended(w, token, experimentId)).experiment.counts).toMatchObject({ failed: 1 });
    verdict = "pass";
    // Another owner sees all of it, but was never shown its judges.
    const other = await w.issue("desk", "owner");
    expect(
      (await w.call(other.token, "evals.regrade", { experimentId, trials: [{ trialId: "a.baseline.1", round: 1 }] }))
        .error?.code,
    ).toBe("AUTH_FORBIDDEN");
    expect(asked).toBe(1);
    const again = (trialId: string, round: number) =>
      w.call(token, "evals.regrade", { experimentId, trials: [{ trialId, round }] });
    expect((await again("a.baseline.9", 1)).error).toMatchObject({ details: { reason: "trial" } });
    expect((await again("a.baseline.1", 1)).ok).toBe(true);
    await until(async () => (await w.get(token, experimentId)).experiment.counts.passed === 1);
    await until(async () => (await w.get(token, experimentId)).experiment.regrading === undefined);
    expect((await again("a.baseline.1", 1)).error).toMatchObject({ code: "REVISION_STALE", details: { round: 2 } });
    expect((await w.journal.state(experimentId))!.trials[0]!.round).toBe(2);
    expect(await w.orchestrator.listRuns()).toHaveLength(1);
  });
});

it("runs experiments on a loopback daemon without sign-in", async () => {
  const w = await setup({ noAuth: true });
  await w.write("one.yaml", suite("one", "writes", 1));
  const { experimentId } = await w.start("", "one");
  expect((await ended(w, "", experimentId)).experiment).toMatchObject({ state: "completed", counts: { passed: 1 } });
});
