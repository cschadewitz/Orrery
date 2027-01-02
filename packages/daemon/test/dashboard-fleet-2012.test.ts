/**
 * #2012: the dashboard hub and `dashboard.fleet` (protocol 2.96).
 *
 * The hub and its members are real daemons in this process (`startDaemon`), with synthetic runs.
 * The hub's enrollment of each member is written as `orrery remote enroll --dashboard` leaves it
 * (a record and a credential the member issued from the `dashboard` preset), and its link to a
 * member is a stream to that member's loopback port in place of the pinned ssh tunnel. Every
 * read still goes through `enrolledLink` and `withLinkedDaemon`: the workspace proof before the
 * credential, the authority check before the read. The hub's clock is a manual one, so a test
 * says exactly when members are read. Nothing here dials anything but 127.0.0.1.
 */
import { randomBytes } from "node:crypto";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { connect, createServer, type Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import WebSocket from "ws";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  AgentSpecSchema,
  FakeClock,
  OrreryError,
  parseOrreryConfig,
  RemoteDaemonSpecSchema,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  parseWorkflow,
  type RemoteDaemonSpec,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import {
  DASHBOARD_AGENTS_METHOD,
  DASHBOARD_ATTENTION_METHOD,
  DASHBOARD_FLEET_METHOD,
  DASHBOARD_INVALIDATED,
  DASHBOARD_MEMBER_STATES,
  DASHBOARD_RUN_METHOD,
  DASHBOARD_RUNS_METHOD,
  DASHBOARD_WATCH_METHOD,
  DashboardAgentsParamsSchema,
  DashboardRunsParamsSchema,
  parseDashboardInvalidated,
  type DashboardAgentsFullPacket,
  type DashboardInvalidatedParams,
  type DashboardRunsFullPacket,
  HELLO_METHOD,
  hostResourceFixture,
  parseDashboardPacket,
  PROTOCOL_VERSION,
  DashboardFleetParamsSchema,
  type DashboardFleetMember,
  type DashboardFleetPacket,
  type DashboardOverviewData,
  type DashboardPacketKind,
} from "@orrery/protocol";
import { TunnelRefusal } from "@orrery/protocol/remote-access";
import { memoryStores } from "@orrery/store";
import {
  AgentModel,
  ConfigModel,
  ReadModel,
  createDaemonIdentity,
  dashboardMethods,
  startDaemon,
  type DaemonHandle,
  type MethodContext,
} from "@orrery/daemon";
import {
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  orchestratorResolver,
  PRESETS,
  type Permission,
  type Principal,
} from "../src/auth/index.js";
import { fleetWatchSource, type DashboardFacadeSource } from "../src/dashboard/facade.js";
import { DashboardInvalidations } from "../src/dashboard/invalidations.js";
import {
  classifyMemberFailure,
  DashboardHub,
  HUB_BACKOFF_MIN_MS,
  HUB_CONFIGURED_FOR_MS,
  HUB_IDLE_POLL_MS,
  HUB_LATE_AFTER_MS,
  HUB_READ_DEADLINE_MS,
  HUB_WATCHED_POLL_MS,
  type HubClock,
  type HubDialer,
} from "../src/dashboard/hub.js";
import { delegationRefusal, RemoteFault, RemoteUnreachable, remoteProfile } from "../src/delegation/index.js";
import { routeOf } from "../src/delegation/enrollment.js";
import { issuingPrincipal, purposeTokenFileName } from "../src/delegation/purposes.js";

const HUB_WORKSPACE = "44444444-4444-4444-8444-444444444444";
const A_WORKSPACE = "11111111-1111-4111-8111-111111111111";
const B_WORKSPACE = "22222222-2222-4222-8222-222222222222";
const OTHER_WORKSPACE = "33333333-3333-4333-8333-333333333333";

const closers: (() => unknown)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});
const flag = (on: boolean) => vi.stubEnv("ORRERY_EXPERIMENTAL", on ? "daemon-dashboard" : "");

const tempDir = () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-fleet-2012-"));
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
  /** Move on by `ms` and run no timer: as if every read stopped finishing. */
  jump(ms: number): void {
    this.at += ms;
  }
  /** Move on by `ms`, running every timer that falls due on the way. */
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
  gate: { type: gate, question: "Ship it?", options: [ship, hold] }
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

/** A daemon with a store, agents and token authentication. With `runs`, that many runs waiting at a gate. */
async function daemonFor(
  workspaceId: string,
  options: { runs?: number; hub?: Parameters<typeof startDaemon>[0]["dashboardHub"] } = {},
): Promise<Started> {
  const clock = new FakeClock();
  const stores = memoryStores(clock);
  const registry = new AgentRegistry(clock)
    .addHost(new LocalHost({ id: "local", type: "local" }))
    .addAgent(AgentSpecSchema.parse({ id: "builder", command: "builder-acp", hostId: "local", roles: ["build"] }));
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
    orreryVersion: "0.0.0-fleet",
    capabilities: ["runs.read", "runs.subscribe"],
    storeDir: join(configDir, "store"),
    reads,
    config: new ConfigModel({ configDir }),
    source: orchestrator,
    agents: new AgentModel({ orchestrator, reads }),
    identity,
    // A daemon that serves its host's resources, as a standing one does: this is also what
    // mounts `operator.discover`, which a hub's link asks before any read.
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
    },
    ...(options.hub ? { dashboardHub: options.hub } : {}),
  });
  closers.push(() => daemon.close());
  for (let i = 0; i < (options.runs ?? 0); i++) await orchestrator.startAndRun({ workflowId: "gated" });
  return { daemon, credentials, orchestrator };
}

const remote = (id: string, over: Record<string, unknown> = {}): RemoteDaemonSpec =>
  RemoteDaemonSpecSchema.parse({
    id,
    name: `Member ${id}`,
    destination: `ops@${id}.example.invalid`,
    serverCommand: "orrery",
    ...over,
  });

const PRINCIPAL = issuingPrincipal("dashboard", { workspaceId: HUB_WORKSPACE, machineName: "hub-box" });

/**
 * Enroll `id` on the hub for the dashboard against `member`, as `orrery remote enroll --dashboard`
 * leaves it: the member issues a `dashboard` credential, and the hub keeps the record and the
 * credential in its own files. Answers the credential's token, for the tests that check it never
 * leaves.
 */
async function enroll(configDir: string, spec: RemoteDaemonSpec, member: Started, workspaceId: string) {
  const { token, credential } = await member.credentials.issue({ principal: PRINCIPAL, preset: "dashboard" });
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
      workspaceId,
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
  return { token, credentialId: credential.id };
}

/** A link that is a stream to a daemon's loopback port, counting the streams it opened. */
function loopback(targets: Record<string, () => number | undefined>) {
  const opened: Record<string, number> = {};
  const dial: HubDialer = async (link) => {
    const port = targets[link.remote.id]?.();
    if (port === undefined) throw new TunnelRefusal("ssh-failed");
    return {
      // Where the link leads is read on every stream, so a test can move it under an open link.
      connect: () => {
        opened[link.remote.id] = (opened[link.remote.id] ?? 0) + 1;
        return connect(targets[link.remote.id]?.() ?? port, "127.0.0.1");
      },
      close: async () => undefined,
    };
  };
  return { dial, opened };
}

/** A caller of the hub's own reads. */
async function rpc(daemon: DaemonHandle, token: string, method: string, params: unknown = {}) {
  const res = await fetch(`${daemon.url}/rpc`, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
    body: JSON.stringify({ kind: "request", id: 1, method, params }),
  });
  return (await res.json()) as { ok: boolean; result?: unknown; error?: { code: string } };
}

async function fleetOf(daemon: DaemonHandle, token: string): Promise<DashboardFleetPacket> {
  const answer = await rpc(daemon, token, DASHBOARD_FLEET_METHOD);
  if (!answer.ok) throw new Error(`dashboard.fleet: ${JSON.stringify(answer.error)}`);
  const packet = parseDashboardPacket(answer.result, "fleet");
  if (!packet.ok) throw new Error(`fleet does not fit its contract: ${JSON.stringify(packet)}`);
  return packet.value;
}

const byId = (packet: DashboardFleetPacket) => new Map(packet.data.members.map((member) => [member.id, member]));

