/**
 * #2005: `dashboard.runs`, `dashboard.run`, `dashboard.attention` and `dashboard.agents` on a real
 * daemon, over HTTP with bearer credentials. For six kinds of caller every row is one that
 * caller's own direct read returns; a run outside a caller's scope answers the not-found of a run
 * that does not exist; nothing planted in a run reaches a reply; a cursor does not outlive the
 * daemon that sealed it; and a caller past the read limit is refused without touching another.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  AgentSpecSchema,
  FakeClock,
  TemplateRegistry,
  WorkflowRegistry,
  parseWorkflow,
  silentLogger,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput, startDryRun } from "@orrery/engine";
import {
  DASHBOARD_AGENTS_METHOD,
  DASHBOARD_ATTENTION_METHOD,
  DASHBOARD_METHODS,
  DASHBOARD_READS_PER_MINUTE,
  DASHBOARD_RUN_METHOD,
  DASHBOARD_RUNS_METHOD,
  DASHBOARD_SESSION_METHOD,
  DashboardRateLimitDetailsSchema,
  DISPLAY_STATUSES,
  PROTOCOL_VERSION,
  discoveredOperations,
  isDashboardAttentionItem,
  isDashboardUnchanged,
  parseDashboardPacket,
  type AgentsListResult,
  type DashboardAgentsFullPacket,
  type DashboardAttentionFullPacket,
  type DashboardAttentionRow,
  type DashboardPacketKind,
  type DashboardPacketOf,
  type DashboardRun,
  type DashboardRunsFullPacket,
  type InputsListResult,
  type RunsGetResult,
  type RunsListResult,
} from "@orrery/protocol";
import { memoryStores, type Stores } from "@orrery/store";
import {
  AgentModel,
  ConfigModel,
  ControlModel,
  ReadModel,
  createDaemonIdentity,
  startDaemon,
  type DaemonHandle,
} from "@orrery/daemon";
import {
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  orchestratorResolver,
  type Permission,
  type PresetName,
} from "../src/auth/index.js";

const CANARIES = {
  variable: "SYNTHETIC-CANARY-LAUNCHVAR-t4Wm9Qc2Hx7Lb5Rd",
  output: "SYNTHETIC-CANARY-AGENTOUT-k8Zp3Vn6Jy1Fg0Sa",
  artifact: "SYNTHETIC-CANARY-ARTIFACT-d2Lx7Bq5Mw9Tc4Ne",
  error: "SYNTHETIC-CANARY-ERRTEXT-r6Hs1Yf8Kd3Pv0Zu",
  config: "SYNTHETIC-CANARY-CONFIG-j9Cb4Gt2Xn7Wq5Em",
  question: "SYNTHETIC-CANARY-QUESTION-a3Vk8Dm1Rz6Ly4Ho",
  option: "SYNTHETIC-CANARY-OPTION-m5Qe0Uj7Bt2Nc9Xs",
  command: "SYNTHETIC-CANARY-COMMAND-w1Fy6Sa4Gh8Kp3Tb",
  path: "SYNTHETIC-CANARY-WORKDIR-z7Nd2Ro9Cx5Vj1Ml",
  code: "SYNTHETIC-CANARY-ERRCODE-p0Ti5We3Ag8Bu6Yk",
} as const;

const gated = (id: string) => `
id: ${id}
name: ${id}
start: s
nodes:
  s: { type: start }
  gate:
    type: gate
    question: "${CANARIES.question}"
    options:
      - { id: ship, label: "${CANARIES.option}" }
      - hold
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'" }
  - { from: gate, to: held }
`;

interface Body {
  ok: boolean;
  result?: unknown;
  error?: { code: string; message: string; details?: Record<string, unknown> };
}
interface Options {
  stores?: Stores;
  clock?: FakeClock;
  credentials?: CredentialStore;
  ownership?: OwnershipStore;
}

const ORIGIN = {
  workspaceId: "0b6f3c1e-4a1d-4c7e-9a52-2d6f0f8f9a11",
  runId: "run_01JD0000000000000000000000",
  stepRunId: "step_01JD0000000000000000000000",
};

const dirs: string[] = [];
const closers: (() => unknown)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});
const flag = (on: boolean) => vi.stubEnv("ORRERY_EXPERIMENTAL", on ? "daemon-dashboard" : "");

async function harness(options: Options = {}) {
  const clock = options.clock ?? new FakeClock();
  const stores = options.stores ?? memoryStores(clock);
  const registry = new AgentRegistry(clock)
    .addHost(new LocalHost({ id: "local", type: "local" }))
    .addAgent(
      AgentSpecSchema.parse({
        id: "builder",
        name: "Builder",
        command: `/opt/${CANARIES.command}/agent`,
        hostId: "local",
        roles: ["build", "fix"],
        env: { API_TOKEN: CANARIES.config },
      }),
    )
    .addAgent(AgentSpecSchema.parse({ id: "reviewer", command: "reviewer-acp", hostId: "local" }))
    .addAgent(AgentSpecSchema.parse({ id: "spare", command: "codex-acp", hostId: "local" }));
  const orchestrator = new Orchestrator({
    stores,
    agents: registry,
    workflows: new WorkflowRegistry().register(parseWorkflow(gated("gated"))).register(parseWorkflow(gated("other"))),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    humanInput: new PausingHumanInput(),
    logger: silentLogger,
    clock,
    lease: { ttlMs: 120_000 },
  });
  const configDir = await mkdtemp(join(tmpdir(), "orrery-dashboard-2005-"));
  dirs.push(configDir);
  await writeFile(join(configDir, "orrery.config.yaml"), `# ${CANARIES.config}\nversion: 1\n`);
  const reads = new ReadModel({ orchestrator });
  const config = new ConfigModel({ configDir });
  const credentials = options.credentials ?? new CredentialStore();
  const ownership = options.ownership ?? new OwnershipStore();
  const audit = new MemoryAuditSink();
  const identity = createDaemonIdentity("11111111-1111-4111-8111-111111111111");
  const daemon: DaemonHandle = await startDaemon({
    orreryVersion: "0.0.0-dashboard",
    capabilities: ["runs.read", "runs.subscribe", "runs.control"],
    storeDir: `/srv/${CANARIES.config}/store`,
    reads,
    control: new ControlModel({ orchestrator, reads, config }),
    config,
    source: orchestrator,
    agents: new AgentModel({ orchestrator, reads }),
    identity,
    // `operator.discover` is offered only beside the host read; nothing here measures a host.
    hostResourceSource: { snapshot: () => Promise.reject(new Error("not measured")) },
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(orchestrator), audit },
  });
  closers.push(() => daemon.close());

  const rpc = async (token: string | undefined, method: string, params: unknown = {}) => {
    const res = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", ...(token ? { authorization: `Bearer ${token}` } : {}) },
      body: JSON.stringify({ kind: "request", id: 7, method, params }),
    });
    return { status: res.status, text: await res.clone().text(), body: (await res.json()) as Body };
  };
  const result = async <T>(token: string, method: string, params: unknown = {}): Promise<T> => {
    const { body } = await rpc(token, method, params);
    if (!body.ok) throw new Error(`${method}: ${JSON.stringify(body.error)}`);
    return body.result as T;
  };
  const issue = async (
    principal: string,
    grant: { preset: PresetName; workflows?: string[] } | { permissions: Permission[]; owned?: boolean },
  ) =>
    (
      await credentials.issue(
        "preset" in grant
          ? {
              principal,
              preset: grant.preset,
              ...(grant.workflows ? { scope: { workflows: grant.workflows, runs: "owned" as const } } : {}),
            }
          : {
              principal,
              permissions: grant.permissions,
              scope: { workflows: "*", runs: grant.owned ? "owned" : "all" },
            },
      )
    ).token;
  /** One dashboard read, held to its contract. */
  const packet = async <K extends DashboardPacketKind>(
    token: string,
    kind: K,
    params: unknown = {},
  ): Promise<DashboardPacketOf<K>> => {
    const parsed = parseDashboardPacket(await result(token, `dashboard.${kind}`, params), kind);
    if (!parsed.ok) throw new Error(`dashboard.${kind} does not fit its contract: ${JSON.stringify(parsed)}`);
    return parsed.value;
  };
  const full = async <K extends DashboardPacketKind>(token: string, kind: K, params: unknown = {}) => {
    const read = await packet(token, kind, params);
    if (isDashboardUnchanged(read)) throw new Error("unchanged");
    return read as Exclude<typeof read, { data: { unchanged: true } }>;
  };
  const start = async (token: string, workflowId: string, vars: Record<string, unknown> = {}) =>
    (await result<{ runId: string }>(token, "runs.start", { workflowId, vars })).runId;
  const answer = async (token: string, runId: string, optionId: string) => {
    const gate = (await orchestrator.pendingInputs(runId))[0]!;
    await result(token, "inputs.answer", { requestId: gate.id, runId, optionId });
  };
  return {
    daemon,
    clock,
    stores,
    orchestrator,
    registry,
    credentials,
    ownership,
    audit,
    identity,
    rpc,
    result,
    issue,
    packet,
    full,
    start,
    answer,
  };
}
type Harness = Awaited<ReturnType<typeof harness>>;

