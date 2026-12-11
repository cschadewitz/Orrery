/**
 * #2012: the dashboard hub and `dashboard.fleet` (protocol 2.154).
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
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { connect, createServer, type Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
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
  DASHBOARD_FLEET_METHOD,
  DASHBOARD_MEMBER_STATES,
  HELLO_METHOD,
  hostResourceFixture,
  parseDashboardPacket,
  PROTOCOL_VERSION,
  type DashboardFleetMember,
  type DashboardFleetPacket,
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
import {
  classifyMemberFailure,
  DashboardHub,
  HUB_BACKOFF_MIN_MS,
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
const flag = (on: boolean) => vi.stubEnv("ORRERY_INCUBATING", on ? "daemon-dashboard" : "");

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
    hub: { configDir, remotes: () => specs, members: members.map((m) => m.id), dial: link.dial, clock },
  });
  const token = await viewer(hub.credentials, READS);
  /**
   * Move the hub's clock on and wait for the fleet to show what `test` asks. Reading the fleet
   * counts as watching it, so members are due every `HUB_WATCHED_POLL_MS`: a test moves on by
   * that much, so no read's deadline passes before the read has had its turn.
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
    const stale = (await f.tick(HUB_WATCHED_POLL_MS, (m) => m.get("build-box")!.state === "stale")).get("build-box")!;
    expect(stale.reason).toBe("unreachable");
    expect(stale.lastHeardAt).toBe(heard.lastHeardAt);
    expect(stale.overview).toEqual(heard.overview);
  });

  it("re-reads with since and keeps the held packet when the member says unchanged", async () => {
    const f = await fleet([{ id: "build-box", runs: 1 }]);
    const first = (await f.tick(0, (m) => m.get("build-box")!.state === "current")).get("build-box")!;
    const again = (await f.tick(HUB_WATCHED_POLL_MS, (m) => m.get("build-box")!.lastHeardAt !== first.lastHeardAt)).get(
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
    const refused = (await f.tick(HUB_WATCHED_POLL_MS, (m) => m.get("build-box")!.state === "refused")).get(
      "build-box",
    )!;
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
    const changed = (await f.tick(HUB_WATCHED_POLL_MS, (m) => m.get("build-box")!.state === "identity-changed")).get(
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

  it("reads at the watched interval while someone reads the fleet, and goes back to idle after", async () => {
    const { hub, clock, settle } = await single();
    hub.start();
    clock.advance(0);
    await settle();
    hub.watched();
    clock.advance(HUB_WATCHED_POLL_MS);
    await settle();
    expect(hub.reads).toBe(2);
    clock.advance(HUB_WATCHED_POLL_MS);
    await settle();
    expect(hub.reads).toBe(3);
    // Past the watch window, the next wait is the idle one.
    for (let i = 0; i < 6; i++) {
      clock.advance(HUB_WATCHED_POLL_MS);
      await settle();
    }
    const reads = hub.reads;
    clock.advance(HUB_IDLE_POLL_MS - 1);
    await settle();
    expect(hub.reads).toBeLessThanOrEqual(reads + 1);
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
