/**
 * #2005: the dashboard's row reads over a scripted source. What the facade and the projection
 * module themselves decide: each part's grant before its read, the fields kept of a read, the
 * bounds of a reply and where its next page starts, a cursor's binding, the revision, the last
 * check of the caller, and the read limit.
 */
import { describe, expect, it } from "vitest";
import {
  DASHBOARD_AGENTS_METHOD,
  DASHBOARD_ATTENTION_METHOD,
  DASHBOARD_READS_PER_MINUTE,
  DASHBOARD_RUN_METHOD,
  DASHBOARD_RUNS_METHOD,
  DASHBOARD_SESSION_METHOD,
  DashboardAgentsParamsSchema,
  DashboardAttentionParamsSchema,
  DashboardRunParamsSchema,
  DashboardRunsParamsSchema,
  PROJECTION_MAX_PAGE_SIZE,
  PROJECTION_PACKET_BYTES,
  PROJECTION_SUMMARY_LENGTH,
  PROTOCOL_VERSION,
  compareRunsListOrder,
  isDashboardAttentionItem,
  isDashboardUnchanged,
  parseDashboardPacket,
  parseRunsListCursor,
  type DashboardAgentsFullPacket,
  type DashboardAttentionFullPacket,
  type DashboardPacketKind,
  type DashboardRunFullPacket,
  type DashboardRunsFullPacket,
  type DisplayStatus,
} from "@orrery/protocol";
import { OrreryError } from "@orrery/core";
import {
  DASHBOARD_FACADE_READS,
  dashboardMethods,
  type DashboardFacadeRead,
  type DashboardFacadeSource,
  type MethodContext,
} from "@orrery/daemon";
import {
  PRESETS,
  authForbidden,
  authInvalid,
  type Permission,
  type Principal,
  type ResourceScope,
} from "../src/auth/index.js";
import { ReadLimiter } from "../src/dashboard/rate-limit.js";
import { RowBudget, publicTitle } from "../src/read-projections.js";

const identity = {
  workspaceId: "11111111-1111-4111-8111-111111111111",
  instanceId: "22222222-2222-4222-8222-222222222222",
};
const CANARY = "SYNTHETIC-CANARY-ROWS-h4Tn8Wq1Zc6Lp3Xv";
const T0 = Date.parse("2026-10-04T10:00:00.000Z");
const at = (minutes: number) => new Date(T0 + minutes * 60_000).toISOString();

function who(id: string, permissions: readonly Permission[], scope: ResourceScope = PRESETS.owner.scope): Principal {
  return { id, kind: "credential", credentialId: `cred-${id}`, permissions: new Set(permissions), scope };
}
const owner = () => who("owner", PRESETS.owner.permissions);
/** Reads runs and nothing about agents. */
const runsOnly = () => who("runs-only", ["runs.read"]);
/** Reads agents and no run. */
const agentsOnly = () => who("agents-only", ["agents.read"]);

interface Run {
  id: string;
  name: string;
  workflowId: string;
  status: DisplayStatus;
  createdAt: string;
  startedAt?: string;
  finishedAt?: string;
  waitingOn?: string;
  waitingSince?: string;
  agentId?: string;
  error?: { code: string; message: string; details?: unknown };
  dryRun?: object;
  origin?: { workspaceId: string; runId: string; stepRunId?: string };
  lastSeq: number;
  lastActivityAt: string;
  steps: Record<string, unknown>[];
  /** The read cannot say what the run's last event is. */
  moving?: boolean;
}
interface Ask {
  id: string;
  kind: "decision" | "permission" | "question";
  runId: string;
  runName: string;
  stepRunId: string;
  nodeId?: string;
  requestedAt: string;
  agent?: { id: string; hostId: string };
  live?: { state: "pending" | "accepting" | "expired" | "owner-unavailable" };
}

const run = (index: number, over: Partial<Run> = {}): Run => ({
  id: `run-${String(index).padStart(4, "0")}`,
  name: `Run ${index}`,
  workflowId: "build",
  status: "running",
  createdAt: at(index),
  startedAt: at(index),
  lastSeq: 7,
  lastActivityAt: at(index + 1),
  steps: [],
  ...over,
});
const step = (index: number, over: Record<string, unknown> = {}) => ({
  id: `step-${String(index).padStart(4, "0")}`,
  nodeId: `node-${index}`,
  nodeType: "agent",
  attempt: 1,
  status: "succeeded",
  scheduledAt: at(index),
  startedAt: at(index),
  finishedAt: at(index),
  // What a step holds that no row may.
  prompt: CANARY,
  outputArtifactIds: [CANARY],
  agentSessionId: CANARY,
  ...over,
});
const ask = (index: number, over: Partial<Ask> = {}): Ask => ({
  id: `input-${String(index).padStart(4, "0")}`,
  kind: "decision",
  runId: `run-${String(index).padStart(4, "0")}`,
  runName: `Run ${index}`,
  stepRunId: `step-${index}`,
  nodeId: "gate",
  requestedAt: at(index),
  ...over,
});