/** Wait until `test` holds for the fleet `token` reads on `daemon`, and answer that fleet. */
async function until(
  daemon: DaemonHandle,
  token: string,
  test: (members: Map<string, DashboardFleetMember>) => boolean,
): Promise<Map<string, DashboardFleetMember>> {
  let last: Map<string, DashboardFleetMember> | undefined;
  await vi.waitFor(
    async () => {
      last = byId(await fleetOf(daemon, token));
      if (!test(last))
        throw new Error(`not yet: ${JSON.stringify([...last.values()].map((m) => [m.id, m.state, m.reason]))}`);
    },
    { timeout: 5_000, interval: 100 },
  );
  return last!;
}

const viewer = (credentials: CredentialStore, permissions: Permission[], workflows: "*" | string[] = "*") =>
  credentials
    .issue({
      principal: "fleet-viewer",
      permissions,
      scope: { workflows, runs: workflows === "*" ? "all" : "owned" },
    })
    .then(({ token }) => token);

const READS: Permission[] = ["runs.read", "agents.read", "host.telemetry.read"];

/** A hub with `members`, each enrolled against a running member daemon unless said otherwise. */
async function fleet(
  members: {
    id: string;
    workspaceId?: string;
    runs?: number;
    enrolled?: boolean;
    targetOf?: () => Started | undefined;
  }[],
  configured?: () => Promise<readonly string[]>,
) {
  flag(true);
  const configDir = tempDir();
  const clock = new ManualClock();
  const started = new Map<string, Started>();
  const tokens = new Map<string, string>();
  const specs = members.map((m) => remote(m.id));
  for (const member of members) {
    const at = await daemonFor(member.workspaceId ?? A_WORKSPACE, { runs: member.runs ?? 0 });
    started.set(member.id, at);
    if (member.enrolled !== false)
      tokens.set(member.id, (await enroll(configDir, remote(member.id), at, member.workspaceId ?? A_WORKSPACE)).token);
  }
  const targets: Record<string, () => number | undefined> = {};
  for (const member of members)
    targets[member.id] = () => (member.targetOf ? member.targetOf() : started.get(member.id))?.daemon.port;
  const link = loopback(targets);
  const hub = await daemonFor(HUB_WORKSPACE, {
    hub: {
      configDir,
      remotes: () => specs,
      members: members.map((m) => m.id),
      dial: link.dial,
      clock,
      ...(configured ? { configured } : {}),
    },
  });
  const token = await viewer(hub.credentials, READS);
  /**
   * Move the hub's clock on and wait for the fleet to show what `test` asks. Reading the fleet
   * does not count as watching it (2.97), so with no watch open members are due every
   * `HUB_IDLE_POLL_MS`: a test moves on by that much.
   */
  const tick = async (ms = 0, test: (members: Map<string, DashboardFleetMember>) => boolean = () => true) => {
    clock.advance(ms);
    return until(hub.daemon, token, test);
  };
  return { hub, token, clock, started, tokens, link, tick, configDir };
}

