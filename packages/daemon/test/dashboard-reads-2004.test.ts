/**
 * #2004: `dashboard.session` and `dashboard.overview` on a real daemon, over HTTP and the socket
 * with bearer credentials. The flag decides whether they exist; each preset's counts are the ones
 * its own direct reads return; a part the caller lacks is `forbidden` and the others answer; a
 * daemon with no host collector says `unavailable`; and nothing planted in a run, an agent, an
 * artifact, an error or the configuration reaches either reply.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import WebSocket from "ws";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  AgentSpecSchema,
  FakeClock,
  TemplateRegistry,
  WorkflowRegistry,
  parseWorkflow,
  sha256,
  silentLogger,
  type Artifact,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import {
  AGENT_HEALTH_STATES,
  DASHBOARD_FILES_METHOD,
  DASHBOARD_FLEET_METHOD,
  DASHBOARD_METHODS,
  DASHBOARD_OVERVIEW_METHOD,
  DASHBOARD_SESSION_METHOD,
  DISPLAY_STATUSES,
  PROTOCOL_VERSION,
  discoveredOperations,
  hostResourceFixture,
  isDashboardUnchanged,
  parseDashboardPacket,
  type DashboardOverviewFullPacket,
  type DashboardSessionPacket,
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
  type HostResourceReadSource,
} from "@orrery/daemon";
import {
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  orchestratorResolver,
  type Permission,
  type PresetName,
} from "../src/auth/index.js";
import { incubatingWithout } from "./incubating-flags.js";

/**
 * The reads a daemon that reads no member answers: every one but `dashboard.fleet` (#2012), and
 * `dashboard.files`, which needs the `remote-files` flag too (#2547, dashboard-files-2547).
 */
const STANDALONE_METHODS = DASHBOARD_METHODS.filter(
  (method) => method !== DASHBOARD_FLEET_METHOD && method !== DASHBOARD_FILES_METHOD,
);

const CANARIES = {
  variable: "SYNTHETIC-CANARY-LAUNCHVAR-h3Rk8Wq2Zt5Yb7Ns",
  output: "SYNTHETIC-CANARY-AGENTOUT-p9Dc4Fv6Gm1Jx0Lu",
  artifact: "SYNTHETIC-CANARY-ARTIFACT-e5Tb2Hy8Ko3Qa6Wr",
  error: "SYNTHETIC-CANARY-ERRTEXT-n1Zs7Cx4Vd9Mf2Pg",
  config: "SYNTHETIC-CANARY-CONFIG-u6Jq3Lw0Ei8Ro5Ya",
  question: "SYNTHETIC-CANARY-QUESTION-b4Xn9Uk1Sh7Tc3Ve",
  command: "SYNTHETIC-CANARY-COMMAND-g8Mp5Aj2Df6Zl0Ib",
  collector: "SYNTHETIC-CANARY-COLLECTOR-w2Fy6Ot9Rg4Hk1Qe",
} as const;