function facade(start: Principal = owner(), boot: { limitKey?: DashboardFacadeSource["limitKey"] } = {}) {
  const state = {
    principal: start,
    clock: 0,
    runs: [] as Run[],
    asks: [] as Ask[],
    agents: [
      { id: "builder", name: "Builder", kind: "claude", hostId: "host-a", roles: ["build"], state: "ok" },
      { id: "reviewer", hostId: "host-b", roles: ["review"], state: "down", lastError: { code: "AGENT_SPAWN" } },
    ] as Record<string, unknown>[],
    slots: {
      limits: { agents: { builder: 2 } as Record<string, number> },
      inUse: { agents: { builder: 1 } as Record<string, number>, total: 1 },
      queued: 0,
    },
    answered: new Set<string>(DASHBOARD_FACADE_READS),
    fail: new Map<string, unknown>(),
    /** Run inside the next read, to move the caller's authority or the store mid-call. */
    during: undefined as (() => void) | undefined,
  };
  const calls: [string, any][] = [];
  const summary = (row: Run, operations: boolean) => ({
    id: row.id,
    name: row.name,
    workflowId: row.workflowId,
    status: row.status,
    createdAt: row.createdAt,
    startedAt: row.startedAt,
    finishedAt: row.finishedAt,
    waitingOn: row.waitingOn,
    waitingSince: row.waitingSince,
    agentId: row.agentId,
    error: row.error,
    dryRun: row.dryRun,
    origin: row.origin,
    ...(operations && !row.moving
      ? { operations: { lastSeq: row.lastSeq, lastActivityAt: row.lastActivityAt, attempt: 3 } }
      : {}),
    // What a run holds that no row may.
    vars: { token: CANARY },
    workspace: { cwd: `/srv/${CANARY}` },
    startedBy: { principalId: CANARY },
    waitingDetail: CANARY,
  });
  const answers: Record<DashboardFacadeRead, (params: any) => unknown> = {
    hello: () => ({
      protocol: PROTOCOL_VERSION,
      orreryVersion: "0.0.0-test",
      sessionSlots: { inUse: 1, queued: 0, maxAgentSessions: 4 },
      storeDir: `/srv/${CANARY}`,
    }),
    "runs.list": (params) => {
      const from = params.cursor === undefined ? undefined : parseRunsListCursor(params.cursor);
      if (params.cursor !== undefined && from === undefined) throw new OrreryError("RUN_STATE", "bad cursor");
      const wanted = (params.status as DisplayStatus[] | undefined) ?? undefined;
      const rows = state.runs
        .filter((row) => row.dryRun === undefined && (wanted === undefined || wanted.includes(row.status)))
        .toSorted(compareRunsListOrder)
        .filter((row) => from === undefined || compareRunsListOrder(from, row) < 0);
      const page = rows.slice(0, params.limit ?? 50);
      const last = page.at(-1);
      return {
        runs: page.map((row) => summary(row, params.operations === true)),
        total: rows.length,
        ...(rows.length > page.length && last ? { nextCursor: `${last.createdAt}|${last.id}` } : {}),
        asOf: at(0),
      };
    },
    "artifacts.list": () => ({ artifacts: [], total: 0 }),
    "files.stat": () => ({}),
    "runs.get": (params) => {
      const row = state.runs.find((candidate) => candidate.id === params.runId);
      if (!row) throw new OrreryError("RUN_NOT_FOUND", `run ${params.runId} not found: ${CANARY}`, { why: CANARY });
      return {
        run: summary(row, params.operations === true),
        steps: row.steps,
        lastSeq: row.lastSeq,
        vars: { token: CANARY },
        artifacts: [{ id: CANARY }],
        traversal: [{ nodeId: CANARY }],
      };
    },
    "inputs.list": (params) => {
      const inputs = state.asks.filter((input) => params.runId === undefined || input.runId === params.runId);
      return {
        waiting: inputs.length,
        inputs: inputs.map((input) => ({
          ...input,
          question: CANARY,
          options: [{ id: CANARY, label: CANARY }],
          context: { files: [CANARY] },
          toolCall: { arguments: CANARY },
        })),
      };
    },
    "agents.list": () => ({
      agents: state.agents.map((agent) => ({
        ...agent,
        command: `/opt/${CANARY}/agent`,
        env: { KEY: CANARY },
        ...(agent.lastError ? { lastError: { ...agent.lastError, message: CANARY } } : {}),
      })),
      sessionSlots: state.slots,
      claims: [{ workItemId: CANARY }],
    }),
    "operator.hostResources": () => {
      throw new Error("the row reads take nothing from the host");
    },
  };
  const source: DashboardFacadeSource = {
    identity,
    role: "standalone",
    startedAt: new Date("2026-10-04T09:00:00.000Z"),
    readOnly: false,
    draining: () => false,
    current: () => state.principal,
    answers: (method) => state.answered.has(method),
    read: async (method, params) => {
      calls.push([method, params]);
      const during = state.during;
      state.during = undefined;
      during?.();
      if (state.fail.has(method)) throw state.fail.get(method);
      return answers[method](params);
    },
    now: () => new Date(T0 + 86_400_000 + state.clock),
    monotonicMs: () => state.clock,
    ...(boot.limitKey ? { limitKey: boot.limitKey } : {}),
  };
  const table = dashboardMethods(source);
  const call = <P>(method: string, schema: { parse(value: unknown): unknown }, params: unknown, as?: MethodContext) =>
    table[method]!.handle(schema.parse(params), as ?? invocation) as Promise<P>;
  const whole = async <P extends { data: object }>(packet: Promise<P>) => {
    const value = await packet;
    if (isDashboardUnchanged(value)) throw new Error("unchanged");
    return value as Exclude<P, { data: { unchanged: true } }>;
  };
  const runs = (params: object = {}) =>
    whole(call<DashboardRunsFullPacket>(DASHBOARD_RUNS_METHOD, DashboardRunsParamsSchema, params));
  const one = (runId: string, params: object = {}) =>
    whole(call<DashboardRunFullPacket>(DASHBOARD_RUN_METHOD, DashboardRunParamsSchema, { runId, ...params }));
  const attention = (params: object = {}) =>
    whole(call<DashboardAttentionFullPacket>(DASHBOARD_ATTENTION_METHOD, DashboardAttentionParamsSchema, params));
  const agents = (params: object = {}) =>
    whole(call<DashboardAgentsFullPacket>(DASHBOARD_AGENTS_METHOD, DashboardAgentsParamsSchema, params));
  const made = (method: string) => calls.filter(([name]) => name === method).length;
  /** Give every caller its reads back: the limit is not what these tests are about. */
  const rest = () => (state.clock += 60_000);
  return { state, source, table, call, runs, one, attention, agents, calls, made, rest };
}
const invocation = { orreryVersion: "0.0.0-test", capabilities: [] } as MethodContext;

function ok<T>(part: { state: string; value?: T }): T {
  if (part.state !== "ok") throw new Error(JSON.stringify(part));
  return part.value as T;
}
const bytes = (packet: unknown) => Buffer.byteLength(JSON.stringify(packet));

