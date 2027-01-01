/**
 * Delegated work across a lost connection (#2606), with real `orrery serve` processes from the
 * two-daemon fixture: an answer given while the remote cannot be reached arrives, a run cancelled
 * then is stopped, and what an ended run left behind neither goes on nor blocks an enrollment.
 *
 * - Over SSH (where sshd is installed): a parent and a worker, with a switch on the way to sshd
 *   that the test turns off and on, as a lost network would be.
 * - Over a direct stream: the session and the daemon's clean-up alone against the worker, for the
 *   cases the parent's own timing cannot be made to hit.
 *
 * Needs `pnpm run build` (it runs the compiled CLI); CI builds before it tests.
 */
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer as createHttpServer } from "node:http";
import { connect, createServer, type AddressInfo, type Socket } from "node:net";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { AgentSpecSchema, RemoteDaemonSpecSchema, type Logger } from "@orrery/core";
import { LocalHost } from "@orrery/agents";
import {
  DelegationActivity,
  delegationKey,
  DelegationReceipts,
  enrollmentFile,
  openDaemonSession,
  remoteProfile,
  startDelegationCleanup,
  type DelegationCleanupOptions,
  type DelegationReceipt,
} from "@orrery/daemon";
import type { SshTunnel } from "@orrery/protocol/remote-access";
import {
  CLI_ENTRY,
  loopbackSshd,
  startTestDaemon,
  type LoopbackSshd,
  type TestDaemon,
} from "@orrery/testing/two-daemons";
import { repoRoot } from "@orrery/testing/child-bundle";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
const dirs: string[] = [];
const tempDir = async (name: string) => {
  const dir = await mkdtemp(join(tmpdir(), `orrery-2606-${name}-`));
  dirs.push(dir);
  return dir;
};
afterAll(async () => {
  for (const dir of dirs) await rm(dir, { recursive: true, force: true });
});

const workflow = (id: string, agent: string, prompt: string, gated = false) => `
id: ${id}
name: ${id}
start: s
nodes:
  s: { type: start }
${gated ? '  ask: { type: gate, question: "Ship the report?", options: [ship, hold] }\n' : ""}  work:
    type: agent
    agent: { id: ${agent} }
    prompt: "${prompt}"
    produces:
      - { kind: report, name: report, path: "out/report.md" }
  done: { type: end }
edges:
${gated ? "  - { from: s, to: ask }\n  - { from: ask, to: work }" : "  - { from: s, to: work }"}
  - { from: work, to: done }
`;

/** The worker: a gated workflow, and one whose agent works until it is stopped. */
async function worker(): Promise<TestDaemon> {
  const wf = await tempDir("worker-wf");
  writeFileSync(join(wf, "gated.yaml"), workflow("w-gated", "quick", "{{ vars.prompt }}", true));
  writeFileSync(join(wf, "long.yaml"), workflow("w-long", "long", "{{ vars.prompt }}"));
  const agent = (id: string, delayMs: number) => ({
    id,
    command: process.execPath,
    args: [SCRIPTED],
    env: { ORRERY_PLAYBOOK_JSON: JSON.stringify({ kinds: { report: [{ body: "Done.", delayMs }] } }) },
    permissions: { default: "allow" },
  });
  return startTestDaemon({
    name: "worker",
    config: JSON.stringify({
      version: 1,
      workflows: [join(wf, "*.yaml")],
      templates: [],
      agents: [agent("quick", 0), agent("long", 600_000)],
    }),
  });
}

async function call(daemon: TestDaemon, method: string, params: unknown, token?: string): Promise<any> {
  const answer = await daemon.call(method, params, token);
  if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result;
}

/** Admits a run; an admission refused only because the catalog was busy is sent again (#1018). */
async function admit(daemon: TestDaemon, workflowId: string, token?: string, key: string = randomUUID()) {
  return until("the admission", async () => {
    const params = { workflowId, vars: { prompt: "report" }, idempotencyKey: key };
    const answer = await daemon.call("runs.admit", params, token);
    if (answer.ok) return (answer.result as { runId: string }).runId;
    if (answer.error.code === "STORE_LOCK_TIMEOUT") return undefined;
    throw new Error(`runs.admit: ${answer.error.code}: ${answer.error.message}`);
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => ((resolve = yes), (reject = no)));
  return { promise, resolve, reject };
}

async function until<T>(what: string, read: () => Promise<T | undefined>, ms = 30_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    // A read that races a write to the run's log is refused with RUN_STATE; read again.
    const value = await read().catch((error: unknown) => {
      if (String(error).includes("RUN_STATE")) return undefined;
      throw error;
    });
    if (value !== undefined) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 100));
  }
}

