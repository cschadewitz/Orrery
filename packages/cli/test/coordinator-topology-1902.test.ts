/**
 * The coordinator's topology acceptance matrix (#1902, C4.6; incubating flag `coordinator`): every
 * row of the design's topology table in which one daemon dials another, between real daemons. Each
 * daemon is the compiled CLI's `orrery serve` in its own process, store, home, port and credentials
 * (`packages/testing/src/two-daemons.ts`); every linked daemon is reached through a throwaway loopback
 * sshd, over the pinned `ssh -W` route its `remotes[]` entry names, and enrolled with
 * `orrery remote enroll <id> --coordinator`, the linked daemon's own CLI issuing the coordinator
 * credential over that ssh. The coordinator's agent is the Claude Agent SDK stand-in
 * (`standInCoordinator`): no account, no model, one scripted tool call per turn.
 *
 * Three daemons: `hub` hosts the coordinator; `box-b` and `box-c` hold runs (a gate workflow, so a run
 * waits without an agent). The rows, as docs/MULTI-MACHINE.md's matrix names them:
 *
 * - **Local coordinator, local runs**: the hub reads its own runs, with no link opened.
 * - **Local coordinator, remote runs (SSH)**: the hub dials `box-b`; the first use is a card a person
 *   approves; reads return its rows labelled with it; a change there is refused (the credential is
 *   read-only).
 * - **Remote coordinator, runs beside it** and **runs on another remote**: the same, with the person's
 *   connection to the hub itself through an ssh port forward, as the app's SSH profile makes it.
 * - **Remote coordinator, runs on this computer, standing daemon**: a linked daemon that stops is
 *   unreachable, says when it was last heard and is never read as empty; once it is back, it is
 *   read again without a new enrollment or approval.
 * - **Several run-holding daemons at once**: `daemon: "all"` answers one group per daemon, each with
 *   its own freshness; losing one leaves the others as they were.
 *
 * Not here (see the matrix): the tailnet-bound link (a manual script, `tools/coordinator-topology/`),
 * the app relay (`packages/app/test/coordinator-relay-topology-1902.test.ts`), watches on a linked
 * daemon (#1900), and a second physical machine.
 *
 * Skipped where sshd is not installed, unless `ORRERY_REQUIRE_SSHD=1` (the two-daemons CI job sets it).
 * Needs `pnpm run build`: it runs the compiled CLI.
 */
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer, connect, type Server, type Socket } from "node:net";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  CLI_ENTRY,
  loopbackSshd,
  openCoordinatorThread,
  rpc,
  standInCoordinator,
  startTestDaemon,
  type CoordinatorThread,
  type LoopbackSshd,
  type StandInCoordinator,
  type TestDaemon,
  type ThreadAction,
} from "@orrery/testing/two-daemons";

/** Remote use stays incubating (#1908): the coordinator itself is experimental. */
const FLAG = "coordinator-remote";
const GATE = `
id: hold
name: hold
start: s
nodes:
  s: { type: start }
  ask: { type: gate, question: "Ship it?", options: [ship, hold] }
  done: { type: end }
edges:
  - { from: s, to: ask }
  - { from: ask, to: done }
`;

type Group = { daemon: string; status: string; checkedAt?: string; code?: string; message?: string; result?: Page };
type Page = { target: { workspaceId: string; instanceId: string }; items: { runId?: string }[] };
type Routed = { daemon: string; name: string; result: Page };
type Refused = { error: { code: string; message: string } };

/**
 * The network between the sshd and a linked daemon: a TCP pass-through on a port of its own that can be
 * taken off the network (`offline`: it refuses connections and cuts the open ones) and back (`online`,
 * on the same port), while the daemon behind it keeps running: a machine asleep or off the network,
 * which comes back as the same store.
 */
async function network(targetPort: number) {
  const sockets = new Set<Socket>();
  let server: Server | undefined;
  let port = 0;
  const online = () =>
    new Promise<void>((resolve, reject) => {
      server = createServer((client) => {
        const upstream = connect(targetPort, "127.0.0.1");
        sockets.add(client).add(upstream);
        const end = () => {
          client.destroy();
          upstream.destroy();
        };
        client.on("error", end).on("close", end);
        upstream.on("error", end).on("close", end);
        client.pipe(upstream).pipe(client);
      });
      server.once("error", reject);
      server.listen(port, "127.0.0.1", () => {
        port = (server!.address() as { port: number }).port;
        resolve();
      });
    });
  const offline = () =>
    new Promise<void>((resolve) => {
      for (const socket of sockets) socket.destroy();
      sockets.clear();
      if (!server) return resolve();
      server.close(() => resolve());
      server = undefined;
    });
  await online();
  return { port, online, offline };
}