/** A store that exercises every field a row has. */
function stocked(principal?: Principal, boot?: Parameters<typeof facade>[1]) {
  const f = facade(principal, boot);
  f.state.runs = [
    run(1, { status: "succeeded", finishedAt: at(3) }),
    run(2, {
      status: "failed",
      finishedAt: at(4),
      error: { code: "STEP_TIMEOUT", message: CANARY, details: { stderr: CANARY } },
    }),
    run(3, {
      status: "waiting",
      waitingOn: "human-input",
      waitingSince: at(5),
      agentId: "builder",
      steps: [
        step(1),
        step(2, { status: "failed", error: { code: `failed ${CANARY}`, message: CANARY } }),
        step(3, { status: "waiting", waitingOn: "human-input", finishedAt: undefined, agentId: "builder", attempt: 2 }),
      ],
    }),
    run(4, {
      origin: { workspaceId: "33333333-3333-4333-8333-333333333333", runId: "run-far", stepRunId: "step-far" },
    }),
    run(5, { status: "running", dryRun: { definitionRevision: "sha256:0" } }),
  ];
  f.state.asks = [
    ask(3, {
      stepRunId: "step-0003",
      agent: { id: "builder", hostId: "host-a" },
      live: { state: "pending" },
      kind: "question",
    }),
  ];
  return f;
}

describe("the four row reads over the caller's own reads", () => {
  it("answer packets that fit the contract, with nothing of a read but the fields a row names", async () => {
    const f = stocked();
    const packets: [DashboardPacketKind, unknown][] = [
      ["runs", await f.runs()],
      ["run", await f.one("run-0003")],
      ["attention", await f.attention()],
      ["agents", await f.agents()],
    ];
    for (const [kind, packet] of packets) {
      expect(parseDashboardPacket(structuredClone(packet), kind), kind).toEqual({ ok: true, value: packet });
      expect(JSON.stringify(packet), kind).not.toContain(CANARY);
      expect(packet).toMatchObject({ kind, context: { ...identity, principalId: "owner" } });
    }
    // Every read was one the seam allows, and none was a write.
    for (const [method] of f.calls) expect(DASHBOARD_FACADE_READS).toContain(method);
    expect(f.made("operator.hostResources")).toBe(0);
  });

  it("dashboard.runs: the caller's filter, limit and order, each row with its last event", async () => {
    const f = stocked();
    const page = ok((await f.runs({ status: ["waiting", "failed", "failed"], limit: 10 })).data.runs);
    expect(f.calls.filter(([method]) => method === "runs.list")).toEqual([
      ["runs.list", { status: ["failed", "waiting"], limit: 10, operations: true }],
    ]);
    expect(page).toMatchObject({ nextCursor: null, truncated: false, restartRequired: false });
    expect(page.items).toEqual([
      {
        runId: "run-0003",
        workflowId: "build",
        status: "waiting",
        title: "Run 3",
        updatedAt: at(4),
        observedSeq: 7,
        steps: [],
        artifacts: [],
        detailCompleteness: { steps: "omitted", artifacts: "omitted" },
        createdAt: at(3),
        startedAt: at(3),
        currentStep: {
          agent: { agentId: "builder", hostId: "host-a" },
          waitingOn: "human-input",
          waitingSince: at(5),
        },
      },
      {
        runId: "run-0002",
        workflowId: "build",
        status: "failed",
        title: "Run 2",
        updatedAt: at(3),
        observedSeq: 7,
        steps: [],
        artifacts: [],
        detailCompleteness: { steps: "omitted", artifacts: "omitted" },
        createdAt: at(2),
        startedAt: at(2),
        finishedAt: at(4),
        failure: { code: "STEP_TIMEOUT" },
      },
    ]);
    // A delegated run names the daemon that delegated it, and nothing else of that daemon.
    const delegated = ok((await f.runs()).data.runs).items.find((row) => row.runId === "run-0004")!;
    expect(delegated.delegatedBy).toEqual({
      workspaceId: "33333333-3333-4333-8333-333333333333",
      runId: "run-far",
      stepRunId: "step-far",
    });
  });

  it("dashboard.runs leaves out a row whose last event the list could not give", async () => {
    const f = stocked();
    f.state.runs[0]!.moving = true;
    const page = ok((await f.runs()).data.runs);
    expect(page.items.map((row) => row.runId)).toEqual(["run-0004", "run-0003", "run-0002"]);
  });

  it("dashboard.run: steps in scheduling order, where the run is, and what it waits on", async () => {
    const f = stocked();
    const packet = await f.one("run-0003");
    expect(f.calls).toContainEqual(["runs.get", { runId: "run-0003", operations: true }]);
    expect(f.calls).toContainEqual(["inputs.list", { runId: "run-0003" }]);
    const detail = ok(packet.data.run);
    expect(detail.detailCompleteness).toEqual({ steps: "complete", artifacts: "omitted" });
    expect(detail.steps).toEqual([
      {
        stepRunId: "step-0001",
        nodeId: "node-1",
        status: "succeeded",
        updatedAt: at(1),
        nodeType: "agent",
        attempt: 1,
        scheduledAt: at(1),
        startedAt: at(1),
        finishedAt: at(1),
      },
      {
        stepRunId: "step-0002",
        nodeId: "node-2",
        status: "failed",
        updatedAt: at(2),
        nodeType: "agent",
        attempt: 1,
        scheduledAt: at(2),
        startedAt: at(2),
        finishedAt: at(2),
        // A code that is not a machine word is text, and text is not carried.
        failure: { code: "UNKNOWN" },
      },
      {
        stepRunId: "step-0003",
        nodeId: "node-3",
        status: "waiting",
        updatedAt: at(3),
        nodeType: "agent",
        attempt: 2,
        agent: { agentId: "builder", hostId: "host-a" },
        scheduledAt: at(3),
        startedAt: at(3),
        waitingOn: "human-input",
      },
    ]);
    expect(detail.currentStep).toEqual({
      stepRunId: "step-0003",
      nodeId: "node-3",
      agent: { agentId: "builder", hostId: "host-a" },
      waitingOn: "human-input",
      waitingSince: at(5),
    });
    expect(ok(packet.data.attention)).toEqual({
      completeness: "complete",
      items: [
        {
          source: "gate",
          runId: "run-0003",
          stepRunId: "step-0003",
          requestId: "input-0003",
          lifetime: "live",
          state: "pending",
          summary: "Run 3",
          openedAt: at(3),
          owner: "available",
          evidence: { completeness: "omitted", artifactIds: [] },
          nodeId: "gate",
          agent: { agentId: "builder", hostId: "host-a" },
        },
      ],
    });
  });

  it("dashboard.run keeps the latest hundred attempts of a long run and says truncated", async () => {
    const f = stocked();
    f.state.runs[2]!.steps = Array.from({ length: 150 }, (_, i) => step(i + 1));
    const detail = ok((await f.one("run-0003")).data.run);
    expect(detail.steps).toHaveLength(PROJECTION_MAX_PAGE_SIZE);
    expect(detail.steps[0]!.stepRunId).toBe("step-0051");
    expect(detail.steps.at(-1)!.stepRunId).toBe("step-0150");
    expect(detail.detailCompleteness.steps).toBe("truncated");
  });

  it("dashboard.run answers one not-found: for a run that is missing, hidden or a simulation", async () => {
    const f = stocked();
    const refusal = async (runId: string) => {
      const error = await f.one(runId).then(
        () => undefined,
        (thrown: unknown) => thrown as { code: string; message: string; details?: Record<string, unknown> },
      );
      expect(error, runId).toBeDefined();
      return JSON.stringify([error!.code, error!.message, error!.details]).replaceAll(runId, "<run>");
    };
    const missing = await refusal("run-9999");
    expect(missing).toContain("RUN_NOT_FOUND");
    // The source's own not-found carried text of its own. None of it is passed on.
    expect(missing).not.toContain(CANARY);
    expect(await refusal("run-0005")).toBe(missing);
    // The guard's refusal for a run outside the caller's scope is the same code from another place.
    f.state.fail.set("runs.get", new OrreryError("RUN_NOT_FOUND", "run run-0001 not found", { scope: "owned" }));
    expect(await refusal("run-0001")).toBe(missing);
  });

  it("dashboard.run is busy while an event lands, and never a guess", async () => {
    const f = stocked();
    f.state.runs[2]!.moving = true;
    expect((await f.one("run-0003")).data.run).toEqual({ state: "unavailable", reason: "busy" });
  });

  it("dashboard.agents: the list's health, roles and slots, and steps in progress on an agent", async () => {
    const f = stocked();
    const packet = await f.agents();
    expect(ok(packet.data.agents)).toEqual({
      completeness: "complete",
      items: [
        {
          agentId: "builder",
          name: "Builder",
          kind: "claude",
          hostId: "host-a",
          roles: ["build"],
          rolesCompleteness: "complete",
          health: "ok",
          sessions: { inUse: 1, cap: 2 },
        },
        {
          agentId: "reviewer",
          kind: "custom",
          hostId: "host-b",
          roles: ["review"],
          rolesCompleteness: "complete",
          health: "down",
          failure: { code: "AGENT_SPAWN" },
          sessions: { inUse: 0 },
        },
      ],
    });
    expect(packet.data.sessions).toEqual({ state: "ok", value: { inUse: 1, cap: 4, queued: 0 } });
    expect(ok(packet.data.liveSessions)).toEqual({
      completeness: "complete",
      items: [
        {
          agent: { agentId: "builder", hostId: "host-a" },
          runId: "run-0003",
          stepRunId: "step-0003",
          nodeId: "node-3",
          status: "waiting",
          since: at(3),
        },
      ],
    });
    // One agents.list served the rows and the hosts; only the run with an agent was read whole.
    expect(f.made("agents.list")).toBe(1);
    expect(f.calls.filter(([method]) => method === "runs.get")).toEqual([["runs.get", { runId: "run-0003" }]]);
    expect(f.calls).toContainEqual(["runs.list", { status: ["running", "waiting"], limit: 100 }]);
  });
});

