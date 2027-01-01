/**
 * #2013 (browser exposure of #2012): `dashboard.fleet`, the `daemon` parameter on
 * `dashboard.runs`, `dashboard.run`, `dashboard.attention` and `dashboard.agents`, and `fleet`
 * invalidations, for a browser session, through the cookie path a page uses: sign in with a
 * credential at `POST /dashboard/api/session`, then `POST /dashboard/api/rpc` and
 * `GET /dashboard/api/events` with the session cookie.
 *
 * The hub and its members are real daemons in this process with synthetic runs, as in
 * `dashboard-fleet-2012.test.ts`: the hub's enrollment of each member is written as
 * `orrery remote enroll --dashboard` leaves it, and its link to a member is a stream to that
 * member's loopback port in place of the ssh tunnel. The hub's clock is a manual one, so a test
 * says when members are read. Nothing here dials anything but 127.0.0.1.
 *
 * Each restricted case holds an unrestricted session beside it, so the fixture is shown to carry
 * what the restricted reply must not.
 */
import { randomBytes } from "node:crypto";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { request, type IncomingHttpHeaders, type IncomingMessage } from "node:http";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  AgentSpecSchema,
  FakeClock,
  RemoteDaemonSpecSchema,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  parseWorkflow,
  sha256,
  type Artifact,
  type RemoteDaemonSpec,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import {
  DASHBOARD_EVENTS_PATH,
  DASHBOARD_FILES_PATH,
  DASHBOARD_INVALIDATED,
  hostResourceFixture,
  parseDashboardInvalidated,
  parseDashboardPacket,
  type DashboardInvalidatedParams,
  type DashboardPacketKind,
} from "@orrery/protocol";
import { TunnelRefusal } from "@orrery/protocol/remote-access";
import { memoryStores } from "@orrery/store";
import {
  AgentModel,
  ConfigModel,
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
} from "../src/auth/index.js";
import { fileToken } from "../src/dashboard/files.js";
import { HUB_WATCHED_POLL_MS, type HubClock, type HubDialer } from "../src/dashboard/hub.js";
import { DASHBOARD_METHODS, DASHBOARD_SESSION_COLLECTIONS } from "../src/dashboard/methods.js";
import { remoteProfile } from "../src/delegation/index.js";
import { routeOf } from "../src/delegation/enrollment.js";
import { issuingPrincipal, purposeTokenFileName } from "../src/delegation/purposes.js";

const HUB_WORKSPACE = "44444444-4444-4444-8444-444444444444";
const MEMBER_WORKSPACE = "11111111-1111-4111-8111-111111111111";
const ALONE_WORKSPACE = "22222222-2222-4222-8222-222222222222";

/** Written into every member's gate and agent, and never into a restricted session's reply. */
const CANARY = {
  prompt: "SYNTHETIC-CANARY-PROMPT-m4Qz8Wc1Xn6Lp2Rs",
  agentName: "SYNTHETIC-CANARY-AGENTNAME-t7Hv3Jd9Ky0Bf5Ne",
  hostId: "synthetic-member-host-c2Pg",
} as const;

const closers: (() => unknown)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const tempDir = () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-browser-fleet-2013-"));
  chmodSync(dir, 0o700);
  closers.push(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
};

/** A clock the test moves. Timers run in order of when they are due. */
class ManualClock implements HubClock {
  private at = 0;
  private wall = Date.parse("2026-12-11T12:00:00Z");
  private next = 1;
  private readonly timers = new Map<number, { due: number; run: () => void }>();
  now = () => this.wall + this.at;
  monotonic = () => this.at;
  setTimeout = (run: () => void, ms: number) => {
    const id = this.next++;
    this.timers.set(id, { due: this.at + ms, run });
    return id;
  };
  clearTimeout = (handle: unknown) => {
    this.timers.delete(handle as number);
  };
  advance(ms: number): void {
    const until = this.at + ms;
    for (;;) {
      const due = [...this.timers.entries()].filter(([, t]) => t.due <= until).sort((a, b) => a[1].due - b[1].due)[0];
      if (!due) break;
      this.timers.delete(due[0]);
      this.at = Math.max(this.at, due[1].due);
      due[1].run();
    }
    this.at = until;
  }
}

const gated = (id: string) => `
id: ${id}
name: ${id}
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "${CANARY.prompt}", options: [ship, hold] }
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'" }
  - { from: gate, to: held }
`;

interface Started {
  daemon: DaemonHandle;
  credentials: CredentialStore;
  orchestrator: Orchestrator;
}

/**
 * A daemon with a store, an agent and token authentication; with `runs`, that many runs waiting
 * at a gate. With `hub`, it reads those members; with `dashboard`, its main listener carries the
 * dashboard's routes.
 */
