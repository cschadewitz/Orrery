/**
 * Watches on linked daemons and connection loss (#1900, C4.4; incubating flag `coordinator`).
 *
 * End to end: two real in-process daemons with token authentication, the linked one (`remote`, which
 * holds `run-gate`) reached over a stand-in ssh tunnel that can be made unreachable; and this one, with
 * the coordinator service and a scripted coordinator agent, polling the linked run through
 * `LinkedDaemons.session`. This daemon's own store also holds a `run-gate`, which never fires a watch
 * on the linked one. At the gateway: a stand-in session for an app relay (`link: "relay"`) that ends,
 * a store that changes, and an unreachable daemon. Synthetic credentials only.
 */
import { randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  AgentSpecSchema,
  COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES,
  FakeClock,
  RemoteDaemonSpecSchema,
  type MutationActor,
  type OrreryEventInput,
} from "@orrery/core";
import {
  CoordinatorActionsListResultSchema,
  CoordinatorThreadResultSchema,
  OPERATOR_TOOLS,
  type OperatorDiscovery,
  type OperatorTarget,
} from "@orrery/protocol";
import type { RemoteResult, SshTunnel } from "@orrery/protocol/remote-access";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { SessionSlots } from "@orrery/engine";
import {
  scriptedCoordinatorFactory,
  type ScriptedCoordinatorRecord,
  type ScriptedCoordinatorStep,
} from "@orrery/testing";
import { ControlModel, ReadModel, enrollmentFile, enrollRemote, remoteProfile, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver, type Permission } from "../src/auth/index.js";
import {
  COORDINATOR_FIRST_USE_KEY,
  CoordinatorGateway,
  linkReceipt,
  type CoordinatorLinkedRoutes,
} from "../src/coordinator/gateway.js";
import { LinkedSessionFailure, type LinkedDaemonSession } from "../src/coordinator/linked-daemons.js";
import { watchToolViews } from "../src/coordinator/watches.js";
import { fixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message?: string } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "coordinator"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFixtureKeyFixtureKeyFixtureKeyFixtureKey0";
const LOCAL_WORKSPACE = "0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b";
const PRINCIPAL = `coordinator-${LOCAL_WORKSPACE}`;
const AGENT = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });
const POLL_MS = 25;
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The linked daemon: token authentication, operator reads, `run-gate` in its store; reachable or not. */
async function remote() {
  const f = await fixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const workspaceId = randomUUID();
  const identity = { workspaceId, instanceId: randomUUID() };
  const credentials = new CredentialStore();
  const handle = await startDaemon({
    orreryVersion: "1.2.3",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity,
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
    },
  });
  closers.push(() => handle.close());
  const port = Number(new URL(handle.url).port);
  const state = { port, reachable: true, opened: 0 };
  const ok = (value: unknown): RemoteResult => ({ code: 0, stdout: JSON.stringify(value), serverLines: [] });
  const tunnel = () =>
    ({
      open: async () => {
        state.opened++;
        if (!state.reachable) throw new Error("connection refused");
        return "";
      },
      pinnedKeys: KEY,
      connect: () => connect(state.port, "127.0.0.1"),
      exec: async (argv: readonly string[]): Promise<RemoteResult> => {
        const args = argv.slice(1);
        const after = (flag: string) => args[args.indexOf(flag) + 1];
        if (args[0] === "auth" && args[1] === "issue") {
          const named = args.flatMap((a, i) => (args[i - 1] === "--permission" ? [a as Permission] : []));
          return ok(
            await credentials.issue({
              principal: args[2]!,
              preset: "coordinator",
              permissions: named,
              label: after("--label"),
              ...(args.includes("--expires-at") ? { expiresAt: new Date(after("--expires-at")!) } : {}),
            }),
          );
        }
        if (args[0] === "auth" && args[1] === "list") return ok(credentials.list());
        return { code: 2, stdout: "", serverLines: [] };
      },
      close: async () => undefined,
    }) as unknown as SshTunnel;
  return { identity, state, tunnel, append: (e: OrreryEventInput) => f.stores.events.append(e) };
}

