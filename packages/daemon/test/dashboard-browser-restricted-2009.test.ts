/**
 * #2009: the four reads opened to a browser session (`dashboard.runs`, `dashboard.run`,
 * `dashboard.attention`, `dashboard.agents`) and its event stream, for restricted principals,
 * through the cookie path a page uses: sign in with a credential at `/dashboard/api/session`,
 * then `POST /dashboard/api/rpc` and `GET /dashboard/api/events` with the session cookie.
 *
 * A synthetic store on a real daemon: a run of the caller's whose step names, as its children,
 * runs the caller cannot see, each holding an open gate whose question is a canary; agents the
 * caller has no `agents.read` for, one at work on a hidden run; and a burst of changes to runs
 * the caller cannot see. Each test holds an unrestricted principal beside the restricted one, so
 * the fixture is shown to carry what the restricted reply must not.
 */
import { request, type IncomingHttpHeaders, type IncomingMessage } from "node:http";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  AgentSpecSchema,
  FakeClock,
  TemplateRegistry,
  WorkflowRegistry,
  parseWorkflow,
  silentLogger,
  type OrreryEventInput,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import {
  DASHBOARD_EVENTS_PATH,
  DASHBOARD_INVALIDATED,
  parseDashboardInvalidated,
  parseDashboardPacket,
  type DashboardInvalidatedParams,
} from "@orrery/protocol";
import { memoryStores } from "@orrery/store";
import {
  AgentModel,
  ConfigModel,
  ControlModel,
  ReadModel,
  createDaemonIdentity,
  startDaemon,
  type DaemonHandle,
} from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { DASHBOARD_WATCH_LIMITS } from "../src/dashboard/invalidations.js";

const CANARY = {
  prompt: "SYNTHETIC-CANARY-PROMPT-q7Lm2Xc9Vb4Nz1Ks",
  option: "SYNTHETIC-CANARY-OPTION-h3Tw8Rj5Pd0Ye6Ua",
  agentName: "SYNTHETIC-CANARY-AGENTNAME-f9Gk1Sm4Wq7Lc2Bv",
  agentId: "synthetic-agent-hidden",
  hostId: "synthetic-host-hidden",
  session: "SYNTHETIC-CANARY-SESSION-x5Dn8Jp3Ho6Rt0Ce",
} as const;

const gated = (id: string) => `
id: ${id}
name: ${id}
start: s
nodes:
  s: { type: start }
  gate:
    type: gate
    question: "${CANARY.prompt}"
    options:
      - { id: ship, label: "${CANARY.option}" }
      - hold
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'" }
  - { from: gate, to: held }
`;

interface Reply {
  status: number;
  headers: IncomingHttpHeaders;
  text: string;
  json: { ok?: boolean; result?: unknown; error?: { code: string }; [key: string]: unknown } | undefined;
}

let daemon: DaemonHandle;
let origin: string;

/** What a same-origin page sends with a data request. */
const pageHeaders = (): Record<string, string> => ({
  origin,
  "x-orrery-dashboard": "1",
  "content-type": "application/json",
  "sec-fetch-site": "same-origin",
});

function send(path: string, init: { method?: string; headers?: Record<string, string>; body?: string } = {}) {
  return new Promise<Reply>((resolve, reject) => {
    const req = request(
      new URL(path, origin),
      { method: init.method ?? "GET", headers: init.headers ?? pageHeaders() },
      (res) => {
        const chunks: Buffer[] = [];
        res.on("data", (chunk: Buffer) => chunks.push(chunk));
        res.on("end", () => {
          const text = Buffer.concat(chunks).toString("utf8");
          let json: Reply["json"];
          try {
            json = text ? (JSON.parse(text) as Reply["json"]) : undefined;
          } catch {
            json = undefined;
          }
          resolve({ status: res.statusCode ?? 0, headers: res.headers, text, json });
        });
      },
    );
    req.on("error", reject);
    req.end(init.body);
  });
}

/** Sign in as a page does: the credential once, a session cookie back. */
async function signIn(credential: string): Promise<string> {
  const reply = await send("/dashboard/api/session", {
    method: "POST",
    headers: pageHeaders(),
    body: JSON.stringify({ credential }),
  });
  expect(reply.status).toBe(200);
  expect(reply.json).toMatchObject({ mode: "read-only", listener: "main" });
  const cookie = (reply.headers["set-cookie"]?.[0] ?? "").split(";")[0]!;
  expect(cookie).toMatch(/^orrery-dash=/);
  return cookie;
}