async function daemonFor(
  workspaceId: string,
  options: { runs?: number; hub?: Parameters<typeof startDaemon>[0]["dashboardHub"]; dashboard?: boolean } = {},
): Promise<Started> {
  const clock = new FakeClock();
  const stores = memoryStores(clock);
  const registry = new AgentRegistry(clock).addHost(new LocalHost({ id: CANARY.hostId, type: "local" })).addAgent(
    AgentSpecSchema.parse({
      id: "builder",
      name: CANARY.agentName,
      command: "builder-acp",
      hostId: CANARY.hostId,
      roles: ["build"],
    }),
  );
  const orchestrator = new Orchestrator({
    stores,
    agents: registry,
    workflows: new WorkflowRegistry().register(parseWorkflow(gated("gated"))),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    humanInput: new PausingHumanInput(),
    logger: silentLogger,
    clock,
    lease: { ttlMs: 120_000 },
  });
  const configDir = tempDir();
  writeFileSync(join(configDir, "orrery.config.yaml"), "version: 1\n");
  const reads = new ReadModel({ orchestrator });
  const credentials = new CredentialStore();
  const identity = createDaemonIdentity(workspaceId);
  let sequence = 0;
  const daemon = await startDaemon({
    orreryVersion: "0.0.0-browser-fleet",
    capabilities: ["runs.read", "runs.subscribe"],
    storeDir: join(configDir, "store"),
    reads,
    config: new ConfigModel({ configDir }),
    source: orchestrator,
    agents: new AgentModel({ orchestrator, reads }),
    identity,
    hostResourceSource: {
      snapshot: async () =>
        JSON.stringify({ ...hostResourceFixture(), daemonInstanceId: identity.instanceId, sequence: ++sequence }),
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(orchestrator),
      audit: new MemoryAuditSink(),
      revalidateMs: 20,
    },
    ...(options.hub ? { dashboardHub: options.hub } : {}),
    ...(options.dashboard ? { dashboard: { assets: { get: () => undefined }, listeners: ["main"] } } : {}),
  });
  closers.push(() => daemon.close());
  for (let i = 0; i < (options.runs ?? 0); i++) await orchestrator.startAndRun({ workflowId: "gated" });
  return { daemon, credentials, orchestrator };
}

const remote = (id: string): RemoteDaemonSpec =>
  RemoteDaemonSpecSchema.parse({
    id,
    name: `Member ${id}`,
    destination: `ops@${id}.example.invalid`,
    serverCommand: "orrery",
  });

const PRINCIPAL = issuingPrincipal("dashboard", { workspaceId: HUB_WORKSPACE, machineName: "hub-box" });

/** Enroll `spec` on the hub for the dashboard against `member`, as `orrery remote enroll --dashboard` leaves it. */
async function enroll(configDir: string, spec: RemoteDaemonSpec, member: Started) {
  const { token } = await member.credentials.issue({ principal: PRINCIPAL, preset: "dashboard" });
  const credentialId = token.split(".")[1]!;
  const dir = join(configDir, "auth", "remotes");
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const tokenFile = purposeTokenFileName(spec.id, credentialId, "dashboard");
  writeFileSync(join(dir, tokenFile), `${token}\n`, { mode: 0o600 });
  writeFileSync(
    join(dir, `${spec.id}.dashboard.json`),
    JSON.stringify({
      version: 1,
      profile: spec.id,
      route: routeOf(remoteProfile(spec)),
      keys: `${spec.id}.example.invalid ssh-ed25519 ${randomBytes(32).toString("base64")}`,
      workspaceId: MEMBER_WORKSPACE,
      principalId: PRINCIPAL,
      credentialId,
      enrolledAt: "2026-12-01T00:00:00.000Z",
      issued: true,
      tokenFile,
      label: `orrery-dashboard-hub-box-${randomBytes(8).toString("hex")}`,
      purpose: "dashboard",
    }),
    { mode: 0o600 },
  );
  return token;
}

/** A link that is a stream to a daemon's loopback port, counting the streams it opened. */
function loopback(targets: Record<string, () => number | undefined>) {
  const opened: Record<string, number> = {};
  const dial: HubDialer = async (link) => {
    const port = targets[link.remote.id]?.();
    if (port === undefined) throw new TunnelRefusal("ssh-failed");
    return {
      connect: () => {
        opened[link.remote.id] = (opened[link.remote.id] ?? 0) + 1;
        return connect(targets[link.remote.id]?.() ?? port, "127.0.0.1");
      },
      close: async () => undefined,
    };
  };
  return { dial, opened };
}