describe("each part's grant comes before its read", () => {
  it("without runs.read no run is read, and every run id answers the same", async () => {
    const f = stocked(agentsOnly());
    expect((await f.runs()).data.runs).toEqual({ state: "forbidden" });
    expect((await f.attention()).data.attention).toEqual({ state: "forbidden" });
    const known = (await f.one("run-0003")).data;
    const unknown = (await f.one("run-9999")).data;
    expect(known).toEqual({ run: { state: "forbidden" }, attention: { state: "forbidden" } });
    expect(unknown).toEqual(known);
    const packet = await f.agents();
    expect(packet.data.agents.state).toBe("ok");
    expect(packet.data.sessions.state).toBe("ok");
    expect(packet.data.liveSessions).toEqual({ state: "forbidden" });
    expect(f.made("runs.list") + f.made("runs.get") + f.made("inputs.list")).toBe(0);
  });

  it("without agents.read no agent is read, and a row names an agent without its host", async () => {
    const f = stocked(runsOnly());
    const page = ok((await f.runs()).data.runs);
    expect(page.items.find((row) => row.runId === "run-0003")!.currentStep!.agent).toEqual({ agentId: "builder" });
    const detail = ok((await f.one("run-0003")).data.run);
    expect(detail.steps.at(-1)!.agent).toEqual({ agentId: "builder" });
    const packet = await f.agents();
    expect(packet.data.agents).toEqual({ state: "forbidden" });
    expect(ok(packet.data.liveSessions).items.map((row) => row.agent)).toEqual([{ agentId: "builder" }]);
    expect(f.made("agents.list")).toBe(0);
    // The ask's own row names where the agent is: `inputs.list` tells the caller that itself.
    expect(ok((await f.attention()).data.attention).items[0]).toMatchObject({
      agent: { agentId: "builder", hostId: "host-a" },
    });
  });

  it("a part nothing answers is no-source, and a part whose read fails is a fixed word", async () => {
    const f = stocked();
    f.state.answered.delete("runs.get");
    expect((await f.one("run-0003")).data.run).toEqual({ state: "unavailable", reason: "no-source" });
    expect((await f.agents()).data.liveSessions).toEqual({ state: "unavailable", reason: "no-source" });
    f.state.answered.add("runs.get");
    f.state.answered.delete("inputs.list");
    expect((await f.attention()).data.attention).toEqual({ state: "unavailable", reason: "no-source" });
    expect((await f.one("run-0003")).data).toMatchObject({
      run: { state: "ok" },
      attention: { state: "unavailable", reason: "no-source" },
    });
    f.state.answered.add("inputs.list");

    f.state.fail.set("runs.list", new OrreryError("RUN_STATE", CANARY));
    const busy = await f.runs();
    expect(busy.data.runs).toEqual({ state: "unavailable", reason: "busy" });
    f.state.fail.set("runs.list", new Error(CANARY));
    const [runs, attention, agents] = [await f.runs(), await f.attention(), await f.agents()] as const;
    expect(runs.data.runs).toEqual({ state: "unavailable", reason: "failed" });
    expect(attention.data.attention).toEqual({ state: "unavailable", reason: "failed" });
    expect(agents.data.liveSessions).toEqual({ state: "unavailable", reason: "failed" });
    expect(agents.data.agents.state).toBe("ok");
    expect(JSON.stringify([busy, runs, attention, agents])).not.toContain(CANARY);
    // A grant that went away under the read is the part's state, as it is in the overview.
    f.state.fail.set("runs.list", authForbidden());
    expect((await f.runs()).data.runs).toEqual({ state: "forbidden" });
  });

  it("a credential that stopped being one fails the whole call, from any read", async () => {
    for (const method of ["runs.list", "runs.get", "inputs.list", "agents.list", "hello"] as const) {
      const f = stocked();
      f.state.fail.set(method, authInvalid());
      const calls = {
        "runs.list": () => f.runs(),
        "runs.get": () => f.one("run-0003"),
        "inputs.list": () => f.attention(),
        "agents.list": () => f.agents(),
        hello: () => f.agents(),
      };
      await expect(calls[method](), method).rejects.toMatchObject({ code: "AUTH_INVALID" });
    }
    const local = stocked({ ...owner(), kind: "local", credentialId: undefined });
    for (const read of [() => local.runs(), () => local.one("run-0003"), () => local.attention(), () => local.agents()])
      await expect(read()).rejects.toMatchObject({ code: "AUTH_REQUIRED" });
    expect(local.calls).toEqual([]);
  });

  it("checks the caller once more before it answers: authority that moved mid-call is refused", async () => {
    const reads: [string, (f: ReturnType<typeof stocked>) => Promise<unknown>][] = [
      ["runs", (f) => f.runs()],
      ["run", (f) => f.one("run-0003")],
      ["attention", (f) => f.attention()],
      ["agents", (f) => f.agents()],
    ];
    for (const [name, read] of reads) {
      const f = stocked();
      // The same credential, narrowed while its reads were in flight.
      f.state.during = () => (f.state.principal = { ...runsOnly(), id: "owner", credentialId: "cred-owner" });
      await expect(read(f), name).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    }
  });
});