/** One dashboard read through the session's rpc route. */
const rpc = (cookie: string, method: string, params: unknown = {}) =>
  send("/dashboard/api/rpc", {
    method: "POST",
    headers: { ...pageHeaders(), cookie },
    body: JSON.stringify({ kind: "request", id: 9, method, params }),
  });

/** A full packet of `kind`, held to its contract, with the raw reply text beside it. */
async function packet(cookie: string, kind: "run" | "attention" | "agents", params: unknown = {}) {
  const reply = await rpc(cookie, `dashboard.${kind}`, params);
  expect([reply.status, reply.json?.ok], reply.text).toEqual([200, true]);
  const parsed = parseDashboardPacket(reply.json!.result, kind);
  if (!parsed.ok) throw new Error(`dashboard.${kind} does not fit its contract: ${JSON.stringify(parsed)}`);
  return { text: reply.text, data: (parsed.value as { data: any }).data };
}

/** An open event stream, read as it arrives. */
class Stream {
  readonly chunks: string[] = [];
  over = false;
  private waiters: (() => void)[] = [];
  constructor(private readonly res: IncomingMessage) {
    res.setEncoding("utf8");
    res.on("data", (chunk: string) => {
      this.chunks.push(chunk);
      this.wake();
    });
    const finish = () => {
      this.over = true;
      this.wake();
    };
    res.on("end", finish);
    res.on("close", finish);
  }
  private wake(): void {
    for (const waiter of this.waiters.splice(0)) waiter();
  }
  get text(): string {
    return this.chunks.join("");
  }
  events(): DashboardInvalidatedParams[] {
    const out: DashboardInvalidatedParams[] = [];
    for (const block of this.text.split("\n\n")) {
      if (!block.trim() || block.startsWith(":")) continue;
      const [event, data] = block.split("\n");
      expect(event).toBe(`event: ${DASHBOARD_INVALIDATED}`);
      const decoded = parseDashboardInvalidated(JSON.parse(data!.slice("data: ".length)));
      if (!decoded.ok) throw new Error(decoded.reason);
      out.push(decoded.value);
    }
    return out;
  }
  async waitFor(predicate: (params: DashboardInvalidatedParams) => boolean): Promise<DashboardInvalidatedParams> {
    for (;;) {
      const found = this.events().find(predicate);
      if (found) return found;
      if (this.over) throw new Error(`the stream ended first: ${JSON.stringify(this.events())}`);
      await new Promise<void>((resolve) => this.waiters.push(resolve));
    }
  }
  destroy(): void {
    this.res.destroy();
  }
}