describe("dashboard.fleet on a hub with real members", () => {
  it("shows each member's counts with its own asOf, and a member never read as never", async () => {
    const f = await fleet([
      { id: "build-box", runs: 2 },
      { id: "gpu-box", runs: 1 },
    ]);
    // Nothing read yet: not zero work, "not read yet".
    const before = byId(await fleetOf(f.hub.daemon, f.token));
    for (const id of ["build-box", "gpu-box"])
      expect(before.get(id)).toEqual({ id, name: `Member ${id}`, link: "ssh", state: "never", reason: "not-read-yet" });

    const members = await f.tick(0, (m) => [...m.values()].every((member) => member.state === "current"));
    const build = members.get("build-box")!;
    expect(build).toMatchObject({ state: "current", lastHeardAt: "2026-12-11T12:00:00.000Z", release: "0.0.0-fleet" });
    expect(build.reason).toBeUndefined();
    const overview = build.overview!;
    expect(overview.data.runs).toMatchObject({ state: "ok", value: { total: 2 } });
    expect(members.get("gpu-box")!.overview!.data.runs).toMatchObject({ state: "ok", value: { total: 1 } });
    // Its own asOf: the member's clock, not the hub's packet's.
    expect(Date.parse(overview.asOf)).not.toBeNaN();
    expect(overview).not.toHaveProperty("context");
  });

  it("keeps a member that stops answering as stale, with the last packet and when it was last heard", async () => {
    const f = await fleet([{ id: "build-box", runs: 2 }]);
    const heard = (await f.tick(0, (m) => m.get("build-box")!.state === "current")).get("build-box")!;
    await f.started.get("build-box")!.daemon.close();
    const stale = (await f.tick(HUB_IDLE_POLL_MS, (m) => m.get("build-box")!.state === "stale")).get("build-box")!;
    expect(stale.reason).toBe("unreachable");
    expect(stale.lastHeardAt).toBe(heard.lastHeardAt);
    expect(stale.overview).toEqual(heard.overview);
  });

  it("re-reads with since and keeps the held packet when the member says unchanged", async () => {
    const f = await fleet([{ id: "build-box", runs: 1 }]);
    const first = (await f.tick(0, (m) => m.get("build-box")!.state === "current")).get("build-box")!;
    const again = (await f.tick(HUB_IDLE_POLL_MS, (m) => m.get("build-box")!.lastHeardAt !== first.lastHeardAt)).get(
      "build-box",
    )!;
    expect(again.state).toBe("current");
    expect(again.overview).toEqual(first.overview);
  });

  it("turns refused and drops the packet at once when the member revokes the credential", async () => {
    const f = await fleet([{ id: "build-box", runs: 1 }]);
    await f.tick(0, (m) => m.get("build-box")!.state === "current");
    const member = f.started.get("build-box")!;
    const issued = member.credentials.list().find((credential) => credential.principal === PRINCIPAL)!;
    await member.credentials.revoke(issued.id);
    const refused = (await f.tick(HUB_IDLE_POLL_MS, (m) => m.get("build-box")!.state === "refused")).get("build-box")!;
    expect(refused).toEqual({
      id: "build-box",
      name: "Member build-box",
      link: "ssh",
      state: "refused",
      reason: "credential-refused",
    });
  });

  it("refuses a member that is not enrolled for the dashboard before opening anything", async () => {
    const f = await fleet([{ id: "build-box", enrolled: false }]);
    const members = await f.tick(0, (m) => m.get("build-box")!.state === "refused");
    expect(members.get("build-box")!.reason).toBe("not-enrolled");
    expect(f.link.opened["build-box"]).toBeUndefined();
  });

  it("turns identity-changed when the link reaches another workspace, and never sends it the credential", async () => {
    let pointAt: "member" | "other" = "member";
    flag(true);
    const other = await daemonFor(OTHER_WORKSPACE, { runs: 3 });
    const f = await fleet([
      { id: "build-box", runs: 1, targetOf: () => (pointAt === "member" ? f.started.get("build-box") : other) },
    ]);
    await f.tick(0, (m) => m.get("build-box")!.state === "current");
    pointAt = "other";
    const changed = (await f.tick(HUB_IDLE_POLL_MS, (m) => m.get("build-box")!.state === "identity-changed")).get(
      "build-box",
    )!;
    expect(changed).toMatchObject({ state: "identity-changed", reason: "workspace-changed" });
    expect(changed.overview).toBeUndefined();
    expect(changed.lastHeardAt).toBeUndefined();
    // The other workspace holds no record of the credential, so it was never presented there.
    expect(other.credentials.list()).toEqual([]);
  });

  it("says a member whose dashboard is off is unsupported", async () => {
    flag(false);
    const older = await daemonFor(B_WORKSPACE, { runs: 1 });
    const f = await fleet([{ id: "old-box", workspaceId: B_WORKSPACE, enrolled: false, targetOf: () => older }]);
    await enroll(f.configDir, remote("old-box"), older, B_WORKSPACE);
    const members = await f.tick(0, (m) => m.get("old-box")!.state === "unsupported");
    expect(members.get("old-box")).toMatchObject({ state: "unsupported", reason: "no-dashboard" });
    expect(members.get("old-box")!.overview).toBeUndefined();
  });

  it("names the saved members only while a restart would change the list (#2331)", async () => {
    let saved: () => Promise<readonly string[]> = async () => ["build-box", "gpu-box"];
    let reads = 0;
    const f = await fleet([{ id: "build-box" }, { id: "gpu-box" }], () => {
      reads++;
      return saved();
    });
    const said = async (token = f.token) => (await fleetOf(f.hub.daemon, token)).data.configuredMembers;
    const matching = await fleetOf(f.hub.daemon, f.token);
    expect(matching.data).not.toHaveProperty("configuredMembers");
    // Held for a while, so an open page does not read the file each time it asks.
    saved = async () => ["build-box", "new-box", "new-box"];
    expect(await said()).toBeUndefined();
    expect(reads).toBe(1);
    f.clock.advance(HUB_CONFIGURED_FOR_MS);
    const changed = await fleetOf(f.hub.daemon, f.token);
    expect(changed.data.configuredMembers).toEqual(["build-box", "new-box"]);
    expect(changed.revision).not.toBe(matching.revision);
    // What is read is still the list it started with.
    expect(changed.data.members.map((member) => member.id)).toEqual(["build-box", "gpu-box"]);
    // A caller that sees no member is not told what a restart would add.
    expect(await said(await viewer(f.hub.credentials, ["runs.read"], ["gated"]))).toBeUndefined();
    // A file that cannot be read now says nothing, and does not fail the fleet.
    saved = () => Promise.reject(new Error("synthetic"));
    f.clock.advance(HUB_CONFIGURED_FOR_MS);
    expect(await said()).toBeUndefined();
  });

  it("gives a scope-restricted caller its own data and forbidden for every member", async () => {
    const f = await fleet([{ id: "build-box", runs: 2 }, { id: "gpu-box" }]);
    await f.tick(0, (m) => [...m.values()].every((member) => member.state === "current"));
    const scoped = await viewer(f.hub.credentials, ["runs.read"], ["gated"]);
    const packet = await fleetOf(f.hub.daemon, scoped);
    expect(packet.data.members).toEqual([
      { id: "build-box", link: "ssh", state: "forbidden", reason: "scope-restricted" },
      { id: "gpu-box", link: "ssh", state: "forbidden", reason: "scope-restricted" },
    ]);
    // Its own reads of the hub still answer.
    expect(await rpc(f.hub.daemon, scoped, "dashboard.overview")).toMatchObject({ ok: true });
  });

  it("shows a part of a member's overview only under the grant that part needs on the hub", async () => {
    const f = await fleet([{ id: "build-box", runs: 2 }]);
    await f.tick(0, (m) => m.get("build-box")!.state === "current");
    const runsOnly = await viewer(f.hub.credentials, ["runs.read"]);
    const member = byId(await fleetOf(f.hub.daemon, runsOnly)).get("build-box")!;
    expect(member.overview!.data.runs.state).toBe("ok");
    expect(member.overview!.data.agents).toEqual({ state: "forbidden" });
    expect(member.overview!.data.host).toEqual({ state: "forbidden" });
  });

  it("never sends the member's credential, workspace, principal or address to a caller", async () => {
    const f = await fleet([{ id: "build-box", runs: 1 }]);
    await f.tick(0, (m) => m.get("build-box")!.state === "current");
    const text = JSON.stringify(await fleetOf(f.hub.daemon, f.token));
    const token = f.tokens.get("build-box")!;
    for (const secret of [token, token.split(".")[1]!, token.split(".")[2]!, A_WORKSPACE, PRINCIPAL, "example.invalid"])
      expect(text).not.toContain(secret);
  });

  it("starts every member at never after a restart, and reads them again without duplicating anything", async () => {
    const f = await fleet([{ id: "build-box", runs: 1 }]);
    await f.tick(0, (m) => m.get("build-box")!.state === "current");
    const clock = new ManualClock();
    const again = await daemonFor(HUB_WORKSPACE, {
      hub: {
        configDir: f.configDir,
        remotes: () => [remote("build-box")],
        members: ["build-box"],
        dial: f.link.dial,
        clock,
      },
    });
    const token = await viewer(again.credentials, READS);
    expect((await fleetOf(again.daemon, token)).data.members).toEqual([
      { id: "build-box", name: "Member build-box", link: "ssh", state: "never", reason: "not-read-yet" },
    ]);
    clock.advance(0);
    const members = await until(again.daemon, token, (m) => m.get("build-box")!.state === "current");
    expect(members.size).toBe(1);
    expect(members.get("build-box")!.overview!.data.runs).toMatchObject({ value: { total: 1 } });
  });

  it("says role hub, and lists dashboard.fleet only on a hub with the flag on", async () => {
    const f = await fleet([{ id: "build-box" }]);
    const hello = (await rpc(f.hub.daemon, f.token, HELLO_METHOD, { client: "test", protocol: PROTOCOL_VERSION }))
      .result as { methods?: string[] };
    expect(hello.methods).toContain(DASHBOARD_FLEET_METHOD);
    const session = (await rpc(f.hub.daemon, f.token, "dashboard.session")).result as { data: { role: string } };
    expect(session.data.role).toBe("hub");

    // A standalone daemon has no fleet.
    const alone = await daemonFor(B_WORKSPACE);
    const aloneToken = await viewer(alone.credentials, READS);
    expect(await rpc(alone.daemon, aloneToken, DASHBOARD_FLEET_METHOD)).toMatchObject({ ok: false });
    const aloneSession = (await rpc(alone.daemon, aloneToken, "dashboard.session")).result as {
      data: { role: string };
    };
    expect(aloneSession.data.role).toBe("standalone");

    // With the flag off, a daemon that lists members reads none and answers nothing new.
    flag(false);
    const off = await daemonFor(HUB_WORKSPACE, {
      hub: { configDir: f.configDir, remotes: () => [remote("build-box")], members: ["build-box"], dial: f.link.dial },
    });
    const offToken = await viewer(off.credentials, READS);
    const offHello = (await rpc(off.daemon, offToken, HELLO_METHOD, { client: "test", protocol: PROTOCOL_VERSION }))
      .result as { methods?: string[] };
    expect(offHello.methods ?? []).not.toContain(DASHBOARD_FLEET_METHOD);
    expect(await rpc(off.daemon, offToken, DASHBOARD_FLEET_METHOD)).toMatchObject({ ok: false });
  });
});