describe("bounds", () => {
  /** The widest character a title holds in the fewest code units: three bytes each on the wire. */
  const WIDE = String.fromCharCode(0x4e2d);

  it("a page past 256 KiB stops early, says truncated, and the next page starts where it stopped", async () => {
    const f = facade();
    f.state.runs = Array.from({ length: 250 }, (_, i) =>
      run(i, { name: WIDE.repeat(PROJECTION_SUMMARY_LENGTH), workflowId: "w".repeat(500), agentId: "a".repeat(500) }),
    );
    const seen: string[] = [];
    let cursor: string | undefined;
    let pages = 0;
    do {
      const packet = await f.runs({ limit: 100, ...(cursor ? { cursor } : {}) });
      expect(bytes(packet)).toBeLessThanOrEqual(PROJECTION_PACKET_BYTES);
      const page = ok(packet.data.runs);
      // The byte limit came before the row limit, and the page says so.
      if (page.nextCursor !== null) {
        expect(page.truncated).toBe(true);
        expect(page.items.length).toBeGreaterThan(0);
        expect(page.items.length).toBeLessThan(100);
      }
      seen.push(...page.items.map((row) => row.runId));
      cursor = page.nextCursor ?? undefined;
      pages += 1;
    } while (cursor !== undefined);
    expect(pages).toBeGreaterThanOrEqual(3);
    // Every run once, in the list's order: no row lost or repeated where a page stopped early.
    expect(seen).toEqual(f.state.runs.toSorted(compareRunsListOrder).map((row) => row.id));
  });

  it("a run's steps and its asks share one packet's bytes", async () => {
    const f = facade();
    const long = "n".repeat(500);
    f.state.runs = [
      run(1, {
        status: "waiting",
        steps: Array.from({ length: 100 }, (_, i) => step(i, { id: `${long}-${i}`, nodeId: long, agentId: long })),
      }),
    ];
    f.state.asks = Array.from({ length: 100 }, (_, i) =>
      ask(i, { id: `${long}-${i}`, runId: "run-0001", runName: WIDE.repeat(600), stepRunId: long, nodeId: long }),
    );
    const packet = await f.one("run-0001");
    expect(bytes(packet)).toBeLessThanOrEqual(PROJECTION_PACKET_BYTES);
    expect(ok(packet.data.run).steps).toHaveLength(100);
    const waits = ok(packet.data.attention);
    expect(waits.completeness).toBe("truncated");
    expect(waits.items.length).toBeGreaterThan(0);
    expect(waits.items.length).toBeLessThan(100);
  });

  it("the agents packet lists a hundred agents and a hundred steps at most, and reads 25 runs at most", async () => {
    const f = facade();
    f.state.agents = Array.from({ length: 130 }, (_, i) => ({
      id: `agent-${i}`,
      hostId: "host-a",
      roles: Array.from({ length: 120 }, (_unused, role) => `role-${role}`),
      state: "unknown",
    }));
    f.state.runs = Array.from({ length: 40 }, (_, i) =>
      run(i, {
        agentId: "agent-1",
        steps: Array.from({ length: 6 }, (_unused, s) =>
          step(s, { id: `step-${i}-${s}`, status: "running", finishedAt: undefined, agentId: "agent-1" }),
        ),
      }),
    );
    const packet = await f.agents();
    expect(bytes(packet)).toBeLessThanOrEqual(PROJECTION_PACKET_BYTES);
    const listed = ok(packet.data.agents);
    expect(listed.items).toHaveLength(PROJECTION_MAX_PAGE_SIZE);
    expect(listed.completeness).toBe("truncated");
    expect(listed.items[0]).toMatchObject({ rolesCompleteness: "truncated" });
    expect(listed.items[0]!.roles).toHaveLength(PROJECTION_MAX_PAGE_SIZE);
    // A hundred steps came before the twenty-fifth run: no further run was read.
    const live = ok(packet.data.liveSessions);
    expect(f.made("runs.get")).toBe(17);
    expect(live.items).toHaveLength(PROJECTION_MAX_PAGE_SIZE);
    expect(live.completeness).toBe("truncated");

    // Forty runs of one step each: the first 25 are read whole, and the part says there are more.
    const busy = facade();
    busy.state.runs = Array.from({ length: 40 }, (_, i) =>
      run(i, {
        agentId: "builder",
        steps: [step(i, { status: "running", finishedAt: undefined, agentId: "builder" })],
      }),
    );
    const some = ok((await busy.agents()).data.liveSessions);
    expect(busy.made("runs.get")).toBe(25);
    expect(some.items).toHaveLength(25);
    expect(some.completeness).toBe("truncated");
    // Runs with no agent session cost no read at all.
    busy.state.runs = busy.state.runs.map(({ agentId: _agentId, ...row }) => row);
    busy.calls.length = 0;
    expect(ok((await busy.agents()).data.liveSessions)).toEqual({ items: [], completeness: "complete" });
    expect(busy.made("runs.get")).toBe(0);

    // A run that went away between the list and its read serves nothing, and costs nothing else.
    const g = stocked();
    g.state.fail.set("runs.get", new OrreryError("RUN_NOT_FOUND", "gone"));
    expect(ok((await g.agents()).data.liveSessions)).toEqual({ items: [], completeness: "complete" });
  });

  it("a row budget counts what it takes, and refuses what does not fit", () => {
    const budget = new RowBudget(20);
    expect(budget.take({ a: 1 })).toBe(true);
    expect(budget.take({ a: "0123456789" })).toBe(false);
    expect(budget.take({ b: 22 })).toBe(true);
    // Each row is counted with the comma that follows it.
    expect(budget.take({})).toBe(true);
    expect(budget.take({})).toBe(false);
  });

  it("a title is one line of what a person can read, cut to length", () => {
    const hidden = [0x202e, 0x200b, 0x2066, 0xfeff, 0x07, 0x9b].map((code) => String.fromCharCode(code));
    expect(publicTitle(` Ship${hidden.join("")}it \n\t now `)).toBe("Ship it now");
    const pair = String.fromCodePoint(0x1f680);
    const cut = publicTitle("x".repeat(PROJECTION_SUMMARY_LENGTH - 1) + pair);
    expect(cut).toBe("x".repeat(PROJECTION_SUMMARY_LENGTH - 1));
    expect(publicTitle("y".repeat(900))).toHaveLength(PROJECTION_SUMMARY_LENGTH);
  });
});