/** Every run row a caller's `dashboard.runs` lists, read a few at a time through its cursors. */
async function everyRun(h: Harness, token: string, status?: string[], limit = 3): Promise<DashboardRun[]> {
  const rows: DashboardRun[] = [];
  let cursor: string | undefined;
  for (let pages = 0; pages < 50; pages++) {
    const read: DashboardRunsFullPacket = await h.full(token, "runs", {
      limit,
      ...(status ? { status } : {}),
      ...(cursor ? { cursor } : {}),
    });
    const page = read.data.runs;
    if (page.state !== "ok") throw new Error(JSON.stringify(page));
    expect(page.value.restartRequired).toBe(false);
    expect(page.value.items.length).toBeLessThanOrEqual(limit);
    expect(page.value.truncated).toBe(page.value.nextCursor !== null);
    rows.push(...page.value.items);
    if (page.value.nextCursor === null) return rows;
    cursor = page.value.nextCursor;
  }
  throw new Error("dashboard.runs did not end");
}

/** Every attention row, likewise, and the waiting count each page stated. */
async function everyAttention(h: Harness, token: string, limit = 2) {
  const rows: DashboardAttentionRow[] = [];
  const waiting = new Set<number>();
  let cursor: string | undefined;
  for (let pages = 0; pages < 50; pages++) {
    const read: DashboardAttentionFullPacket = await h.full(token, "attention", {
      limit,
      ...(cursor ? { cursor } : {}),
    });
    const page = read.data.attention;
    if (page.state !== "ok") throw new Error(JSON.stringify(page));
    expect(page.value.items.length).toBeLessThanOrEqual(limit);
    expect(page.value.truncated).toBe(page.value.nextCursor !== null);
    rows.push(...page.value.items);
    waiting.add(page.value.waiting);
    if (page.value.nextCursor === null) return { rows, waiting: [...waiting] };
    cursor = page.value.nextCursor;
  }
  throw new Error("dashboard.attention did not end");
}

/**
 * A store that every kind of caller sees differently: runs of three owners in four statuses, a
 * delegated run and a run nobody owns, an agent at work on one of them, and agents in three
 * health states.
 */