describe("the hub's schedule, on a manual clock", () => {
  async function single(dialOver?: HubDialer) {
    flag(true);
    const configDir = tempDir();
    const member = await daemonFor(A_WORKSPACE, { runs: 1 });
    await enroll(configDir, remote("build-box"), member, A_WORKSPACE);
    const clock = new ManualClock();
    const link = loopback({ "build-box": () => member.daemon.port });
    const hub = new DashboardHub({
      configDir,
      remotes: () => [remote("build-box")],
      members: ["build-box"],
      dial: dialOver ?? link.dial,
      clock,
    });
    closers.push(() => hub.close());
    const settle = () => vi.waitFor(() => expect(hub.idle).toBe(true), { timeout: 5_000, interval: 20 });
    return { hub, clock, member, settle };
  }

  it("reads a member at the idle interval only while nobody reads the fleet", async () => {
    const { hub, clock, settle } = await single();
    hub.start();
    clock.advance(0);
    await settle();
    expect(hub.reads).toBe(1);
    expect(hub.fleet()[0]!.state).toBe("current");
    clock.advance(HUB_IDLE_POLL_MS - 1);
    await settle();
    expect(hub.reads).toBe(1);
    clock.advance(1);
    await settle();
    expect(hub.reads).toBe(2);
    for (let i = 0; i < 5; i++) {
      clock.advance(HUB_IDLE_POLL_MS);
      await settle();
    }
    expect(hub.reads).toBe(7);
  });

  it("reads at the watched interval while a watch is open, and goes back to idle when the last one ends", async () => {
    const { hub, clock, settle } = await single();
    hub.start();
    clock.advance(0);
    await settle();
    const first = hub.watch();
    const second = hub.watch();
    expect(hub.watching).toBe(2);
    clock.advance(HUB_WATCHED_POLL_MS);
    await settle();
    expect(hub.reads).toBe(2);
    clock.advance(HUB_WATCHED_POLL_MS);
    await settle();
    expect(hub.reads).toBe(3);
    // One watch ends: another is still open, so the pace holds, however long it stays open.
    first();
    first();
    expect(hub.watching).toBe(1);
    for (let i = 0; i < 12; i++) {
      clock.advance(HUB_WATCHED_POLL_MS);
      await settle();
    }
    expect(hub.reads).toBe(15);
    // The last one ends: the read already due runs, and then the wait is the idle one.
    second();
    expect(hub.watching).toBe(0);
    clock.advance(HUB_WATCHED_POLL_MS);
    await settle();
    expect(hub.reads).toBe(16);
    clock.advance(HUB_IDLE_POLL_MS - 1);
    await settle();
    expect(hub.reads).toBe(16);
    clock.advance(1);
    await settle();
    expect(hub.reads).toBe(17);
  });

  it("backs off from 2 seconds after a failure", async () => {
    let dials = 0;
    const { hub, clock, settle } = await single(async () => {
      dials++;
      throw new TunnelRefusal("ssh-failed");
    });
    hub.start();
    clock.advance(0);
    await settle();
    expect(dials).toBe(1);
    expect(hub.fleet()[0]).toMatchObject({ state: "never", reason: "unreachable" });
    clock.advance(HUB_BACKOFF_MIN_MS - 1);
    await settle();
    expect(dials).toBe(1);
    clock.advance(1);
    await settle();
    expect(dials).toBe(2);
    clock.advance(2 * HUB_BACKOFF_MIN_MS);
    await settle();
    expect(dials).toBe(3);
  });

  it("drops a reply from a read that passed its deadline", async () => {
    // A stream that holds what the hub sends until the test lets it through.
    const held: { socket: Socket; release: () => void }[] = [];
    let port = 0;
    const proxy: Server = createServer((socket) => {
      const chunks: Buffer[] = [];
      socket.on("data", (chunk: Buffer) => chunks.push(chunk));
      held.push({
        socket,
        release: () => {
          const upstream = connect(port, "127.0.0.1");
          socket.removeAllListeners("data");
          for (const chunk of chunks) upstream.write(chunk);
          socket.pipe(upstream).pipe(socket);
        },
      });
    });
    await new Promise<void>((resolve) => proxy.listen(0, "127.0.0.1", resolve));
    closers.push(() => new Promise((resolve) => proxy.close(resolve)));
    closers.push(() => held.forEach((h) => h.socket.destroy()));
    const proxied = (proxy.address() as { port: number }).port;
    const { hub, clock, member, settle } = await single(async () => ({
      connect: () => connect(proxied, "127.0.0.1"),
      close: async () => undefined,
    }));
    port = member.daemon.port;
    hub.start();
    clock.advance(0);
    await vi.waitFor(() => expect(held.length).toBe(1));
    clock.advance(HUB_READ_DEADLINE_MS);
    await settle();
    expect(hub.fleet()[0]).toMatchObject({ state: "never", reason: "timed-out" });
    // The old connection now answers in full: nothing of it is kept.
    held[0]!.release();
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(hub.fleet()[0]).toMatchObject({ state: "never", reason: "timed-out" });
  });

  it("shows a current member whose reads stopped finishing as stale, late", async () => {
    const { hub, clock, settle } = await single();
    hub.start();
    clock.advance(0);
    await settle();
    expect(hub.fleet()[0]!.state).toBe("current");
    // Time passes the late bound and no read finishes (no timer is run).
    clock.jump(HUB_LATE_AFTER_MS + 1);
    expect(hub.fleet()[0]).toMatchObject({ state: "stale", reason: "late" });
  });
});

describe("what a failure means, as a fixed word", () => {
  const refusal = (reason: Parameters<typeof delegationRefusal>[1], details: Record<string, unknown> = {}) =>
    delegationRefusal("build-box", reason, "synthetic message with build-box.example.invalid", details);

  it.each([
    [refusal("not-enrolled"), { kind: "refused", reason: "not-enrolled" }],
    [refusal("credential-missing"), { kind: "refused", reason: "not-enrolled" }],
    [refusal("credential-missing", { expired: true }), { kind: "refused", reason: "expired" }],
    [refusal("auth"), { kind: "refused", reason: "credential-refused" }],
    [refusal("scope-changed", { changed: "authority" }), { kind: "refused", reason: "scope-changed" }],
    [refusal("scope-changed", { changed: "workspace" }), { kind: "identity-changed", reason: "workspace-changed" }],
    [refusal("scope-changed", { changed: "principal" }), { kind: "identity-changed", reason: "principal-changed" }],
    [refusal("workspace-unconfirmed", { status: 404 }), { kind: "unsupported", reason: "no-dashboard" }],
    [refusal("workspace-unconfirmed", { status: 429 }), { kind: "transient", reason: "busy" }],
    [refusal("protocol"), { kind: "unsupported", reason: "protocol" }],
    [refusal("enrollment-in-progress"), { kind: "transient", reason: "enrolling" }],
    [new TunnelRefusal("host-key-changed"), { kind: "transient", reason: "tunnel-refused" }],
    [new TunnelRefusal("ssh-failed"), { kind: "transient", reason: "unreachable" }],
    [new RemoteUnreachable("dashboard.overview", new Error("timed out")), { kind: "transient", reason: "timed-out" }],
    [
      new RemoteUnreachable("dashboard.overview", new Error("ECONNRESET")),
      { kind: "transient", reason: "unreachable" },
    ],
    [
      new RemoteFault("dashboard.overview", { code: "AUTH_INVALID", message: "synthetic" }),
      { kind: "refused", reason: "credential-refused" },
    ],
    [
      new RemoteFault("dashboard.overview", { code: "RATE_LIMITED", message: "synthetic" }),
      { kind: "transient", reason: "busy" },
    ],
    [new OrreryError("INTERNAL", "synthetic"), { kind: "transient", reason: "failed" }],
    [new Error("synthetic"), { kind: "transient", reason: "failed" }],
  ] as const)("reads %s", (error, expected) => {
    expect(classifyMemberFailure(error)).toEqual(expected);
  });

  it("names every member state in the contract", () => {
    expect([...DASHBOARD_MEMBER_STATES]).toEqual([
      "current",
      "stale",
      "never",
      "refused",
      "identity-changed",
      "unsupported",
      "forbidden",
    ]);
  });
});

describe("dashboard.members in the configuration", () => {
  it("takes ids from remotes, once each, at most 16", () => {
    const remotes = [{ id: "build-box", destination: "ops@build-box.example.invalid" }];
    expect(parseOrreryConfig({ remotes, dashboard: { members: ["build-box"] } }).dashboard?.members).toEqual([
      "build-box",
    ]);
    expect(() => parseOrreryConfig({ remotes, dashboard: { members: ["gpu-box"] } })).toThrow(/no remotes\[\] entry/);
    expect(() => parseOrreryConfig({ remotes, dashboard: { members: ["build-box", "build-box"] } })).toThrow(
      /listed twice/,
    );
    const many = Array.from({ length: 17 }, (_, i) => ({ id: `m${i}`, destination: `ops@m${i}.example.invalid` }));
    expect(() => parseOrreryConfig({ remotes: many, dashboard: { members: many.map((m) => m.id) } })).toThrow();
    expect(() => parseOrreryConfig({ remotes, dashboard: { members: [], extra: true } })).toThrow();
  });
});