const statusOf = async (daemon: TestDaemon, runId: string) =>
  (await call(daemon, "runs.get", { runId })).run.status as string;
const reaches = (daemon: TestDaemon, runId: string, status: string, ms?: number) =>
  until(
    `run ${runId} on ${daemon.name} to be ${status}`,
    async () => ((await statusOf(daemon, runId)) === status ? true : undefined),
    ms,
  );
const runsOf = async (daemon: TestDaemon, workflowId: string) =>
  ((await call(daemon, "runs.list", {})).runs as { id: string; workflowId: string; status: string }[]).filter(
    (r) => r.workflowId === workflowId,
  );

/** A TCP switch in front of a local port: `cut` drops every stream and refuses new ones until `restore`. */
async function switched(port: number) {
  const live = new Set<Socket>();
  let down = false;
  const server = createServer((client) => {
    if (down) return void client.destroy();
    const upstream = connect(port, "127.0.0.1");
    for (const [from, to] of [
      [client, upstream],
      [upstream, client],
    ] as const) {
      live.add(from);
      from.pipe(to);
      from.on("error", () => to.destroy());
      from.on("close", () => {
        live.delete(from);
        to.destroy();
      });
    }
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    port: (server.address() as { port: number }).port,
    cut: () => {
      down = true;
      for (const socket of live) socket.destroy();
    },
    restore: () => {
      down = false;
    },
    close: () => {
      for (const socket of live) socket.destroy();
      return new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}
type Switch = Awaited<ReturnType<typeof switched>>;

interface WireCall {
  method: string;
  /** The connection that carried it, counted from 1. */
  connection: number;
}

/**
 * A proxy in front of a daemon that sees each call: `rule` lets it through (undefined), breaks its
 * connection before the daemon sees it ("drop"), or changes the daemon's answer (a function).
 */
async function wire(port: number) {
  const calls: WireCall[] = [];
  const connections = new Map<Socket, number>();
  const state: {
    calls: WireCall[];
    rule: (call: WireCall) => "drop" | ((result: any) => void) | undefined;
    port: number;
    close: () => Promise<void>;
  } = { calls, rule: () => undefined, port: 0, close: async () => undefined };
  const server = createHttpServer((req, res) => {
    void (async () => {
      let body = "";
      for await (const chunk of req) body += String(chunk);
      const call = {
        method: (JSON.parse(body) as { method: string }).method,
        connection: connections.get(req.socket)!,
      };
      calls.push(call);
      const rule = state.rule(call);
      if (rule === "drop") return void req.socket.destroy();
      const answer = await fetch(`http://127.0.0.1:${port}/rpc`, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: req.headers.authorization! },
        body,
      });
      const message = (await answer.json()) as { ok: boolean; result?: unknown };
      if (rule && message.ok) rule(message.result);
      res.writeHead(answer.status, { "content-type": "application/json" }).end(JSON.stringify(message));
    })().catch(() => req.socket.destroy());
  });
  server.on("connection", (socket) => connections.set(socket, connections.size + 1));
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  state.port = (server.address() as AddressInfo).port;
  state.close = () => {
    server.closeAllConnections();
    return new Promise<void>((resolve) => server.close(() => resolve()));
  };
  return state;
}

/** Runs the CLI beside the daemon. Not `spawnSync`: the switch above runs in this process. */
const cli = (daemon: TestDaemon, ...args: string[]) =>
  new Promise<{ status: number; stdout: string; stderr: string }>((resolve) => {
    const child = execFile(
      process.execPath,
      [CLI_ENTRY, ...args],
      {
        cwd: daemon.dir,
        encoding: "utf8",
        env: { PATH: process.env.PATH ?? "", HOME: join(daemon.dir, "..", "home") },
      },
      (_error, stdout, stderr) => resolve({ status: child.exitCode ?? 1, stdout, stderr }),
    );
  });

describe("a parent and a worker over SSH that goes down (#2606)", () => {
  let sshd: LoopbackSshd | undefined;
  let line: Switch;
  let remote: TestDaemon;
  let parent: TestDaemon;

  beforeAll(async () => {
    // The far side is a script of `/bin/sh`.
    if (process.platform === "win32") return;
    const bin = await tempDir("bin");
    const shell = join(bin, "shell");
    writeFileSync(
      shell,
      '#!/bin/sh\n[ -n "$SSH_ORIGINAL_COMMAND" ] || exit 0\nexec /bin/sh -c "$SSH_ORIGINAL_COMMAND"\n',
      { mode: 0o755 },
    );
    writeFileSync(join(bin, "orrery"), `#!/bin/sh\nexec '${process.execPath}' '${CLI_ENTRY}' "$@"\n`, { mode: 0o755 });
    sshd = await loopbackSshd({ forcedCommand: shell });
    if (!sshd) return;
    line = await switched(sshd.port);
    remote = await worker();
    const wf = await tempDir("parent-wf");
    writeFileSync(join(wf, "gated.yaml"), workflow("p-gated", "to-gated", "report"));
    writeFileSync(join(wf, "long.yaml"), workflow("p-long", "to-long", "report"));
    parent = await startTestDaemon({
      name: "parent",
      config: JSON.stringify({
        version: 1,
        workflows: [join(wf, "*.yaml")],
        templates: [],
        remotes: [
          {
            id: "box",
            name: "Box",
            destination: `${userInfo().username}@127.0.0.1`,
            sshPort: line.port,
            identityFile: sshd.identity,
            remotePort: remote.port,
            serverCommand: join(bin, "orrery"),
            serverConfig: join(remote.dir, "orrery.config.yaml"),
          },
        ],
        agents: ["gated", "long"].map((n) => ({
          id: `to-${n}`,
          type: "orrery-daemon",
          profile: "box",
          workflow: `w-${n}`,
        })),
      }),
    });
    const enrolled = await cli(parent, "remote", "enroll", "box", "--host-key", sshd.hostKeyFingerprint);
    expect(enrolled.status, enrolled.stderr).toBe(0);
  }, 90_000);
  afterAll(async () => {
    await parent?.close();
    await remote?.close();
    await line?.close();
    await sshd?.close();
  });

  const record = () =>
    JSON.parse(readFileSync(join(parent.dir, "auth", "remotes", "box.json"), "utf8")) as { credentialId: string };
  const left = () => new DelegationReceipts(join(parent.dir, ".orrery", "delegations")).open().receipts;
  /** Starts the long work and waits for its run on the worker. */
  const startLong = async () => {
    const before = new Set((await runsOf(remote, "w-long")).map((r) => r.id));
    const runId = await admit(parent, "p-long");
    const there = await until("the worker's run", async () =>
      (await runsOf(remote, "w-long")).find((r) => !before.has(r.id) && r.status === "running"),
    );
    await until("the receipt", async () => (left().some((r) => r.remoteRunId === there.id) ? true : undefined));
    return { runId, there: there.id };
  };

  it("sends an answer given while the worker could not be reached, once it can be again", async (ctx) => {
    if (!sshd) return ctx.skip();
    const runId = await admit(parent, "p-gated");
    const input = await until("the forwarded question", async () =>
      (await call(parent, "inputs.list", { runId })).inputs.at(0),
    );
    line.cut();
    await call(parent, "inputs.answer", {
      runId,
      requestId: input.id,
      optionId: "ship",
      ...(input.live ? { live: input.live.target } : {}),
    });
    await new Promise((r) => setTimeout(r, 1_500));
    line.restore();
    await reaches(parent, runId, "succeeded");
    expect((await runsOf(remote, "w-gated")).map((r) => r.status)).toEqual(["succeeded"]);
  }, 90_000);

  it("stops a run cancelled while the worker could not be reached, with nothing else delegated there", async (ctx) => {
    if (!sshd) return ctx.skip();
    const { runId, there } = await startLong();
    line.cut();
    await call(parent, "runs.cancel", { runId });
    await reaches(parent, runId, "cancelled", 60_000);
    // The session gave up on the cancel; only the daemon itself can take it further now.
    await until("the cancel to be left open", async () => (left()[0]?.state === "cancel-pending" ? true : undefined));
    expect(await statusOf(remote, there)).toBe("running");
    line.restore();
    await reaches(remote, there, "cancelled", 60_000);
    await until("the receipt to settle", async () => (left().length === 0 ? true : undefined));
  }, 180_000);

  it("enrolls again after a revoked credential ended the parent's run, and stops the run it left", async (ctx) => {
    if (!sshd) return ctx.skip();
    const running = await startLong();
    // A delegation whose parent still goes on holds the enrollment, as before.
    const early = await cli(parent, "remote", "enroll", "box", "--issue");
    expect(early.stderr).toContain("still running on remote box");
    expect(early.status).not.toBe(0);

    const old = record().credentialId;
    const revoked = await cli(remote, "auth", "revoke", old);
    expect(revoked.status, revoked.stderr).toBe(0);
    await reaches(parent, running.runId, "failed");
    expect(await statusOf(remote, running.there)).toBe("running");
    const again = await cli(parent, "remote", "enroll", "box", "--issue");
    expect(again.status, again.stderr).toBe(0);
    expect(record().credentialId).not.toBe(old);
    // Under the new credential the daemon stops what the old one can no longer reach.
    await reaches(remote, running.there, "cancelled", 60_000);
    await until("the receipt to settle", async () => (left().length === 0 ? true : undefined));
  }, 180_000);
});

describe("the session and the clean-up against a worker (#2606)", () => {
  let remote: TestDaemon;
  let token: string;
  let line: Switch;
  let scope: { workspaceId: string; principalId: string };
  const spec = RemoteDaemonSpecSchema.parse({ id: "box", name: "Box", destination: "me@127.0.0.1", remotePort: 6722 });

  beforeAll(async () => {
    remote = await worker();
    line = await switched(remote.port);
    token = await issue("parent-direct");
    const found = await call(remote, "operator.discover", {}, token);
    scope = { workspaceId: found.target.workspaceId, principalId: found.principalId };
  }, 60_000);
  afterAll(async () => {
    await line?.close();
    await remote?.close();
  });

  async function issue(principal: string, preset = "client"): Promise<string> {
    const out = await cli(remote, "auth", "issue", principal, "--preset", preset, "--json");
    if (out.status !== 0) throw new Error(`auth issue failed: ${out.stderr}`);
    return (JSON.parse(out.stdout) as { token: string }).token;
  }

  const bindingOf = (workflowId: string, extra: Partial<DelegationReceipt["binding"]> = {}) => ({
    ...scope,
    credentialId: token.split(".")[1]!,
    workflowId,
    configGeneration: "generation-1",
    enrollment: "an-earlier-enrollment",
    target: "target-1",
    ...extra,
  });

  /** A parent's directory with the worker enrolled, its receipts, and a clean-up over a stand-in tunnel. */
  async function parentSide(enrollment: Partial<{ token: string; workspaceId: string; principalId: string }> = {}) {
    const configDir = await tempDir("parent");
    mkdirSync(join(configDir, "auth", "remotes"), { recursive: true });
    const enroll = (given: typeof enrollment) => {
      const secret = given.token ?? token;
      writeFileSync(join(configDir, "auth", "remotes", "box.token"), secret, { mode: 0o600 });
      const profile = remoteProfile(spec);
      writeFileSync(
        enrollmentFile(configDir, "box"),
        JSON.stringify({
          version: 1,
          profile: "box",
          route: {
            destination: profile.destination,
            sshPort: null,
            jump: null,
            remotePort: 6722,
            serverCommand: null,
            serverConfig: null,
          },
          keys: "keys",
          workspaceId: given.workspaceId ?? scope.workspaceId,
          principalId: given.principalId ?? scope.principalId,
          credentialId: secret.split(".")[1],
          enrolledAt: new Date().toISOString(),
        }),
      );
    };
    enroll(enrollment);
    const receiptsDir = join(configDir, ".orrery", "delegations");
    const receipts = new DelegationReceipts(receiptsDir);
    const dialled = { count: 0 };
    const tunnel = () => {
      dialled.count++;
      return {
        open: async () => "",
        connect: () => connect(line.port, "127.0.0.1"),
        state: { phase: "open" },
        close: async () => undefined,
      } as unknown as SshTunnel;
    };
    const start = (extra: Partial<DelegationCleanupOptions> = {}) =>
      startDelegationCleanup({
        remotes: () => [spec],
        configDir,
        receiptsDir,
        tunnel,
        pollMs: 50,
        lookMs: 50,
        parentActive: async () => false,
        ...extra,
      });
    const receipt = (parentRunId: string, given: Partial<DelegationReceipt> & Pick<DelegationReceipt, "state">) =>
      receipts.write({
        profile: "box",
        parentRunId,
        delegationId: `${parentRunId}_step`,
        generation: 0,
        key: delegationKey(parentRunId, `${parentRunId}_step`, 0),
        binding: bindingOf("w-long"),
        ...given,
      });
    const read = (parentRunId: string) => receipts.read(parentRunId, `${parentRunId}_step`);
    return { receipts, dialled, enroll, start, receipt, read };
  }

  /** A run on the worker that the parent's credential admitted under a receipt's key. */
  const longRun = async (key?: string) => {
    const runId = await admit(remote, "w-long", token, key);
    await reaches(remote, runId, "running");
    return runId;
  };
  const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

  it("asks a question later whose run could not be read at first, and answers it once", async () => {
    const side = await parentSide();
    let asked = 0;
    let failed = false;
    const session = await openDaemonSession({
      agent: AgentSpecSchema.parse({ id: "to", type: "orrery-daemon", profile: "box", workflow: "w-gated" }),
      host: new LocalHost({ id: "local", type: "local" }),
      cwd: tmpdir(),
      profile: "box",
      remoteName: "Box",
      transport: {
        connect: () => connect(line.port, "127.0.0.1"),
        failed: () => undefined,
        close: async () => undefined,
      },
      token,
      binding: bindingOf("w-gated"),
      receipts: side.receipts,
      pollMs: 100,
      askPermission: async () => {
        asked++;
        // The line drops as the person answers, and comes back a moment later.
        line.cut();
        setTimeout(() => line.restore(), 500);
        return "ship";
      },
    });
    // The first read of the asking run fails as a lost connection does.
    const owns = (session as any).owns.bind(session);
    (session as any).owns = async (...args: unknown[]) => {
      if (failed) return owns(...args);
      failed = true;
      throw new Error("no answer");
    };
    await expect(
      session.prompt("ignored", {
        timeoutMs: 30_000,
        turn: {
          runId: "run_ask",
          stepRunId: "run_ask_step",
          delegationId: "run_ask_step",
          nodeId: "hand",
          attempt: 1,
          followUp: 0,
          task: "report",
          deliverables: [],
        },
      }),
    ).resolves.toMatchObject({ stopReason: "end_turn" });
    expect(failed).toBe(true);
    expect(asked).toBe(1);
    const runId = side.read("run_ask")!.remoteRunId!;
    const { events } = await call(remote, "runs.events", { runId, limit: 200 });
    expect(events.filter((e: { type: string }) => e.type === "human.answered")).toHaveLength(1);
    await session.close();
  }, 60_000);

  it("stops what ended parents left, and leaves alone what a parent still uses", async () => {
    const side = await parentSide();
    const [ended, active, open, lost] = await Promise.all([longRun(), longRun(), longRun(), longRun()]);
    side.receipt("run_ended", { state: "admitted", remoteRunId: ended });
    side.receipt("run_active", { state: "admitted", remoteRunId: active });
    side.receipt("run_open", { state: "admitted", remoteRunId: open });
    // Its parent's status cannot be read: never guessed to have ended.
    side.receipt("run_unknown", { state: "admitted", remoteRunId: active });
    // Decided already, so it is stopped whatever its parent does now.
    side.receipt("run_active_cancelled", { state: "cancel-pending", remoteRunId: lost });
    const activity = new DelegationActivity();
    let end!: () => void;
    activity.opened("box", "run_open", new Promise<void>((resolve) => (end = resolve)));
    const cleanup = side.start({
      activity,
      parentActive: async (runId) => {
        if (runId === "run_unknown") throw new Error("the log could not be read");
        return runId.startsWith("run_active");
      },
    });
    try {
      await reaches(remote, ended, "cancelled");
      await reaches(remote, lost, "cancelled");
      await until("both to settle", async () => (side.receipts.open().receipts.length === 3 ? true : undefined));
      await pause(300);
      expect(await statusOf(remote, active)).toBe("running");
      expect(await statusOf(remote, open)).toBe("running");
      expect(side.read("run_active")).toMatchObject({ state: "admitted", revision: 0 });
      // Once its session is over it counts as left behind too.
      end();
      await reaches(remote, open, "cancelled");
      // Nothing is dialled while nothing is left to settle.
      await until("it to settle", async () => (side.read("run_open")?.state === "settled" ? true : undefined));
      await pause(100);
      const dialled = side.dialled.count;
      await pause(400);
      expect(side.dialled.count).toBe(dialled);
    } finally {
      await cleanup.close();
      await call(remote, "runs.cancel", { runId: active });
    }
  }, 90_000);

  it("fences an admission whose answer never came, or stops the run it made", async () => {
    const side = await parentSide();
    const made = side.receipt("run_made", { state: "submitting" });
    const never = side.receipt("run_never", { state: "submitting" });
    side.receipt("run_reserved", { state: "reserved" });
    const runId = await longRun(made.key);
    const cleanup = side.start();
    try {
      await reaches(remote, runId, "cancelled");
      await until("all to settle", async () => (side.receipts.open().receipts.length === 0 ? true : undefined));
    } finally {
      await cleanup.close();
    }
    expect(side.read("run_made")).toMatchObject({ state: "settled", outcome: "cancelled", remoteRunId: runId });
    expect(side.read("run_never")).toMatchObject({ state: "settled", outcome: "never-admitted" });
    expect(side.read("run_reserved")).toBeUndefined();
    // The fenced key admits nothing, however late it arrives.
    const late = await remote.call(
      "runs.admit",
      { workflowId: "w-long", vars: { prompt: "report" }, idempotencyKey: never.key },
      token,
    );
    expect(late.ok).toBe(false);
  }, 60_000);

  it("waits while the worker cannot be reached, and goes on when a session opens there", async () => {
    const side = await parentSide();
    const runId = await longRun();
    side.receipt("run_down", { state: "cancel-pending", remoteRunId: runId });
    const activity = new DelegationActivity();
    line.cut();
    const cleanup = side.start({ activity });
    try {
      await until("a first attempt", async () => (side.dialled.count > 0 ? true : undefined));
      await pause(500);
      // One attempt, then a wait: a worker that is down is not dialled at every look.
      expect(side.dialled.count).toBe(1);
      expect(side.read("run_down")).toMatchObject({ state: "cancel-pending" });
      line.restore();
      activity.opened("box", undefined, Promise.resolve());
      await reaches(remote, runId, "cancelled", 3_000);
    } finally {
      line.restore();
      await cleanup.close();
    }
  }, 60_000);

  it("settles nothing on a connection whose daemon did not prove to be the enrolled one", async () => {
    const side = await parentSide();
    const running = await longRun();
    side.receipt("run_swapped", { state: "admitted", remoteRunId: running });
    side.receipt("run_unanswered", { state: "submitting" });
    const between = await wire(remote.port);
    // The enrolled daemon proves itself and is gone before the first cancel or fence. From then on
    // another workspace answers at its address, and takes the same credential.
    let swapped = true;
    between.rule = ({ method, connection }) => {
      if (!swapped) return undefined;
      if (connection === 1) return method === "hello" || method === "operator.discover" ? undefined : "drop";
      return (result) => {
        if (method === "hello") result.identity.workspaceId = randomUUID();
        if (method === "operator.discover") result.target.workspaceId = randomUUID();
      };
    };
    const activity = new DelegationActivity();
    const cleanup = side.start({
      activity,
      tunnel: () =>
        ({
          open: async () => "",
          connect: () => connect(between.port, "127.0.0.1"),
          state: { phase: "open" },
          close: async () => undefined,
        }) as unknown as SshTunnel,
    });
    try {
      const attempt = async (connections: number) => {
        activity.opened("box", undefined, Promise.resolve());
        return between.calls.some((c) => c.connection > connections) ? true : undefined;
      };
      await until("the connection to be lost", () => attempt(0));
      await until("a later attempt", () => attempt(2));
      const later = between.calls.filter((c) => c.connection > 1).map((c) => c.method);
      expect(new Set(later)).toEqual(new Set(["hello"]));
      expect(await statusOf(remote, running)).toBe("running");
      for (const run of ["run_swapped", "run_unanswered"]) expect(side.read(run)?.state).not.toBe("settled");
      // The enrolled daemon is back: proven on a new connection, it is settled with.
      swapped = false;
      await until("both to settle", async () => {
        activity.opened("box", undefined, Promise.resolve());
        return side.receipts.open().receipts.length === 0 ? true : undefined;
      });
      expect(await statusOf(remote, running)).toBe("cancelled");
      expect(side.read("run_unanswered")).toMatchObject({ outcome: "never-admitted" });
    } finally {
      await cleanup.close();
      await between.close();
    }
  }, 60_000);

  it.each([
    { how: "the parent's signal", reachable: true, given: "late" },
    { how: "the parent's signal", reachable: false, given: "late" },
    { how: "session.cancel()", reachable: true, given: "late" },
    { how: "session.cancel()", reachable: false, given: "before" },
    { how: "the turn's timeout", reachable: false, given: "late" },
  ])(
    "sends no answer once it cancels by $how (reachable: $reachable, answer: $given)",
    async (row) => {
      const side = await parentSide();
      // Its own: the worker replays a key it knows.
      const runId = `run_late_${randomUUID()}`;
      const between = await wire(remote.port);
      const answer = deferred<string>();
      const asked = deferred<AbortSignal | undefined>();
      const session = await openDaemonSession({
        agent: AgentSpecSchema.parse({ id: "to", type: "orrery-daemon", profile: "box", workflow: "w-gated" }),
        host: new LocalHost({ id: "local", type: "local" }),
        cwd: tmpdir(),
        profile: "box",
        remoteName: "Box",
        transport: {
          connect: () => connect(between.port, "127.0.0.1"),
          failed: () => undefined,
          close: async () => undefined,
        },
        token,
        binding: bindingOf("w-gated"),
        receipts: side.receipts,
        pollMs: 50,
        askPermission: (_request, invocation) => {
          asked.resolve(invocation?.signal);
          return answer.promise;
        },
      });
      const parent = new AbortController();
      const turn = session.prompt("ignored", {
        timeoutMs: row.how === "the turn's timeout" ? 3_000 : 30_000,
        signal: parent.signal,
        turn: {
          runId,
          stepRunId: `${runId}_step`,
          delegationId: `${runId}_step`,
          nodeId: "hand",
          attempt: 1,
          followUp: 0,
          task: "report",
          deliverables: [],
        },
      });
      turn.catch(() => undefined);
      const signal = await asked.promise;
      const sent = () => between.calls.filter((c) => c.method === "inputs.answer").length;
      if (!row.reachable) between.rule = () => "drop";
      if (row.given === "before") {
        // Lost on the way, and kept to be sent again.
        answer.resolve("ship");
        await until("the answer to be lost", async () => (sent() > 0 ? true : undefined));
      }
      // A cancel that is not confirmed yet: the remote is asked, and its answer does not arrive.
      if (row.reachable) between.rule = ({ method }) => (method === "runs.cancel" ? "drop" : undefined);
      if (row.how === "session.cancel()") void session.cancel();
      else if (row.how === "the parent's signal") parent.abort();
      await until("the cancel", async () => (between.calls.some((c) => c.method === "runs.cancel") ? true : undefined));
      expect(signal?.aborted).toBe(true);
      const before = sent();
      answer.resolve("ship");
      await pause(300);
      between.rule = () => undefined;
      const ended = await turn.then(
        (result) => result.stopReason,
        (error: { code?: string }) => error.code,
      );
      expect(ended).toBe(row.how === "the turn's timeout" ? "STEP_TIMEOUT" : "cancelled");
      expect(sent()).toBe(before);
      const { remoteRunId } = side.read(runId)!;
      expect(await statusOf(remote, remoteRunId!)).toBe("cancelled");
      const { events } = await call(remote, "runs.events", { runId: remoteRunId, limit: 200 });
      expect(events.filter((e: { type: string }) => e.type === "human.answered")).toEqual([]);
      await session.close();
      await between.close();
    },
    60_000,
  );

  it("does not hold up a daemon that stops while the worker does not answer", async () => {
    // ssh that never connects, then a daemon behind it that takes calls and says nothing.
    const silent = createServer(() => undefined);
    await new Promise<void>((resolve) => silent.listen(0, "127.0.0.1", resolve));
    const port = (silent.address() as { port: number }).port;
    try {
      for (const opens of [false, true]) {
        const side = await parentSide();
        side.receipt("run_silent", { state: "cancel-pending", remoteRunId: "run_1" });
        const reached = deferred<void>();
        const cleanup = side.start({
          tunnel: () => {
            const closed = deferred<string>();
            closed.promise.catch(() => undefined);
            return {
              open: async () => {
                if (opens) return "";
                reached.resolve();
                return closed.promise;
              },
              connect: () => {
                const socket = connect(port, "127.0.0.1");
                socket.on("connect", () => reached.resolve());
                return socket;
              },
              state: { phase: "open" },
              close: async () => closed.reject(new Error("closed")),
            } as unknown as SshTunnel;
          },
        });
        await reached.promise;
        await pause(100);
        const since = Date.now();
        await cleanup.close();
        expect(Date.now() - since).toBeLessThan(2_000);
        expect(side.read("run_silent")).toMatchObject({ state: "cancel-pending", revision: 0 });
      }
    } finally {
      silent.close();
    }
  }, 60_000);

  it("acts under a later enrollment of the same workspace only", async () => {
    // An identity that is not limited to its own runs.
    const other = await issue("parent-renewed", "operator");
    const principalId = (await call(remote, "operator.discover", {}, other)).principalId as string;
    expect(principalId).not.toBe(scope.principalId);
    const side = await parentSide({ token: other, principalId });
    const runId = await longRun();
    side.receipt("run_known", { state: "admitted", remoteRunId: runId });
    // Only the principal that sent a key can fence it: this one stays for that principal.
    side.receipt("run_unanswered", { state: "submitting" });
    const cleanup = side.start();
    try {
      await reaches(remote, runId, "cancelled");
      await until("it to settle", async () => (side.read("run_known")?.state === "settled" ? true : undefined));
      expect(side.read("run_unanswered")).toMatchObject({ state: "submitting", revision: 0 });
    } finally {
      await cleanup.close();
    }

    const elsewhere = await parentSide({ workspaceId: "another-workspace" });
    elsewhere.receipt("run_elsewhere", { state: "admitted", remoteRunId: runId });
    const idle = elsewhere.start();
    await pause(400);
    await idle.close();
    expect(elsewhere.dialled.count).toBe(0);
    expect(elsewhere.read("run_elsewhere")).toMatchObject({ state: "admitted", revision: 0 });
  }, 60_000);

  it("leaves a run open that the identity enrolled now may not see", async () => {
    const other = await issue("parent-limited");
    const principalId = (await call(remote, "operator.discover", {}, other)).principalId as string;
    const side = await parentSide({ token: other, principalId });
    const runId = await longRun();
    side.receipt("run_hidden", { state: "admitted", remoteRunId: runId });
    const cleanup = side.start();
    await until("the attempt", async () => (side.read("run_hidden")?.state === "cancel-pending" ? true : undefined));
    await pause(1_000);
    await cleanup.close();
    expect(await statusOf(remote, runId)).toBe("running");
    expect(side.read("run_hidden")).toMatchObject({ state: "cancel-pending" });
    // The principal that started it may.
    const renewed = await parentSide();
    renewed.receipt("run_hidden", { state: "cancel-pending", remoteRunId: runId });
    const again = renewed.start();
    try {
      await reaches(remote, runId, "cancelled");
    } finally {
      await again.close();
    }
  }, 60_000);

  it("does not call work stopped that an enrollment replaced meanwhile may not settle", async () => {
    const other = await issue("parent-replaced", "operator");
    const principalId = (await call(remote, "operator.discover", {}, other)).principalId as string;
    const side = await parentSide();
    side.receipt("run_known", { state: "admitted", remoteRunId: await longRun() });
    side.receipt("run_unanswered", { state: "submitting" });
    const said: [string, unknown][] = [];
    const log = (message: string, fields?: unknown) => void said.push([message, fields]);
    const logger = { debug: log, info: log, warn: log, error: log, child: () => logger } as unknown as Logger;
    // The first attempt fails. The next reads the record, asks the clock whether its wait is over, and only then
    // connects: the enrollment is replaced in between, and may no longer fence the unanswered admission.
    let dials = 0;
    let asked = 0;
    const cleanup = side.start({
      logger,
      tunnel: () =>
        ({
          open: async () => {
            if (++dials === 1) throw new Error("down");
            return "";
          },
          connect: () => connect(line.port, "127.0.0.1"),
          state: { phase: "open" },
          close: async () => undefined,
        }) as unknown as SshTunnel,
      clock: {
        now: () => {
          if (dials > 0 && ++asked === 2) side.enroll({ token: other, principalId });
          return Date.now() + (asked > 1 ? 60_000 : 0);
        },
        isoNow: () => new Date().toISOString(),
      },
    });
    try {
      const stopped = "work left on a remote by ended runs was stopped";
      await until("it to say so", async () => said.find(([message]) => message === stopped));
      expect(said.filter(([message]) => message === stopped)).toEqual([[stopped, { remote: "box", delegations: 1 }]]);
      expect(side.read("run_known")).toMatchObject({ state: "settled" });
      expect(side.read("run_unanswered")).toMatchObject({ state: "submitting", revision: 0 });
    } finally {
      await cleanup.close();
    }
  }, 60_000);

  it("counts only the delegations of parents that still go on, and any it cannot read", async () => {
    const side = await parentSide();
    side.receipt("run_a", { state: "admitted", remoteRunId: "run_1" });
    side.receipt("run_b", { state: "cancel-pending", remoteRunId: "run_2" });
    side.receipt("run_c", { state: "settled", outcome: "succeeded", remoteRunId: "run_3" });
    side.receipt("run_d", { state: "admitted", remoteRunId: "run_4", profile: "other" });
    const active = async (runId: string) => runId === "run_a";
    expect(await side.receipts.inUse("box")).toBe(2);
    expect(await side.receipts.inUse("box", active)).toBe(1);
    expect(await side.receipts.inUse("box", async () => false)).toBe(0);
    expect(await side.receipts.inUse("box", active, "another-credential")).toBe(0);
    // A settled file that is replaced is read again.
    const settled = side.read("run_c")!;
    const { version: _v, updatedAt: _u, outcome: _o, ...rest } = settled;
    side.receipts.write({ ...rest, state: "admitted" });
    expect(await side.receipts.inUse("box")).toBe(3);
    writeFileSync(join(side.receipts.dir, "torn.json"), "{");
    expect(await side.receipts.inUse("box", async () => false)).toBe(1);
  });
});