describe("coordinator topology matrix between real daemons (#1902)", () => {
  const dirs: string[] = [];
  let sshd: LoopbackSshd | undefined;
  let agent: StandInCoordinator;
  let hub: TestDaemon;
  const boxes: Record<"box-b" | "box-c", TestDaemon> = {} as never;
  const runs: Record<"hub" | "box-b" | "box-c", string> = {} as never;
  const identity: Record<"box-b" | "box-c", { workspaceId: string; instanceId: string }> = {} as never;
  /** box-c's network, which the standing-daemon row takes away and gives back. */
  let net: Awaited<ReturnType<typeof network>>;
  /** The person's thread on the hub, over its loopback port: the local coordinator rows. */
  let local: CoordinatorThread;

  /**
   * The CLI in a daemon's directory. Never synchronous: box-c's network is a pass-through in this
   * process, which a blocked event loop would stop.
   */
  const cli = (daemon: TestDaemon, args: string[]) =>
    new Promise<{ status: number | null; stdout: string; stderr: string }>((resolve, reject) => {
      const child = spawn(process.execPath, [CLI_ENTRY, ...args], {
        cwd: daemon.dir,
        env: { ...process.env, ORRERY_EXPERIMENTAL: "coordinator", ORRERY_INCUBATING: FLAG },
      });
      let stdout = "";
      let stderr = "";
      child.stdout.on("data", (c: Buffer) => (stdout += c.toString()));
      child.stderr.on("data", (c: Buffer) => (stderr += c.toString()));
      child.once("error", reject);
      child.once("close", (status) => resolve({ status, stdout, stderr }));
    });

  async function admit(daemon: TestDaemon): Promise<string> {
    const answer = await daemon.call("runs.admit", { workflowId: "hold", vars: {}, idempotencyKey: randomUUID() });
    if (!answer.ok) throw new Error(`runs.admit: ${answer.error.code}: ${answer.error.message}`);
    const runId = (answer.result as { runId: string }).runId;
    // Admission is accepted before the run is listed: wait until it waits at its gate.
    for (const end = Date.now() + 30_000; ;) {
      const run = await daemon.call("runs.get", { runId });
      if (run.ok && (run.result as { run: { status: string } }).run.status === "waiting") return runId;
      if (Date.now() > end) throw new Error(`run ${runId} did not reach its gate: ${JSON.stringify(run)}`);
      await new Promise((r) => setTimeout(r, 100));
    }
  }

  const workflows = async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-1902-wf-"));
    dirs.push(dir);
    writeFileSync(join(dir, "hold.yaml"), GATE);
    return join(dir, "*.yaml");
  };

  beforeAll(async () => {
    const bin = await mkdtemp(join(tmpdir(), "orrery-1902-bin-"));
    dirs.push(bin);
    // The fixture key runs what the client asked for, as a login shell would: the linked daemon's CLI.
    const shell = join(bin, "shell");
    writeFileSync(
      shell,
      '#!/bin/sh\n[ -n "$SSH_ORIGINAL_COMMAND" ] || exit 0\nexec /bin/sh -c "$SSH_ORIGINAL_COMMAND"\n',
      { mode: 0o755 },
    );
    writeFileSync(
      join(bin, "orrery"),
      `#!/bin/sh\nORRERY_EXPERIMENTAL=coordinator ORRERY_INCUBATING=${FLAG} exec '${process.execPath}' '${CLI_ENTRY}' "$@"\n`,
      { mode: 0o755 },
    );
    sshd = await loopbackSshd({ forcedCommand: shell });
    if (!sshd) return;
    const pattern = await workflows();
    for (const id of ["box-b", "box-c"] as const)
      boxes[id] = await startTestDaemon({
        name: id,
        env: { ORRERY_EXPERIMENTAL: "coordinator", ORRERY_INCUBATING: FLAG },
        config: JSON.stringify({ version: 1, workflows: [pattern], templates: [] }),
      });
    net = await network(boxes["box-c"].port);
    agent = await standInCoordinator();
    const remote = (id: "box-b" | "box-c") => ({
      id,
      name: id === "box-b" ? "Build box" : "Spare box",
      destination: `${userInfo().username}@127.0.0.1`,
      sshPort: sshd!.port,
      identityFile: sshd!.identity,
      remotePort: id === "box-c" ? net.port : boxes[id].port,
      serverCommand: join(bin, "orrery"),
      serverConfig: join(boxes[id].dir, "orrery.config.yaml"),
    });
    hub = await startTestDaemon({
      name: "hub",
      env: agent.env,
      config: JSON.stringify({
        version: 1,
        workflows: [pattern],
        templates: [],
        agents: [agent.agent],
        remotes: [remote("box-b"), remote("box-c")],
        coordinator: { agent: agent.agent.id, linkedDaemons: ["box-b", "box-c"] },
      }),
    });
    for (const id of ["box-b", "box-c"] as const) {
      const out = await cli(hub, [
        "remote",
        "enroll",
        id,
        "--coordinator",
        "--host-key",
        sshd.hostKeyFingerprint,
        "--json",
      ]);
      expect(out.status, out.stderr).toBe(0);
      const discovered = await boxes[id].call("operator.discover", {});
      identity[id] = (discovered as { result: { target: { workspaceId: string; instanceId: string } } }).result.target;
    }
    runs.hub = await admit(hub);
    runs["box-b"] = await admit(boxes["box-b"]);
    runs["box-c"] = await admit(boxes["box-c"]);
    local = await openCoordinatorThread((method, params) => hub.call(method, params), agent);
  }, 120_000);

  afterAll(async () => {
    await hub?.close();
    for (const box of Object.values(boxes)) await box?.close();
    await sshd?.close();
    await net?.offline();
    await agent?.close();
    for (const dir of dirs) await rm(dir, { recursive: true, force: true });
  });

  /** Ask `thread` to use linked daemon `id`, and approve the first-use card. */
  async function approveFirstUse(thread: CoordinatorThread, id: "box-b" | "box-c"): Promise<ThreadAction> {
    const card = await thread.use("list_runs", { daemon: id });
    expect(card).toMatchObject({ waiting: true });
    const proposed = (await thread.actions()).find((a) => a.daemon === id && a.status === "proposed")!;
    expect(proposed).toMatchObject({ tool: "list_runs", daemon: id });
    const decided = await thread.approve(proposed);
    expect(decided.ok, JSON.stringify(decided)).toBe(true);
    const executed = (await thread.actions()).find((a) => a.id === proposed.id)!;
    expect(executed).toMatchObject({ status: "executed", outcome: "ok" });
    return executed;
  }

  it("local coordinator, local runs: reads this daemon's runs, with no link opened", async (ctx) => {
    if (!sshd) return ctx.skip();
    const page = (await local.use("list_runs", {})) as unknown as Page;
    expect(page.items.map((i) => i.runId)).toContain(runs.hub);
    expect(page.items.map((i) => i.runId)).not.toContain(runs["box-b"]);
  }, 60_000);

  it("lists the linked daemons with freshness, and offers only reads on them", async (ctx) => {
    if (!sshd) return ctx.skip();
    const listed = (await local.use("list_daemons", {})) as {
      daemons: {
        id: string;
        link: string;
        reachable: boolean;
        lastHeardAt?: string;
        target?: unknown;
        tools: string[];
      }[];
    };
    expect(listed.daemons.map((d) => [d.id, d.link, d.reachable])).toEqual([
      ["here", "here", true],
      ["box-b", "dial", true],
      ["box-c", "dial", true],
    ]);
    for (const id of ["box-b", "box-c"] as const) {
      const row = listed.daemons.find((d) => d.id === id)!;
      expect(row.target).toEqual(identity[id]);
      expect(Date.parse(row.lastHeardAt!)).not.toBeNaN();
      // The coordinator credential there is read-only: no change is offered on a linked daemon.
      expect(row.tools).toContain("list_runs");
      for (const change of ["cancel_run", "start_workflow", "respond_to_approval", "message_agent"])
        expect(row.tools).not.toContain(change);
    }
    // The same list from a terminal, as the tailnet row's manual script reads it.
    const printed = await cli(hub, ["coordinator", "daemons", "--json", "--endpoint", hub.url]);
    expect(printed.status, printed.stderr).toBe(0);
    const rows = (JSON.parse(printed.stdout) as { daemons: { id: string; link: string; reachable: boolean }[] })
      .daemons;
    expect(rows.map((d) => [d.id, d.link, d.reachable])).toEqual([
      ["here", "here", true],
      ["box-b", "dial", true],
      ["box-c", "dial", true],
    ]);
    // Nothing of the route leaks to the agent: no port, key or token.
    const text = JSON.stringify(listed);
    for (const secret of [String(boxes["box-b"].port), String(sshd.port), boxes["box-b"].token, sshd.identity])
      expect(text).not.toContain(secret);
  }, 60_000);

  it("local coordinator, remote runs over SSH: first use is approved, then reads return that daemon's rows", async (ctx) => {
    if (!sshd) return ctx.skip();
    await approveFirstUse(local, "box-b");
    const read = (await local.use("list_runs", { daemon: "box-b" })) as unknown as Routed;
    expect(read).toMatchObject({ daemon: "box-b", name: "Build box", result: { target: identity["box-b"] } });
    expect(read.result.items.map((i) => i.runId)).toContain(runs["box-b"]);
    expect(read.result.items.map((i) => i.runId)).not.toContain(runs.hub);
  }, 90_000);

  it("local coordinator, remote runs: a change or an answer there is refused, and nothing moves", async (ctx) => {
    if (!sshd) return ctx.skip();
    const before = (await local.actions()).length;
    const cancel = (await local.use("cancel_run", {
      daemon: "box-b",
      runId: runs["box-b"],
      reason: "matrix",
    })) as unknown as Refused;
    expect(cancel.error.code).toBe("AUTH_FORBIDDEN");
    expect(cancel.error.message).toContain("read-only there");
    const answer = (await local.use("respond_to_approval", {
      daemon: "box-b",
      runId: runs["box-b"],
      inputId: "in_1",
      answer: "ship",
    })) as unknown as Refused;
    expect(answer.error.code).toBe("NOT_SUPPORTED");
    // No card was proposed, and the run there still waits at its gate.
    expect(await local.actions()).toHaveLength(before);
    const run = await boxes["box-b"].call("runs.get", { runId: runs["box-b"] });
    expect((run as { result: { run: { status: string } } }).result.run.status).toBe("waiting");
  }, 90_000);

  it("remote coordinator, runs beside it and on another remote: the same, with the person's connection over ssh", async (ctx) => {
    if (!sshd) return ctx.skip();
    // The app's SSH profile: a port forward to the coordinator's daemon, with the person's credential.
    const port = await sshd.forward(hub.port);
    const remote = await openCoordinatorThread(
      (method, params) => rpc(`http://127.0.0.1:${port}`, method, params, hub.token),
      agent,
    );
    // Runs beside it.
    const beside = (await remote.use("list_runs", {})) as unknown as Page;
    expect(beside.items.map((i) => i.runId)).toContain(runs.hub);
    // Runs on another remote: approval is per thread, so this thread is asked again.
    await approveFirstUse(remote, "box-b");
    const read = (await remote.use("list_runs", { daemon: "box-b" })) as unknown as Routed;
    expect(read.result.target).toEqual(identity["box-b"]);
    expect(read.result.items.map((i) => i.runId)).toContain(runs["box-b"]);
  }, 90_000);

  it("several run-holding daemons: one group per daemon, each with its own freshness and store", async (ctx) => {
    if (!sshd) return ctx.skip();
    await approveFirstUse(local, "box-c");
    const all = (await local.use("list_runs", { daemon: "all" })) as { daemons: Group[] };
    expect(all.daemons.map((g) => [g.daemon, g.status])).toEqual([
      ["here", "ok"],
      ["box-b", "ok"],
      ["box-c", "ok"],
    ]);
    for (const g of all.daemons) expect(Date.parse(g.checkedAt!)).not.toBeNaN();
    const group = (id: string) => all.daemons.find((g) => g.daemon === id)!.result!;
    expect(group("box-b").target).toEqual(identity["box-b"]);
    expect(group("box-c").target).toEqual(identity["box-c"]);
    // Each daemon's rows in its own group, never merged.
    expect(group("box-b").items.map((i) => i.runId)).toEqual([runs["box-b"]]);
    expect(group("box-c").items.map((i) => i.runId)).toEqual([runs["box-c"]]);
    expect(group("here").items.map((i) => i.runId)).toEqual([runs.hub]);
    // A change names exactly one daemon: never "all".
    const fanned = (await local.use("cancel_run", {
      daemon: "all",
      runId: runs["box-c"],
      reason: "x",
    })) as unknown as Refused;
    expect(fanned.error.code).toBe("PROTOCOL_MESSAGE");
  }, 120_000);

  it("a standing daemon off the network is unreachable with when it was last heard, never empty, and read again once back", async (ctx) => {
    if (!sshd) return ctx.skip();
    const goneAt = Date.now();
    await net.offline();
    const all = (await local.use("list_runs", { daemon: "all" })) as { daemons: Group[] };
    const lost = all.daemons.find((g) => g.daemon === "box-c")!;
    expect(lost).toMatchObject({ status: "unreachable", code: "LINKED_DAEMON_UNREACHABLE" });
    expect(lost).not.toHaveProperty("result");
    expect(lost.message).toMatch(/last heard at \d{4}-/);
    expect(lost.message).toContain("not empty");
    // Losing one leaves the others as they were.
    expect(all.daemons.find((g) => g.daemon === "box-b")).toMatchObject({ status: "ok" });
    expect(all.daemons.find((g) => g.daemon === "here")).toMatchObject({ status: "ok" });
    const direct = (await local.use("list_runs", { daemon: "box-c" })) as unknown as Refused;
    expect(direct.error.code).toBe("LINKED_DAEMON_UNREACHABLE");
    // The list reuses a probe younger than its freshness window (10 s): it either says unreachable, or
    // shows a probe from before the daemon went, dated so.
    const listed = (await local.use("list_daemons", {})) as {
      daemons: { id: string; reachable: boolean; checkedAt: string; lastHeardAt?: string }[];
    };
    const row = listed.daemons.find((d) => d.id === "box-c")!;
    if (row.reachable) expect(Date.parse(row.checkedAt)).toBeLessThan(goneAt);
    else expect(Date.parse(row.lastHeardAt!)).toBeLessThan(goneAt);

    // Back on the network, the same store: read again with no new enrollment or approval.
    await net.online();
    const back = (await local.use("list_runs", { daemon: "box-c" })) as unknown as Routed;
    expect(back.result.target).toEqual(identity["box-c"]);
    expect(back.result.items.map((i) => i.runId)).toContain(runs["box-c"]);
  }, 120_000);

  it("a standing daemon that restarted is another instance: refused in the thread that approved it, approved anew in another", async (ctx) => {
    if (!sshd) return ctx.skip();
    await boxes["box-c"].stop();
    await boxes["box-c"].start();
    const now = (await boxes["box-c"].call("operator.discover", {})) as { result: { target: Page["target"] } };
    expect(now.result.target.workspaceId).toBe(identity["box-c"].workspaceId);
    expect(now.result.target.instanceId).not.toBe(identity["box-c"].instanceId);
    // The thread approved the store as it was: a restart is another instance, refused with nothing asked of it.
    const changed = (await local.use("list_runs", { daemon: "box-c" })) as unknown as Refused;
    expect(changed.error.code).toBe("TARGET_CHANGED");
    expect(changed.error.message).toContain("nothing was asked of it");
    // A limit this matrix records: the same thread keeps that approval, so asking again is refused again
    // rather than a new card. A new thread asks the person about the store as it is now.
    const fresh = await openCoordinatorThread((method, params) => hub.call(method, params), agent);
    const approved = await approveFirstUse(fresh, "box-c");
    expect(approved.args).toMatchObject({ daemon: "box-c" });
    const read = (await fresh.use("list_runs", { daemon: "box-c" })) as unknown as Routed;
    expect(read.result.target).toEqual(now.result.target);
    expect(read.result.items.map((i) => i.runId)).toContain(runs["box-c"]);
  }, 120_000);

  it("a coordinator credential revoked on the linked daemon is refused there, not read as empty", async (ctx) => {
    if (!sshd) return ctx.skip();
    const listed = JSON.parse((await cli(boxes["box-b"], ["auth", "list", "--json"])).stdout) as {
      id: string;
      principal: string;
    }[];
    const credential = listed.find((c) => c.principal.startsWith("coordinator-"))!;
    const revoked = await cli(boxes["box-b"], ["auth", "revoke", credential.id]);
    expect(revoked.status, revoked.stderr).toBe(0);
    const refused = (await local.use("list_runs", { daemon: "box-b" })) as unknown as Refused;
    expect(refused.error.code).toBe("LINKED_DAEMON_REFUSED");
    expect(refused.error.message).toContain("Enroll it again");
    const all = (await local.use("list_runs", { daemon: "all" })) as { daemons: Group[] };
    const group = all.daemons.find((g) => g.daemon === "box-b")!;
    expect(group).toMatchObject({ status: "refused", code: "LINKED_DAEMON_REFUSED" });
    expect(group).not.toHaveProperty("result");
    expect(group.message).toContain("not empty");
    // The other daemons are unaffected.
    expect(all.daemons.find((g) => g.daemon === "here")).toMatchObject({ status: "ok" });
  }, 60_000);
});