describe("a member's revision as each caller sees it", () => {
  /**
   * A hub's facade over a synthetic fleet: one member whose held overview the test replaces, as
   * the hub does when it reads the member again. Two callers, both unrestricted in scope: one
   * holds every read, the other only `runs.read`, so the member's agents and host parts are
   * forbidden to it.
   */
  function synthetic() {
    const at = (s: number) => new Date(Date.parse("2026-12-11T12:00:00.000Z") + s * 1000).toISOString();
    const state = {
      clock: 0,
      page: false,
      member: {
        heard: 0,
        revision: "member-rev-1",
        agents: { ok: 2, down: 0, unknown: 0 } as Record<string, number>,
        host: "ok" as "ok" | "unavailable",
        platform: "healthy" as "healthy" | "windows",
        sequence: 1,
        runs: 3,
      },
    };
    const overview = (): DashboardOverviewData => {
      const m = state.member;
      const health = { unknown: 0, ok: 0, degraded: 0, down: 0, ...m.agents } as Record<string, number>;
      return {
        daemon: {
          release: "0.0.0-member",
          protocol: { major: 2, minor: 0 },
          startedAt: at(-3600),
          readOnly: false,
          draining: false,
        },
        runs: {
          state: "ok",
          value: {
            counts: {
              running: m.runs,
              waiting: 0,
              succeeded: 0,
              failed: 0,
              cancelled: 0,
              blocked: 0,
              held: 0,
              stale: 0,
            },
            total: m.runs,
          },
        },
        attention: { state: "ok", value: { waiting: 0 } },
        sessions: { state: "ok", value: { inUse: 0, queued: 0 } },
        agents: {
          state: "ok",
          value: { health, total: Object.values(health).reduce((a, b) => a + b, 0) },
        } as DashboardOverviewData["agents"],
        host:
          m.host === "ok"
            ? {
                state: "ok",
                value: {
                  ...hostResourceFixture(m.platform),
                  daemonInstanceId: "55555555-5555-4555-8555-555555555555",
                  sequence: m.sequence,
                  workstreams: { status: "unavailable", source: "runtime-ownership", reason: "scope-unverified" },
                },
              }
            : { state: "unavailable", reason: "failed" },
      };
    };
    const members = (): DashboardFleetMember[] => [
      {
        id: "build-box",
        link: "ssh",
        state: "current",
        lastHeardAt: at(state.member.heard),
        release: "0.0.0-member",
        overview: { asOf: at(state.member.heard), revision: state.member.revision, data: overview() },
      },
    ];
    let principal: Principal = who("full", PRESETS.owner.permissions);
    const table = dashboardMethods({
      identity: { workspaceId: HUB_WORKSPACE, instanceId: "66666666-6666-4666-8666-666666666666" },
      role: "hub",
      fleet: {
        fleet: members,
        has: () => false,
        relay: async () => {
          throw new Error("this fleet relays nothing");
        },
        relays: () => false,
      },
      startedAt: new Date("2026-12-11T11:00:00.000Z"),
      readOnly: false,
      draining: () => false,
      current: () => principal,
      isPage: () => state.page,
      answers: () => false,
      read: async () => {
        throw new Error("the fleet reads nothing of the hub");
      },
      now: () => new Date(Date.parse("2026-12-11T12:00:00.000Z") + state.clock),
      monotonicMs: () => state.clock,
    });
    const invocation = { orreryVersion: "0.0.0-test", capabilities: [] } as MethodContext;
    const read = async (as: Principal) => {
      principal = as;
      const packet = (await table[DASHBOARD_FLEET_METHOD]!.handle(
        DashboardFleetParamsSchema.parse({}),
        invocation,
      )) as DashboardFleetPacket;
      expect(parseDashboardPacket(structuredClone(packet), "fleet")).toEqual({ ok: true, value: packet });
      return packet;
    };
    /** The member is read again: new asOf, lastHeardAt and member revision, then `change`. */
    const refresh = (change: (m: typeof state.member) => void) => {
      state.clock += 60_000;
      state.member.heard += 60;
      state.member.revision = `member-rev-${state.member.heard}`;
      change(state.member);
    };
    return { read, refresh, state };
  }
  function who(id: string, permissions: Iterable<Permission>): Principal {
    return {
      id,
      kind: "credential",
      credentialId: `cred-${id}`,
      permissions: new Set(permissions),
      scope: PRESETS.owner.scope,
    };
  }
  /** A packet with its times left out: what a reader sees change. */
  const timeless = (packet: DashboardFleetPacket) => ({
    ...packet,
    asOf: undefined,
    data: {
      members: packet.data.members.map((member) => ({
        ...member,
        lastHeardAt: undefined,
        overview: member.overview && { ...member.overview, asOf: undefined },
      })),
    },
  });

  it("sends a Windows member's CPU and memory to the hub's own page, and its storage alone to any other caller (#1819)", async () => {
    const f = synthetic();
    f.state.member.platform = "windows";
    const full = who("full", PRESETS.owner.permissions);
    const hostOf = (packet: DashboardFleetPacket) => packet.data.members[0]!.overview!.data.host;
    const storage = hostResourceFixture("windows").storage;
    const other = await f.read(full);
    expect(hostOf(other)).toMatchObject({ state: "ok", value: { storage, cpu: { reason: "unsupported-platform" } } });
    expect(JSON.stringify(other)).not.toContain("node-os-");
    f.state.page = true;
    expect(hostOf(await f.read(full))).toMatchObject({
      state: "ok",
      value: { storage, cpu: { source: "node-os-cpus" }, memory: { source: "node-os-memory" } },
    });
  });

  it("leaves a restricted caller's packet and both revisions as they were when only a part it cannot read changes", async () => {
    const f = synthetic();
    const full = who("full", PRESETS.owner.permissions);
    const runsOnly = who("runs-only", ["runs.read"]);
    const restrictedBefore = await f.read(runsOnly);
    const fullBefore = await f.read(full);
    const memberOf = (packet: DashboardFleetPacket) => packet.data.members[0]!;
    expect(memberOf(restrictedBefore).overview!.data.agents).toEqual({ state: "forbidden" });
    expect(memberOf(restrictedBefore).overview!.data.host).toEqual({ state: "forbidden" });
    // The member's own revision is never what a caller is given.
    expect(memberOf(restrictedBefore).overview!.revision).not.toBe("member-rev-1");

    // On the member, only agents and host change: an agent goes down, and the host part's
    // state turns from ok to unavailable. The hub reads it again.
    f.refresh((m) => {
      m.agents = { ok: 1, down: 1, unknown: 0 };
      m.host = "unavailable";
    });
    const restrictedAfter = await f.read(runsOnly);
    const fullAfter = await f.read(full);

    // The times moved; nothing else the restricted caller is given did, revisions included.
    expect(memberOf(restrictedAfter).lastHeardAt).not.toBe(memberOf(restrictedBefore).lastHeardAt);
    expect(restrictedAfter.asOf).not.toBe(restrictedBefore.asOf);
    expect(timeless(restrictedAfter)).toEqual(timeless(restrictedBefore));
    expect(memberOf(restrictedAfter).overview!.revision).toBe(memberOf(restrictedBefore).overview!.revision);
    expect(restrictedAfter.revision).toBe(restrictedBefore.revision);

    // A caller that can read those parts sees both revisions move.
    expect(memberOf(fullAfter).overview!.revision).not.toBe(memberOf(fullBefore).overview!.revision);
    expect(fullAfter.revision).not.toBe(fullBefore.revision);

    // A refresh with nothing changed but the member's own revision and the times moves neither
    // caller's revisions; a change in a part the restricted caller reads moves both of its.
    f.refresh(() => undefined);
    expect((await f.read(full)).revision).toBe(fullAfter.revision);
    expect((await f.read(runsOnly)).revision).toBe(restrictedAfter.revision);
    f.refresh((m) => (m.runs = 4));
    const moved = await f.read(runsOnly);
    expect(memberOf(moved).overview!.revision).not.toBe(memberOf(restrictedAfter).overview!.revision);
    expect(moved.revision).not.toBe(restrictedAfter.revision);
  });
});

// ------------------------------------------------------------------------------------------------
// The rest of #2012 (protocol 2.97): reads relayed to one member, fleet invalidations, and the
// watchers the hub counts.

/** One of the hub's reads, answered as the packet of `kind`, or the refusal's code. */
async function relayedRead<K extends "runs" | "run" | "attention" | "agents">(
  daemon: DaemonHandle,
  token: string,
  kind: K,
  params: Record<string, unknown>,
) {
  const answer = await rpc(daemon, token, `dashboard.${kind}`, params);
  if (!answer.ok) return { ok: false as const, code: answer.error!.code };
  const packet = parseDashboardPacket(answer.result, kind as DashboardPacketKind);
  if (!packet.ok) throw new Error(`dashboard.${kind} does not fit its contract: ${JSON.stringify(packet)}`);
  return { ok: true as const, packet: packet.value as Record<string, any>, text: JSON.stringify(answer.result) };
}

