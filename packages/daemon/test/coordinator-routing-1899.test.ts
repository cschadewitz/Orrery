/**
 * Routing the coordinator's tools to linked daemons (#1899, C4.3; incubating flag `coordinator`):
 * the `daemon` parameter, first-use approval of a linked daemon in a thread, `daemon: "all"` on the
 * two list reads, and changes on a linked daemon through this daemon's action gate.
 *
 * End to end: two real in-process daemons with token authentication, the linked one (`remote`, which
 * holds a run) reached over a stand-in ssh tunnel whose stream is a loopback socket to it, or to a
 * proxy in front of it that changes what it answers; and this one, with the coordinator service and a
 * scripted coordinator agent. At the gateway: a stand-in session for the outcomes of a routed change
 * a read-only coordinator credential cannot reach yet (lost connection, changed store, refusal).
 * Synthetic credentials only.
 */
import { randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { AgentSpecSchema, RemoteDaemonSpecSchema, type CoordinatorVia, type MutationActor } from "@orrery/core";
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
  actionCall,
  CoordinatorGateway,
  linkReceipt,
  parseLinkReceipt,
  COORDINATOR_FIRST_USE_KEY,
  type CoordinatorLinkedRoutes,
} from "../src/coordinator/gateway.js";
import { LinkedDaemons, LinkedSessionFailure, type LinkedDaemonSession } from "../src/coordinator/linked-daemons.js";
import { RemoteFault, RemoteUnreachable } from "../src/delegation/remote-client.js";
import { fixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message?: string } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "coordinator-remote");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFixtureKeyFixtureKeyFixtureKeyFixtureKey0";
const LOCAL_WORKSPACE = "0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b";
const PRINCIPAL = `coordinator-${LOCAL_WORKSPACE}`;
const AGENT = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });

/** The linked daemon: token authentication, operator reads, and a run (`run-gate`) in its store. */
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
  const cancelled = async () => (await f.stores.events.read("run-gate")).filter((e) => e.type === "run.cancelled");
  return { url: handle.url, port, identity, state, tunnel, cancelled };
}

/** A proxy in front of `target` that rewrites what it answers to `method`, and what it is asked. */
async function proxy(
  target: string,
  rewrite: (method: string, result: Record<string, unknown>) => unknown,
  request: (body: string) => string = (body) => body,
) {
  const server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => chunks.push(c));
    req.on("end", () => {
      const body = Buffer.concat(chunks).toString("utf8");
      const { method } = JSON.parse(body) as { method: string };
      void fetch(`${target}/rpc`, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: req.headers.authorization ?? "" },
        body: request(body),
      })
        .then((r) => r.json() as Promise<Answer>)
        .then((answer) => {
          const out = answer.ok ? { ...answer, result: rewrite(method, answer.result!) } : answer;
          const text = JSON.stringify(out);
          res.writeHead(200, { "content-type": "application/json", "content-length": Buffer.byteLength(text) });
          res.end(text);
        });
    });
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  closers.push(() => new Promise<void>((r) => server.close(() => r())));
  return (server.address() as { port: number }).port;
}

/**
 * This daemon's config dir with `box` pinned and enrolled for the coordinator on `r`, by `enrolledBy`
 * (default `laptop`; `null`: a record from before #1899, which names nobody).
 */
async function enrolled(r: Awaited<ReturnType<typeof remote>>, enrolledBy: string | null = "laptop") {
  const configDir = await mkdtemp(join(tmpdir(), "orrery-1899-"));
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
    issue: { principal: PRINCIPAL, ...(enrolledBy === null ? {} : { enrolledBy }) },
    tunnel: () => r.tunnel(),
  });
  // Enrollment's own connections are not the routing's.
  r.state.opened = 0;
  return { configDir, spec, file: enrollmentFile(configDir, "box", "coordinator") };
}

/**
 * This daemon, with the coordinator, a scripted agent playing `turns`, and `box` linked. Two people
 * hold owner credentials here, `laptop` and `intruder`; the thread is opened by `as` (default
 * `laptop`), and the link enrolled by `enrolledBy` (as `enrolled`).
 */