const streams: Stream[] = [];
function stream(cookie: string): Promise<Stream> {
  return new Promise((resolve, reject) => {
    const req = request(new URL(DASHBOARD_EVENTS_PATH, origin), { headers: { ...pageHeaders(), cookie } }, (res) => {
      if (res.statusCode !== 200) return reject(new Error(`no stream: ${res.statusCode}`));
      const opened = new Stream(res);
      streams.push(opened);
      const ready = () => (opened.text.startsWith(": open\n\n") ? resolve(opened) : setImmediate(ready));
      ready();
    });
    req.on("error", reject);
    req.end();
  });
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const paused = (runId: string): OrreryEventInput => ({ type: "run.paused", runId, payload: { reason: "manual" } });
const created = (runId: string, workflowId = "gated"): OrreryEventInput => ({
  type: "run.created",
  runId,
  payload: { workflowId, workflowVersion: "1", workspace: { hostId: "local", cwd: "/tmp" }, vars: {} },
});

const clock = new FakeClock();
const stores = memoryStores(clock);
const credentials = new CredentialStore();
const ownership = new OwnershipStore();
let orchestrator: Orchestrator;
let registry: AgentRegistry;
let dir: string;

/** Credentials: unrestricted controls, and the restricted principals under test. */
const tokens = {} as Record<"owner" | "viewer" | "alice" | "aliceReader" | "narrow" | "bob", string>;
/** Runs, by whose they are. */
const runs = {} as Record<"alice" | "bob" | "narrow" | "secret" | "legacy", string>;
/** The open gate in each run. */
const gates = {} as Record<"alice" | "bob" | "narrow" | "secret" | "legacy", string>;

const append = async (input: OrreryEventInput) => (await stores.events.append(input)).seq;

beforeAll(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
  dir = await mkdtemp(join(tmpdir(), "orrery-dash-2009-"));
  registry = new AgentRegistry(clock)
    .addHost(new LocalHost({ id: CANARY.hostId, type: "local" }))
    .addAgent(
      AgentSpecSchema.parse({
        id: CANARY.agentId,
        name: CANARY.agentName,
        command: "agent-acp",
        hostId: CANARY.hostId,
      }),
    )
    .addAgent(AgentSpecSchema.parse({ id: "synthetic-agent-spare", command: "spare-acp", hostId: CANARY.hostId }));
  orchestrator = new Orchestrator({
    stores,
    agents: registry,
    workflows: new WorkflowRegistry()
      .register(parseWorkflow(gated("gated")))
      .register(parseWorkflow(gated("other")))
      .register(parseWorkflow(gated("secret"))),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    humanInput: new PausingHumanInput(),
    logger: silentLogger,
    clock,
    lease: { ttlMs: 120_000 },
  });
  const reads = new ReadModel({ orchestrator });
  const config = new ConfigModel({ configDir: dir });
  daemon = await startDaemon({
    orreryVersion: "0.0.0-dashboard",
    capabilities: ["runs.read", "runs.subscribe", "runs.control"],
    storeDir: join(dir, "store"),
    reads,
    control: new ControlModel({ orchestrator, reads, config }),
    config,
    source: orchestrator,
    agents: new AgentModel({ orchestrator, reads }),
    identity: createDaemonIdentity("33333333-3333-4333-8333-333333333333"),
    auth: {
      mode: "token",
      credentials,
      ownership,
      resolver: orchestratorResolver(orchestrator),
      audit: new MemoryAuditSink(),
      revalidateMs: 20,
    },
    dashboard: { assets: { get: () => undefined }, listeners: ["main"] },
  });
  vi.unstubAllEnvs();
  origin = daemon.url;

  const issue = async (...args: Parameters<CredentialStore["issue"]>) => (await credentials.issue(...args)).token;
  tokens.owner = await issue({ principal: "owner", preset: "owner" });
  tokens.viewer = await issue({ principal: "viewer", preset: "viewer" });
  tokens.alice = await issue({ principal: "alice", preset: "client" });
  tokens.bob = await issue({ principal: "bob", preset: "client" });
  // Restricted by ownership: alice's runs only, and nothing but `runs.read` (no `agents.read`).
  tokens.aliceReader = await issue({
    principal: "alice",
    permissions: ["runs.read"],
    scope: { workflows: "*", runs: "owned" },
  });
  // Restricted by workflow: its own runs of `gated`, and none of `secret`, even one it owns.
  tokens.narrow = await issue({
    principal: "narrow",
    preset: "client",
    scope: { workflows: ["gated"], runs: "owned" },
  });

  const start = async (token: string, workflowId: string) => {
    const res = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method: "runs.start", params: { workflowId } }),
    });
    const body = (await res.json()) as { ok: boolean; result: { runId: string } };
    if (!body.ok) throw new Error(JSON.stringify(body));
    return body.result.runId;
  };
  runs.alice = await start(tokens.alice, "gated");
  runs.bob = await start(tokens.bob, "gated");
  runs.narrow = await start(tokens.narrow, "gated");
  // Narrow's own by ownership, but of a workflow its scope leaves out.
  runs.secret = (await orchestrator.startAndRun({ workflowId: "secret" })).run.id;
  ownership.record(runs.secret, "narrow");
  await ownership.flush(runs.secret);
  // Nobody's: the run a CLI left.
  runs.legacy = (await orchestrator.startAndRun({ workflowId: "other" })).run.id;
  for (const name of Object.keys(runs) as (keyof typeof runs)[])
    gates[name] = (await orchestrator.pendingInputs(runs[name]))[0]!.id;

  // The visible runs' waiting steps name hidden runs as their children: bob's and the
  // nobody's under alice's, the out-of-scope one under narrow's. A run's attention walks its
  // children's open asks (`pendingInputs` descends), so each hidden child's gate is one the
  // read must leave out.
  const stepOf = async (runId: string) => (await orchestrator.pendingInputs(runId))[0]!.stepRunId;
  for (const [parent, child] of [
    [runs.alice, runs.bob],
    [runs.alice, runs.legacy],
    [runs.narrow, runs.secret],
  ] as const)
    await append({
      type: "child.spawned",
      runId: parent,
      payload: { stepRunId: await stepOf(parent), childRunId: child },
    });

  // The hidden agent at work on bob's run, as an agent step records it.
  await append({
    type: "agent.session.opened",
    runId: runs.bob,
    payload: {
      stepRunId: await stepOf(runs.bob),
      sessionId: CANARY.session,
      agentId: CANARY.agentId,
      hostId: CANARY.hostId,
      cwd: "/tmp",
    },
  });
  registry.health.recordHandshake(CANARY.agentId, 12);
});