describe("a read relayed to one member (daemon, 2.97)", () => {
  it("answers dashboard.runs for the member named, as the hub's own packet with the member beside it", async () => {
    const f = await fleet([
      { id: "build-box", runs: 2 },
      { id: "gpu-box", runs: 1 },
    ]);
    const build = await relayedRead(f.hub.daemon, f.token, "runs", { daemon: "build-box" });
    if (!build.ok) throw new Error(build.code);
    // The hub's context for this caller, never the member's workspace or the hub's principal there.
    expect(build.packet.context.workspaceId).toBe(HUB_WORKSPACE);
    expect(build.packet.member).toEqual({ id: "build-box", state: "current", asOf: expect.any(String) });
    expect(build.packet.data.runs.state).toBe("ok");
    const rows = build.packet.data.runs.value.items as { runId: string }[];
    // The member's own runs, as the hub's credential reads them there.
    const direct = await rpc(f.started.get("build-box")!.daemon, f.tokens.get("build-box")!, DASHBOARD_RUNS_METHOD);
    const directRows = (direct.result as { data: { runs: { value: { items: { runId: string }[] } } } }).data.runs.value
      .items;
    expect(rows.map((row) => row.runId).sort()).toEqual(directRows.map((row) => row.runId).sort());
    expect(rows).toHaveLength(2);
    const gpu = await relayedRead(f.hub.daemon, f.token, "runs", { daemon: "gpu-box" });
    expect(gpu.ok && gpu.packet.data.runs.value.items).toHaveLength(1);
    // Nothing of the link: no token, credential, member workspace, principal or address.
    const token = f.tokens.get("build-box")!;
    for (const secret of [token, token.split(".")[1]!, A_WORKSPACE, PRINCIPAL, "example.invalid"])
      expect(build.text).not.toContain(secret);
    // The member's own revision is not passed on.
    expect(build.packet.revision).not.toBe((direct.result as { revision: string }).revision);
  });

  it("pages a member's runs under the hub's own cursor, sealed to this caller, member and filter", async () => {
    const f = await fleet([
      { id: "build-box", runs: 2 },
      { id: "gpu-box", runs: 2 },
    ]);
    const first = await relayedRead(f.hub.daemon, f.token, "runs", { daemon: "build-box", limit: 1 });
    if (!first.ok) throw new Error(first.code);
    const page = first.packet.data.runs.value;
    expect(page.items).toHaveLength(1);
    expect(page.truncated).toBe(true);
    const cursor = page.nextCursor as string;
    // Not the member's cursor: the member's own one does not open on the hub.
    const direct = await rpc(f.started.get("build-box")!.daemon, f.tokens.get("build-box")!, DASHBOARD_RUNS_METHOD, {
      limit: 1,
    });
    const memberCursor = (direct.result as { data: { runs: { value: { nextCursor: string } } } }).data.runs.value
      .nextCursor;
    expect(cursor).not.toBe(memberCursor);
    const second = await relayedRead(f.hub.daemon, f.token, "runs", { daemon: "build-box", limit: 1, cursor });
    if (!second.ok) throw new Error(second.code);
    expect(second.packet.data.runs.value.items[0].runId).not.toBe(page.items[0].runId);
    expect(second.packet.data.runs.value.restartRequired).toBe(false);
    const restart = { items: [], nextCursor: null, truncated: false, restartRequired: true };
    // The member's cursor, the cursor on another member, and the cursor from another caller.
    for (const [token, daemon, given] of [
      [f.token, "build-box", memberCursor],
      [f.token, "gpu-box", cursor],
      [await viewer(f.hub.credentials, READS), "build-box", cursor],
    ] as const) {
      const again = await relayedRead(f.hub.daemon, token, "runs", { daemon, limit: 1, cursor: given });
      expect(again.ok && again.packet.data.runs.value).toEqual(restart);
    }
  });

  it("answers run, attention and agents for a member, and a run it does not have as not found", async () => {
    const f = await fleet([{ id: "build-box", runs: 2 }]);
    const runs = await relayedRead(f.hub.daemon, f.token, "runs", { daemon: "build-box" });
    const runId = (runs.ok && runs.packet.data.runs.value.items[0].runId) as string;
    const run = await relayedRead(f.hub.daemon, f.token, "run", { daemon: "build-box", runId });
    if (!run.ok) throw new Error(run.code);
    expect(run.packet.data.run).toMatchObject({ state: "ok", value: { runId } });
    expect(run.packet.member.state).toBe("current");
    const attention = await relayedRead(f.hub.daemon, f.token, "attention", { daemon: "build-box" });
    expect(attention.ok && attention.packet.data.attention).toMatchObject({ state: "ok", value: { waiting: 2 } });
    const agents = await relayedRead(f.hub.daemon, f.token, "agents", { daemon: "build-box" });
    expect(agents.ok && agents.packet.data.agents.state).toBe("ok");
    expect(agents.ok && agents.packet.data.agents.value.items.map((a: { agentId: string }) => a.agentId)).toEqual([
      "builder",
    ]);
    // A run on another daemon, or none: the same not-found a run the hub does not have gets.
    expect(await relayedRead(f.hub.daemon, f.token, "run", { daemon: "build-box", runId: "no-such-run" })).toEqual({
      ok: false,
      code: "RUN_NOT_FOUND",
    });
  });

  it("gives a scope-restricted caller forbidden for any member and asks the member nothing", async () => {
    const f = await fleet([{ id: "build-box", runs: 2 }]);
    const scoped = await viewer(f.hub.credentials, ["runs.read"], ["gated"]);
    const opened = f.link.opened["build-box"] ?? 0;
    for (const daemon of ["build-box", "no-such-member"]) {
      const answer = await relayedRead(f.hub.daemon, scoped, "runs", { daemon });
      if (!answer.ok) throw new Error(answer.code);
      expect(answer.packet.member).toEqual({ id: daemon, state: "forbidden", reason: "scope-restricted" });
      expect(answer.packet.data).toEqual({ runs: { state: "forbidden" } });
      const agents = await relayedRead(f.hub.daemon, scoped, "agents", { daemon });
      expect(agents.ok && agents.packet.data).toEqual({
        agents: { state: "forbidden" },
        sessions: { state: "forbidden" },
        liveSessions: { state: "forbidden" },
      });
    }
    expect(f.link.opened["build-box"] ?? 0).toBe(opened);
  });

  it("shows each part of a member's answer only under its grant on the hub", async () => {
    const f = await fleet([{ id: "build-box", runs: 1 }]);
    const agentsOnly = await viewer(f.hub.credentials, ["agents.read"]);
    const agents = await relayedRead(f.hub.daemon, agentsOnly, "agents", { daemon: "build-box" });
    if (!agents.ok) throw new Error(agents.code);
    expect(agents.packet.data.agents.state).toBe("ok");
    expect(agents.packet.data.sessions.state).toBe("ok");
    expect(agents.packet.data.liveSessions).toEqual({ state: "forbidden" });
    const runs = await relayedRead(f.hub.daemon, agentsOnly, "runs", { daemon: "build-box" });
    expect(runs.ok && runs.packet.data.runs).toEqual({ state: "forbidden" });
  });

  it("says a member it could not read is unavailable, with the fleet's fixed word", async () => {
    const f = await fleet([{ id: "build-box", runs: 1 }]);
    const member = f.started.get("build-box")!;
    const issued = member.credentials.list().find((credential) => credential.principal === PRINCIPAL)!;
    await member.credentials.revoke(issued.id);
    const refused = await relayedRead(f.hub.daemon, f.token, "runs", { daemon: "build-box" });
    if (!refused.ok) throw new Error(refused.code);
    expect(refused.packet.member).toEqual({ id: "build-box", state: "unavailable", reason: "credential-refused" });
    expect(refused.packet.data).toEqual({ runs: { state: "unavailable", reason: "failed" } });
    await member.daemon.close();
    const down = await relayedRead(f.hub.daemon, f.token, "agents", { daemon: "build-box" });
    expect(down.ok && down.packet.member).toEqual({ id: "build-box", state: "unavailable", reason: "unreachable" });
    expect(down.ok && Object.values(down.packet.data)).toEqual([
      { state: "unavailable", reason: "failed" },
      { state: "unavailable", reason: "failed" },
      { state: "unavailable", reason: "failed" },
    ]);
  });

  it("refuses daemon on a member it does not read, on a standalone daemon, and with any param the read does not take", async () => {
    const f = await fleet([{ id: "build-box", runs: 1 }]);
    expect(await relayedRead(f.hub.daemon, f.token, "runs", { daemon: "no-such-member" })).toEqual({
      ok: false,
      code: "NOT_SUPPORTED",
    });
    const opened = f.link.opened["build-box"] ?? 0;
    // Strict params: a method name, or anything else, is refused before the member is reached.
    for (const extra of [{ method: "runs.cancel" }, { relay: "runs.cancel" }, { params: {} }])
      expect((await rpc(f.hub.daemon, f.token, DASHBOARD_RUNS_METHOD, { daemon: "build-box", ...extra })).ok).toBe(
        false,
      );
    expect(f.link.opened["build-box"] ?? 0).toBe(opened);
    expect(DashboardRunsParamsSchema.safeParse({ daemon: "build-box", method: "runs.cancel" }).success).toBe(false);
    const alone = await daemonFor(B_WORKSPACE, { runs: 1 });
    const aloneToken = await viewer(alone.credentials, READS);
    for (const method of [DASHBOARD_RUNS_METHOD, DASHBOARD_ATTENTION_METHOD, DASHBOARD_AGENTS_METHOD])
      expect(await rpc(alone.daemon, aloneToken, method, { daemon: "build-box" })).toMatchObject({
        ok: false,
        error: { code: "NOT_SUPPORTED" },
      });
    expect(await rpc(alone.daemon, aloneToken, DASHBOARD_RUN_METHOD, { daemon: "x", runId: "r" })).toMatchObject({
      ok: false,
      error: { code: "NOT_SUPPORTED" },
    });
  });
});