describe("dashboard.attention pages asks, then failures", () => {
  function waiting() {
    const f = facade();
    f.state.asks = [5, 3, 1, 4, 2].map((i) => ask(i));
    f.state.runs = [11, 12, 13, 14].map((i) => run(i, { status: "failed", finishedAt: at(i + 2) }));
    return f;
  }
  const names = (packet: DashboardAttentionFullPacket) =>
    ok(packet.data.attention).items.map((item) =>
      isDashboardAttentionItem(item) && item.source !== "failure" ? item.requestId : item.runId,
    );

  it("longest waiting first, then failed runs newest first, with the daemon's count on every page", async () => {
    const f = waiting();
    const pages: string[][] = [];
    let cursor: string | undefined;
    do {
      const packet = await f.attention({ limit: 3, ...(cursor ? { cursor } : {}) });
      const page = ok(packet.data.attention);
      expect(page.waiting).toBe(5);
      expect(page.truncated).toBe(page.nextCursor !== null);
      pages.push(names(packet) as string[]);
      cursor = page.nextCursor ?? undefined;
    } while (cursor !== undefined);
    expect(pages).toEqual([
      ["input-0001", "input-0002", "input-0003"],
      ["input-0004", "input-0005", "run-0014"],
      ["run-0013", "run-0012", "run-0011"],
    ]);
    // The failures were read with the caller's own list, by status, and never with operations.
    for (const [method, params] of f.calls)
      if (method === "runs.list") expect(params).toMatchObject({ status: ["failed"] });
  });

  it("a page the asks fill exactly continues into the failures, and ends when there are none", async () => {
    const f = waiting();
    const first = ok((await f.attention({ limit: 5 })).data.attention);
    expect(first.items).toHaveLength(5);
    expect(first.truncated).toBe(true);
    const second = await f.attention({ limit: 5, cursor: first.nextCursor! });
    expect(names(second)).toEqual(["run-0014", "run-0013", "run-0012", "run-0011"]);
    expect(ok(second.data.attention).nextCursor).toBeNull();

    f.state.runs = [];
    expect(ok((await f.attention({ limit: 5 })).data.attention)).toMatchObject({ nextCursor: null, truncated: false });
  });

  it("an ask answered or opened between two pages neither repeats nor hides another", async () => {
    const f = waiting();
    const first = await f.attention({ limit: 2 });
    expect(names(first)).toEqual(["input-0001", "input-0002"]);
    // The first is answered and an older one appears: a count of rows passed would skip input-0003.
    f.state.asks = f.state.asks.filter((input) => input.id !== "input-0001");
    f.state.asks.push(ask(0));
    const second = await f.attention({ limit: 2, cursor: ok(first.data.attention).nextCursor! });
    expect(names(second)).toEqual(["input-0003", "input-0004"]);
    expect(ok(second.data.attention).waiting).toBe(5);
  });

  it("says what an ask is and whether anything would take its answer, and never what it asks", async () => {
    const f = facade();
    f.state.asks = [
      ask(1),
      ask(2, { kind: "permission", agent: { id: "builder", hostId: "host-a" }, live: { state: "accepting" } }),
      ask(3, { kind: "question", agent: { id: "builder", hostId: "host-a" }, live: { state: "expired" } }),
      ask(4, { kind: "permission", live: { state: "owner-unavailable" }, runName: `Fix\u0007 the  build\n` }),
    ];
    f.state.runs = [
      run(9, { status: "failed", finishedAt: at(20), error: { code: "AGENT_TIMEOUT", message: CANARY } }),
    ];
    const packet = await f.attention();
    const items = ok(packet.data.attention).items.filter(isDashboardAttentionItem);
    expect(items.map((item) => [item.source, item.lifetime, item.state, item.owner])).toEqual([
      ["gate", "durable", "pending", "available"],
      ["permission", "live", "pending", "available"],
      ["gate", "live", "expired", "unavailable"],
      ["permission", "live", "pending", "unavailable"],
      ["failure", "durable", "pending", "available"],
    ]);
    expect(items[3]!.summary).toBe("Fix the build");
    expect(items[4]).toEqual({
      source: "failure",
      runId: "run-0009",
      lifetime: "durable",
      state: "pending",
      summary: "Run 9",
      openedAt: at(20),
      owner: "available",
      evidence: { completeness: "omitted", artifactIds: [] },
      failure: { code: "AGENT_TIMEOUT" },
    });
    expect(JSON.stringify(packet)).not.toContain(CANARY);
  });
});