afterEach(() => {
  for (const one of streams.splice(0)) one.destroy();
});

afterAll(async () => {
  await daemon?.close();
  await rm(dir, { recursive: true, force: true });
});

/** What no restricted reply may carry: the hidden runs, their gates, and every prompt. */
const hiddenFrom = (who: "alice" | "narrow") => [
  CANARY.prompt,
  CANARY.option,
  ...(who === "alice"
    ? [runs.bob, runs.legacy, runs.narrow, runs.secret, gates.bob, gates.legacy, gates.narrow, gates.secret]
    : [runs.alice, runs.bob, runs.legacy, runs.secret, gates.alice, gates.bob, gates.legacy, gates.secret]),
];

describe("a restricted browser session reads a run and what waits on it", () => {
  it("fixture: an unrestricted session's dashboard.run does reach the hidden children's gates", async () => {
    const owner = await signIn(tokens.owner);
    const read = await packet(owner, "run", { runId: runs.alice });
    expect(read.data.attention.state).toBe("ok");
    const asks = read.data.attention.value.items.map((item: { requestId: string }) => item.requestId).sort();
    expect(asks).toEqual([gates.alice, gates.bob, gates.legacy].sort());
  });

  it("dashboard.run as an owned-scope reader: its own run and gate, no hidden child's run, gate or prompt", async () => {
    const cookie = await signIn(tokens.aliceReader);
    const read = await packet(cookie, "run", { runId: runs.alice });
    expect(read.data.run.state).toBe("ok");
    expect(read.data.run.value.runId).toBe(runs.alice);
    expect(read.data.attention).toMatchObject({ state: "ok", value: { completeness: "complete" } });
    expect(
      read.data.attention.value.items.map((item: { runId: string; requestId: string }) => [item.runId, item.requestId]),
    ).toEqual([[runs.alice, gates.alice]]);
    for (const hidden of hiddenFrom("alice")) expect(read.text).not.toContain(hidden);
  });

  it("dashboard.run as a workflow-narrowed client: an owned child outside its workflows is left out", async () => {
    const cookie = await signIn(tokens.narrow);
    const read = await packet(cookie, "run", { runId: runs.narrow });
    expect(read.data.attention.value.items.map((item: { requestId: string }) => item.requestId)).toEqual([
      gates.narrow,
    ]);
    for (const hidden of hiddenFrom("narrow")) expect(read.text).not.toContain(hidden);
  });

  it("dashboard.run on a hidden child answers the not-found of a run that does not exist", async () => {
    for (const [token, hidden] of [
      [tokens.aliceReader, runs.bob],
      [tokens.aliceReader, runs.legacy],
      [tokens.narrow, runs.secret],
    ] as const) {
      const cookie = await signIn(token);
      const refused = await rpc(cookie, "dashboard.run", { runId: hidden });
      const missing = await rpc(cookie, "dashboard.run", { runId: "run_synthetic_missing" });
      expect([refused.status, refused.json?.ok, refused.json?.error?.code]).toEqual([200, false, "RUN_NOT_FOUND"]);
      expect(refused.text.replaceAll(hidden, "<id>")).toBe(missing.text.replaceAll("run_synthetic_missing", "<id>"));
      expect(refused.text).not.toContain(CANARY.prompt);
    }
  });

  it("dashboard.attention as each restricted session: its own gate, and the waiting count of its own", async () => {
    for (const [token, who] of [
      [tokens.aliceReader, "alice"],
      [tokens.narrow, "narrow"],
    ] as const) {
      const cookie = await signIn(token);
      const read = await packet(cookie, "attention", { limit: 50 });
      expect(read.data.attention.state).toBe("ok");
      const page = read.data.attention.value;
      expect(page.waiting).toBe(1);
      expect(page.items.map((item: { runId: string; requestId?: string }) => [item.runId, item.requestId])).toEqual([
        [runs[who], gates[who]],
      ]);
      for (const hidden of hiddenFrom(who)) expect(read.text).not.toContain(hidden);
    }
    // The same page for a session that sees everything has all five.
    const owner = await packet(await signIn(tokens.owner), "attention", { limit: 50 });
    expect(owner.data.attention.value.waiting).toBe(5);
  });
});