/** This daemon's config dir with `box` pinned and enrolled for the coordinator on `r` by `laptop`. */
async function enrolled(r: Awaited<ReturnType<typeof remote>>) {
  const configDir = await mkdtemp(join(tmpdir(), "orrery-1900-"));
  closers.push(() => rm(configDir, { recursive: true, force: true }));
  const dir = join(configDir, "auth", "remotes");
  mkdirSync(dir, { recursive: true });
  const knownHostsFile = join(dir, "box.known_hosts");
  writeFileSync(knownHostsFile, `127.0.0.1 ${KEY}\n`);
  const spec = RemoteDaemonSpecSchema.parse({
    id: "box",
    name: "Build box",
    destination: "me@127.0.0.1",
    remotePort: 6722,
  });
  await enrollRemote({
    remote: spec,
    profile: remoteProfile(spec),
    knownHostsFile,
    file: enrollmentFile(configDir, "box", "coordinator"),
    purpose: "coordinator",
    workflows: [],
    receiptsDir: join(configDir, ".orrery", "delegations"),
    issue: { principal: PRINCIPAL, enrolledBy: "laptop" },
    tunnel: () => r.tunnel(),
  });
  r.state.opened = 0;
  return { configDir, spec, file: enrollmentFile(configDir, "box", "coordinator") };
}

/**
 * This daemon with the coordinator, a scripted agent, and `box` linked (enrolled by `laptop`). The
 * thread is opened by `as` (default `laptop`); `intruder` holds an owner credential too.
 */
async function setup(
  options: { as?: "laptop" | "intruder"; idleCloseMinutes?: number; opening?: () => Promise<void> } = {},
) {
  const r = await remote();
  const { configDir, spec, file } = await enrolled(r);
  const f = await fixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const people = {
    laptop: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    intruder: (await credentials.issue({ principal: "intruder", preset: "owner" })).token,
  };
  const owner = people[options.as ?? "laptop"];
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-1900-scratch-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const records: ScriptedCoordinatorRecord[] = [];
  const turns: ScriptedCoordinatorStep[][] = [[{ say: "Ready." }]];
  const factory = scriptedCoordinatorFactory({ turns, onOpen: (record) => records.push(record) });
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const clock = new FakeClock(Date.now());
  const journal = new InMemoryCoordinatorJournal({ clock });
  const links = { ids: ["box"] };
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId: LOCAL_WORKSPACE,
    identity: { workspaceId: LOCAL_WORKSPACE, instanceId: randomUUID() },
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    coordinatorSource: {
      service: {
        journal,
        clock,
        config: () => ({
          agent: AGENT.id,
          maxLiveSessions: 1,
          idleCloseMinutes: options.idleCloseMinutes ?? 10,
          approvals: { read: "allow", message: "ask", mutate: "ask", run: "ask" },
        }),
        host: {
          sessionFactory: async (o) => {
            await options.opening?.();
            return factory(o);
          },
          agents: () => registry,
          slots: new SessionSlots(),
          scratchRoot,
        },
        linkedDaemons: {
          configDir,
          config: () => ({ linked: links.ids, remotes: [spec] }),
          workspaceId: async () => LOCAL_WORKSPACE,
          freshMs: 60_000,
          timeoutMs: 2000,
          tunnel: () => r.tunnel(),
        },
        linkedWatchPollMs: POLL_MS,
        updateIntervalMs: 5,
        cancelGraceMs: 200,
      },
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
    },
  });
  closers.push(() => daemon.close());
  const call = async (method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${owner}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const threadId = ((await call("coordinator.threads.open", {})).result as { thread: { id: string } }).thread.id;
  const thread = async () =>
    CoordinatorThreadResultSchema.parse((await call("coordinator.threads.get", { threadId })).result).thread;
  const journaled = async () => (await journal.state(threadId)).thread!;
  const calls = () => records.flatMap((rec) => rec.calls);
  const prompts = () => records.flatMap((rec) => rec.prompts);
  const parsed = (c: { result: { content: { text?: string }[] } }) =>
    JSON.parse(c.result.content[0]!.text!) as Record<string, unknown>;
  /** Play `steps` (then "Done.") for every later prompt. */
  const script = (steps: ScriptedCoordinatorStep[]) => turns.splice(0, turns.length, [...steps, { say: "Done." }]);
  /** One turn the person starts; answers what the agent's calls were told. */
  const turn = async (steps: ScriptedCoordinatorStep[]) => {
    script(steps);
    const before = calls().length;
    const sent = await call("coordinator.send", { threadId, text: "go" });
    expect(sent.ok, JSON.stringify(sent)).toBe(true);
    await vi.waitFor(async () => expect((await thread()).runningTurn).toBeUndefined(), { timeout: 5000 });
    return calls().slice(before).map(parsed);
  };
  const actions = async () =>
    CoordinatorActionsListResultSchema.parse((await call("coordinator.actions.list", { threadId })).result).actions;
  const watchTurns = async () => Object.values((await journaled()).turns).filter((t) => t.cause === "watch");
  /** Wait until `n` watch turns have ended. */
  const woken = async (n: number) =>
    vi.waitFor(
      async () => {
        const ended = (await watchTurns()).filter((t) => t.status !== "running");
        expect(ended.length).toBe(n);
        expect((await journaled()).runningTurn).toBeUndefined();
      },
      { timeout: 5000 },
    );
  const events = async (type: string) => (await journal.read(threadId)).filter((e) => e.type === type);
  /** The owner approves `box` in the thread (a first-use card of `watch_run`), then sets the watch. */
  const armed = async (until: string[] = ["finished"]) => {
    const watch = { call: "watch_run", arguments: { daemon: "box", runId: "run-gate", until } };
    const [asked] = await turn([watch]);
    expect(asked).toMatchObject({ waiting: true });
    const [use] = await actions();
    expect(use).toMatchObject({
      tool: "watch_run",
      daemon: "box",
      status: "proposed",
      args: { daemon: "box", runId: "run-gate", [COORDINATOR_FIRST_USE_KEY]: { target: r.identity } },
    });
    const decided = await call("coordinator.actions.decide", {
      threadId,
      actionId: use!.id,
      decision: "approve",
      argsDigest: use!.argsDigest,
    });
    expect(decided.ok, JSON.stringify(decided)).toBe(true);
    expect((await actions())[0]).toMatchObject({ status: "executed", receipt: linkReceipt("box", r.identity) });
    const [set] = await turn([watch]);
    expect(set).toMatchObject({ daemon: "box", runId: "run-gate", watching: true });
    return set!.watchId as string;
  };
  return {
    r,
    f,
    file,
    links,
    clock,
    journal,
    call,
    threadId,
    thread,
    journaled,
    turn,
    script,
    calls,
    prompts,
    actions,
    watchTurns,
    woken,
    events,
    armed,
    records,
  };
}