async function populated(options: Options = {}) {
  const h = await harness(options);
  const tokens = {
    owner: await h.issue("owner", { preset: "owner" }),
    operator: await h.issue("operator", { preset: "operator" }),
    viewer: await h.issue("viewer", { preset: "viewer" }),
    client: await h.issue("client", { preset: "client" }),
    scoped: await h.issue("scoped", { preset: "client", workflows: ["other"] }),
    owned: await h.issue("owned", { permissions: ["runs.read", "runs.start", "inputs.answer"], owned: true }),
  };
  // client: one waiting with an agent on its step, one shipped, one held (a failure).
  const working = await h.start(tokens.client, "gated", { note: CANARIES.variable });
  const shipped = await h.start(tokens.client, "gated");
  const held = await h.start(tokens.client, "gated");
  await h.answer(tokens.client, shipped, "ship");
  await h.answer(tokens.client, held, "hold");
  // owned: two waiting, one held. scoped: one waiting run of the one workflow it may launch.
  const theirs = await h.start(tokens.owned, "gated");
  await h.start(tokens.owned, "other");
  await h.answer(tokens.owned, await h.start(tokens.owned, "gated"), "hold");
  await h.start(tokens.scoped, "other");
  // operator: one cancelled.
  const cancelled = await h.start(tokens.operator, "gated");
  await h.result(tokens.operator, "runs.cancel", { runId: cancelled });
  // A run another daemon delegated here and a run a CLI left: nobody's, so only `all` sees them.
  const delegated = (await h.orchestrator.startAndRun({ workflowId: "other", origin: ORIGIN })).run.id;
  await h.orchestrator.startAndRun({ workflowId: "gated" });
  // The agent whose turn the client's waiting step holds open, as an agent step records it.
  const gate = (await h.orchestrator.pendingInputs(working))[0]!;
  await h.stores.events.append({
    type: "agent.session.opened",
    runId: working,
    payload: {
      stepRunId: gate.stepRunId,
      sessionId: `session-${CANARIES.output}`,
      agentId: "builder",
      hostId: "local",
      cwd: `/srv/${CANARIES.path}/work`,
    },
  });
  h.registry.health.recordHandshake("builder", 12);
  h.registry.health.recordFailure("reviewer", new Error(`spawn failed: ${CANARIES.error}`));
  return { h, tokens, runs: { working, shipped, held, theirs, cancelled, delegated }, gate };
}

const CALLERS = ["owner", "operator", "viewer", "client", "scoped", "owned"] as const;