const gated = (id: string) => `
id: ${id}
name: ${id}
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "${CANARIES.question}", options: [ship, hold] }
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
  error?: { code: string; message: string };
}

interface Options {
  /** `false`: a daemon started without a host collector. `"failing"`: one whose collector throws. */
  host?: boolean | "failing";
  agents?: boolean;
  identity?: boolean;
  auth?: "token" | "loopback";
  stores?: Stores;
  credentials?: CredentialStore;
  ownership?: OwnershipStore;
  readOnly?: boolean;
}

const dirs: string[] = [];
const closers: (() => unknown)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});
/** `remote-files` is off either way: its method here is dashboard-files-2547's to test. */
const flag = (on: boolean) => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", on ? "daemon-dashboard" : "");
  vi.stubEnv("ORRERY_INCUBATING", incubatingWithout("remote-files"));
};

async function harness(options: Options = {}) {
  const clock = new FakeClock();
  const stores = options.stores ?? memoryStores(clock);
  const registry = new AgentRegistry(clock)
    .addHost(new LocalHost({ id: "local", type: "local" }))
    .addAgent(
      AgentSpecSchema.parse({
        id: "builder",
        command: `/opt/${CANARIES.command}/agent`,
        hostId: "local",
        roles: ["build"],
        env: { API_TOKEN: CANARIES.config },
      }),
    )
    .addAgent(AgentSpecSchema.parse({ id: "reviewer", command: "reviewer-acp", hostId: "local" }))
    .addAgent(AgentSpecSchema.parse({ id: "spare", command: "spare-acp", hostId: "local" }));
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
  const configDir = await mkdtemp(join(tmpdir(), "orrery-dashboard-2004-"));
  dirs.push(configDir);
  await writeFile(join(configDir, "orrery.config.yaml"), `# ${CANARIES.config}\nversion: 1\n`);
  const reads = new ReadModel({ orchestrator });
  const config = new ConfigModel({ configDir });
  const control = options.readOnly ? undefined : new ControlModel({ orchestrator, reads, config });
  const credentials = options.credentials ?? new CredentialStore();
  const ownership = options.ownership ?? new OwnershipStore();
  const audit = new MemoryAuditSink();
  const identity = createDaemonIdentity("11111111-1111-4111-8111-111111111111");
  let sequence = 0;
  const collected: number[] = [];
  const hostResourceSource: HostResourceReadSource = {
    snapshot: async () => {
      if (options.host === "failing") throw new Error(`EACCES: ${CANARIES.collector}`);
      collected.push(++sequence);
      return JSON.stringify({ ...hostResourceFixture(), daemonInstanceId: identity.instanceId, sequence });
    },
  };
  const daemon: DaemonHandle = await startDaemon({
    orreryVersion: "0.0.0-dashboard",
    capabilities: ["runs.read", "runs.subscribe", ...(control ? (["runs.control"] as const) : [])],
    storeDir: `/srv/${CANARIES.config}/store`,
    reads,
    ...(control ? { control } : {}),
    config,
    source: orchestrator,
    ...(options.agents === false ? {} : { agents: new AgentModel({ orchestrator, reads }) }),
    ...(options.identity === false ? {} : { identity }),
    ...(options.host === false ? {} : { hostResourceSource }),
    auth:
      options.auth === "loopback"
        ? { mode: "loopback-unauthenticated" }
        : { mode: "token", credentials, ownership, resolver: orchestratorResolver(orchestrator), audit },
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
  const overview = async (token: string, since?: string) => {
    const packet = parseDashboardPacket(
      await result(token, DASHBOARD_OVERVIEW_METHOD, since === undefined ? {} : { since }),
      "overview",
    );
    if (!packet.ok) throw new Error(`overview does not fit its contract: ${JSON.stringify(packet)}`);
    return packet.value;
  };
  const full = async (token: string): Promise<DashboardOverviewFullPacket> => {
    const packet = await overview(token);
    if (isDashboardUnchanged(packet)) throw new Error("unchanged");
    return packet;
  };
  const session = async (token: string): Promise<DashboardSessionPacket> => {
    const packet = parseDashboardPacket(await result(token, DASHBOARD_SESSION_METHOD), "session");
    if (!packet.ok) throw new Error(`session does not fit its contract: ${JSON.stringify(packet)}`);
    return packet.value;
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
    collected,
    rpc,
    result,
    issue,
    overview,
    full,
    session,
    start,
    answer,
  };
}
type Harness = Awaited<ReturnType<typeof harness>>;

/** One request over the socket with a bearer credential, answered. */
async function overSocket(url: string, token: string, method: string, params: unknown = {}): Promise<Body> {
  const ws = new WebSocket(url, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
  try {
    await new Promise<void>((resolve, reject) => {
      ws.on("open", () => resolve());
      ws.on("error", reject);
      ws.on("unexpected-response", (_req, res) => reject(new Error(`refused: ${res.statusCode}`)));
    });
    const reply = new Promise<Body>((resolve) =>
      ws.on("message", (bytes: Buffer) => {
        const frame = JSON.parse(bytes.toString("utf8")) as Body & { kind: string; id: unknown };
        if (frame.kind === "response" && frame.id === 3) resolve(frame);
      }),
    );
    ws.send(JSON.stringify({ kind: "request", id: 3, method, params }));
    return await reply;
  } finally {
    ws.close();
  }
}

const methodsOf = async (h: Harness, token: string) =>
  (await h.result<{ methods: string[] }>(token, "hello", { client: "test", protocol: PROTOCOL_VERSION })).methods;

/** What the caller's own direct reads return, in the overview's shape. */
async function direct(h: Harness, token: string) {
  const counts: Record<string, number> = {};
  for (const status of DISPLAY_STATUSES)
    counts[status] = (await h.result<{ total: number }>(token, "runs.list", { status: [status] })).total;
  const everyRun = (await h.result<{ total: number }>(token, "runs.list", {})).total;
  const waiting = (await h.result<{ waiting: number }>(token, "inputs.list", {})).waiting;
  return { counts, everyRun, waiting };
}

describe("the flag decides whether the dashboard reads exist", () => {
  it("flag off: neither method is in hello.methods or discovery, and neither is answered", async () => {
    flag(false);
    const h = await harness();
    const owner = await h.issue("owner", { preset: "owner" });
    const methods = await methodsOf(h, owner);
    for (const method of DASHBOARD_METHODS) {
      expect(methods).not.toContain(method);
      const refused = await h.rpc(owner, method);
      expect(refused.body).toMatchObject({ ok: false, error: { code: "PROTOCOL_METHOD" } });
      expect(await overSocket(h.daemon.socketUrl!, owner, method)).toMatchObject({
        ok: false,
        error: { code: "PROTOCOL_METHOD" },
      });
    }
    const discovery = await h.result<{ operations: string[]; allOperations?: string[] }>(owner, "operator.discover");
    for (const method of DASHBOARD_METHODS) expect(discoveredOperations(discovery)).not.toContain(method);
  });

  it("flag on: both are in hello.methods for every preset, and answer over HTTP and the socket", async () => {
    flag(true);
    const h = await harness();
    for (const preset of ["owner", "operator", "viewer", "client"] as const) {
      const token = await h.issue(preset, { preset });
      const methods = await methodsOf(h, token);
      for (const method of STANDALONE_METHODS) expect(methods, `${preset} ${method}`).toContain(method);
      expect(methods).not.toContain(DASHBOARD_FLEET_METHOD);
      expect(methods).not.toContain(DASHBOARD_FILES_METHOD);
      for (const [method, kind] of [
        [DASHBOARD_SESSION_METHOD, "session"],
        [DASHBOARD_OVERVIEW_METHOD, "overview"],
      ] as const) {
        const http = await h.rpc(token, method);
        expect(http.body.ok, `${preset} ${method} http`).toBe(true);
        expect(parseDashboardPacket(http.body.result, kind)).toMatchObject({ ok: true });
        const socket = await overSocket(h.daemon.socketUrl!, token, method);
        expect(socket.ok, `${preset} ${method} socket`).toBe(true);
        const packet = parseDashboardPacket(socket.result, kind);
        expect(packet).toMatchObject({ ok: true });
        if (packet.ok) expect(packet.value.context).toEqual({ ...h.identity, principalId: preset });
      }
    }
    // Discovery lists them in full, and keeps the list an earlier client parses within its cap.
    const owner = await h.issue("discoverer", { preset: "owner" });
    const discovery = await h.result<{ operations: string[]; allOperations?: string[] }>(owner, "operator.discover");
    for (const method of STANDALONE_METHODS) {
      expect(discovery.allOperations).toContain(method);
      expect(discovery.operations).not.toContain(method);
    }
  });

  it("flag on: needs a credential, like every other method", async () => {
    flag(true);
    const h = await harness();
    for (const method of DASHBOARD_METHODS) {
      expect(await h.rpc(undefined, method)).toMatchObject({ status: 401, body: { error: { code: "AUTH_REQUIRED" } } });
      expect(await h.rpc("orrery_not-a-credential", method)).toMatchObject({
        status: 401,
        body: { error: { code: "AUTH_INVALID" } },
      });
    }
    const revoked = await h.credentials.issue({ principal: "gone", preset: "viewer" });
    await h.credentials.revoke(revoked.credential.id);
    expect((await h.rpc(revoked.token, DASHBOARD_OVERVIEW_METHOD)).body).toMatchObject({
      ok: false,
      error: { code: "AUTH_INVALID" },
    });
  });

  it("flag on: takes no parameter it does not name", async () => {
    flag(true);
    const h = await harness();
    const viewer = await h.issue("viewer", { preset: "viewer" });
    for (const [method, params] of [
      [DASHBOARD_SESSION_METHOD, { principalId: "owner" }],
      [DASHBOARD_OVERVIEW_METHOD, { daemon: "member" }],
      [DASHBOARD_OVERVIEW_METHOD, { since: "" }],
    ] as const)
      expect((await h.rpc(viewer, method, params)).body).toMatchObject({
        ok: false,
        error: { code: "PROTOCOL_MESSAGE" },
      });
  });

  it("flag on: not mounted on a daemon without credentials or without an identity", async () => {
    flag(true);
    const loopback = await harness({ auth: "loopback" });
    const hello = await loopback.rpc(undefined, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    for (const method of DASHBOARD_METHODS) {
      expect((hello.body.result as { methods: string[] }).methods).not.toContain(method);
      expect((await loopback.rpc(undefined, method)).body).toMatchObject({
        ok: false,
        error: { code: "PROTOCOL_METHOD" },
      });
    }
    const anonymous = await harness({ identity: false });
    const owner = await anonymous.issue("owner", { preset: "owner" });
    for (const method of DASHBOARD_METHODS) expect(await methodsOf(anonymous, owner)).not.toContain(method);
  });
});

describe("dashboard.overview equals the caller's own reads", () => {
  beforeEach(() => flag(true));

  /** Runs of several owners and statuses, so each scope sees a different store. */
  async function populated(options: Options = {}) {
    const h = await harness(options);
    const tokens = {
      owner: await h.issue("owner", { preset: "owner" }),
      operator: await h.issue("operator", { preset: "operator" }),
      viewer: await h.issue("viewer", { preset: "viewer" }),
      client: await h.issue("client", { preset: "client" }),
      otherClient: await h.issue("other-client", { preset: "client" }),
      scoped: await h.issue("scoped", { preset: "client", workflows: ["other"] }),
    };
    // client: one waiting, one shipped, one held (a failure). otherClient: two waiting.
    const shipped = await h.start(tokens.client, "gated");
    const held = await h.start(tokens.client, "gated");
    await h.start(tokens.client, "other");
    await h.answer(tokens.client, shipped, "ship");
    await h.answer(tokens.client, held, "hold");
    await h.start(tokens.otherClient, "gated");
    await h.start(tokens.otherClient, "gated");
    // scoped: one waiting run of the one workflow it may launch. operator: one cancelled.
    await h.start(tokens.scoped, "other");
    const cancelled = await h.start(tokens.operator, "gated");
    await h.result(tokens.operator, "runs.cancel", { runId: cancelled });
    // A run nobody owns, as a CLI would have left it: only an `all` principal sees it.
    await h.orchestrator.startAndRun({ workflowId: "other" });
    h.registry.health.recordHandshake("builder", 12);
    h.registry.health.recordFailure("reviewer", new Error(`spawn failed: ${CANARIES.error}`));
    return { h, tokens };
  }

  it("for owner, operator, viewer, client and a workflow-scoped credential, never a larger number", async () => {
    const { h, tokens } = await populated();
    const seen: Record<string, number> = {};
    for (const [name, token] of Object.entries(tokens)) {
      const own = await direct(h, token);
      const packet = await h.full(token);
      const { runs, attention } = packet.data;
      if (runs.state !== "ok" || attention.state !== "ok") throw new Error(`${name}: ${JSON.stringify(packet.data)}`);
      expect(runs.value.counts, name).toEqual(own.counts);
      expect(runs.value.total, name).toBe(own.everyRun);
      expect(attention.value.waiting, name).toBe(own.waiting);
      seen[name] = runs.value.total;
    }
    // The scopes really differ, so equality above is not the same number five times.
    expect(seen).toEqual({ owner: 8, operator: 8, viewer: 8, client: 3, otherClient: 2, scoped: 1 });
    const owner = (await h.full(tokens.owner)).data;
    const client = (await h.full(tokens.client)).data;
    if (owner.runs.state !== "ok" || client.runs.state !== "ok") throw new Error("runs");
    expect(owner.runs.value.counts).toMatchObject({ waiting: 5, succeeded: 1, failed: 1, cancelled: 1 });
    expect(client.runs.value.counts).toMatchObject({ waiting: 1, succeeded: 1, failed: 1, cancelled: 0 });
    for (const status of DISPLAY_STATUSES)
      expect(client.runs.value.counts[status]).toBeLessThanOrEqual(owner.runs.value.counts[status]);
    expect(client.attention).toEqual({ state: "ok", value: { waiting: 1 } });
    expect(owner.attention).toEqual({ state: "ok", value: { waiting: 5 } });
  });

  it("counts agents by the health agents.list reports, for a caller who may read it", async () => {
    const { h, tokens } = await populated();
    const listed = (await h.result<{ agents: { state: string }[] }>(tokens.viewer, "agents.list")).agents;
    const health = Object.fromEntries(
      AGENT_HEALTH_STATES.map((state) => [state, listed.filter((agent) => agent.state === state).length]),
    );
    expect(health).toEqual({ unknown: 1, ok: 1, degraded: 0, down: 1 });
    for (const name of ["owner", "operator", "viewer"] as const)
      expect((await h.full(tokens[name])).data.agents, name).toEqual({
        state: "ok",
        value: { health, total: listed.length },
      });
    const hello = await h.result<{ sessionSlots: { inUse: number; queued: number } }>(tokens.client, "hello", {
      client: "test",
      protocol: PROTOCOL_VERSION,
    });
    expect((await h.full(tokens.client)).data.sessions).toEqual({
      state: "ok",
      value: { inUse: hello.sessionSlots.inUse, queued: hello.sessionSlots.queued },
    });
  });

  it("answers forbidden for a part the caller lacks, ok for the others, and audits no denial", async () => {
    const { h, tokens } = await populated();
    const probe = await h.issue("probe", { permissions: ["host.telemetry.read"], owned: true });
    const expected = {
      owner: { runs: "ok", attention: "ok", sessions: "ok", agents: "ok", host: "ok" },
      viewer: { runs: "ok", attention: "ok", sessions: "ok", agents: "ok", host: "forbidden" },
      operator: { runs: "ok", attention: "ok", sessions: "ok", agents: "ok", host: "forbidden" },
      scoped: { runs: "ok", attention: "ok", sessions: "ok", agents: "forbidden", host: "ok" },
      probe: { runs: "forbidden", attention: "forbidden", sessions: "ok", agents: "forbidden", host: "ok" },
    };
    const all = { ...tokens, probe };
    for (const [name, sections] of Object.entries(expected)) {
      const token = all[name as keyof typeof all];
      expect((await h.session(token)).data.sections, name).toEqual(sections);
      const data = (await h.full(token)).data as unknown as Record<string, { state: string; reason?: string }>;
      for (const [part, state] of Object.entries(sections)) {
        // One collector serves the whole daemon once per interval: a second credential may find it busy.
        if (part === "host" && state === "ok" && data.host!.state !== "ok")
          expect(data.host, name).toEqual({ state: "unavailable", reason: "busy" });
        else expect(data[part]!.state, `${name} ${part}`).toBe(state);
      }
    }
    expect(h.audit.records.filter((record) => record.event === "authz.denied")).toEqual([]);
    // The same callers are refused, and audited, when they make the read themselves.
    expect((await h.rpc(tokens.viewer, "operator.hostResources", { target: h.identity })).body).toMatchObject({
      ok: false,
      error: { code: "AUTH_FORBIDDEN" },
    });
    expect((await h.rpc(probe, "runs.list")).body).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
  });

  it("carries the host snapshot for a caller who holds the grant", async () => {
    const h = await harness();
    const owner = await h.issue("owner", { preset: "owner" });
    const first = (await h.full(owner)).data.host;
    if (first.state !== "ok") throw new Error(JSON.stringify(first));
    expect(first.value).toMatchObject({ daemonInstanceId: h.identity.instanceId, sequence: 1 });
    // Read again at once: the same collection, held for this credential, not a second sample.
    const again = (await h.full(owner)).data.host;
    expect(again).toMatchObject({ state: "ok", value: { sequence: 1 } });
    expect(h.collected).toEqual([1]);
  });

  it("answers unavailable, never zeros, on a daemon with no host collector", async () => {
    const h = await harness({ host: false, agents: false });
    const owner = await h.issue("owner", { preset: "owner" });
    const data = (await h.full(owner)).data;
    expect(data.host).toEqual({ state: "unavailable", reason: "no-source" });
    expect(data.agents).toEqual({ state: "unavailable", reason: "no-source" });
    expect(data.sessions).toEqual({ state: "unavailable", reason: "no-source" });
    expect(data.runs).toEqual({
      state: "ok",
      value: { counts: Object.fromEntries(DISPLAY_STATUSES.map((status) => [status, 0])), total: 0 },
    });
    expect((await h.session(owner)).data.sections).toEqual({
      runs: "ok",
      attention: "ok",
      sessions: "unavailable",
      agents: "unavailable",
      host: "unavailable",
    });
    // A viewer on the same daemon lacks the grant: that is what it is told, not that nothing collects.
    const viewer = await h.issue("viewer", { preset: "viewer" });
    expect((await h.full(viewer)).data.host).toEqual({ state: "forbidden" });
  });

  it("says a read-only daemon is one", async () => {
    const h = await harness({ readOnly: true });
    const viewer = await h.issue("viewer", { preset: "viewer" });
    const daemon = (await h.full(viewer)).data.daemon;
    expect(daemon).toMatchObject({
      release: "0.0.0-dashboard",
      protocol: PROTOCOL_VERSION,
      readOnly: true,
      draining: false,
    });
    expect("name" in daemon).toBe(false);
    expect((await h.session(viewer)).data).toMatchObject({ mode: "read-only", role: "standalone" });
  });
});

describe("since and the revision on a real daemon", () => {
  beforeEach(() => flag(true));

  it("answers unchanged at the current revision and moves when a count or a health state does", async () => {
    const h = await harness();
    const owner = await h.issue("owner", { preset: "owner" });
    const viewer = await h.issue("viewer", { preset: "viewer" });
    const run = await h.start(owner, "gated");
    const first = await h.full(viewer);
    expect(isDashboardUnchanged(await h.overview(viewer, first.revision))).toBe(true);

    // The run leaves `waiting` for `succeeded`: two counts and the waiting count move.
    await h.answer(owner, run, "ship");
    const second = await h.overview(viewer, first.revision);
    if (isDashboardUnchanged(second)) throw new Error("a count changed and the revision did not");
    expect(second.revision).not.toBe(first.revision);
    expect(second.data.runs).toMatchObject({ state: "ok", value: { counts: { waiting: 0, succeeded: 1 }, total: 1 } });
    expect(isDashboardUnchanged(await h.overview(viewer, second.revision))).toBe(true);

    // An agent's health changes; no run does.
    h.registry.health.recordHandshake("builder", 9);
    const third = await h.overview(viewer, second.revision);
    if (isDashboardUnchanged(third)) throw new Error("a health state changed and the revision did not");
    expect(third.data.agents).toMatchObject({ state: "ok", value: { health: { ok: 1, unknown: 2 } } });
    expect(isDashboardUnchanged(await h.overview(viewer, third.revision))).toBe(true);
    // A revision is one principal's: the owner's own packet never matches the viewer's.
    expect(isDashboardUnchanged(await h.overview(owner, third.revision))).toBe(false);
  });

  it("moves at a daemon boot, over the same store and the same credential", async () => {
    const clock = new FakeClock();
    const stores = memoryStores(clock);
    const credentials = new CredentialStore();
    const ownership = new OwnershipStore();
    const before = await harness({ stores, credentials, ownership });
    const viewer = await before.issue("viewer", { preset: "viewer" });
    await before.orchestrator.startAndRun({ workflowId: "gated" });
    const first = await before.full(viewer);
    await before.daemon.close();

    const after = await harness({ stores, credentials, ownership });
    const second = await after.overview(viewer, first.revision);
    if (isDashboardUnchanged(second)) throw new Error("a boot did not move the revision");
    expect(second.data.runs).toEqual(first.data.runs);
    expect(second.revision).not.toBe(first.revision);
    expect(second.context.instanceId).not.toBe(first.context.instanceId);
    expect(second.context.workspaceId).toBe(first.context.workspaceId);
  });
});

describe("canaries: what a run, an agent, an artifact, an error and the configuration hold", () => {
  beforeEach(() => flag(true));

  async function planted(options: Options = {}) {
    const h = await harness(options);
    const owner = await h.issue("owner", { preset: "owner" });
    const runId = await h.start(owner, "gated", { note: CANARIES.variable });
    const failed = await h.start(owner, "gated", { note: CANARIES.variable });
    const gate = (await h.orchestrator.pendingInputs(runId))[0]!;
    await h.stores.events.append({
      type: "agent.update",
      runId,
      payload: {
        stepRunId: gate.stepRunId,
        sessionId: "s-1",
        update: { kind: "agent_message_chunk", text: CANARIES.output },
      },
    });
    const body = `# ${CANARIES.artifact}\n`;
    const artifact: Artifact = {
      id: "artifact-canary",
      kind: "spec",
      name: "spec",
      path: `/tmp/${CANARIES.artifact}.md`,
      mediaType: "text/markdown",
      contentHash: sha256(body),
      size: Buffer.byteLength(body),
      version: 1,
      producedBy: { runId, stepRunId: gate.stepRunId, agentId: "builder" },
      parents: [],
      data: { secret: CANARIES.artifact },
      createdAt: h.clock.isoNow(),
    };
    await h.stores.artifacts.put(artifact, body);
    await h.stores.events.append({
      type: "artifact.recorded",
      runId,
      payload: { stepRunId: gate.stepRunId, artifact },
    });
    await h.stores.events.append({
      type: "run.failed",
      runId: failed,
      payload: { error: { code: "STEP_TIMEOUT", message: `the build failed: ${CANARIES.error}` } },
    });
    h.registry.health.recordFailure("builder", new Error(`spawn failed: ${CANARIES.error}`));
    return { h, owner, runId, failed };
  }

  it("are all readable by the owner's direct reads, so each was really planted", async () => {
    const { h, owner, runId, failed } = await planted();
    const visible = async (method: string, params: unknown, canary: string) =>
      expect((await h.rpc(owner, method, params)).text, `${method} ${canary}`).toContain(canary);
    await visible("runs.get", { runId }, CANARIES.variable);
    await visible("runs.events", { runId }, CANARIES.output);
    await visible("artifacts.get", { artifactId: "artifact-canary" }, CANARIES.artifact);
    await visible("runs.list", { status: ["failed"] }, CANARIES.error);
    await visible("runs.get", { runId: failed }, CANARIES.error);
    await visible("inputs.list", {}, CANARIES.question);
    await visible("agents.list", {}, CANARIES.command);
    await visible("agents.list", {}, CANARIES.error);
    await visible("config.get", {}, CANARIES.config);
    await visible("hello", { client: "test", protocol: PROTOCOL_VERSION }, CANARIES.config);
  });

  it("never appear in any dashboard reply, over HTTP or the socket", async () => {
    const { h, owner, runId } = await planted();
    const viewer = await h.issue("viewer", { preset: "viewer" });
    const replies: string[] = [];
    for (const token of [owner, viewer])
      for (const method of STANDALONE_METHODS) {
        // `dashboard.run` (#2005) names a run: the one the canaries were planted in.
        const params = method === "dashboard.run" ? { runId } : {};
        const http = await h.rpc(token, method, params);
        expect(http.body.ok, method).toBe(true);
        replies.push(http.text);
        const socket = await overSocket(h.daemon.socketUrl!, token, method, params);
        expect(socket.ok, method).toBe(true);
        replies.push(JSON.stringify(socket));
      }
    // The owner's overview really covered the planted work: the counts are there, the text is not.
    const data = (await h.full(owner)).data;
    expect(data.runs).toMatchObject({ state: "ok", value: { counts: { waiting: 1, failed: 1 }, total: 2 } });
    expect(data.attention).toEqual({ state: "ok", value: { waiting: 1 } });
    expect(data.agents).toMatchObject({ state: "ok", value: { health: { down: 1 } } });
    expect(data.host.state).toBe("ok");
    replies.push(JSON.stringify(data));
    for (const reply of replies)
      for (const [name, canary] of Object.entries(CANARIES)) {
        expect(reply, name).not.toContain(canary);
        // Nor any eight-character window of its tail, whatever the case.
        const tail = canary.slice(canary.lastIndexOf("-") + 1).toLowerCase();
        for (let i = 0; i + 8 <= tail.length; i++)
          expect(reply.toLowerCase(), name).not.toContain(tail.slice(i, i + 8));
      }
    for (const reply of replies) for (const token of [owner, viewer]) expect(reply).not.toContain(token);
  });

  it("turn a collector's error into a fixed word", async () => {
    const { h, owner } = await planted({ host: "failing" });
    const reply = await h.rpc(owner, DASHBOARD_OVERVIEW_METHOD);
    expect((reply.body.result as DashboardOverviewFullPacket).data.host).toEqual({
      state: "unavailable",
      reason: "busy",
    });
    expect(reply.text).not.toContain(CANARIES.collector);
    expect(reply.text).not.toContain("EACCES");
  });
});