interface Reply {
  status: number;
  headers: IncomingHttpHeaders;
  text: string;
  json: { ok?: boolean; result?: unknown; error?: { code: string }; [key: string]: unknown } | undefined;
}

/** A browser page on `daemon`: its same-origin requests, its sign-in, reads and streams. */
function page(daemon: DaemonHandle) {
  const origin = daemon.url;
  const headers = (): Record<string, string> => ({
    origin,
    "x-orrery-dashboard": "1",
    "content-type": "application/json",
    "sec-fetch-site": "same-origin",
  });
  const send = (path: string, init: { method?: string; headers?: Record<string, string>; body?: string } = {}) =>
    new Promise<Reply>((resolve, reject) => {
      const req = request(
        new URL(path, origin),
        { method: init.method ?? "GET", headers: init.headers ?? headers() },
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
  /** Sign in as a page does: the credential once, a session cookie back. */
  const signIn = async (credential: string): Promise<string> => {
    const reply = await send("/dashboard/api/session", {
      method: "POST",
      headers: headers(),
      body: JSON.stringify({ credential }),
    });
    expect(reply.status, reply.text).toBe(200);
    const cookie = (reply.headers["set-cookie"]?.[0] ?? "").split(";")[0]!;
    expect(cookie).toMatch(/^orrery-dash=/);
    return cookie;
  };
  /** One read through the session's rpc route. */
  const rpc = (cookie: string, method: string, params: unknown = {}) =>
    send("/dashboard/api/rpc", {
      method: "POST",
      headers: { ...headers(), cookie },
      body: JSON.stringify({ kind: "request", id: 9, method, params }),
    });
  /** A full packet of `kind`, held to its contract, with the raw reply text beside it. */
  const packet = async (cookie: string, kind: DashboardPacketKind, params: unknown = {}) => {
    const reply = await rpc(cookie, `dashboard.${kind}`, params);
    expect([reply.status, reply.json?.ok], reply.text).toEqual([200, true]);
    const parsed = parseDashboardPacket(reply.json!.result, kind);
    if (!parsed.ok) throw new Error(`dashboard.${kind} does not fit its contract: ${JSON.stringify(parsed)}`);
    return { text: reply.text, packet: parsed.value as unknown as Record<string, any> };
  };
  /** An open event stream for `cookie`. */
  const stream = (cookie: string) =>
    new Promise<Stream>((resolve, reject) => {
      const req = request(new URL(DASHBOARD_EVENTS_PATH, origin), { headers: { ...headers(), cookie } }, (res) => {
        if (res.statusCode !== 200) return reject(new Error(`no stream: ${res.statusCode}`));
        const opened = new Stream(res);
        closers.push(() => opened.destroy());
        void opened.opened().then(() => resolve(opened), reject);
      });
      req.on("error", reject);
      req.end();
    });
  /** One address, as a page asks for it. */
  const get = (cookie: string, path: string) => send(path, { headers: { ...headers(), cookie } });
  return { signIn, rpc, packet, stream, get };
}

/** An open event stream, read as it arrives: frames are parsed across reads, never per read. */
class Stream {
  /** Each socket read, in order. A read may hold several frames or part of one. */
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
  /** The text of the frames received whole so far: a frame still arriving is left out. */
  get frames(): string {
    const text = this.text;
    const end = text.lastIndexOf("\n\n");
    return end < 0 ? "" : text.slice(0, end + 2);
  }
  /** The invalidations received whole so far, each held to the contract and nothing beside it. */
  events(): DashboardInvalidatedParams[] {
    const out: DashboardInvalidatedParams[] = [];
    for (const block of this.frames.split("\n\n")) {
      if (!block.trim() || block.startsWith(":")) continue;
      const lines = block.split("\n");
      expect(lines).toHaveLength(2);
      expect(lines[0]).toBe(`event: ${DASHBOARD_INVALIDATED}`);
      expect(lines[1]!.startsWith("data: ")).toBe(true);
      const raw = JSON.parse(lines[1]!.slice(6)) as unknown;
      const decoded = parseDashboardInvalidated(raw);
      if (!decoded.ok) throw new Error(`an event did not decode: ${decoded.reason}`);
      expect(raw).toEqual(decoded.value);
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
  async opened(): Promise<this> {
    while (!this.frames.startsWith(": open\n\n") && !this.over) await new Promise<void>((r) => this.waiters.push(r));
    return this;
  }
  destroy(): void {
    this.res.destroy();
  }
}

const READS: Permission[] = ["runs.read", "agents.read", "host.telemetry.read"];

/**
 * A hub carrying the dashboard on its main listener, reading `members` over loopback links.
 * `incubating`: that flag, on the hub alone or on its members too.
 */
async function hubWith(members: { id: string; runs?: number }[], incubating = "", onMembers = true) {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
  const configDir = tempDir();
  const clock = new ManualClock();
  const started = new Map<string, Started>();
  vi.stubEnv("ORRERY_INCUBATING", onMembers ? incubating : "");
  const memberTokens = new Map<string, string>();
  for (const member of members) {
    const at = await daemonFor(MEMBER_WORKSPACE, { runs: member.runs ?? 0 });
    started.set(member.id, at);
    memberTokens.set(member.id, await enroll(configDir, remote(member.id), at));
  }
  const targets: Record<string, () => number | undefined> = {};
  for (const member of members) targets[member.id] = () => started.get(member.id)?.daemon.port;
  const link = loopback(targets);
  const specs = members.map((m) => remote(m.id));
  vi.stubEnv("ORRERY_INCUBATING", incubating);
  const hub = await daemonFor(HUB_WORKSPACE, {
    dashboard: true,
    hub: { configDir, remotes: () => specs, members: members.map((m) => m.id), dial: link.dial, clock },
  });
  const issue = (principal: string, permissions: Permission[], scope?: { workflows: string[]; runs: "owned" }) =>
    hub.credentials
      .issue({ principal, permissions, scope: scope ?? { workflows: "*", runs: "all" } })
      .then(({ token }) => token);
  const tokens = {
    /** Unrestricted, with every read the fleet's parts need. */
    full: await issue("fleet-viewer", READS),
    /** Unrestricted, runs only: a member's agents and host parts are not its to see. */
    runsOnly: await issue("runs-viewer", ["runs.read"]),
    /** Unrestricted, agents only: a member's runs and attention are not its to see. */
    agentsOnly: await issue("agents-viewer", ["agents.read"]),
    /** Restricted by scope: every member is `forbidden` to it, whatever it holds. */
    scoped: await issue("scoped", ["runs.read"], { workflows: ["gated"], runs: "owned" }),
  };
  const browser = page(hub.daemon);
  /** Wait until the full session's fleet holds `test`. */
  const until = async (cookie: string, test: (members: Map<string, Record<string, any>>) => boolean) => {
    let last: Map<string, Record<string, any>> | undefined;
    await vi.waitFor(
      async () => {
        const { packet } = await browser.packet(cookie, "fleet");
        last = new Map((packet.data.members as Record<string, any>[]).map((m) => [m.id as string, m]));
        if (!test(last))
          throw new Error(`not yet: ${JSON.stringify([...last.values()].map((m) => [m.id, m.state, m.reason]))}`);
      },
      { timeout: 5_000, interval: 50 },
    );
    return last!;
  };
  return { hub, started, memberTokens, link, clock, tokens, browser, until };
}

describe("the browser allowlist after #2013", () => {
  it("has dashboard.fleet and the fleet collection, and after it only dashboard.files (#2547)", () => {
    expect([...DASHBOARD_METHODS]).toEqual([
      "dashboard.session",
      "dashboard.overview",
      "dashboard.runs",
      "dashboard.run",
      "dashboard.attention",
      "dashboard.agents",
      "dashboard.fleet",
      "dashboard.files",
    ]);
    expect(DASHBOARD_SESSION_COLLECTIONS).toEqual(["session", "overview", "runs", "attention", "agents", "fleet"]);
    expect(DASHBOARD_METHODS).not.toContain("dashboard.watch");
  });
});

describe("dashboard.fleet for a browser session on a hub", () => {
  it("answers an unrestricted session with each member as the session's principal sees it", async () => {
    const h = await hubWith([
      { id: "build-box", runs: 2 },
      { id: "gpu-box", runs: 1 },
    ]);
    const cookie = await h.browser.signIn(h.tokens.full);
    h.clock.advance(0);
    const members = await h.until(cookie, (m) => [...m.values()].every((member) => member.state === "current"));
    const { packet, text } = await h.browser.packet(cookie, "fleet");
    expect(packet.context.principalId).toBe("fleet-viewer");
    expect(packet.context.workspaceId).toBe(HUB_WORKSPACE);
    expect([...members.keys()]).toEqual(["build-box", "gpu-box"]);
    expect(members.get("build-box")!.overview.data.runs).toMatchObject({ state: "ok" });
    expect(members.get("build-box")!.overview.data.attention).toMatchObject({ state: "ok", value: { waiting: 2 } });
    expect(members.get("gpu-box")!.overview.data.attention).toMatchObject({ state: "ok", value: { waiting: 1 } });
    // Nothing of the link: no member token or credential id, no member workspace, no address.
    const token = h.memberTokens.get("build-box")!;
    for (const secret of [token, token.split(".")[1]!, MEMBER_WORKSPACE, PRINCIPAL, "example.invalid"])
      expect(text).not.toContain(secret);
  });

  it("gives a scope-restricted session forbidden for every member, while the same member is read for others", async () => {
    const h = await hubWith([
      { id: "build-box", runs: 2 },
      { id: "gpu-box", runs: 1 },
    ]);
    const full = await h.browser.signIn(h.tokens.full);
    const scoped = await h.browser.signIn(h.tokens.scoped);
    h.clock.advance(0);
    // Control: the members are current and carry counts and a prompt-bearing gate on the hub.
    await h.until(full, (m) => [...m.values()].every((member) => member.state === "current"));
    const { packet, text } = await h.browser.packet(scoped, "fleet");
    expect(packet.context.principalId).toBe("scoped");
    expect(packet.data.members).toEqual([
      { id: "build-box", link: expect.any(String), state: "forbidden", reason: "scope-restricted" },
      { id: "gpu-box", link: expect.any(String), state: "forbidden", reason: "scope-restricted" },
    ]);
    for (const secret of [CANARY.prompt, CANARY.agentName, CANARY.hostId, "0.0.0-browser-fleet", "lastHeardAt"])
      expect(text).not.toContain(secret);
  });

  it("shows an unrestricted session each part of a member's overview only under its grant on the hub", async () => {
    const h = await hubWith([{ id: "build-box", runs: 1 }]);
    const full = await h.browser.signIn(h.tokens.full);
    const runsOnly = await h.browser.signIn(h.tokens.runsOnly);
    h.clock.advance(0);
    const fullMembers = await h.until(full, (m) => m.get("build-box")?.state === "current");
    expect(fullMembers.get("build-box")!.overview.data.agents.state).toBe("ok");
    const { packet, text } = await h.browser.packet(runsOnly, "fleet");
    const member = (packet.data.members as Record<string, any>[])[0]!;
    expect(member.state).toBe("current");
    expect(member.overview.data.runs.state).toBe("ok");
    expect(member.overview.data.agents).toEqual({ state: "forbidden" });
    expect(member.overview.data.host).toEqual({ state: "forbidden" });
    expect(text).not.toContain(CANARY.hostId);
  });

  it("is refused to a session on a daemon that reads no members", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    const alone = await daemonFor(ALONE_WORKSPACE, { runs: 1, dashboard: true });
    const token = (
      await alone.credentials.issue({ principal: "viewer", permissions: READS, scope: { workflows: "*", runs: "all" } })
    ).token;
    const browser = page(alone.daemon);
    const cookie = await browser.signIn(token);
    const fleet = await browser.rpc(cookie, "dashboard.fleet");
    expect([fleet.status, fleet.json?.ok]).toEqual([200, false]);
    expect(fleet.json?.error?.code).not.toBe("AUTH_FORBIDDEN");
    for (const method of ["dashboard.runs", "dashboard.attention", "dashboard.agents"]) {
      const reply = await browser.rpc(cookie, method, { daemon: "build-box" });
      expect([reply.status, reply.json?.ok, reply.json?.error?.code], method).toEqual([200, false, "NOT_SUPPORTED"]);
    }
  });
});

describe("a member's rows for a browser session (daemon)", () => {
  it("relays runs, run, attention and agents to the member named, as the session's principal", async () => {
    const h = await hubWith([
      { id: "build-box", runs: 2 },
      { id: "gpu-box", runs: 1 },
    ]);
    const cookie = await h.browser.signIn(h.tokens.full);
    const runs = await h.browser.packet(cookie, "runs", { daemon: "build-box" });
    expect(runs.packet.context).toMatchObject({ principalId: "fleet-viewer", workspaceId: HUB_WORKSPACE });
    expect(runs.packet.member).toEqual({ id: "build-box", state: "current", asOf: expect.any(String) });
    const items = runs.packet.data.runs.value.items as { runId: string }[];
    expect(items).toHaveLength(2);
    const memberRuns = (await h.started.get("build-box")!.orchestrator.listRuns()).sort();
    expect(items.map((row) => row.runId).sort()).toEqual(memberRuns);
    const gpu = await h.browser.packet(cookie, "runs", { daemon: "gpu-box" });
    expect(gpu.packet.data.runs.value.items).toHaveLength(1);

    const run = await h.browser.packet(cookie, "run", { daemon: "build-box", runId: items[0]!.runId });
    expect(run.packet.data.run).toMatchObject({ state: "ok", value: { runId: items[0]!.runId } });
    const attention = await h.browser.packet(cookie, "attention", { daemon: "build-box" });
    expect(attention.packet.data.attention).toMatchObject({ state: "ok", value: { waiting: 2 } });
    const agents = await h.browser.packet(cookie, "agents", { daemon: "build-box" });
    expect(agents.packet.data.agents.state).toBe("ok");
    expect(agents.packet.data.agents.value.items.map((a: { agentId: string }) => a.agentId)).toEqual(["builder"]);
    // A run the member does not have: the not-found of any run.
    const missing = await h.browser.rpc(cookie, "dashboard.run", { daemon: "build-box", runId: "no-such-run" });
    expect([missing.json?.ok, missing.json?.error?.code]).toEqual([false, "RUN_NOT_FOUND"]);
    // A member the hub does not read: refused, and nothing dialed for it.
    const unknown = await h.browser.rpc(cookie, "dashboard.runs", { daemon: "no-such-member" });
    expect([unknown.json?.ok, unknown.json?.error?.code]).toEqual([false, "NOT_SUPPORTED"]);
    expect(h.link.opened["no-such-member"]).toBeUndefined();
    // Nothing of the link in any reply.
    const token = h.memberTokens.get("build-box")!;
    for (const text of [runs.text, run.text, attention.text, agents.text])
      for (const secret of [token, token.split(".")[1]!, MEMBER_WORKSPACE, PRINCIPAL, "example.invalid"])
        expect(text).not.toContain(secret);
  });

  it("gives a scope-restricted session every part forbidden for any id, and asks no member anything", async () => {
    const h = await hubWith([{ id: "build-box", runs: 2 }]);
    const full = await h.browser.signIn(h.tokens.full);
    const scoped = await h.browser.signIn(h.tokens.scoped);
    // Control: the unrestricted session's relayed run carries the canary prompt's run and gate.
    const control = await h.browser.packet(full, "runs", { daemon: "build-box" });
    const runId = control.packet.data.runs.value.items[0].runId as string;
    const opened = h.link.opened["build-box"] ?? 0;
    for (const daemon of ["build-box", "no-such-member"]) {
      const forbidden = { id: daemon, state: "forbidden", reason: "scope-restricted" };
      const runs = await h.browser.packet(scoped, "runs", { daemon });
      expect(runs.packet.member).toEqual(forbidden);
      expect(runs.packet.data).toEqual({ runs: { state: "forbidden" } });
      const run = await h.browser.packet(scoped, "run", { daemon, runId });
      expect(run.packet.member).toEqual(forbidden);
      expect(Object.values(run.packet.data).every((part: any) => part.state === "forbidden")).toBe(true);
      const attention = await h.browser.packet(scoped, "attention", { daemon });
      expect(attention.packet.data).toEqual({ attention: { state: "forbidden" } });
      const agents = await h.browser.packet(scoped, "agents", { daemon });
      expect(agents.packet.data).toEqual({
        agents: { state: "forbidden" },
        sessions: { state: "forbidden" },
        liveSessions: { state: "forbidden" },
      });
      for (const reply of [runs, run, attention, agents])
        for (const secret of [runId, CANARY.prompt, CANARY.agentName, CANARY.hostId])
          expect(reply.text).not.toContain(secret);
    }
    // No stream was opened to any member for the restricted session's reads.
    expect(h.link.opened["build-box"] ?? 0).toBe(opened);
  });

  it("shows a member's agents and hosts to a session only under agents.read on the hub", async () => {
    const h = await hubWith([{ id: "build-box", runs: 1 }]);
    const runsOnly = await h.browser.signIn(h.tokens.runsOnly);
    const agents = await h.browser.packet(runsOnly, "agents", { daemon: "build-box" });
    expect(agents.packet.member.state).toBe("current");
    expect(agents.packet.data.agents).toEqual({ state: "forbidden" });
    expect(agents.text).not.toContain(CANARY.agentName);
    expect(agents.text).not.toContain(CANARY.hostId);
    const runs = await h.browser.packet(runsOnly, "runs", { daemon: "build-box" });
    expect(runs.packet.data.runs.state).toBe("ok");
    expect(runs.text).not.toContain(CANARY.hostId);
  });

  it("refuses any param the read does not take before a member is reached", async () => {
    const h = await hubWith([{ id: "build-box", runs: 1 }]);
    const cookie = await h.browser.signIn(h.tokens.full);
    const opened = h.link.opened["build-box"] ?? 0;
    for (const extra of [{ method: "runs.cancel" }, { relay: "runs.cancel" }, { params: {} }]) {
      const reply = await h.browser.rpc(cookie, "dashboard.runs", { daemon: "build-box", ...extra });
      expect(reply.json?.ok).toBe(false);
    }
    // Methods off the allowlist stay refused to the session, with or without `daemon`.
    for (const method of ["dashboard.watch", "runs.list", "runs.cancel"]) {
      const reply = await h.browser.rpc(cookie, method, { daemon: "build-box" });
      expect([reply.json?.ok, reply.json?.error?.code], method).toEqual([false, "AUTH_FORBIDDEN"]);
    }
    expect(h.link.opened["build-box"] ?? 0).toBe(opened);
  });
});

describe("a member's files for a browser session (#2547)", () => {
  const hub = async (onMember = true) => {
    const h = await hubWith([{ id: "build-box", runs: 1 }], "remote-files", onMember);
    const issue = async (principal: string, permissions: Permission[], scope: object) =>
      h.browser.signIn((await h.hub.credentials.issue({ principal, permissions, scope } as never)).token);
    const everything = { workflows: "*", runs: "all" };
    const { orchestrator } = h.started.get("build-box")!;
    const [runId] = await orchestrator.listRuns();
    const body = "SYNTHETIC-CANARY-FILE-b3Tn7Qw";
    await orchestrator.stores.artifacts.put(
      {
        id: "art-member",
        kind: "generic",
        name: "notes",
        mediaType: "text/plain",
        contentHash: sha256(body),
        size: body.length,
        version: 1,
        producedBy: { runId },
        parents: [],
        data: {},
        createdAt: "2026-12-11T12:00:00.000Z",
      } as unknown as Artifact,
      body,
    );
    return {
      ...h,
      runId: runId!,
      body,
      files: await issue("files-viewer", ["runs.read", "artifacts.read"], everything),
      runsOnly: await h.browser.signIn(h.tokens.runsOnly),
      artifactsOnly: await issue("artifacts-only", ["artifacts.read"], everything),
      neither: await issue("neither", ["agents.read"], everything),
      scoped: await issue("scoped-files", ["runs.read", "artifacts.read"], { workflows: ["gated"], runs: "owned" }),
    };
  };

  it("lists them by name without an address, and relays no bytes", async () => {
    const h = await hub();
    const { packet, text } = await h.browser.packet(h.files, "files", { daemon: "build-box", runId: h.runId });
    expect(packet.member).toMatchObject({ id: "build-box", state: "current" });
    // The member says it is text and gives it an address; neither is passed on.
    expect(packet.data.files).toEqual({
      state: "ok",
      value: {
        items: [
          {
            name: "notes.txt",
            mediaType: "text/plain",
            size: h.body.length,
            version: 1,
            createdAt: "2026-12-11T12:00:00.000Z",
          },
        ],
        completeness: "complete",
      },
    });
    expect(text).not.toContain(h.body);
    // The member's own address, used here, is no file of the hub's.
    const opened = h.link.opened["build-box"];
    const token = fileToken({ kind: "artifact", artifactId: "art-member" })!;
    const bytes = await h.browser.get(h.files, `${DASHBOARD_FILES_PATH}${token}`);
    expect([bytes.status, bytes.json?.error?.code]).toEqual([404, "ARTIFACT_MISSING"]);
    expect(h.link.opened["build-box"]).toBe(opened);
    const missing = await h.browser.rpc(h.files, "dashboard.files", { daemon: "build-box", runId: "no-such-run" });
    expect([missing.json?.ok, missing.json?.error?.code]).toEqual([false, "RUN_NOT_FOUND"]);
  });

  it.each(["runsOnly", "artifactsOnly", "neither", "scoped"] as const)(
    "are forbidden to %s without asking the member, the same for a run it has and one it has not",
    async (who) => {
      const h = await hub();
      // The link is up, so a member that is asked would answer.
      await h.browser.packet(h.files, "files", { daemon: "build-box", runId: h.runId });
      const opened = h.link.opened["build-box"];
      for (const [daemon, runId] of [
        ["build-box", h.runId],
        ["build-box", "no-such-run"],
        ["no-such-box", h.runId],
      ] as const) {
        const { packet, text } = await h.browser.packet(h[who], "files", { daemon, runId });
        expect(packet.member).toEqual({ id: daemon, state: "forbidden", reason: "scope-restricted" });
        expect(packet.data).toEqual({ files: { state: "forbidden" } });
        expect(text).not.toContain("notes");
      }
      expect(h.link.opened["build-box"]).toBe(opened);
    },
  );

  it("have no source on a member whose own flag is off", async () => {
    const h = await hub(false);
    const { packet } = await h.browser.packet(h.files, "files", { daemon: "build-box", runId: h.runId });
    expect(packet.member).toEqual({ id: "build-box", state: "unavailable", reason: "no-dashboard" });
    expect(packet.data).toEqual({ files: { state: "unavailable", reason: "no-source" } });
  });
});

describe("fleet invalidations on a browser session's event stream", () => {
  it("names a member to an unrestricted session when what it sees moves, and never to a restricted one", async () => {
    const h = await hubWith([{ id: "build-box", runs: 1 }]);
    const full = await h.browser.signIn(h.tokens.full);
    const scoped = await h.browser.signIn(h.tokens.scoped);
    h.clock.advance(0);
    await h.until(full, (m) => m.get("build-box")?.state === "current");
    const fullStream = await h.browser.stream(full);
    const scopedStream = await h.browser.stream(scoped);
    const fleetOf = (stream: Stream) => stream.events().filter((params) => params.collection === "fleet");

    // The member gains a waiting run; the hub reads it on its next poll, at the watched interval
    // now that a stream counts as watching the fleet.
    const member = h.started.get("build-box")!;
    await member.orchestrator.startAndRun({ workflowId: "gated" });
    h.clock.advance(HUB_WATCHED_POLL_MS);
    const first = await fullStream.waitFor((params) => params.collection === "fleet");
    expect(first).toEqual({ collection: "fleet", daemon: "build-box", reason: "changed" });
    await h.until(full, (m) => m.get("build-box")?.overview?.data.attention.value?.waiting === 2);

    // Unbuffered: the first frame was whole on the wire before a later change existed.
    const heard = fleetOf(fullStream).length;
    await member.orchestrator.startAndRun({ workflowId: "gated" });
    h.clock.advance(HUB_WATCHED_POLL_MS);
    await vi.waitFor(() => expect(fleetOf(fullStream).length).toBeGreaterThan(heard), { timeout: 5_000 });

    // The restricted session's stream stayed open through both and its revalidations, and
    // carried no event at all: only comments.
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(scopedStream.over).toBe(false);
    expect(scopedStream.events()).toEqual([]);
    expect(scopedStream.frames).toMatch(/^(: [a-z]+\n\n)+$/);
    expect(scopedStream.text).not.toContain("build-box");
  });

  it("does not name a member to a session for a change confined to a part it cannot read", async () => {
    const h = await hubWith([{ id: "build-box", runs: 1 }]);
    const full = await h.browser.signIn(h.tokens.full);
    const agentsOnly = await h.browser.signIn(h.tokens.agentsOnly);
    h.clock.advance(0);
    await h.until(full, (m) => m.get("build-box")?.state === "current");
    const fullStream = await h.browser.stream(full);
    const agentsStream = await h.browser.stream(agentsOnly);
    const before = await h.browser.packet(agentsOnly, "fleet");
    const heardAt = (before.packet.data.members as Record<string, any>[])[0]!.lastHeardAt as string;

    // A read that moves nothing anyone sees: the member is read again, and no stream is told.
    h.clock.advance(HUB_WATCHED_POLL_MS);
    await h.until(full, (m) => m.get("build-box")?.lastHeardAt !== heardAt);
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(fullStream.events()).toEqual([]);
    expect(agentsStream.events()).toEqual([]);

    // A change confined to the member's runs and attention: the session that reads them is told,
    // the agents-only one is not, and its fleet packet is the same apart from its times.
    await h.started.get("build-box")!.orchestrator.startAndRun({ workflowId: "gated" });
    h.clock.advance(HUB_WATCHED_POLL_MS);
    await fullStream.waitFor((params) => params.collection === "fleet" && params.daemon === "build-box");
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(agentsStream.events()).toEqual([]);
    expect(agentsStream.over).toBe(false);
    const after = await h.browser.packet(agentsOnly, "fleet");
    const timeless = (packet: Record<string, any>) =>
      JSON.parse(JSON.stringify(packet, (key, value) => (["asOf", "lastHeardAt"].includes(key) ? undefined : value)));
    expect(timeless(after.packet)).toEqual(timeless(before.packet));
    expect(after.packet.revision).toBe(before.packet.revision);
  });

  it("never names fleet on a stream from a daemon that reads no members", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "daemon-dashboard");
    const alone = await daemonFor(ALONE_WORKSPACE, { runs: 1, dashboard: true });
    const token = (
      await alone.credentials.issue({ principal: "viewer", permissions: READS, scope: { workflows: "*", runs: "all" } })
    ).token;
    const browser = page(alone.daemon);
    const stream = await browser.stream(await browser.signIn(token));
    await alone.orchestrator.startAndRun({ workflowId: "gated" });
    await stream.waitFor((params) => params.collection === "runs");
    expect(stream.text).not.toContain("fleet");
  });
});