describe("flag off", () => {
  it("lists none of the row methods in hello.methods or discovery, and answers none", async () => {
    flag(false);
    const h = await harness();
    const owner = await h.issue("owner", { preset: "owner" });
    const hello = await h.result<{ methods: string[] }>(owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    const discovery = await h.result<{ operations: string[]; allOperations?: string[] }>(owner, "operator.discover");
    for (const method of [
      DASHBOARD_RUNS_METHOD,
      DASHBOARD_RUN_METHOD,
      DASHBOARD_ATTENTION_METHOD,
      DASHBOARD_AGENTS_METHOD,
    ]) {
      expect(DASHBOARD_METHODS).toContain(method);
      expect(hello.methods).not.toContain(method);
      expect(discoveredOperations(discovery)).not.toContain(method);
      expect((await h.rpc(owner, method, { runId: "run_x" })).body).toMatchObject({
        ok: false,
        error: { code: "PROTOCOL_METHOD" },
      });
    }
  });
});

describe("every row is one the caller's own direct read returns", () => {
  beforeEach(() => flag(true));

  it.each(CALLERS)(
    "dashboard.runs for %s: the rows of its own runs.list, in its order, for every status",
    async (name) => {
      const { h, tokens } = await populated();
      const token = tokens[name];
      const own = await h.result<RunsListResult>(token, "runs.list", { operations: true, limit: 500 });
      const rows = await everyRun(h, token);
      expect(rows.map((row) => row.runId)).toEqual(own.runs.map((run) => run.id));
      for (const [index, row] of rows.entries()) {
        const run = own.runs[index]!;
        expect(row).toMatchObject({
          workflowId: run.workflowId,
          status: run.status,
          title: run.name,
          createdAt: run.createdAt,
          updatedAt: run.operations!.lastActivityAt,
          observedSeq: run.operations!.lastSeq,
          steps: [],
          artifacts: [],
          detailCompleteness: { steps: "omitted", artifacts: "omitted" },
        });
        expect(row.parentRunId).toBe(run.parentRunId);
        expect(row.failure?.code).toBe(run.error?.code);
      }
      for (const status of DISPLAY_STATUSES) {
        const filtered = await h.result<RunsListResult>(token, "runs.list", { status: [status], limit: 500 });
        expect(
          (await everyRun(h, token, [status])).map((row) => row.runId),
          status,
        ).toEqual(filtered.runs.map((run) => run.id));
      }
      const active = await h.result<RunsListResult>(token, "runs.list", { status: ["waiting", "failed"], limit: 500 });
      expect((await everyRun(h, token, ["failed", "waiting"], 100)).map((row) => row.runId)).toEqual(
        active.runs.map((run) => run.id),
      );
    },
  );

  it("the six callers really see different stores", async () => {
    const { h, tokens } = await populated();
    const seen: Record<string, number> = {};
    for (const name of CALLERS) seen[name] = (await everyRun(h, tokens[name], undefined, 100)).length;
    expect(seen).toEqual({ owner: 10, operator: 10, viewer: 10, client: 3, scoped: 1, owned: 3 });
  });

  it.each(CALLERS)("dashboard.run for %s: its own runs.get, or the one not-found", async (name) => {
    const { h, tokens } = await populated();
    const token = tokens[name];
    const everything = await h.result<RunsListResult>(tokens.owner, "runs.list", { limit: 500 });
    const missing = await h.rpc(token, DASHBOARD_RUN_METHOD, { runId: "run_01JD00000000000000000000ZZ" });
    expect(missing.body).toMatchObject({ ok: false, error: { code: "RUN_NOT_FOUND" } });
    const anonymous = (text: string, runId: string) => text.replaceAll(runId, "<run>");
    let hidden = 0;
    for (const { id: runId } of everything.runs) {
      const own = await h.rpc(token, "runs.get", { runId, operations: true });
      const read = await h.rpc(token, DASHBOARD_RUN_METHOD, { runId });
      if (!own.body.ok) {
        // Not this caller's: byte for byte the answer for a run that does not exist.
        hidden += 1;
        expect(anonymous(read.text, runId)).toBe(anonymous(missing.text, "run_01JD00000000000000000000ZZ"));
        continue;
      }
      const direct = own.body.result as RunsGetResult;
      const parsed = parseDashboardPacket(read.body.result, "run");
      if (!parsed.ok || isDashboardUnchanged(parsed.value)) throw new Error(read.text);
      const { run, attention } = parsed.value.data;
      if (run.state !== "ok" || attention.state !== "ok") throw new Error(read.text);
      expect(run.value).toMatchObject({
        runId,
        workflowId: direct.run.workflowId,
        status: direct.run.status,
        title: direct.run.name,
        observedSeq: direct.lastSeq,
        detailCompleteness: { steps: "complete", artifacts: "omitted" },
      });
      expect(
        run.value.steps.map((step) => [step.stepRunId, step.nodeId, step.nodeType, step.status, step.attempt]),
      ).toEqual(direct.steps.map((step) => [step.id, step.nodeId, step.nodeType, step.status, step.attempt]));
      const asks = await h.result<InputsListResult>(token, "inputs.list", { runId });
      expect(
        attention.value.items.map((item) => (isDashboardAttentionItem(item) ? item.requestId : undefined)),
      ).toEqual(asks.inputs.map((input) => input.id));
      expect(attention.value.completeness).toBe("complete");
    }
    expect(hidden).toBe({ owner: 0, operator: 0, viewer: 0, client: 7, scoped: 9, owned: 7 }[name]);
  });

  it.each(CALLERS)(
    "dashboard.attention for %s: its own inputs.list, its waiting count and its failed runs",
    async (name) => {
      const { h, tokens } = await populated();
      const token = tokens[name];
      const asks = await h.result<InputsListResult>(token, "inputs.list", {});
      const failed = await h.result<RunsListResult>(token, "runs.list", { status: ["failed"], limit: 500 });
      const { rows, waiting } = await everyAttention(h, token);
      expect(waiting).toEqual([asks.waiting]);
      const items = rows.filter(isDashboardAttentionItem);
      expect(items).toHaveLength(rows.length);
      const gates = items.filter((item) => item.source !== "failure");
      expect(gates.map((item) => [item.requestId, item.runId, item.stepRunId, item.nodeId])).toEqual(
        asks.inputs.map((input) => [input.id, input.runId, input.stepRunId, input.nodeId]),
      );
      for (const [index, item] of gates.entries())
        expect(item).toMatchObject({
          source: "gate",
          lifetime: "durable",
          state: "pending",
          owner: "available",
          summary: asks.inputs[index]!.runName,
          openedAt: asks.inputs[index]!.requestedAt,
          evidence: { completeness: "omitted", artifactIds: [] },
        });
      // Asks first, then failures: never one after the other kind began.
      expect(items.map((item) => item.source !== "failure")).toEqual([
        ...gates.map(() => true),
        ...failed.runs.map(() => false),
      ]);
      expect(items.filter((item) => item.source === "failure").map((item) => [item.runId, item.failure?.code])).toEqual(
        failed.runs.map((run) => [run.id, run.error?.code]),
      );
      // One page at the largest size holds the same rows.
      const whole = await everyAttention(h, token, 100);
      expect(whole.rows).toEqual(rows);
    },
  );

  it.each(CALLERS)("dashboard.agents for %s: agents.list's health and slots, or forbidden", async (name) => {
    const { h, tokens, runs, gate } = await populated();
    const token = tokens[name];
    const own = await h.rpc(token, "agents.list");
    const hello = await h.result<{ sessionSlots: { inUse: number; queued: number; maxAgentSessions?: number } }>(
      token,
      "hello",
      { client: "test", protocol: PROTOCOL_VERSION },
    );
    const { agents, sessions, liveSessions }: DashboardAgentsFullPacket["data"] = (await h.full(token, "agents")).data;
    expect(sessions).toEqual({
      state: "ok",
      value: {
        inUse: hello.sessionSlots.inUse,
        queued: hello.sessionSlots.queued,
        ...(hello.sessionSlots.maxAgentSessions === undefined ? {} : { cap: hello.sessionSlots.maxAgentSessions }),
      },
    });
    if (!own.body.ok) {
      expect(own.body.error?.code).toBe("AUTH_FORBIDDEN");
      expect(agents).toEqual({ state: "forbidden" });
    } else {
      const listed = own.body.result as AgentsListResult;
      if (agents.state !== "ok") throw new Error(JSON.stringify(agents));
      expect(agents.value.completeness).toBe("complete");
      expect(agents.value.items.map((agent) => [agent.agentId, agent.health, agent.hostId, agent.roles])).toEqual(
        listed.agents.map((agent) => [agent.id, agent.state, agent.hostId, agent.roles]),
      );
      expect(agents.value.items.map((agent) => agent.health)).toEqual(["ok", "down", "unknown"]);
      expect(agents.value.items.map((agent) => agent.kind)).toEqual(listed.agents.map((agent) => agent.kind));
      for (const agent of agents.value.items) {
        const slots = listed.sessionSlots!;
        expect(agent.sessions).toEqual({
          inUse: slots.inUse.agents[agent.agentId] ?? 0,
          ...(slots.limits.agents[agent.agentId] === undefined ? {} : { cap: slots.limits.agents[agent.agentId] }),
        });
        expect(agent.lastHandshakeAt).toBe(listed.agents.find((other) => other.id === agent.agentId)!.lastHandshakeAt);
      }
      expect(agents.value.items[0]).toMatchObject({ name: "Builder", rolesCompleteness: "complete" });
      // The failure is the code the list records, and none of the text beside it.
      expect(listed.agents[1]!.lastError).toMatchObject({ code: "INTERNAL" });
      expect(agents.value.items[1]!.failure).toEqual({ code: "INTERNAL" });
      expect(agents.value.items[0]!.failure).toBeUndefined();
      // The slots part agrees with the list's own summary of them.
      expect(sessions).toMatchObject({
        value: { inUse: listed.sessionSlots!.inUse.total, queued: listed.sessionSlots!.queued },
      });
    }
    // A step in progress on an agent is listed only to a caller whose own runs include its run.
    if (liveSessions.state !== "ok") throw new Error(JSON.stringify(liveSessions));
    const visible = (await h.result<RunsListResult>(token, "runs.list", { limit: 500 })).runs.map((run) => run.id);
    for (const row of liveSessions.value.items) expect(visible).toContain(row.runId);
    const expected = visible.includes(runs.working)
      ? [
          {
            // The host is named only to a caller whose own agents.list names it.
            agent: own.body.ok ? { agentId: "builder", hostId: "local" } : { agentId: "builder" },
            runId: runs.working,
            stepRunId: gate.stepRunId,
            nodeId: "gate",
            status: "waiting",
            since: expect.any(String),
          },
        ]
      : [];
    expect(liveSessions.value).toEqual({ items: expected, completeness: "complete" });
  });

  it("answers forbidden for each part a caller lacks, reads nothing for it, and audits no denial", async () => {
    const { h, runs } = await populated();
    const probe = await h.issue("probe", { permissions: ["host.telemetry.read"], owned: true });
    const agentsOnly = await h.issue("agents-only", { permissions: ["agents.read"] });
    expect((await h.full(probe, "runs")).data).toEqual({ runs: { state: "forbidden" } });
    expect((await h.full(probe, "attention")).data).toEqual({ attention: { state: "forbidden" } });
    expect((await h.full(probe, "agents")).data).toMatchObject({
      agents: { state: "forbidden" },
      sessions: { state: "ok" },
      liveSessions: { state: "forbidden" },
    });
    // Without the grant the answer is the same for a run that exists and one that does not.
    const forbidden = { run: { state: "forbidden" }, attention: { state: "forbidden" } };
    expect((await h.full(probe, "run", { runId: runs.working })).data).toEqual(forbidden);
    expect((await h.full(probe, "run", { runId: "run_01JD00000000000000000000ZZ" })).data).toEqual(forbidden);
    expect((await h.full(agentsOnly, "agents")).data).toMatchObject({
      agents: { state: "ok" },
      liveSessions: { state: "forbidden" },
    });
    expect(h.audit.records.filter((record) => record.event === "authz.denied")).toEqual([]);
    // The same caller is refused, and audited, when it makes the read itself.
    expect((await h.rpc(probe, "runs.list")).body).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
  });

  it("names the agent's host on a run row only for a caller whose own agents.list names it", async () => {
    const { h, tokens, runs, gate } = await populated();
    const row = async (token: string) =>
      (await everyRun(h, token, undefined, 100)).find((r) => r.runId === runs.working)!;
    expect((await row(tokens.viewer)).currentStep).toEqual({
      agent: { agentId: "builder", hostId: "local" },
      waitingOn: "human-input",
      waitingSince: expect.any(String),
    });
    // The client reads its own run and its agent, and may not read agents: no host.
    expect((await row(tokens.client)).currentStep).toMatchObject({ agent: { agentId: "builder" } });
    expect((await row(tokens.client)).currentStep!.agent).not.toHaveProperty("hostId");
    // The detail names the step, and the ask names the host the ask itself carries.
    const detail = (await h.full(tokens.client, "run", { runId: runs.working })).data;
    if (detail.run.state !== "ok" || detail.attention.state !== "ok") throw new Error(JSON.stringify(detail));
    expect(detail.run.value.currentStep).toMatchObject({
      stepRunId: gate.stepRunId,
      nodeId: "gate",
      agent: { agentId: "builder" },
      waitingOn: "human-input",
    });
    expect(detail.attention.value.items[0]).toMatchObject({ agent: { agentId: "builder", hostId: "local" } });
  });

  it("names the daemon that delegated a run, and no parent run for it", async () => {
    const { h, tokens, runs } = await populated();
    const direct = await h.result<RunsGetResult>(tokens.viewer, "runs.get", { runId: runs.delegated });
    expect(direct.run.origin).toEqual(ORIGIN);
    const listed = (await everyRun(h, tokens.viewer, undefined, 100)).find((row) => row.runId === runs.delegated)!;
    expect(listed.delegatedBy).toEqual(ORIGIN);
    expect(listed.parentRunId).toBeUndefined();
    const detail = (await h.full(tokens.viewer, "run", { runId: runs.delegated })).data.run;
    expect(detail).toMatchObject({ state: "ok", value: { delegatedBy: ORIGIN } });
    // Nobody owns it, so a caller limited to its own runs is not told it exists.
    expect((await everyRun(h, tokens.client, undefined, 100)).some((row) => row.delegatedBy)).toBe(false);
    for (const row of await everyRun(h, tokens.viewer, undefined, 100))
      if (row.runId !== runs.delegated) expect(row.delegatedBy).toBeUndefined();
  });

  it("answers the one not-found for a dry run, which no list here shows", async () => {
    const { h, tokens } = await populated();
    const handle = await startDryRun(h.orchestrator, { definition: parseWorkflow(gated("gated")) });
    await handle.done;
    const dry = handle.runId;
    // The owner's own read answers it, and the dashboard does not.
    expect((await h.rpc(tokens.owner, "runs.get", { runId: dry })).body.ok).toBe(true);
    expect((await everyRun(h, tokens.owner, undefined, 100)).map((row) => row.runId)).not.toContain(dry);
    const missing = await h.rpc(tokens.owner, DASHBOARD_RUN_METHOD, { runId: "run_01JD00000000000000000000ZZ" });
    expect((await h.rpc(tokens.owner, DASHBOARD_RUN_METHOD, { runId: dry })).text.replaceAll(dry, "<run>")).toBe(
      missing.text.replaceAll("run_01JD00000000000000000000ZZ", "<run>"),
    );
  });
});

describe("bounds and cursors on a real daemon", () => {
  beforeEach(() => flag(true));

  it("holds a page to 100 rows, defaults to 50 and says truncated", async () => {
    const h = await harness();
    const viewer = await h.issue("viewer", { preset: "viewer" });
    for (let i = 0; i < 104; i++) await h.orchestrator.startAndRun({ workflowId: "gated" });
    const page = async (params: unknown) => {
      const runs = (await h.full(viewer, "runs", params)).data.runs;
      if (runs.state !== "ok") throw new Error(JSON.stringify(runs));
      return runs.value;
    };
    const byDefault = await page({});
    expect(byDefault).toMatchObject({ truncated: true, restartRequired: false });
    expect(byDefault.items).toHaveLength(50);
    const largest = await page({ limit: 100 });
    expect(largest.items).toHaveLength(100);
    expect(largest).toMatchObject({ truncated: true });
    const rest = await page({ limit: 100, cursor: largest.nextCursor });
    expect(rest).toMatchObject({ truncated: false, nextCursor: null });
    expect(rest.items).toHaveLength(4);
    expect(new Set([...largest.items, ...rest.items].map((row) => row.runId)).size).toBe(104);
    for (const params of [{ limit: 101 }, { limit: 0 }, { status: [] }, { status: ["ninth"] }, { cursor: "" }])
      expect((await h.rpc(viewer, DASHBOARD_RUNS_METHOD, params)).body).toMatchObject({
        ok: false,
        error: { code: "PROTOCOL_MESSAGE" },
      });
    // 104 open gates: the attention page is bounded the same way, and the count is not the page's.
    const attention = (await h.full(viewer, "attention", { limit: 100 })).data.attention;
    if (attention.state !== "ok") throw new Error(JSON.stringify(attention));
    expect(attention.value.items).toHaveLength(100);
    expect(attention.value).toMatchObject({ waiting: 104, truncated: true, restartRequired: false });
    expect((await h.rpc(viewer, DASHBOARD_ATTENTION_METHOD, { limit: 101 })).body).toMatchObject({
      ok: false,
      error: { code: "PROTOCOL_MESSAGE" },
    });
  }, 60_000);

  it("answers restartRequired to a cursor from before a restart, over the same store and credential", async () => {
    const clock = new FakeClock();
    const stores = memoryStores(clock);
    const credentials = new CredentialStore();
    const ownership = new OwnershipStore();
    const before = await harness({ stores, clock, credentials, ownership });
    const viewer = await before.issue("viewer", { preset: "viewer" });
    for (let i = 0; i < 5; i++) await before.orchestrator.startAndRun({ workflowId: "gated" });
    const runs = (await before.full(viewer, "runs", { limit: 2 })).data.runs;
    const attention = (await before.full(viewer, "attention", { limit: 2 })).data.attention;
    if (runs.state !== "ok" || attention.state !== "ok") throw new Error("first pages");
    // Each cursor continues its page on the daemon that sealed it.
    expect((await before.full(viewer, "runs", { limit: 2, cursor: runs.value.nextCursor })).data.runs).toMatchObject({
      value: { restartRequired: false, items: [{}, {}] },
    });
    await before.daemon.close();

    const after = await harness({ stores, clock, credentials, ownership });
    expect((await after.full(viewer, "runs", { limit: 2, cursor: runs.value.nextCursor })).data.runs).toEqual({
      state: "ok",
      value: { items: [], nextCursor: null, truncated: false, restartRequired: true },
    });
    expect(
      (await after.full(viewer, "attention", { limit: 2, cursor: attention.value.nextCursor })).data.attention,
    ).toEqual({
      state: "ok",
      value: { items: [], waiting: 5, nextCursor: null, truncated: false, restartRequired: true },
    });
    // Page one, read again, is the same rows.
    expect((await after.full(viewer, "runs", { limit: 2 })).data.runs).toMatchObject({
      value: { items: runs.value.items, restartRequired: false },
    });
  });

  it("answers restartRequired to another caller's cursor, another filter's, and one that was altered", async () => {
    const h = await harness();
    const viewer = await h.issue("viewer", { preset: "viewer" });
    const owner = await h.issue("owner", { preset: "owner" });
    for (let i = 0; i < 4; i++) await h.orchestrator.startAndRun({ workflowId: "gated" });
    const first = (await h.full(viewer, "runs", { limit: 2, status: ["waiting"] })).data.runs;
    if (first.state !== "ok") throw new Error("first page");
    const cursor = first.value.nextCursor!;
    const restart = { state: "ok", value: { items: [], nextCursor: null, truncated: false, restartRequired: true } };
    const read = async (token: string, params: object) =>
      (await h.full(token, "runs", { limit: 2, ...params })).data.runs;
    expect(await read(viewer, { status: ["waiting"], cursor })).toMatchObject({ value: { restartRequired: false } });
    expect(await read(owner, { status: ["waiting"], cursor })).toEqual(restart);
    expect(await read(viewer, { cursor })).toEqual(restart);
    expect(await read(viewer, { status: ["waiting", "failed"], cursor })).toEqual(restart);
    expect(await read(viewer, { status: ["waiting"], cursor: `${cursor}x` })).toEqual(restart);
    expect(await read(viewer, { status: ["waiting"], cursor: `x${cursor}` })).toEqual(restart);
    expect(await read(viewer, { status: ["waiting"], cursor: "not.a.cursor" })).toEqual(restart);
    // A runs cursor is not an attention cursor.
    expect((await h.full(viewer, "attention", { cursor })).data.attention).toMatchObject({
      value: { items: [], restartRequired: true, waiting: 4 },
    });
  });
});

describe("since on a real daemon, with a fake clock", () => {
  beforeEach(() => flag(true));

  it("answers unchanged while only the clock moves, and a new packet when a lease lapses with no new event", async () => {
    const h = await harness();
    const owner = await h.issue("owner", { preset: "owner" });
    const viewer = await h.issue("viewer", { preset: "viewer" });
    const runId = await h.start(owner, "gated");
    // Another process resumed the run and holds its lease: it is running for as long as that lasts.
    await h.stores.events.append({ type: "run.resumed", runId, payload: {} });
    await h.stores.leases.acquire({ resource: `run:${runId}`, holder: "another-process", ttlMs: 60_000 });
    const first = await h.full(viewer, "runs");
    const detail = await h.full(viewer, "run", { runId });
    expect(first.data.runs).toMatchObject({ value: { items: [{ runId, status: "running" }] } });
    const seq = first.data.runs.state === "ok" ? first.data.runs.value.items[0]!.observedSeq : -1;

    for (const elapsed of [1, 30_000, 29_998]) {
      h.clock.advance(elapsed);
      const again = await h.packet(viewer, "runs", { since: first.revision });
      expect(isDashboardUnchanged(again), `after ${elapsed} ms`).toBe(true);
      expect(again.revision).toBe(first.revision);
      expect(isDashboardUnchanged(await h.packet(viewer, "run", { runId, since: detail.revision }))).toBe(true);
    }
    // The packet's clock moved all the while; its revision did not.
    expect((await h.packet(viewer, "runs", { since: first.revision })).asOf).toBeDefined();

    // The lease's last millisecond passes. Nothing was appended: the status is a read's.
    h.clock.advance(2);
    const stale = await h.packet(viewer, "runs", { since: first.revision });
    if (isDashboardUnchanged(stale)) throw new Error("a run turned stale and the revision did not move");
    expect(stale.revision).not.toBe(first.revision);
    expect(stale.data.runs).toMatchObject({ value: { items: [{ runId, status: "stale", observedSeq: seq }] } });
    const staleDetail = await h.packet(viewer, "run", { runId, since: detail.revision });
    if (isDashboardUnchanged(staleDetail)) throw new Error("the detail did not move");
    expect(staleDetail.data.run).toMatchObject({ value: { status: "stale", observedSeq: seq } });
    // And it holds from there, however long the clock runs.
    h.clock.advance(3_600_000);
    expect(isDashboardUnchanged(await h.packet(viewer, "runs", { since: stale.revision }))).toBe(true);
  });

  it("moves a page's revision when a row changes, and never matches another page or caller", async () => {
    const h = await harness();
    const owner = await h.issue("owner", { preset: "owner" });
    const viewer = await h.issue("viewer", { preset: "viewer" });
    const runId = await h.start(owner, "gated");
    await h.start(owner, "gated");
    const runs = await h.full(viewer, "runs");
    const attention = await h.full(viewer, "attention");
    const agents = await h.full(viewer, "agents");
    for (const [kind, held] of [
      ["runs", runs],
      ["attention", attention],
      ["agents", agents],
    ] as const)
      expect(isDashboardUnchanged(await h.packet(viewer, kind, { since: held.revision })), kind).toBe(true);
    // The same rows under other parameters, or for another principal, are another packet.
    expect(isDashboardUnchanged(await h.packet(viewer, "runs", { limit: 2, since: runs.revision }))).toBe(false);
    expect(isDashboardUnchanged(await h.packet(viewer, "runs", { status: ["waiting"], since: runs.revision }))).toBe(
      false,
    );
    expect(isDashboardUnchanged(await h.packet(owner, "runs", { since: runs.revision }))).toBe(false);
    expect(isDashboardUnchanged(await h.packet(viewer, "attention", { since: runs.revision }))).toBe(false);

    await h.answer(owner, runId, "hold");
    const moved = await h.packet(viewer, "runs", { since: runs.revision });
    if (isDashboardUnchanged(moved)) throw new Error("a run failed and the revision did not move");
    expect(isDashboardUnchanged(await h.packet(viewer, "attention", { since: attention.revision }))).toBe(false);
    // No agent changed.
    expect(isDashboardUnchanged(await h.packet(viewer, "agents", { since: agents.revision }))).toBe(true);
    h.registry.health.recordHandshake("spare", 4);
    expect(isDashboardUnchanged(await h.packet(viewer, "agents", { since: agents.revision }))).toBe(false);
  });
});

describe("the read limit on a real daemon", () => {
  beforeEach(() => flag(true));

  it("refuses a caller past 120 reads a minute with the typed refusal, and leaves every other caller alone", async () => {
    const h = await harness();
    const busy = await h.issue("busy", { preset: "viewer" });
    const quiet = await h.issue("quiet", { preset: "viewer" });
    await h.orchestrator.startAndRun({ workflowId: "gated" });
    // More than a minute's worth at once, across every method: they share one limit.
    const methods = [
      DASHBOARD_SESSION_METHOD,
      DASHBOARD_RUNS_METHOD,
      DASHBOARD_ATTENTION_METHOD,
      DASHBOARD_AGENTS_METHOD,
    ];
    const replies = await Promise.all(
      Array.from({ length: DASHBOARD_READS_PER_MINUTE + 30 }, (_, i) => h.rpc(busy, methods[i % methods.length]!)),
    );
    const refused = replies.filter((reply) => !reply.body.ok);
    const answered = replies.length - refused.length;
    // A few are earned back while the burst is served; never thirty.
    expect(answered).toBeGreaterThanOrEqual(DASHBOARD_READS_PER_MINUTE);
    expect(answered).toBeLessThan(DASHBOARD_READS_PER_MINUTE + 15);
    for (const reply of refused) {
      expect(reply.status).toBe(200);
      expect(reply.body.error).toMatchObject({ code: "RATE_LIMITED", details: { retryable: true } });
      const details = DashboardRateLimitDetailsSchema.parse(reply.body.error!.details);
      expect(details.retryAfterMs).toBeGreaterThan(0);
      expect(details.retryAfterMs).toBeLessThanOrEqual(500);
    }
    // The refused caller's next read is refused too, whichever method it is.
    expect((await h.rpc(busy, DASHBOARD_RUN_METHOD, { runId: "run_x" })).body.error?.code).toBe("RATE_LIMITED");
    // Another credential of the same preset reads as if nothing had happened.
    for (const kind of ["session", "overview", "runs", "attention", "agents"] as const)
      expect(await h.packet(quiet, kind), kind).toMatchObject({ kind });
    // The limit is the dashboard's: the busy caller's own direct reads are not counted or refused.
    expect((await h.rpc(busy, "runs.list")).body.ok).toBe(true);
    // A refusal is not an authorization event.
    expect(h.audit.records.filter((record) => record.event === "authz.denied")).toEqual([]);
  });
});

describe("canaries: nothing a run, an ask, an agent or the configuration holds reaches a row", () => {
  beforeEach(() => flag(true));

  it("lists the planted work, by status and structure only", async () => {
    const { h, tokens, runs } = await populated();
    const failing = await h.start(tokens.owner, "gated", { note: CANARIES.variable });
    const gate = (await h.orchestrator.pendingInputs(runs.working))[0]!;
    await h.stores.events.append({
      type: "agent.update",
      runId: runs.working,
      payload: {
        stepRunId: gate.stepRunId,
        sessionId: "s-1",
        update: { kind: "agent_message_chunk", text: CANARIES.output },
      },
    });
    await h.stores.events.append({
      type: "run.failed",
      runId: failing,
      payload: {
        error: {
          code: "STEP_TIMEOUT",
          message: `the build failed: ${CANARIES.error}`,
          details: { path: `/srv/${CANARIES.path}`, stderr: CANARIES.error },
        },
      },
    });
    // An error whose code is not a machine word is text too.
    const worded = await h.start(tokens.owner, "gated");
    await h.stores.events.append({
      type: "run.failed",
      runId: worded,
      payload: { error: { code: `failed: ${CANARIES.code}`, message: CANARIES.error } },
    });
    h.registry.health.recordFailure("builder", new Error(`spawn failed: ${CANARIES.error}`));

    // Each canary is really there for the owner's direct reads.
    const visible = async (method: string, params: unknown, canary: string) =>
      expect((await h.rpc(tokens.owner, method, params)).text, `${method} ${canary}`).toContain(canary);
    await visible("runs.get", { runId: runs.working }, CANARIES.variable);
    await visible("runs.events", { runId: failing }, CANARIES.path);
    await visible("runs.events", { runId: runs.working }, `/srv/${CANARIES.path}/work`);
    await visible("runs.events", { runId: runs.working }, CANARIES.output);
    await visible("runs.list", { status: ["failed"] }, CANARIES.error);
    await visible("runs.list", { status: ["failed"] }, CANARIES.code);
    await visible("inputs.list", {}, CANARIES.question);
    await visible("inputs.list", {}, CANARIES.option);
    await visible("agents.list", {}, CANARIES.command);
    await visible("agents.list", {}, CANARIES.error);
    await visible("config.get", {}, CANARIES.config);

    const replies: string[] = [];
    const everything = await h.result<RunsListResult>(tokens.owner, "runs.list", { limit: 500 });
    for (const token of [tokens.owner, tokens.viewer, tokens.client]) {
      for (const [method, params] of [
        [DASHBOARD_RUNS_METHOD, { limit: 100 }],
        [DASHBOARD_RUNS_METHOD, { status: ["failed"] }],
        [DASHBOARD_ATTENTION_METHOD, { limit: 100 }],
        [DASHBOARD_AGENTS_METHOD, {}],
        ...everything.runs.map((run) => [DASHBOARD_RUN_METHOD, { runId: run.id }] as const),
      ] as const)
        replies.push((await h.rpc(token, method, params)).text);
    }
    // The rows cover the planted work: the failures are listed with their codes, the ask with its
    // place, the agent with its health.
    const rows = await everyRun(h, tokens.owner, ["failed"], 100);
    expect(rows.find((row) => row.runId === failing)).toMatchObject({
      status: "failed",
      failure: { code: "STEP_TIMEOUT" },
    });
    expect(rows.find((row) => row.runId === worded)).toMatchObject({ status: "failed", failure: { code: "UNKNOWN" } });
    const attention = await everyAttention(h, tokens.owner, 100);
    expect(attention.rows.filter(isDashboardAttentionItem).map((item) => item.failure?.code)).toContain("STEP_TIMEOUT");
    expect(attention.rows.some((item) => isDashboardAttentionItem(item) && item.requestId === gate.id)).toBe(true);
    const agents = (await h.full(tokens.owner, "agents")).data.agents;
    expect(agents).toMatchObject({
      value: { items: [{ agentId: "builder", health: "down", failure: { code: "INTERNAL" } }, {}, {}] },
    });

    expect(replies.length).toBeGreaterThan(30);
    for (const reply of replies) {
      for (const [name, canary] of Object.entries(CANARIES)) {
        expect(reply, name).not.toContain(canary);
        // Nor any eight-character window of its tail, whatever the case.
        const tail = canary.slice(canary.lastIndexOf("-") + 1).toLowerCase();
        for (let i = 0; i + 8 <= tail.length; i++)
          expect(reply.toLowerCase(), name).not.toContain(tail.slice(i, i + 8));
      }
      for (const token of Object.values(tokens)) expect(reply).not.toContain(token);
      // No answered packet names a member that could hold what is withheld. (A refusal is the
      // daemon's own error, with the message of a run that is not found.)
      if (!reply.includes('"ok":true')) continue;
      for (const member of ["vars", "question", "options", "message", "command", "cwd", "path", "workspace"])
        expect(reply, member).not.toContain(`"${member}":`);
    }
  });
});