describe("what the hub relays, and nothing else", () => {
  it("asks a member only for the four row reads, each by its fixed name", async () => {
    flag(true);
    const configDir = tempDir();
    const member = await daemonFor(A_WORKSPACE, { runs: 1 });
    await enroll(configDir, remote("build-box"), member, A_WORKSPACE);
    const link = loopback({ "build-box": () => member.daemon.port });
    const hub = new DashboardHub({
      configDir,
      remotes: () => [remote("build-box")],
      members: ["build-box"],
      dial: link.dial,
      clock: new ManualClock(),
    });
    closers.push(() => hub.close());
    for (const kind of ["overview", "fleet", "runs.cancel", "dashboard.runs", "__proto__", "toString"])
      await expect(hub.relay("build-box", kind as never, {})).rejects.toMatchObject({ code: "INTERNAL" });
    await expect(hub.relay("gpu-box", "runs", {})).rejects.toMatchObject({ code: "INTERNAL" });
    expect(link.opened["build-box"]).toBeUndefined();
    const answered = await hub.relay("build-box", "runs", {});
    expect(answered.kind).toBe("answered");
    expect(answered.kind === "answered" && answered.packet.kind).toBe("runs");
    // A relayed read holds nothing and moves no member's state.
    expect(hub.fleet()[0]).toMatchObject({ state: "never", reason: "not-read-yet" });
  });
});