describe("cursors", () => {
  function listed() {
    const f = facade();
    f.state.runs = Array.from({ length: 7 }, (_, i) => run(i, { status: i % 2 ? "failed" : "running" }));
    f.state.asks = [1, 2, 3].map((i) => ask(i));
    return f;
  }
  const restart = { items: [], nextCursor: null, truncated: false, restartRequired: true };

  it("carry the read's own place, sealed: the next page is the read's next page", async () => {
    const f = listed();
    const first = ok((await f.runs({ limit: 3 })).data.runs);
    expect(first.items.map((row) => row.runId)).toEqual(["run-0006", "run-0005", "run-0004"]);
    expect(first.nextCursor).not.toContain("run-0004");
    const second = ok((await f.runs({ limit: 3, cursor: first.nextCursor! })).data.runs);
    expect(second.items.map((row) => row.runId)).toEqual(["run-0003", "run-0002", "run-0001"]);
    expect(f.calls.filter(([method]) => method === "runs.list").at(-1)![1]).toMatchObject({
      cursor: `${at(4)}|run-0004`,
    });
  });

  it("answer restartRequired, with no row and no read of a page, for any cursor that is not this one", async () => {
    const f = listed();
    const cursor = ok((await f.runs({ limit: 3 })).data.runs).nextCursor!;
    const attention = ok((await f.attention({ limit: 2 })).data.attention).nextCursor!;
    const before = f.made("runs.list");

    // Another filter, another kind of page, and text nobody sealed.
    expect(ok((await f.runs({ limit: 3, cursor, status: ["failed"] })).data.runs)).toEqual(restart);
    expect(ok((await f.runs({ limit: 3, cursor: attention })).data.runs)).toEqual(restart);
    expect(ok((await f.attention({ limit: 2, cursor })).data.attention)).toEqual({ ...restart, waiting: 3 });
    const [body, signature] = cursor.split(".") as [string, string];
    const forged = Buffer.from(JSON.stringify(["x", `${at(6)}|run-0006`])).toString("base64url");
    for (const text of [`${at(4)}|run-0004`, `${forged}.${signature}`, `${body}.${signature}x`, `${body}`, "..", "x"])
      expect(ok((await f.runs({ limit: 3, cursor: text })).data.runs), text).toEqual(restart);
    expect(f.made("runs.list")).toBe(before);

    // Another caller, and the same caller once its authority has changed.
    f.state.principal = who("other", PRESETS.owner.permissions);
    expect(ok((await f.runs({ limit: 3, cursor })).data.runs)).toEqual(restart);
    f.state.principal = { ...owner(), scope: { ...PRESETS.owner.scope, runs: "owned" } };
    expect(ok((await f.runs({ limit: 3, cursor })).data.runs)).toEqual(restart);
    f.state.principal = owner();
    expect(ok((await f.runs({ limit: 3, cursor })).data.runs).restartRequired).toBe(false);

    // Another boot of the same daemon over the same store.
    const next = listed();
    expect(ok((await next.runs({ limit: 3, cursor })).data.runs)).toEqual(restart);
    expect(ok((await next.attention({ limit: 2, cursor: attention })).data.attention)).toEqual({
      ...restart,
      waiting: 3,
    });
  });
});

describe("the revision", () => {
  it("stands while the rows stand, whatever the clocks do, and moves with any row", async () => {
    const f = stocked();
    const reads = {
      runs: (since?: string) =>
        f.call<{ revision: string; data: object }>(DASHBOARD_RUNS_METHOD, DashboardRunsParamsSchema, { since }),
      run: (since?: string) =>
        f.call<{ revision: string; data: object }>(DASHBOARD_RUN_METHOD, DashboardRunParamsSchema, {
          runId: "run-0003",
          since,
        }),
      attention: (since?: string) =>
        f.call<{ revision: string; data: object }>(DASHBOARD_ATTENTION_METHOD, DashboardAttentionParamsSchema, {
          since,
        }),
      agents: (since?: string) =>
        f.call<{ revision: string; data: object }>(DASHBOARD_AGENTS_METHOD, DashboardAgentsParamsSchema, { since }),
    };
    const first: Record<string, string> = {};
    for (const [kind, read] of Object.entries(reads)) first[kind] = (await read()).revision;
    // A day of wall clock and of monotonic clock: nothing in a row counts either.
    f.state.clock += 86_400_000;
    for (const [kind, read] of Object.entries(reads)) {
      const again = await read(first[kind]);
      expect(again.revision, kind).toBe(first[kind]);
      expect(again.data, kind).toEqual({ unchanged: true });
      expect(parseDashboardPacket(structuredClone(again), kind as DashboardPacketKind).ok, kind).toBe(true);
    }
    // One kind's revision is no other's, and a wrong one answers the full packet.
    expect(new Set(Object.values(first)).size).toBe(4);
    expect(isDashboardUnchanged(await reads.runs(first.attention))).toBe(false);

    // The one waiting run goes stale: a state a row shows, so every packet that shows it moves.
    f.state.runs[2]!.status = "stale";
    for (const kind of ["runs", "run"] as const) {
      const moved = await reads[kind](first[kind]);
      expect(isDashboardUnchanged(moved), kind).toBe(false);
      expect(moved.revision, kind).not.toBe(first[kind]);
    }
    // Its ask's turn lapsed with it.
    f.state.asks[0]!.live = { state: "expired" };
    expect(isDashboardUnchanged(await reads.attention(first.attention))).toBe(false);
    f.state.agents[0]!.state = "degraded";
    expect(isDashboardUnchanged(await reads.agents(first.agents))).toBe(false);
  });

  it("is of what was asked: another page, filter or run never answers unchanged", async () => {
    const f = facade();
    f.state.runs = [run(1), run(2)];
    const all = await f.runs();
    for (const params of [{ status: ["running"] }, { limit: 100 }]) {
      const other = await f.call<{ data: object }>(DASHBOARD_RUNS_METHOD, DashboardRunsParamsSchema, {
        ...params,
        since: all.revision,
      });
      expect(isDashboardUnchanged(other)).toBe(false);
    }
    const one = await f.one("run-0001");
    const two = await f.call<{ data: object }>(DASHBOARD_RUN_METHOD, DashboardRunParamsSchema, {
      runId: "run-0002",
      since: one.revision,
    });
    expect(isDashboardUnchanged(two)).toBe(false);
    // Another boot signs with another key.
    const next = facade();
    next.state.runs = [run(1), run(2)];
    expect((await next.runs()).revision).not.toBe(all.revision);
  });
});