const finish = { type: "run.completed", runId: "run-gate", payload: { outcome: "success" } } as const;

describe("watches on a linked daemon (#1900)", () => {
  it("fires once when the linked run finishes, and never for this daemon's run of the same id", async () => {
    const s = await setup();
    const watchId = await s.armed();
    const watch = (await s.journaled()).watches[watchId]!;
    // The record names the daemon and the store its discovery named, so a view can label it.
    expect(watch).toMatchObject({ daemon: "box", target: s.r.identity, status: "active", runId: "run-gate" });
    // This daemon's own run-gate finishing is not the linked run.
    await s.f.stores.events.append(finish);
    await sleep(6 * POLL_MS);
    expect((await s.journaled()).watches[watchId]!.fires).toEqual([]);
    expect(await s.watchTurns()).toEqual([]);

    s.script([{ say: "Woken." }]);
    const before = s.prompts().length;
    await s.r.append(finish);
    await s.woken(1);
    const prompt = s.prompts().slice(before).join("\n");
    expect(prompt).toContain(`Watch ${watchId} on run run-gate on linked daemon box: finished, run.completed`);
    expect(prompt).toContain("Orrery started this turn, not the person");
    const ended = (await s.journaled()).watches[watchId]!;
    expect(ended).toMatchObject({ status: "ended", endReason: "run-finished" });
    expect(ended.fires).toHaveLength(1);
    // The poll stops with the watch.
    const opened = s.r.state.opened;
    await sleep(6 * POLL_MS);
    expect(s.r.state.opened).toBe(opened);
  });

  it("marks a lost connection unreachable once, then fires once when the daemon answers again", async () => {
    const s = await setup();
    const watchId = await s.armed();
    await vi.waitFor(async () => expect(s.r.state.opened).toBeGreaterThan(0));
    s.r.state.reachable = false;
    await vi.waitFor(
      async () => expect((await s.journaled()).watches[watchId]!.link).toMatchObject({ state: "unreachable" }),
      { timeout: 5000 },
    );
    const [note] = await s.events("watch.link");
    // When it was last heard is said, never guessed.
    expect(note!.payload).toMatchObject({ watchId, state: "unreachable", lastHeardAt: expect.any(String) });
    // The run finishes while the daemon is away; nothing fires for being unreachable.
    await s.r.append(finish);
    await sleep(12 * POLL_MS);
    expect(await s.events("watch.link")).toHaveLength(1);
    const away = (await s.journaled()).watches[watchId]!;
    expect(away).toMatchObject({ status: "active", fires: [] });
    expect(await s.watchTurns()).toEqual([]);

    s.script([{ say: "Woken." }]);
    s.r.state.reachable = true;
    await s.woken(1);
    const watch = (await s.journaled()).watches[watchId]!;
    expect(watch).toMatchObject({ status: "ended", endReason: "run-finished", link: { state: "reachable" } });
    expect(watch.fires).toHaveLength(1);
    expect((await s.events("watch.link")).map((e) => (e.payload as { state: string }).state)).toEqual([
      "unreachable",
      "reachable",
    ]);
    expect(await s.events("watch.fired")).toHaveLength(1);
  });

  it("ends a watch unreachable past the bound, never as the run finishing", async () => {
    const s = await setup();
    const watchId = await s.armed();
    s.r.state.reachable = false;
    await vi.waitFor(
      async () => expect((await s.journaled()).watches[watchId]!.link).toMatchObject({ state: "unreachable" }),
      { timeout: 5000 },
    );
    s.clock.advance(COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES * 60_000 + 1000);
    await vi.waitFor(
      async () =>
        expect((await s.journaled()).watches[watchId]).toMatchObject({ status: "ended", endReason: "unreachable" }),
      { timeout: 5000 },
    );
    expect((await s.journaled()).watches[watchId]!.fires).toEqual([]);
    expect(await s.watchTurns()).toEqual([]);
  });

  it("ends the watch, with nothing sent, once the link is another person's", async () => {
    const s = await setup();
    const watchId = await s.armed(["finished", "step-change"]);
    const record = JSON.parse(readFileSync(s.file, "utf8")) as Record<string, unknown>;
    writeFileSync(s.file, JSON.stringify({ ...record, enrolledBy: "intruder" }));
    await s.r.append(finish);
    await vi.waitFor(
      async () =>
        expect((await s.journaled()).watches[watchId]).toMatchObject({ status: "ended", endReason: "authority" }),
      { timeout: 5000 },
    );
    const opened = s.r.state.opened;
    await sleep(6 * POLL_MS);
    expect(s.r.state.opened).toBe(opened);
    expect((await s.journaled()).watches[watchId]!.fires).toEqual([]);
    expect(await s.watchTurns()).toEqual([]);
  });

  it("ends the watch link-changed once the daemon is no longer linked", async () => {
    const s = await setup();
    const watchId = await s.armed();
    s.links.ids = [];
    await s.r.append(finish);
    await vi.waitFor(
      async () =>
        expect((await s.journaled()).watches[watchId]).toMatchObject({ status: "ended", endReason: "link-changed" }),
      { timeout: 5000 },
    );
    expect((await s.journaled()).watches[watchId]!.fires).toEqual([]);
    expect(await s.watchTurns()).toEqual([]);
  });

  it("withholds a fire at dispatch when the link stopped being the owner's while the turn's session opened", async () => {
    const held: { gate?: Promise<void> } = {};
    let release!: () => void;
    let reach!: () => void;
    const reached = new Promise<void>((resolve) => (reach = resolve));
    const s = await setup({
      idleCloseMinutes: 0.002,
      opening: async () => {
        if (!held.gate) return;
        reach();
        await held.gate;
      },
    });
    const watchId = await s.armed();
    // The person's session closes when idle: the watch's turn opens a fresh one.
    await vi.waitFor(() => expect(s.records.every((rec) => rec.closed)).toBe(true), { timeout: 5000 });
    held.gate = new Promise<void>((resolve) => (release = resolve));
    s.script([{ say: "Woken." }]);
    const before = s.prompts().length;
    await s.r.append(finish);
    await reached;
    // The fire was recorded and woke the thread under the link as it stood; it changes before the prompt.
    expect((await s.journaled()).watches[watchId]!.fires).toHaveLength(1);
    const record = JSON.parse(readFileSync(s.file, "utf8")) as Record<string, unknown>;
    writeFileSync(s.file, JSON.stringify({ ...record, enrolledBy: "intruder" }));
    release();
    await vi.waitFor(
      async () => {
        const turns = await s.watchTurns();
        expect(turns).toHaveLength(1);
        expect(turns[0]!.status).not.toBe("running");
      },
      { timeout: 5000 },
    );
    expect(s.prompts().slice(before)).toEqual([]);
    const thread = await s.journaled();
    const [turn] = Object.values(thread.turns).filter((t) => t.cause === "watch");
    expect(turn).toMatchObject({ status: "cancelled", code: "fires-withheld" });
    expect(thread.watches[watchId]!.fires[0]).toMatchObject({ turnId: turn!.id, withheld: "authority" });
  });

  it("refuses a watch through another person's link, with no card and nothing sent", async () => {
    const s = await setup({ as: "intruder" });
    const [answer] = await s.turn([
      { call: "watch_run", arguments: { daemon: "box", runId: "run-gate", until: ["finished"] } },
    ]);
    expect(answer).toMatchObject({ error: { code: "LINK_NOT_OWNED" } });
    expect(await s.actions()).toEqual([]);
    expect(s.r.state.opened).toBe(0);
    expect(Object.keys((await s.journaled()).watches)).toEqual([]);
  });

  it("a turn a watch started asks for no first use and sends nothing to an unapproved daemon", async () => {
    const s = await setup();
    // A watch on this daemon's own run-gate wakes the thread.
    await s.turn([{ call: "watch_run", arguments: { runId: "run-gate", until: ["finished"] } }]);
    s.script([
      { call: "watch_run", arguments: { daemon: "box", runId: "run-gate", until: ["finished"] } },
      { call: "list_runs", arguments: { daemon: "box" } },
    ]);
    const before = s.calls().length;
    await s.f.stores.events.append(finish);
    await s.woken(1);
    const answers = s
      .calls()
      .slice(before)
      .map((c) => JSON.parse(c.result.content[0]!.text) as Record<string, unknown>);
    expect(answers).toEqual([
      expect.objectContaining({ error: expect.objectContaining({ code: "WATCH_TURN" }) }),
      expect.objectContaining({ error: expect.objectContaining({ code: "WATCH_TURN" }) }),
    ]);
    expect(await s.actions()).toEqual([]);
    expect(s.r.state.opened).toBe(0);
  });
});