describe("a relayed packet as each caller sees it", () => {
  const fixtures = JSON.parse(
    readFileSync(new URL("../../protocol/fixtures/dashboard-v1/packets.json", import.meta.url), "utf8"),
  ) as Record<string, unknown>;
  function who(id: string, permissions: Iterable<Permission>, scope = PRESETS.owner.scope): Principal {
    return { id, kind: "credential", credentialId: `cred-${id}`, permissions: new Set(permissions), scope };
  }
  function synthetic() {
    const state = {
      runs: structuredClone(fixtures.runs) as DashboardRunsFullPacket,
      agents: structuredClone(fixtures.agents) as DashboardAgentsFullPacket,
      fail: undefined as undefined | "busy" | "unreachable",
      relays: true,
      asked: [] as [string, string, Record<string, unknown>][],
    };
    let principal: Principal = who("full", PRESETS.owner.permissions);
    const source: DashboardFacadeSource = {
      identity: { workspaceId: HUB_WORKSPACE, instanceId: "66666666-6666-4666-8666-666666666666" },
      role: "hub",
      fleet: {
        fleet: () => [],
        has: (id) => id === "build-box",
        relay: async (id, kind, params) => {
          state.asked.push([id, kind, params]);
          if (state.fail) return { kind: "failed", reason: state.fail };
          return { kind: "answered", packet: structuredClone(state[kind as "runs" | "agents"]) as never };
        },
        relays: () => state.relays,
      },
      startedAt: new Date("2026-12-11T11:00:00.000Z"),
      readOnly: false,
      draining: () => false,
      current: () => principal,
      answers: () => false,
      read: async () => {
        throw new Error("a relayed read reads nothing of the hub");
      },
      now: () => new Date("2026-12-11T12:00:00.000Z"),
    };
    const table = dashboardMethods(source);
    const invocation = { orreryVersion: "0.0.0-test", capabilities: [] } as MethodContext;
    const read = async (as: Principal, method: string, params: Record<string, unknown>) => {
      principal = as;
      const schema = method === DASHBOARD_RUNS_METHOD ? DashboardRunsParamsSchema : DashboardAgentsParamsSchema;
      const packet = (await table[method]!.handle(schema.parse(params), invocation)) as Record<string, any>;
      const kind = method === DASHBOARD_RUNS_METHOD ? "runs" : "agents";
      expect(parseDashboardPacket(structuredClone(packet), kind)).toEqual({ ok: true, value: packet });
      return packet;
    };
    return { state, read };
  }

  it("names a run's or a live session's host only to a caller with agents.read on the hub", async () => {
    const f = synthetic();
    const full = await f.read(who("full", PRESETS.owner.permissions), DASHBOARD_RUNS_METHOD, { daemon: "build-box" });
    expect(JSON.stringify(full.data)).toContain("hostId");
    const runsOnly = await f.read(who("runs-only", ["runs.read"]), DASHBOARD_RUNS_METHOD, { daemon: "build-box" });
    expect(JSON.stringify(runsOnly.data)).not.toContain("hostId");
    expect(runsOnly.data.runs.value.items).toHaveLength(full.data.runs.value.items.length);
    const live = await f.read(who("runs-only", ["runs.read"]), DASHBOARD_AGENTS_METHOD, { daemon: "build-box" });
    expect(live.data.agents).toEqual({ state: "forbidden" });
    expect(JSON.stringify(live.data.liveSessions)).not.toContain("hostId");
    // The member is asked with what the read named, and never with `daemon` or `since`.
    expect(f.state.asked[0]).toEqual(["build-box", "runs", { limit: 50 }]);
  });

  it("leaves a caller's revision as it was when only a part it cannot read changed on the member", async () => {
    const f = synthetic();
    const full = who("full", PRESETS.owner.permissions);
    const runsOnly = who("runs-only", ["runs.read"]);
    const before = { full: await f.read(full, DASHBOARD_AGENTS_METHOD, { daemon: "build-box" }) };
    const restricted = await f.read(runsOnly, DASHBOARD_AGENTS_METHOD, { daemon: "build-box" });
    // An agent's health changes on the member, and the member's own revision and time move.
    f.state.agents.data.agents = {
      state: "ok",
      value: { ...(f.state.agents.data.agents as { value: any }).value, items: [] },
    } as never;
    f.state.agents.revision = "member-rev-2";
    f.state.agents.asOf = "2026-12-11T12:05:00Z";
    const after = await f.read(runsOnly, DASHBOARD_AGENTS_METHOD, { daemon: "build-box" });
    expect(after.revision).toBe(restricted.revision);
    expect({ ...after, member: undefined }).toEqual({ ...restricted, member: undefined });
    expect((await f.read(full, DASHBOARD_AGENTS_METHOD, { daemon: "build-box" })).revision).not.toBe(
      before.full.revision,
    );
    // `since` at the caller's revision: unchanged, with the member beside it.
    const same = await f.read(runsOnly, DASHBOARD_AGENTS_METHOD, { daemon: "build-box", since: after.revision });
    expect(same.data).toEqual({ unchanged: true });
    expect(same.member).toMatchObject({ id: "build-box", state: "current" });
  });

  it("refuses a caller whose transport may not name members, and says why a member did not answer", async () => {
    const f = synthetic();
    const full = who("full", PRESETS.owner.permissions);
    f.state.relays = false;
    await expect(f.read(full, DASHBOARD_RUNS_METHOD, { daemon: "build-box" })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    expect(f.state.asked).toEqual([]);
    f.state.relays = true;
    f.state.fail = "busy";
    const busy = await f.read(full, DASHBOARD_RUNS_METHOD, { daemon: "build-box" });
    expect(busy.member).toEqual({ id: "build-box", state: "unavailable", reason: "busy" });
    expect(busy.data).toEqual({ runs: { state: "unavailable", reason: "busy" } });
  });
});

describe("fleet invalidations, by what each watcher sees of a member", () => {
  function who(id: string, permissions: Iterable<Permission>, scope = PRESETS.owner.scope): Principal {
    return { id, kind: "credential", credentialId: `cred-${id}`, permissions: new Set(permissions), scope };
  }
  const settle = async () => {
    for (let i = 0; i < 20; i++) await new Promise<void>((resolve) => setImmediate(resolve));
  };
  function synthetic() {
    const clock = new ManualClock();
    const listeners = new Set<(id: string) => void>();
    const state = {
      watching: 0,
      member: { state: "current" as DashboardFleetMember["state"], runs: 3, agentsDown: 0, revision: "rev-1" },
    };
    const overview = (): DashboardOverviewData => ({
      daemon: {
        release: "0.0.0-member",
        protocol: { major: 2, minor: 0 },
        startedAt: "2026-12-11T11:00:00.000Z",
        readOnly: false,
        draining: false,
      },
      runs: {
        state: "ok",
        value: {
          counts: {
            running: state.member.runs,
            waiting: 0,
            succeeded: 0,
            failed: 0,
            cancelled: 0,
            blocked: 0,
            held: 0,
            stale: 0,
          },
          total: state.member.runs,
        },
      },
      attention: { state: "ok", value: { waiting: 0 } },
      sessions: { state: "ok", value: { inUse: 0, queued: 0 } },
      agents: {
        state: "ok",
        value: { health: { unknown: 0, ok: 2, degraded: 0, down: state.member.agentsDown }, total: 2 },
      },
      host: { state: "unavailable", reason: "no-source" },
    });
    const hub = {
      ids: ["build-box"],
      fleet: (): DashboardFleetMember[] => [
        state.member.state === "current" || state.member.state === "stale"
          ? {
              id: "build-box",
              link: "ssh",
              state: state.member.state,
              ...(state.member.state === "stale" ? { reason: "unreachable" as const } : {}),
              lastHeardAt: new Date(clock.now()).toISOString(),
              overview: {
                asOf: new Date(clock.now()).toISOString(),
                revision: state.member.revision,
                data: overview(),
              },
            }
          : { id: "build-box", link: "ssh", state: "refused", reason: "credential-refused" },
      ],
      onChange: (listener: (id: string) => void) => {
        listeners.add(listener);
        return () => void listeners.delete(listener);
      },
      watch: () => {
        state.watching++;
        let released = false;
        return () => {
          if (!released) state.watching--;
          released = true;
        };
      },
    };
    const watches = new DashboardInvalidations({
      fleet: fleetWatchSource(hub),
      authorizer: { allowsNotification: async () => true },
      clock,
    });
    const watcher = (principal: Principal, collections?: DashboardInvalidatedParams["collection"][]) => {
      const frames: DashboardInvalidatedParams[] = [];
      const opened = watches.watch(
        {
          credentialId: principal.credentialId!,
          current: () => principal,
          send: (params) => frames.push(params),
          ...(collections ? { collections } : {}),
        },
        principal,
      );
      if (!opened.ok) throw new Error(opened.limit);
      return { frames, watch: opened.watch };
    };
    /** The member is read again: its own revision and time move, then `change`. */
    const changed = async (change: (member: typeof state.member) => void) => {
      clock.advance(1_000);
      state.member.revision = `rev-${clock.monotonic()}`;
      change(state.member);
      for (const listener of [...listeners]) listener("build-box");
      await settle();
      clock.advance(1_000);
      await settle();
    };
    return { state, watches, watcher, changed, listeners };
  }

  it("tells each watcher only when what it sees of the member moved, and never a restricted one or one that cannot reread the fleet", async () => {
    const f = synthetic();
    const full = f.watcher(who("full", PRESETS.owner.permissions));
    const runsOnly = f.watcher(who("runs-only", ["runs.read"]));
    const restricted = f.watcher(who("scoped", ["runs.read", "agents.read"], { workflows: ["gated"], runs: "owned" }));
    // A watcher whose transport cannot reread `fleet` (the browser stream before #2013).
    const browser = f.watcher(who("page", PRESETS.owner.permissions), [
      "session",
      "overview",
      "runs",
      "attention",
      "agents",
    ]);
    // Only the watchers that can hear the fleet are counted as watching it.
    expect(f.state.watching).toBe(2);
    const fleetFrame = { collection: "fleet", daemon: "build-box", reason: "changed" };

    // Nothing a caller sees moved: the member's own revision and its times only.
    await f.changed(() => undefined);
    for (const w of [full, runsOnly, restricted, browser]) expect(w.frames).toEqual([]);

    // Only the agents part moved: the caller that holds agents.read is told, the other is not.
    await f.changed((m) => (m.agentsDown = 1));
    expect(full.frames).toEqual([fleetFrame]);
    expect(runsOnly.frames).toEqual([]);

    // The runs part moved: both callers that see members are told.
    await f.changed((m) => (m.runs = 4));
    expect(full.frames).toEqual([fleetFrame, fleetFrame]);
    expect(runsOnly.frames).toEqual([fleetFrame]);

    // The state moved (credential refused): both again; never the restricted or the browser watcher.
    await f.changed((m) => (m.state = "refused"));
    expect(runsOnly.frames).toEqual([fleetFrame, fleetFrame]);
    expect(restricted.frames).toEqual([]);
    expect(browser.frames).toEqual([]);
    for (const frame of full.frames) expect(parseDashboardInvalidated(frame)).toEqual({ ok: true, value: frame });

    // Watches that end are no longer counted.
    full.watch.close();
    expect(f.state.watching).toBe(1);
    full.watch.close();
    runsOnly.watch.close();
    restricted.watch.close();
    browser.watch.close();
    expect(f.state.watching).toBe(0);
    expect(f.listeners.size).toBe(0);
  });

  it("names fleet among the announced collections only on a hub", () => {
    const f = synthetic();
    expect(f.watches.describe().collections).toEqual(["overview", "runs", "attention", "agents", "fleet", "session"]);
    const alone = new DashboardInvalidations({ authorizer: { allowsNotification: async () => true } });
    expect(alone.describe().collections).not.toContain("fleet");
  });

  it("is sent over the socket on a real hub when a member is read, and the open watch speeds the reads up", async () => {
    const f = await fleet([{ id: "build-box", runs: 1 }]);
    const ws = new WebSocket(f.hub.daemon.socketUrl!, ["orrery.v1"], {
      headers: { authorization: `Bearer ${f.token}` },
    });
    closers.push(() => ws.close());
    const frames: { kind: string; id?: number; method?: string; params?: unknown; result?: unknown }[] = [];
    ws.on("message", (data: Buffer) => frames.push(JSON.parse(data.toString("utf8"))));
    await new Promise<void>((resolve, reject) => {
      ws.on("open", () => resolve());
      ws.on("error", reject);
    });
    ws.send(JSON.stringify({ kind: "request", id: 1, method: DASHBOARD_WATCH_METHOD, params: {} }));
    await vi.waitFor(() => expect(frames.some((frame) => frame.id === 1)).toBe(true));
    expect(frames.find((frame) => frame.id === 1)!.result).toMatchObject({
      collections: ["overview", "runs", "attention", "agents", "fleet", "session"],
    });
    // The member is read for the first time: the watcher is told to reread the fleet for it.
    f.clock.advance(0);
    await vi.waitFor(
      () =>
        expect(
          frames.some(
            (frame) =>
              frame.method === DASHBOARD_INVALIDATED &&
              JSON.stringify(frame.params) ===
                JSON.stringify({ collection: "fleet", reason: "changed", daemon: "build-box" }),
          ),
        ).toBe(true),
      { timeout: 5_000 },
    );
    const heard = (await f.tick(0, (m) => m.get("build-box")!.state === "current")).get("build-box")!.lastHeardAt;
    // With the watch open, the member is read again at the watched interval, not the idle one.
    await f.tick(HUB_WATCHED_POLL_MS, (m) => m.get("build-box")!.lastHeardAt !== heard);
  });
});