describe("the read limit", () => {
  it("answers 120 reads a minute for a caller, then the typed refusal, and makes no read for it", async () => {
    const f = stocked();
    for (let i = 0; i < DASHBOARD_READS_PER_MINUTE; i++) await f.runs({ limit: 1 });
    const made = f.calls.length;
    const refused = await f.runs().then(
      () => undefined,
      (error: unknown) => error as { code: string; details: Record<string, unknown>; message: string },
    );
    expect(refused).toMatchObject({
      name: "ProtocolFault",
      code: "RATE_LIMITED",
      details: { retryable: true, retryAfterMs: 500, limit: 120, windowMs: 60_000 },
    });
    expect(refused!.message).not.toContain("owner");
    expect(f.calls.length).toBe(made);
    // Every dashboard read counts against the same limit.
    await expect(f.one("run-0003")).rejects.toMatchObject({ code: "RATE_LIMITED" });
    await expect(f.attention()).rejects.toMatchObject({ code: "RATE_LIMITED" });
    await expect(f.agents()).rejects.toMatchObject({ code: "RATE_LIMITED" });
    await expect(f.table[DASHBOARD_SESSION_METHOD]!.handle({}, invocation)).rejects.toMatchObject({
      code: "RATE_LIMITED",
    });
    // A read is earned back every half second, and a refusal costs none.
    f.state.clock += 499;
    await expect(f.runs()).rejects.toMatchObject({ code: "RATE_LIMITED", details: { retryAfterMs: 1 } });
    f.state.clock += 1;
    await f.runs();
    await expect(f.runs()).rejects.toMatchObject({ code: "RATE_LIMITED" });
    f.rest();
    for (let i = 0; i < DASHBOARD_READS_PER_MINUTE; i++) await f.attention();
    await expect(f.attention()).rejects.toMatchObject({ code: "RATE_LIMITED" });
  });

  it("is each caller's own: one that is refused leaves every other as it was", async () => {
    const f = stocked();
    for (let i = 0; i < DASHBOARD_READS_PER_MINUTE; i++) await f.runs({ limit: 1 });
    await expect(f.runs()).rejects.toMatchObject({ code: "RATE_LIMITED" });
    f.state.principal = who("other", PRESETS.viewer.permissions);
    for (let i = 0; i < DASHBOARD_READS_PER_MINUTE; i++) await f.runs({ limit: 1 });
    await expect(f.runs()).rejects.toMatchObject({ code: "RATE_LIMITED" });
    // The same principal on another credential is another caller.
    f.state.principal = { ...owner(), credentialId: "cred-owner-2" };
    await f.runs();
  });

  it("counts a browser session on its own when the transport names one", async () => {
    const sessions = new WeakMap<object, string>();
    const f = stocked(owner(), { limitKey: (call) => sessions.get(call) });
    const tab = (name?: string) => {
      const call = { ...invocation };
      if (name) sessions.set(call, `session:${name}`);
      return call;
    };
    const read = (as: MethodContext) => f.call(DASHBOARD_ATTENTION_METHOD, DashboardAttentionParamsSchema, {}, as);
    const [one, two, bearer] = [tab("one"), tab("two"), tab()];
    for (let i = 0; i < DASHBOARD_READS_PER_MINUTE; i++) await read(one);
    await expect(read(one)).rejects.toMatchObject({ code: "RATE_LIMITED" });
    // Two sessions of one credential, and the credential used directly, each have their own.
    await read(two);
    await read(bearer);
    await expect(read(tab("one"))).rejects.toMatchObject({ code: "RATE_LIMITED" });
  });

  it("the bucket: refills evenly, never past its size, and holds a bounded number of callers", () => {
    let clock = 0;
    const limiter = new ReadLimiter(() => clock, 4, 1000);
    expect([1, 2, 3, 4].map(() => limiter.take("a"))).toEqual([undefined, undefined, undefined, undefined]);
    expect(limiter.take("a")).toBe(250);
    clock += 100;
    expect(limiter.take("a")).toBe(150);
    clock += 150;
    expect(limiter.take("a")).toBeUndefined();
    expect(limiter.take("b")).toBeUndefined();
    // A long rest fills the bucket and no further.
    clock += 3_600_000;
    expect([1, 2, 3, 4, 5].map(() => limiter.take("a"))).toEqual([undefined, undefined, undefined, undefined, 250]);
    // A clock that steps back earns nothing and breaks nothing.
    clock -= 500;
    expect(limiter.take("a")).toBe(250);

    // Thousands of callers: memory is bounded, and one still being refused is not forgotten early.
    const many = new ReadLimiter(() => clock, 1, 1000);
    expect(many.take("busy")).toBeUndefined();
    for (let i = 0; i < 5000; i++) many.take(`caller-${i}`);
    expect((many as unknown as { buckets: Map<string, unknown> }).buckets.size).toBeLessThanOrEqual(1024);
  });
});