describe("the gateway's linked watch reads (#1900)", () => {
  const OWNER = { principalId: "laptop", credentialId: "cred" } as unknown as MutationActor;
  const RELAY = "app-0123456789ab";
  const THERE: OperatorTarget = { workspaceId: randomUUID(), instanceId: randomUUID() };
  const EVENTS = OPERATOR_TOOLS.find((t) => t.name === "get_events")!;

  /** A stand-in for the links: `ids` may shrink (a relay that ended), and each session is counted. */
  function stand(options: { ids: string[]; target?: OperatorTarget; fail?: LinkedSessionFailure }) {
    const sessions: string[] = [];
    const linked: CoordinatorLinkedRoutes = {
      ids: () => options.ids,
      enrolledBy: (id) => (options.ids.includes(id) ? "laptop" : undefined),
      session: async (id, owner, use) => {
        sessions.push(id);
        if (options.fail) throw options.fail;
        const session: LinkedDaemonSession = {
          id,
          name: "Laptop app",
          target: options.target ?? THERE,
          methods: [EVENTS.method],
          discovery: { operations: [EVENTS.method] } as unknown as OperatorDiscovery,
          tools: [EVENTS.name],
          call: async () => ({
            target: options.target ?? THERE,
            items: [
              { id: "e1", kind: "run.started", runId: "run-x", seq: 1 },
              { id: "e2", kind: "step.started", runId: "run-x", seq: 2, stepRunId: "s-1" },
            ],
            asOf: new Date().toISOString(),
            revision: "r1",
            truncated: false,
            restartRequired: false,
          }),
        };
        void owner;
        return use(session);
      },
    };
    const gateway = new CoordinatorGateway({
      invoke: async () => {
        throw new Error("a linked watch reads nothing here");
      },
      current: () => true,
      approvals: () => ({ read: "allow" }),
      ownerInForce: () => true,
      watches: () => true,
      grantKey: () => "grant-1",
      linked,
    });
    return { gateway, sessions };
  }

  it("reads an app relay's run like a dialled link's, and ends with the relay", async () => {
    const options = { ids: [RELAY] };
    const { gateway, sessions } = stand(options);
    const approved = { actionId: "act_1", daemon: RELAY, target: THERE };
    const read = await gateway.linkedWatchRead(OWNER, "laptop", RELAY, "run-x", 1, approved);
    expect(read).toEqual({
      ok: true,
      target: THERE,
      events: [{ seq: 2, type: "step.started", stepRunId: "s-1" }],
      lastSeq: 2,
      grant: "grant-1",
    });
    expect(gateway.linkedWatchRefusal(OWNER, RELAY, "laptop", "grant-1")).toBeUndefined();
    // The app closed: the relay is offered no longer.
    options.ids = [];
    expect(await gateway.linkedWatchRead(OWNER, "laptop", RELAY, "run-x", 2, approved)).toMatchObject({
      ok: false,
      state: "ended",
      reason: "relay-ended",
    });
    expect(gateway.linkedWatchRefusal(OWNER, RELAY, "laptop", "grant-1")).toBe("relay-ended");
    expect(sessions).toEqual([RELAY]);
  });

  it("refuses another principal's link and a changed grant before any session", async () => {
    const { gateway, sessions } = stand({ ids: ["box"] });
    const approved = { actionId: "act_1", daemon: "box", target: THERE };
    const intruder = { principalId: "intruder", credentialId: "c2" } as unknown as MutationActor;
    expect(await gateway.linkedWatchRead(intruder, "intruder", "box", "run-x", -1, approved)).toMatchObject({
      state: "ended",
      reason: "authority",
      code: "LINK_NOT_OWNED",
    });
    expect(gateway.linkedWatchRefusal(OWNER, "box", "laptop", "grant-0")).toBe("authority");
    expect(await gateway.linkedWatchRead(OWNER, "laptop", "box", "run-x", -1, undefined)).toMatchObject({
      state: "ended",
      reason: "link-changed",
    });
    expect(sessions).toEqual([]);
  });

  it("ends on a changed store, and waits on an unreachable daemon with when it was last heard", async () => {
    const approved = { actionId: "act_1", daemon: "box", target: THERE };
    const moved = stand({ ids: ["box"], target: { workspaceId: THERE.workspaceId, instanceId: randomUUID() } });
    expect(await moved.gateway.linkedWatchRead(OWNER, "laptop", "box", "run-x", -1, approved)).toMatchObject({
      state: "ended",
      reason: "link-changed",
      code: "TARGET_CHANGED",
    });
    const heard = new Date(Date.now() - 60_000).toISOString();
    const away = stand({ ids: ["box"], fail: new LinkedSessionFailure("unreachable", "lost", false, heard) });
    expect(await away.gateway.linkedWatchRead(OWNER, "laptop", "box", "run-x", -1, approved)).toEqual({
      ok: false,
      state: "unreachable",
      code: "LINKED_DAEMON_UNREACHABLE",
      lastHeardAt: heard,
    });
    // A refusal on the connection (its credential revoked there, say) is the link changing, not a pause.
    const refused = stand({ ids: ["box"], fail: new LinkedSessionFailure("refused", "no", false) });
    expect(await refused.gateway.linkedWatchRead(OWNER, "laptop", "box", "run-x", -1, approved)).toMatchObject({
      state: "ended",
      reason: "link-changed",
    });
  });

  it("offers watch_run a daemon only with linked daemons, and keeps it off the public tools", () => {
    const shape = (routed: boolean) =>
      JSON.stringify(watchToolViews(routed).find((t) => t.name === "watch_run")!.inputSchema);
    expect(shape(true)).toContain('"daemon"');
    expect(shape(false)).not.toContain('"daemon"');
    expect(OPERATOR_TOOLS.some((t) => t.name === "watch_run" || t.name === "notify_user")).toBe(false);
  });
});