async function coordinator(
  r: Awaited<ReturnType<typeof remote>>,
  turns: ScriptedCoordinatorStep[][],
  options: { as?: "laptop" | "intruder"; enrolledBy?: string | null } = {},
) {
  const { configDir, spec, file } = await enrolled(r, options.enrolledBy === undefined ? "laptop" : options.enrolledBy);
  const f = await fixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const people = {
    laptop: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    intruder: (await credentials.issue({ principal: "intruder", preset: "owner" })).token,
  };
  const owner = people[options.as ?? "laptop"];
  const workspaceId = LOCAL_WORKSPACE;
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-1899-scratch-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const records: ScriptedCoordinatorRecord[] = [];
  const factory = scriptedCoordinatorFactory({ turns, onOpen: (record) => records.push(record) });
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const journal = new InMemoryCoordinatorJournal();
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity: { workspaceId, instanceId: randomUUID() },
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    coordinatorSource: {
      service: {
        journal,
        config: () => ({
          agent: AGENT.id,
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
          approvals: { read: "allow", message: "ask", mutate: "ask", run: "ask" },
        }),
        host: { sessionFactory: factory, agents: () => registry, slots: new SessionSlots(), scratchRoot },
        linkedDaemons: {
          configDir,
          config: () => ({ linked: ["box"], remotes: [spec] }),
          workspaceId: async () => LOCAL_WORKSPACE,
          freshMs: 60_000,
          timeoutMs: 2000,
          tunnel: () => r.tunnel(),
        },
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
  const thread = async () =>
    CoordinatorThreadResultSchema.parse((await call("coordinator.threads.get", { threadId })).result).thread;
  const threadId = ((await call("coordinator.threads.open", {})).result as { thread: { id: string } }).thread.id;
  const turn = async (text: string) => {
    expect((await call("coordinator.send", { threadId, text })).ok).toBe(true);
    await vi.waitFor(async () => expect((await thread()).runningTurn).toBeUndefined(), { timeout: 5000 });
  };
  const actions = async () =>
    CoordinatorActionsListResultSchema.parse((await call("coordinator.actions.list", { threadId })).result).actions;
  const approve = async (actionId: string, argsDigest: string) =>
    call("coordinator.actions.decide", { threadId, actionId, decision: "approve", argsDigest });
  /** What the agent's `n`th tool call was answered, parsed. */
  const answer = (n: number) => JSON.parse(records[0]!.calls[n]!.result.content[0]!.text) as Record<string, unknown>;
  return { call, thread, threadId, turn, actions, approve, answer, records, journal, file };
}

const listRuns = (daemon: string): ScriptedCoordinatorStep => ({ call: "list_runs", arguments: { daemon } });

describe("routing over the daemon (#1899)", () => {
  it("asks the person once for a linked daemon, then reads its rows there, labelled", async () => {
    const r = await remote();
    const s = await coordinator(r, [[listRuns("box")], [listRuns("box")], [{ say: "ok" }]]);
    const tools = (await s.call("coordinator.tools.list", { threadId: s.threadId })).result as {
      tools: { name: string; inputSchema: { properties?: Record<string, { description?: string }> } }[];
    };
    const byName = (n: string) => tools.tools.find((t) => t.name === n)!;
    expect(byName("list_runs").inputSchema.properties?.daemon?.description).toContain('"all"');
    expect(byName("list_steps").inputSchema.properties?.daemon?.description).not.toContain('"all"');
    // `list_daemons` lists them all; it is never routed.
    expect(byName("list_daemons").inputSchema.properties ?? {}).not.toHaveProperty("daemon");

    await s.turn("what runs on the build box?");
    expect(s.answer(0)).toMatchObject({ waiting: true });
    const [use] = await s.actions();
    expect(use).toMatchObject({
      tool: "list_runs",
      effect: "mutate",
      daemon: "box",
      status: "proposed",
      // The card shows the call it was asked for, and the store that daemon's own discovery named.
      args: { daemon: "box", [COORDINATOR_FIRST_USE_KEY]: { target: r.identity } },
    });
    const opened = r.state.opened;
    expect((await s.approve(use!.id, use!.argsDigest)).ok).toBe(true);
    const [executed] = await s.actions();
    expect(executed).toMatchObject({ status: "executed", outcome: "ok", receipt: linkReceipt("box", r.identity) });
    // The approval's call checked the daemon on a connection of its own.
    expect(r.state.opened).toBe(opened + 1);

    await s.turn("and now?");
    // The agent hears that it may use the daemon now.
    expect(s.records[0]!.prompts[1]).toContain("may now use linked daemon box");
    const read = s.answer(1) as {
      daemon: string;
      name: string;
      result: { target: OperatorTarget; items: { runId?: string }[] };
    };
    expect(read).toMatchObject({ daemon: "box", name: "Build box", result: { target: r.identity } });
    expect(read.result.items.map((i) => i.runId)).toContain("run-gate");
    // A routed read never answers from the list's probe cache: one connection per call.
    expect(r.state.opened).toBe(opened + 2);
  });

  it("fans out one group per daemon, each with its freshness; unreachable is not empty", async () => {
    const r = await remote();
    const s = await coordinator(r, [
      [listRuns("all")],
      [listRuns("box")],
      [listRuns("all")],
      [listRuns("all")],
      [{ say: "ok" }],
    ]);
    // No approval in the thread yet: nothing at all is sent to box, and its group says why.
    await s.turn("everything running?");
    expect(r.state.opened).toBe(0);
    const before = s.answer(0) as { daemons: { daemon: string; status: string; result?: unknown; message?: string }[] };
    expect(before.daemons.map((g) => [g.daemon, g.status])).toEqual([
      ["here", "ok"],
      ["box", "not-approved"],
    ]);
    expect(before.daemons[1]).not.toHaveProperty("result");
    expect(before.daemons[1]!.message).toContain("not empty");

    await s.turn("look at box");
    const [use] = await s.actions();
    await s.approve(use!.id, use!.argsDigest);

    await s.turn("everything running now?");
    const all = s.answer(2) as {
      daemons: {
        daemon: string;
        status: string;
        checkedAt: string;
        result?: { target: OperatorTarget; items: unknown[] };
      }[];
    };
    expect(all.daemons.map((g) => [g.daemon, g.status])).toEqual([
      ["here", "ok"],
      ["box", "ok"],
    ]);
    expect(all.daemons[1]!.result!.target).toEqual(r.identity);
    expect(all.daemons[1]!.result!.items.length).toBeGreaterThan(0);
    for (const g of all.daemons) expect(Date.parse(g.checkedAt)).not.toBeNaN();

    // Unreachable: when it was last heard, no rows, and never counted as empty.
    r.state.reachable = false;
    await s.turn("and now?");
    const lost = s.answer(3) as {
      daemons: { daemon: string; status: string; code?: string; message?: string; result?: unknown }[];
    };
    expect(lost.daemons[0]).toMatchObject({ daemon: "here", status: "ok" });
    expect(lost.daemons[1]).toMatchObject({ daemon: "box", status: "unreachable", code: "LINKED_DAEMON_UNREACHABLE" });
    expect(lost.daemons[1]).not.toHaveProperty("result");
    expect(lost.daemons[1]!.message).toMatch(/last heard at \d{4}-/);
    expect(lost.daemons[1]!.message).toContain("not empty");
  });

  it("asks again in the same thread when the linked daemon serves another store than the approved one (#2255)", async () => {
    const r = await remote();
    const s = await coordinator(r, [
      [listRuns("box")],
      [listRuns("box"), listRuns("all")],
      [listRuns("box")],
      [{ say: "ok" }],
    ]);
    await s.turn("box?");
    const [use] = await s.actions();
    await s.approve(use!.id, use!.argsDigest);
    // Same workspace, same enrollment and credential, another instance: a changed store.
    const other = randomUUID();
    // The daemon behind the proxy still knows itself by the old one, so requests name that again.
    const renamed = (result: Record<string, unknown>) => ({
      ...result,
      target: { ...(result.target as object), instanceId: other },
    });
    r.state.port = await proxy(
      r.url,
      (method, result) => (["operator.discover", "operator.page"].includes(method) ? renamed(result) : result),
      (body) => body.replaceAll(other, r.identity.instanceId),
    );
    await s.turn("box again?");
    // The old approval reads nothing there: a new card names the store it serves now and the old one.
    expect(s.answer(1)).toMatchObject({ waiting: true });
    const again = (await s.actions()).find((a) => a.id !== use!.id)!;
    expect(again).toMatchObject({
      tool: "list_runs",
      daemon: "box",
      status: "proposed",
      args: {
        daemon: "box",
        [COORDINATOR_FIRST_USE_KEY]: { target: { ...r.identity, instanceId: other }, replaces: r.identity },
      },
    });
    // Until it is approved, a fan-out shows none of its rows either.
    const all = s.answer(2) as { daemons: { daemon: string; status: string }[] };
    expect(all.daemons.find((g) => g.daemon === "box")).toMatchObject({ status: "not-approved" });
    expect((await s.approve(again.id, again.argsDigest)).ok).toBe(true);
    await s.turn("and now?");
    const read = s.answer(3) as { result: { target: OperatorTarget } };
    expect(read.result.target).toEqual({ ...r.identity, instanceId: other });
    expect(await s.actions()).toHaveLength(2);
  });

  it("does not propose a change on a linked daemon whose coordinator credential is read-only", async () => {
    const r = await remote();
    const cancel: ScriptedCoordinatorStep = {
      call: "cancel_run",
      arguments: { daemon: "box", runId: "run-gate", reason: "stale" },
    };
    const s = await coordinator(r, [[listRuns("box")], [cancel], [{ say: "ok" }]]);
    await s.turn("box?");
    const [use] = await s.actions();
    await s.approve(use!.id, use!.argsDigest);
    await s.turn("cancel run-gate on box");
    const refused = s.answer(1) as { error: { code: string; message: string } };
    expect(refused.error).toMatchObject({ code: "AUTH_FORBIDDEN" });
    expect(refused.error.message).toContain("read-only there");
    expect(await s.actions()).toHaveLength(1);
    expect(await r.cancelled()).toEqual([]);
  });

  it("never routes an answer, nor to a daemon it does not link", async () => {
    const r = await remote();
    const s = await coordinator(r, [
      [
        {
          call: "respond_to_approval",
          arguments: { daemon: "box", runId: "run-gate", inputId: "in_1", answer: "yes" },
        },
        { call: "list_runs", arguments: { daemon: "elsewhere" } },
        { call: "list_runs", arguments: { daemon: 7 } },
        { call: "list_steps", arguments: { daemon: "all" } },
        { call: "list_runs", arguments: { daemon: "all", cursor: "c1" } },
      ],
      [{ say: "ok" }],
    ]);
    await s.turn("try things");
    const codes = [0, 1, 2, 3, 4].map((n) => (s.answer(n) as { error: { code: string } }).error.code);
    expect(codes).toEqual([
      "NOT_SUPPORTED",
      "NOT_SUPPORTED",
      "PROTOCOL_MESSAGE",
      "PROTOCOL_MESSAGE",
      "PROTOCOL_MESSAGE",
    ]);
    expect(await s.actions()).toEqual([]);
    expect(r.state.opened).toBe(0);
  });

  it('treats daemon "here" as this daemon', async () => {
    const r = await remote();
    const s = await coordinator(r, [[listRuns("here")], [{ say: "ok" }]]);
    await s.turn("here?");
    const page = s.answer(0) as { target: OperatorTarget; items: unknown[] };
    expect(page.target.workspaceId).toBe(LOCAL_WORKSPACE);
    expect(r.state.opened).toBe(0);
  });
});

describe("a link belongs to the person who enrolled it (#1899, ADR 0014)", () => {
  it("gives another person's thread no read, fan-out, card or list of the link, and sends nothing", async () => {
    const r = await remote();
    const cancel: ScriptedCoordinatorStep = {
      call: "cancel_run",
      arguments: { daemon: "box", runId: "run-gate", reason: "stale" },
    };
    // `laptop` enrolled box; `intruder`, who holds an owner credential here too, opens the thread.
    const s = await coordinator(r, [[listRuns("box"), listRuns("all"), cancel], [{ say: "ok" }]], {
      as: "intruder",
    });
    await s.turn("what runs on the build box?");
    expect(s.answer(0)).toMatchObject({ error: { code: "LINK_NOT_OWNED" } });
    const all = s.answer(1) as { daemons: { daemon: string; status: string; code?: string; result?: unknown }[] };
    expect(all.daemons.map((g) => [g.daemon, g.status, g.code])).toEqual([
      ["here", "ok", undefined],
      ["box", "refused", "LINK_NOT_OWNED"],
    ]);
    expect(all.daemons[1]).not.toHaveProperty("result");
    expect(s.answer(2)).toMatchObject({ error: { code: "LINK_NOT_OWNED" } });
    // No card was proposed, so there is nothing to approve.
    expect(await s.actions()).toEqual([]);
    // The app's list of linked daemons shows them the link as not theirs, with nothing it said.
    const listed = (await s.call("coordinator.daemons.list")).result as {
      daemons: { id: string; reachable: boolean; target?: unknown; problem?: { reason: string } }[];
    };
    expect(listed.daemons[1]).toMatchObject({ id: "box", reachable: false, problem: { reason: "not-enrolled" } });
    expect(listed.daemons[1]).not.toHaveProperty("target");
    expect(r.state.opened).toBe(0);
    expect(await r.cancelled()).toEqual([]);
  });

  it("fails closed for a link enrolled before owners were recorded, even for the person who enrolled it", async () => {
    const r = await remote();
    const s = await coordinator(r, [[listRuns("box"), listRuns("all")], [{ say: "ok" }]], { enrolledBy: null });
    await s.turn("box?");
    expect(s.answer(0)).toMatchObject({ error: { code: "LINK_OWNER_UNVERIFIED" } });
    expect((s.answer(0) as { error: { message: string } }).error.message).toContain("remote enroll box --coordinator");
    const all = s.answer(1) as { daemons: { daemon: string; status: string; code?: string }[] };
    expect(all.daemons[1]).toMatchObject({ daemon: "box", status: "refused", code: "LINK_OWNER_UNVERIFIED" });
    expect(await s.actions()).toEqual([]);
    expect(r.state.opened).toBe(0);
  });

  it("stops a thread's approved link once someone else enrolls it", async () => {
    const r = await remote();
    const s = await coordinator(r, [
      [listRuns("box")],
      [listRuns("box")],
      [listRuns("box"), listRuns("all")],
      [{ say: "ok" }],
    ]);
    // The positive case: the owner asks, approves, and reads.
    await s.turn("box?");
    const [use] = await s.actions();
    expect((await s.approve(use!.id, use!.argsDigest)).ok).toBe(true);
    await s.turn("box again?");
    expect((s.answer(1) as { daemon?: string }).daemon).toBe("box");
    const opened = r.state.opened;
    // Then the link is enrolled again by another person (here: its record names them now).
    const record = JSON.parse(readFileSync(s.file, "utf8")) as Record<string, unknown>;
    writeFileSync(s.file, JSON.stringify({ ...record, enrolledBy: "intruder" }));
    await s.turn("and now?");
    expect(s.answer(2)).toMatchObject({ error: { code: "LINK_NOT_OWNED" } });
    const all = s.answer(3) as { daemons: { daemon: string; status: string; code?: string; result?: unknown }[] };
    expect(all.daemons[1]).toMatchObject({ daemon: "box", status: "refused", code: "LINK_NOT_OWNED" });
    expect(all.daemons[1]).not.toHaveProperty("result");
    expect(r.state.opened).toBe(opened);
  });

  it("refuses to approve a first-use card once the link is no longer the owner's", async () => {
    const r = await remote();
    const s = await coordinator(r, [[listRuns("box")], [{ say: "ok" }]]);
    await s.turn("box?");
    const [use] = await s.actions();
    expect(use).toMatchObject({ status: "proposed", daemon: "box" });
    const record = JSON.parse(readFileSync(s.file, "utf8")) as Record<string, unknown>;
    writeFileSync(s.file, JSON.stringify({ ...record, enrolledBy: "intruder" }));
    const opened = r.state.opened;
    const decided = await s.approve(use!.id, use!.argsDigest);
    expect(decided.ok).toBe(false);
    expect(decided.error?.code).toBe("AUTH_FORBIDDEN");
    expect((await s.actions())[0]).toMatchObject({ status: "proposed" });
    // Nor once the record names nobody.
    const { enrolledBy: _owner, ...legacy } = record;
    writeFileSync(s.file, JSON.stringify(legacy));
    expect((await s.approve(use!.id, use!.argsDigest)).ok).toBe(false);
    expect(r.state.opened).toBe(opened);
  });
});

describe("LinkedDaemons.session (#1899)", () => {
  async function links(r: Awaited<ReturnType<typeof remote>>, options: { afterOpen?: () => void } = {}) {
    const { configDir, spec } = await enrolled(r);
    const state = { linked: ["box"] };
    const l = new LinkedDaemons({
      configDir,
      config: () => ({ linked: state.linked, remotes: [spec] }),
      workspaceId: async () => LOCAL_WORKSPACE,
      freshMs: 60_000,
      timeoutMs: 2000,
      tunnel: () => {
        const tunnel = r.tunnel();
        const open = tunnel.open.bind(tunnel);
        return Object.assign(tunnel, {
          open: async () => {
            const opened = await open();
            options.afterOpen?.();
            return opened;
          },
        });
      },
    });
    return { l, state };
  }

  it("verifies on a connection of its own every time, never from a fresh probe", async () => {
    const r = await remote();
    const { l } = await links(r);
    expect((await l.list("laptop"))[0]!.reachable).toBe(true);
    expect(r.state.opened).toBe(1);
    const target = await l.session("box", "laptop", async (s) => s.target);
    expect(target).toEqual(r.identity);
    await l.session("box", "laptop", async (s) => s.target);
    expect(r.state.opened).toBe(3);
  });

  it("sends nothing when the binding changes once the connection is open", async () => {
    const r = await remote();
    const box: { state?: { linked: string[] } } = {};
    const { l, state } = await links(r, { afterOpen: () => (box.state!.linked = []) });
    box.state = state;
    const used = vi.fn();
    const error = await l.session("box", "laptop", used).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(LinkedSessionFailure);
    expect((error as LinkedSessionFailure).sent).toBe(false);
    expect(used).not.toHaveBeenCalled();
  });

  it("refuses before the call when the binding changes inside the session, and says nothing was sent", async () => {
    const r = await remote();
    const { l, state } = await links(r);
    const error = await l
      .session("box", "laptop", async (s) => {
        state.linked = [];
        return s.call("operator.page", { target: s.target, collection: "runs" });
      })
      .catch((e: unknown) => e);
    expect(error).toMatchObject({ sent: false });
  });

  it("says a call was sent when the connection is lost under it", async () => {
    const r = await remote();
    const { l } = await links(r);
    const error = await l
      .session("box", "laptop", async (s) => {
        await s.call("operator.page", { target: s.target, collection: "runs" });
        r.state.reachable = false;
        // The verified connection is gone: a further call on it is never redialled.
        throw new RemoteUnreachable("operator.page", new Error("lost"));
      })
      .catch((e: unknown) => e);
    expect(error).toBeInstanceOf(RemoteUnreachable);
  });

  it("fails closed for an id that is not linked, sending nothing", async () => {
    const r = await remote();
    const { l } = await links(r);
    const error = await l.session("nope", "laptop", async () => 1).catch((e: unknown) => e);
    expect(error).toMatchObject({ reason: "not-configured", sent: false });
    expect(r.state.opened).toBe(0);
  });
});

describe("the gateway's routed changes (#1899)", () => {
  const OWNER = { principalId: "laptop", credentialId: "cred" } as unknown as MutationActor;
  const HERE_TARGET = { workspaceId: LOCAL_WORKSPACE, instanceId: randomUUID() };
  const THERE: OperatorTarget = { workspaceId: randomUUID(), instanceId: randomUUID() };
  const VIA: CoordinatorVia = { coordinator: "thr_1", action: "act_1" };
  const CANCEL = OPERATOR_TOOLS.find((t) => t.name === "cancel_run")!;

  /** A stand-in linked daemon that lets the coordinator credential cancel, unless told otherwise. */
  function stand(options: {
    target?: OperatorTarget;
    permits?: boolean;
    call?: (method: string, params: unknown) => Promise<unknown>;
    fail?: LinkedSessionFailure;
    /** Who enrolled the link (#1899): `laptop` unless told otherwise; `null` for nobody. */
    enrolledBy?: string | null;
  }) {
    const calls: { method: string; params: unknown }[] = [];
    const sessions: string[] = [];
    const linked: CoordinatorLinkedRoutes = {
      ids: () => ["box"],
      enrolledBy: () => (options.enrolledBy === null ? undefined : (options.enrolledBy ?? "laptop")),
      session: async (id, owner, use) => {
        sessions.push(owner);
        if (options.fail) throw options.fail;
        const session: LinkedDaemonSession = {
          id,
          name: "Build box",
          target: options.target ?? THERE,
          methods: ["operator.cancel", "operator.page"],
          discovery: {
            operations: options.permits === false ? ["operator.page"] : ["operator.page", CANCEL.method],
          } as unknown as OperatorDiscovery,
          tools: ["list_runs"],
          call: async (method, params) => {
            calls.push({ method, params });
            return options.call ? options.call(method, params) : { runId: "run-gate", asOf: new Date().toISOString() };
          },
        };
        return use(session);
      },
    };
    const gateway = new CoordinatorGateway({
      invoke: async (_actor, method) => {
        if (method === "operator.discover")
          return {
            target: HERE_TARGET,
            principalId: "laptop",
            operations: ["operator.discover", "operator.page", CANCEL.method],
            collections: ["runs"],
            scope: { permissions: [], workflows: "*", runs: "all" },
            asOf: new Date().toISOString(),
            orreryVersion: "test",
          };
        if (method === "operator.page") return page(HERE_TARGET);
        throw new Error(`unexpected ${method}`);
      },
      approvals: () => ({ read: "allow", message: "ask", mutate: "ask", run: "ask" }),
      mayAct: () => true,
      execute: async () => {
        throw new Error("a routed change is never made on this daemon");
      },
      linked,
    });
    return { gateway, calls, sessions };
  }

  /** An empty page of runs in `target`, as `list_runs` answers. */
  const page = (target: OperatorTarget) => ({
    target,
    items: [],
    asOf: new Date().toISOString(),
    revision: "r1",
    truncated: false,
    restartRequired: false,
  });

  const scope = (target: OperatorTarget = THERE, owner = "laptop") => ({
    threadId: "thr_1",
    owner,
    draftGrant: () => undefined,
    daemonGrant: (daemon: string) => ({ actionId: "act_0", daemon, target }),
  });
  const ARGS = { daemon: "box", runId: "run-gate", reason: "stale" };
  const STORED = { ...ARGS, target: THERE };

  it("gates a change with the daemon and the store its discovery named; the action's call is the agent's", async () => {
    const { gateway, calls } = stand({});
    const gated = await gateway.call(OWNER, "cancel_run", ARGS, scope());
    expect(gated).toMatchObject({ outcome: "gated", tool: "cancel_run", daemon: "box", args: STORED });
    expect(calls).toEqual([]);
    expect(actionCall({ tool: "cancel_run", args: STORED })).toEqual({ tool: "cancel_run", args: ARGS });
  });

  it("asks for first use when the thread has no approval of the daemon, naming its store", async () => {
    const { gateway } = stand({});
    const gated = await gateway.call(
      OWNER,
      "list_runs",
      { daemon: "box" },
      { threadId: "thr_1", owner: "laptop", draftGrant: () => undefined },
    );
    expect(gated).toMatchObject({
      outcome: "gated",
      tool: "list_runs",
      daemon: "box",
      effect: "mutate",
      args: { daemon: "box", [COORDINATOR_FIRST_USE_KEY]: { target: THERE } },
    });
    expect(actionCall({ tool: "list_runs", args: (gated as { args: Record<string, unknown> }).args })).toEqual({
      tool: "list_runs",
      args: { daemon: "box" },
    });
    expect(gateway.mayDecide(OWNER, "list_runs", (gated as { args: Record<string, unknown> }).args)).toBe(true);
    // Without the first-use key, a read is never an action to decide.
    expect(gateway.mayDecide(OWNER, "list_runs", { daemon: "box" })).toBe(false);
  });

  it("in a turn a watch started (#1895), reads only an approved daemon and proposes nothing there", async () => {
    // No first-use card, and no connection opened to name the store.
    const unapproved = stand({});
    const firstUse = await unapproved.gateway.call(
      OWNER,
      "list_runs",
      { daemon: "box" },
      { threadId: "thr_1", owner: "laptop", draftGrant: () => undefined, watchTurn: true },
    );
    expect(firstUse).toMatchObject({ outcome: "denied", code: "WATCH_TURN" });
    expect(unapproved.sessions).toEqual([]);
    // No routed change, even on an approved daemon, and nothing sent.
    const approved = stand({ call: async (method) => (method === "operator.page" ? page(THERE) : undefined) });
    const change = await approved.gateway.call(OWNER, "cancel_run", ARGS, { ...scope(), watchTurn: true });
    expect(change).toMatchObject({ outcome: "denied", code: "WATCH_TURN" });
    expect(approved.sessions).toEqual([]);
    // Another person's link is still refused for what it is, before anything else.
    const other = stand({ enrolledBy: "someone-else" });
    expect(
      await other.gateway.call(OWNER, "list_runs", { daemon: "box" }, { ...scope(), watchTurn: true }),
    ).toMatchObject({ outcome: "denied", code: "LINK_NOT_OWNED" });
    expect(other.sessions).toEqual([]);
    // A read of a daemon the thread approved is made, labelled, as in a person's turn.
    const read = await approved.gateway.call(OWNER, "list_runs", { daemon: "box" }, { ...scope(), watchTurn: true });
    expect(read).toMatchObject({ outcome: "ok", result: { daemon: "box" } });
    expect(approved.calls.map((c) => c.method)).toEqual(["operator.page"]);
    // Approved as another store than it serves now (#2255): no card in a watch's turn, nothing asked.
    const moved = stand({});
    const before = { ...THERE, instanceId: randomUUID() };
    const changed = await moved.gateway.call(
      OWNER,
      "list_runs",
      { daemon: "box" },
      { ...scope(before), watchTurn: true },
    );
    expect(changed).toMatchObject({ outcome: "denied", code: "TARGET_CHANGED" });
    expect(moved.calls).toEqual([]);
  });

  it("asks again only where the person can be asked, never making the call on the old approval (#2255)", async () => {
    const before = { ...THERE, instanceId: randomUUID() };
    const { gateway, calls } = stand({});
    for (const [name, args] of [
      ["list_runs", { daemon: "box" }],
      ["cancel_run", ARGS],
    ] as const)
      expect(await gateway.call(OWNER, name, args, scope(before)), name).toMatchObject({
        outcome: "gated",
        effect: "mutate",
        args: { ...args, [COORDINATOR_FIRST_USE_KEY]: { target: THERE, replaces: before } },
      });
    expect(calls).toEqual([]);
  });

  it("makes an approved change there once, with the approved target, on a fresh connection", async () => {
    const { gateway, calls } = stand({});
    const answer = await gateway.execute(OWNER, "cancel_run", STORED, VIA, () => true);
    expect(answer).toMatchObject({ outcome: "ok", made: true, receipt: "run-gate" });
    expect(calls).toEqual([
      { method: "operator.cancel", params: { runId: "run-gate", reason: "stale", target: THERE } },
    ]);
  });

  it("refuses, with nothing sent, when the daemon now serves another store", async () => {
    const { gateway, calls } = stand({ target: { ...THERE, instanceId: randomUUID() } });
    const answer = await gateway.execute(OWNER, "cancel_run", STORED, VIA, () => true);
    expect(answer).toMatchObject({ outcome: "failed", made: false, code: "TARGET_CHANGED" });
    expect(calls).toEqual([]);
  });

  it("refuses, with nothing sent, when the credential there may no longer make it, or the approval lapsed", async () => {
    const denied = stand({ permits: false });
    expect(await denied.gateway.execute(OWNER, "cancel_run", STORED, VIA, () => true)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "AUTH_FORBIDDEN",
    });
    const lapsed = stand({});
    expect(await lapsed.gateway.execute(OWNER, "cancel_run", STORED, VIA, () => false)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "lapsed",
    });
    expect([...denied.calls, ...lapsed.calls]).toEqual([]);
  });

  it("records unknown, never failed, when the call was sent and its answer lost", async () => {
    const lost = stand({
      call: async (method) => {
        throw new RemoteUnreachable(method, new Error("reset"));
      },
    });
    expect(await lost.gateway.execute(OWNER, "cancel_run", STORED, VIA, () => true)).toMatchObject({
      outcome: "unknown",
      made: true,
      code: "connection-lost",
    });
    const after = stand({ fail: new LinkedSessionFailure("unreachable", "lost", true) });
    expect(await after.gateway.execute(OWNER, "cancel_run", STORED, VIA, () => true)).toMatchObject({
      outcome: "unknown",
      made: true,
    });
    const malformed = stand({ call: async () => ({ nonsense: true }) });
    expect(await malformed.gateway.execute(OWNER, "cancel_run", STORED, VIA, () => true)).toMatchObject({
      outcome: "unknown",
      code: "receipt-malformed",
    });
  });

  it("fails closed, nothing attempted, when the daemon cannot be reached before the call", async () => {
    const { gateway } = stand({ fail: new LinkedSessionFailure("unreachable", "ssh failed", false) });
    expect(await gateway.execute(OWNER, "cancel_run", STORED, VIA, () => true)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "LINKED_DAEMON_UNREACHABLE",
    });
  });

  it("reports the daemon's own guard refusing the call as refused before it ran", async () => {
    const { gateway } = stand({
      call: async (method) => {
        throw new RemoteFault(method, { code: "AUTH_FORBIDDEN", message: "no" });
      },
    });
    expect(await gateway.execute(OWNER, "cancel_run", STORED, VIA, () => true)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "AUTH_FORBIDDEN",
    });
  });

  it("makes an approved first use only when the daemon still names the approved store", async () => {
    const record = { daemon: "box", [COORDINATOR_FIRST_USE_KEY]: { target: THERE } };
    const same = stand({});
    const ok = await same.gateway.execute(OWNER, "list_runs", record, VIA, () => true);
    expect(ok).toMatchObject({ outcome: "ok", made: true, receipt: linkReceipt("box", THERE) });
    expect(parseLinkReceipt(ok.receipt)).toEqual({ daemon: "box", target: THERE });
    const moved = stand({ target: { ...THERE, instanceId: randomUUID() } });
    expect(await moved.gateway.execute(OWNER, "list_runs", record, VIA, () => true)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "TARGET_CHANGED",
    });
    expect(same.calls).toEqual([]);
  });

  it("withholds a routed read whose answer names another store than the connection discovered", async () => {
    const { gateway } = stand({
      call: async () => ({
        target: { ...THERE, instanceId: randomUUID() },
        items: [],
        asOf: new Date().toISOString(),
        revision: "r1",
        truncated: false,
        restartRequired: false,
      }),
    });
    expect(await gateway.call(OWNER, "list_runs", { daemon: "box" }, scope())).toMatchObject({
      outcome: "error",
      code: "TARGET_CHANGED",
    });
  });

  it("never routes a workflow draft or a publish, and sends nothing", async () => {
    const { gateway, calls } = stand({});
    for (const [name, args] of [
      ["open_workflow_draft", { daemon: "box", workflowId: "wf" }],
      ["publish_workflow_draft", { daemon: "box", workflowId: "wf", expectedRevision: 1, reviewToken: "t" }],
      ["respond_to_approval", { daemon: "box", runId: "r", inputId: "i", answer: "yes" }],
    ] as const)
      expect(await gateway.call(OWNER, name, args, scope())).toMatchObject({
        outcome: "denied",
        code: "NOT_SUPPORTED",
      });
    expect(calls).toEqual([]);
  });

  it("reads nothing elsewhere for a fan-out the person may not make here", async () => {
    const { gateway, calls } = stand({});
    const narrowed = new CoordinatorGateway({
      invoke: async () => {
        throw Object.assign(new Error("AUTH_FORBIDDEN"), { code: "AUTH_FORBIDDEN" });
      },
      linked: { ids: () => ["box"], enrolledBy: () => "laptop", session: () => Promise.reject(new Error("never")) },
    });
    expect((await narrowed.call(OWNER, "list_runs", { daemon: "all" }, scope())).outcome).toBe("denied");
    expect(gateway).toBeDefined();
    expect(calls).toEqual([]);
  });

  describe("only through a link the thread's owner enrolled (ADR 0014)", () => {
    const FIRST_USE = { daemon: "box", [COORDINATOR_FIRST_USE_KEY]: { target: THERE } };

    it("opens every session for the thread's owner, who enrolled the link", async () => {
      const { gateway, sessions } = stand({
        call: async (method) =>
          method === "operator.page" ? page(THERE) : { runId: "run-gate", asOf: new Date().toISOString() },
      });
      // Fan-out over the wire is covered end to end above; here, the read, the change, the card and its decision.
      expect((await gateway.call(OWNER, "list_runs", { daemon: "box" }, scope())).outcome).toBe("ok");
      expect((await gateway.call(OWNER, "cancel_run", ARGS, scope())).outcome).toBe("gated");
      expect((await gateway.execute(OWNER, "cancel_run", STORED, VIA, () => true)).outcome).toBe("ok");
      expect((await gateway.execute(OWNER, "list_runs", FIRST_USE, VIA, () => true)).outcome).toBe("ok");
      expect(gateway.mayDecide(OWNER, "list_runs", FIRST_USE)).toBe(true);
      expect(gateway.mayDecide(OWNER, "cancel_run", STORED)).toBe(true);
      expect(sessions.length).toBeGreaterThan(0);
      expect(new Set(sessions)).toEqual(new Set(["laptop"]));
    });

    for (const [why, enrolledBy, code] of [
      ["another person enrolled it", "someone-else", "LINK_NOT_OWNED"],
      ["its record names nobody", null, "LINK_OWNER_UNVERIFIED"],
    ] as const)
      it(`refuses every read, fan-out member, card, decision and execution when ${why}, opening nothing`, async () => {
        const { gateway, calls, sessions } = stand({ enrolledBy });
        // With an approval in the thread, and without one: no read, and no card to ask for one.
        for (const s of [scope(), { threadId: "thr_1", owner: "laptop", draftGrant: () => undefined }])
          expect(await gateway.call(OWNER, "list_runs", { daemon: "box" }, s)).toMatchObject({
            outcome: "denied",
            code,
          });
        expect(await gateway.call(OWNER, "cancel_run", ARGS, scope())).toMatchObject({ outcome: "denied", code });
        // A card already proposed cannot be approved, nor made if it was.
        expect(gateway.mayDecide(OWNER, "list_runs", FIRST_USE)).toBe(false);
        expect(gateway.mayDecide(OWNER, "cancel_run", STORED)).toBe(false);
        expect(await gateway.execute(OWNER, "list_runs", FIRST_USE, VIA, () => true)).toMatchObject({
          outcome: "failed",
          made: false,
          code,
        });
        expect(await gateway.execute(OWNER, "cancel_run", STORED, VIA, () => true)).toMatchObject({
          outcome: "failed",
          made: false,
          code,
        });
        expect(sessions).toEqual([]);
        expect(calls).toEqual([]);
      });

    it("refuses when the call's scope names no owner, or another owner than the caller", async () => {
      const { gateway, sessions } = stand({});
      const ownerless = { threadId: "thr_1", draftGrant: () => undefined };
      expect(await gateway.call(OWNER, "list_runs", { daemon: "box" }, ownerless)).toMatchObject({
        code: "LINK_OWNER_UNVERIFIED",
      });
      expect(await gateway.call(OWNER, "list_runs", { daemon: "box" }, scope(THERE, "someone-else"))).toMatchObject({
        outcome: "denied",
      });
      const stranger = { principalId: "someone-else", credentialId: "c2" } as unknown as MutationActor;
      expect(await gateway.call(stranger, "list_runs", { daemon: "box" }, scope(THERE, "someone-else"))).toMatchObject({
        code: "LINK_NOT_OWNED",
      });
      expect(gateway.mayDecide(stranger, "list_runs", FIRST_USE)).toBe(false);
      expect(await gateway.execute(stranger, "cancel_run", STORED, VIA, () => true)).toMatchObject({
        code: "LINK_NOT_OWNED",
        made: false,
      });
      expect(sessions).toEqual([]);
    });
  });
});