describe("a browser session without agents.read", () => {
  it("fixture: a viewer session's dashboard.agents lists the inventory and the hidden agent's live session", async () => {
    const read = await packet(await signIn(tokens.viewer), "agents");
    expect(read.data.agents.state).toBe("ok");
    expect(read.text).toContain(CANARY.agentName);
    expect(read.text).toContain(CANARY.hostId);
    expect(read.data.liveSessions.value.items.map((row: { runId: string }) => row.runId)).toEqual([runs.bob]);
  });

  it("gets `forbidden` for the inventory, no agent's name, id or host, and no live session on a hidden run", async () => {
    const cookie = await signIn(tokens.aliceReader);
    const read = await packet(cookie, "agents");
    expect(read.data.agents).toEqual({ state: "forbidden" });
    // Its own runs have no agent at work: nothing to show, and nothing of bob's.
    expect(read.data.liveSessions).toEqual({ state: "ok", value: { items: [], completeness: "complete" } });
    for (const hidden of [
      CANARY.agentName,
      CANARY.agentId,
      "synthetic-agent-spare",
      CANARY.hostId,
      CANARY.session,
      runs.bob,
    ])
      expect(read.text).not.toContain(hidden);
    // Nor does its run read name a host, which only `agents.read` would tell it.
    const run = await packet(cookie, "run", { runId: runs.alice });
    expect(run.text).not.toContain(CANARY.hostId);
  });
});

describe("a restricted browser stream and unrelated denied activity", () => {
  it("stays open and hears nothing while hidden runs change, past what a watch holds, then hears its own run", async () => {
    const owner = await stream(await signIn(tokens.owner));
    const alice = await stream(await signIn(tokens.aliceReader));
    const narrow = await stream(await signIn(tokens.narrow));

    // Hidden from both: more new runs than one watch holds, bob's, the nobody's, and narrow's
    // out-of-scope run, and an agent's health, which neither may read.
    const burst = Array.from(
      { length: DASHBOARD_WATCH_LIMITS.maxPendingRuns + 64 },
      (_, i) => `run_synthetic_hidden_${i}`,
    );
    for (const runId of burst) await append(created(runId, burst.indexOf(runId) % 2 ? "secret" : "other"));
    for (const runId of [runs.bob, runs.legacy, runs.secret]) await append(paused(runId));
    registry.health.recordFailure(CANARY.agentId, new Error("synthetic"));

    // The burst was there to be heard: the unrestricted stream hears a hidden run, or is ended by
    // the burst with `overflow`, which is the most a stream that sees everything can be told.
    await owner.waitFor(
      (params) => params.collection === "session" || (params.collection === "runs" && params.runId === runs.bob),
    );
    // Past a coalescing interval and many revalidations: the restricted streams have written
    // nothing but their opening comment and heartbeats, and are still open.
    await sleep(1500);
    for (const one of [alice, narrow]) {
      expect(one.over).toBe(false);
      expect(one.events()).toEqual([]);
      expect(one.text.replaceAll(/^: [a-z]+\n\n/gm, "")).toBe("");
    }

    // Each one's own run still reaches it, by id, and nothing else came with it.
    const seq = await append(paused(runs.alice));
    await append(paused(runs.narrow));
    await alice.waitFor((params) => params.collection === "runs" && params.runId === runs.alice);
    await narrow.waitFor((params) => params.collection === "runs" && params.runId === runs.narrow);
    await sleep(1200);
    expect(alice.events()).toEqual(
      expect.arrayContaining([{ collection: "runs", runId: runs.alice, seq, reason: "changed" }]),
    );
    for (const [one, who] of [
      [alice, "alice"],
      [narrow, "narrow"],
    ] as const) {
      expect(one.over).toBe(false);
      for (const params of one.events()) {
        expect(params.collection).not.toBe("session");
        expect(params.collection).not.toBe("agents");
        if ("runId" in params) expect(params.runId).toBe(runs[who]);
      }
      for (const hidden of [...hiddenFrom(who), ...burst, CANARY.agentId]) expect(one.text).not.toContain(hidden);
    }
  });
});
