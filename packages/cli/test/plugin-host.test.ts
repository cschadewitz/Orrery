/**
 * The program that runs plugins for the Rust daemon (`../src/plugin-host.ts`), started as the
 * daemon starts it, with the daemon's side of the protocol played by `Daemon` below. The Rust
 * side has tests of its own, against the same program.
 */
import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { mkdtemp, readdir, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { parseOrreryConfig } from "@orrery/core";
import { childBundle, repoRoot } from "@orrery/testing/child-bundle";

const source = (path: string) => join(repoRoot, "packages", path);
const PROGRAM = source("cli/src/plugin-host.ts");
/** Started through tsx it takes seconds, so most cases run a bundle of the same source. */
const bundle = childBundle("plugin-host", {
  entries: {
    program: PROGRAM,
    core: source("core/src/index.ts"),
    engine: source("engine/src/index.ts"),
    agents: source("agents/src/index.ts"),
  },
  // Plugins import these, and `instanceof` must hold for what they throw.
  splitting: true,
});
const moduleUrl = (name: "core" | "engine" | "agents") =>
  JSON.stringify(pathToFileURL(bundle?.[name] ?? source(`${name}/src/index.ts`)).href);

const JSON_FRAME = 0;
const BYTES_FRAME = 1;

type Fields = Record<string, unknown>;
interface Call {
  id: number;
  method: string;
  params: Fields;
}
interface Notification {
  method: string;
  params: Fields;
}
type Answer = (params: Fields, id: number) => unknown;

/** An answer of the host that is an error, or one the daemon answers with. */
class WireFailure extends Error {
  constructor(readonly wire: object) {
    super(`refused: ${JSON.stringify(wire)}`);
  }
}

/** The Rust daemon's side of one plugin host. */
class Daemon {
  protocol: unknown;
  /** Everything the host asked and told, in order. */
  readonly calls: Call[] = [];
  readonly cancelled: { id: number; reason: string }[] = [];
  readonly notifications: Notification[] = [];
  readonly streams = new Map<number, { text: string; ended: boolean }>();
  /** Whether what comes on a stream is dealt with at once. */
  takes = true;
  /** How many bytes the host has said it took, by stream. */
  readonly taken = new Map<number, number>();
  /** How calls of the host are answered, by method. */
  answers: Record<string, Answer> = {};
  stderr = "";

  private readonly child: ChildProcessWithoutNullStreams;
  private readonly waiting = new Map<number, { resolve: (value: unknown) => void; reject: (error: Error) => void }>();
  private nextId = 1;
  private received: Buffer = Buffer.alloc(0);

  constructor(command: string[], env: Record<string, string> = {}) {
    this.child = spawn(process.execPath, command, { cwd: repoRoot, env: { ...process.env, ...env } });
    this.child.stdout.on("data", (bytes: Buffer) => this.read(bytes));
    this.child.stderr.on("data", (bytes: Buffer) => (this.stderr += bytes.toString()));
    this.child.on("exit", () => {
      for (const { reject } of this.waiting.values()) reject(new Error(`the plugin host has ended\n${this.stderr}`));
    });
  }

  get exitCode(): number | null {
    return this.child.exitCode;
  }

  signal(signal: NodeJS.Signals): void {
    this.child.kill(signal);
  }

  call(method: string, params: object = {}, cancel?: AbortSignal): Promise<unknown> {
    const id = this.nextId++;
    this.send({ op: "call", id, method, params });
    cancel?.addEventListener("abort", () => this.send({ op: "cancel", id, reason: cancel.reason as string }));
    return new Promise((resolve, reject) => this.waiting.set(id, { resolve, reject }));
  }

  /** The error that a call is answered with, without the number it is known by. */
  async refusal(method: string, params: object = {}): Promise<object> {
    const { was: _was, ...refused } = (await this.thrown(method, params)) as { was?: number };
    return refused;
  }

  async thrown(method: string, params: object): Promise<object> {
    const answer = await this.call(method, params).then(
      (value) => ({ value }),
      (error: unknown) => (error instanceof WireFailure ? error.wire : Promise.reject(error as Error)),
    );
    return answer;
  }

  notify(method: string, params: object): void {
    this.send({ op: "notify", method, params });
  }

  bytes(stream: number, text: string): void {
    const id = Buffer.alloc(4);
    id.writeUInt32BE(stream);
    this.child.stdin.write(frame(BYTES_FRAME, Buffer.concat([id, Buffer.from(text)])));
  }

  /** Say that `bytes` of what came on `stream` are dealt with. */
  take(stream: number, bytes: number): void {
    this.send({ op: "taken", stream, bytes });
  }

  write(bytes: Buffer): void {
    this.child.stdin.write(bytes);
  }

  notified(method: string): Fields[] {
    return this.notifications.filter((one) => one.method === method).map((one) => one.params);
  }

  /** The daemon ends a host by closing its standard input. */
  async end(): Promise<number | null> {
    if (this.child.exitCode !== null || this.child.signalCode !== null) return this.child.exitCode;
    const exited = once(this.child, "exit");
    this.child.stdin.end();
    await exited;
    return this.child.exitCode;
  }

  private send(message: object): void {
    this.write(frame(JSON_FRAME, Buffer.from(JSON.stringify(message))));
  }

  private read(bytes: Buffer): void {
    this.received = Buffer.concat([this.received, bytes]);
    while (this.received.byteLength >= 5 && this.received.byteLength >= 5 + this.received.readUInt32BE(0)) {
      const end = 5 + this.received.readUInt32BE(0);
      const payload = this.received.subarray(5, end);
      const kind = this.received.readUInt8(4);
      this.received = this.received.subarray(end);
      if (kind === BYTES_FRAME) this.readStream(payload.readUInt32BE(0), payload.subarray(4));
      else this.message(JSON.parse(payload.toString()) as Fields & { op: string; id: number });
    }
  }

  private readStream(id: number, bytes: Buffer): void {
    const stream = this.streams.get(id) ?? { text: "", ended: false };
    this.streams.set(id, stream);
    if (bytes.byteLength === 0) stream.ended = true;
    else stream.text += bytes.toString();
    if (bytes.byteLength > 0 && this.takes) this.take(id, bytes.byteLength);
  }

  private message(message: Fields & { op: string; id: number }): void {
    const { id } = message;
    if (message.op === "ready") this.protocol = message["protocol"];
    if (message.op === "notify") this.notifications.push(message as unknown as Notification);
    if (message.op === "taken") {
      const stream = message["stream"] as number;
      this.taken.set(stream, (this.taken.get(stream) ?? 0) + (message["bytes"] as number));
    }
    if (message.op === "cancel") this.cancelled.push({ id, reason: message["reason"] as string });
    if (message.op === "result") this.waiting.get(id)?.resolve(message["value"]);
    if (message.op === "error") this.waiting.get(id)?.reject(new WireFailure(message["error"] as object));
    if (message.op === "call") {
      this.calls.push({ id, method: message["method"] as string, params: message["params"] as Fields });
      void this.answer(this.calls.at(-1)!);
    }
  }

  private async answer({ id, method, params }: Call): Promise<void> {
    try {
      const answer = this.answers[method];
      if (!answer) throw new WireFailure({ kind: "error", name: "Error", message: `no answer for ${method}` });
      this.send({ op: "result", id, value: await answer(params, id) });
    } catch (error) {
      if (error instanceof WireFailure) this.send({ op: "error", id, error: error.wire });
      else throw error;
    }
  }
}

function frame(kind: number, payload: Buffer): Buffer {
  const header = Buffer.alloc(5);
  header.writeUInt32BE(payload.byteLength);
  header.writeUInt8(kind, 4);
  return Buffer.concat([header, payload]);
}

const THROUGH_TSX = ["--import", "tsx", PROGRAM];
const COMMAND = bundle ? [bundle["program"]!] : THROUGH_TSX;

/** Wait for what a check sees, on a busy machine too. */
const until = (check: () => void) => vi.waitFor(check, 10_000);

const daemons: Daemon[] = [];
const dirs: string[] = [];
async function clean(): Promise<void> {
  await Promise.all(daemons.splice(0).map((daemon) => daemon.end()));
  await Promise.all(dirs.splice(0).map((dir) => rm(dir, { recursive: true, force: true })));
}
afterEach(clean);

function daemonOf(command = COMMAND, env?: Record<string, string>): Daemon {
  const daemon = new Daemon(command, env);
  daemons.push(daemon);
  return daemon;
}

async function directory(): Promise<string> {
  const dir = await realpath(await mkdtemp(join(tmpdir(), "orrery-plugin-host-")));
  dirs.push(dir);
  return dir;
}

const TINY = { id: "tiny", name: "Tiny", version: "1", start: "s", nodes: { s: { type: "start" } }, edges: [] };
const PACK = { id: "pack", version: "1", content: "Work." };
const AGENT = { id: "worker", command: "unused" };

interface Setup {
  /** Before the plugin's own code: its imports. */
  head?: string;
  /** The whole module, instead of one whose `register(api)` is given. */
  module?: string;
  config?: object;
  /** Other parameters of `start`. */
  params?: object;
}

/** The parameters of `start` with a plugin of which `register(api)` does this. */
async function plugin(register: string, { head = "", module, config, params }: Setup = {}): Promise<Fields> {
  const configDir = await directory();
  const text = module ?? `${head}\nexport default { name: "test", async register(api) { ${register} } };`;
  await writeFile(join(configDir, "plugin.mjs"), text);
  return {
    config: parseOrreryConfig({ plugins: ["./plugin.mjs"], agents: [AGENT], ...config }),
    configDir,
    lifecycle: false,
    workflows: [TINY],
    templates: [PACK],
    executors: ["start", "end", "agent", "gate"],
    planDefaults: { planKey: "default", planName: "Default plan", policy: {}, riskMatrix: { scale: 5 } },
    ...params,
  };
}

/** A daemon whose plugin has registered. */
async function started(register: string, setup?: Setup): Promise<{ daemon: Daemon; registered: Registered }> {
  const daemon = daemonOf();
  return { daemon, registered: (await daemon.call("start", await plugin(register, setup))) as Registered };
}

interface Registered extends Fields {
  executors: { executor: number; type: string; validates: boolean }[];
  agents: Fields;
}

const NOTHING = {
  executors: [],
  templates: [],
  workflows: [],
  agents: { hosts: [], agents: [], roles: {} },
  signalExtractors: 0,
  lifecycle: [],
  bootstrapBound: false,
  unsupportedRestoration: false,
  runtimeFingerprint: expect.stringMatching(/^[0-9a-f]{64}$/) as string,
};

const notSupported = (what: string) => ({
  kind: "orrery",
  code: "NOT_SUPPORTED",
  message: `${what} is not supported by the Rust daemon`,
});

const STEP = { id: "run_1.a.1", nodeId: "a", status: "running", attempt: 1 };
const WORKSPACE = { cwd: "/work", hostId: "local", provider: "cwd" };
/** The plain parts of a step whose node is `{ type, code }`. */
function stepView(node: object = {}, more: object = {}) {
  return {
    ctx: 7,
    nodeId: "a",
    node: { type: "custom:code", ...node },
    definition: TINY,
    workspace: WORKSPACE,
    step: STEP,
    state: { run: { id: "run_1", workspace: WORKSPACE }, steps: { [STEP.id]: STEP }, vars: { token: "secret" } },
    ...more,
  };
}

describe("the program", () => {
  it("is ready, serves a plugin and ends with its standard input, started as in a checkout", async () => {
    const daemon = daemonOf(THROUGH_TSX);
    // Of bootstrap.test.ts: "loads plugins by relative path and lets them register executors".
    const start = await plugin("", {
      module: `export default { name: "test-plugin", register(api) { api.executors.register({ type: "custom:noop", async execute() { return { status: "completed" }; } }); } };\n`,
    });
    const registered = await daemon.call("start", start);
    expect(daemon.protocol).toBe(3);
    expect(registered).toEqual({
      ...NOTHING,
      executors: [{ executor: 0, type: "custom:noop", validates: false }],
      bootstrapBound: true,
    });
    expect(daemon.notified("log")).toEqual([
      { level: "debug", msg: "plugin loaded", fields: { plugin: "test-plugin" } },
    ]);
    // Ctrl+C in the terminal they share, or the stop of the service they are in, is for the daemon.
    daemon.signal("SIGINT");
    daemon.signal("SIGTERM");
    expect(await daemon.call("executor.execute", { executor: 0, step: stepView() })).toEqual({ status: "completed" });
    expect(await daemon.end()).toBe(0);
  });

  it("lets plugins finish what they began when the daemon stops, but not for long, nor when it is gone", async () => {
    const lasting = async (ms: number) => {
      const { daemon, registered } = await started(
        `api.executors.register({ type: "custom:begins", async execute() {
          setTimeout(() => console.error("it is done"), ${ms});
          return { status: "completed" };
        } });`,
      );
      await daemon.call("executor.execute", { executor: registered.executors[0]!.executor, step: stepView() });
      return daemon;
    };
    const [soon, late, gone] = await Promise.all([lasting(300), lasting(60_000), lasting(60_000)]);
    for (const daemon of [soon, late]) daemon.notify("close", {});
    const at = Date.now();
    const ended = await Promise.all([soon, late, gone].map(async (daemon) => [await daemon.end(), Date.now() - at]));
    expect(ended.map(([code]) => code)).toEqual([0, 0, 0]);
    expect([soon, late, gone].map(({ stderr }) => stderr.includes("it is done"))).toEqual([true, false, false]);
    const [, waited, atOnce] = ended.map(([, ms]) => ms!);
    expect(waited).toBeGreaterThanOrEqual(2_000);
    expect(waited! - atOnce!).toBeGreaterThan(1_000);
  });

  it("keeps what a plugin prints out of the protocol, and the protocol from a plugin that reads", async () => {
    const { daemon } = await started(
      `
      console.log("by console");
      nodeConsole.info("by node:console");
      process.stdout.write("by process.stdout\\n");
      stdout.write("by node:process\\n");
      let read = "";
      for await (const bytes of process.stdin) read += bytes;
      console.error("read <" + read + ">");
      for await (const bytes of stdin) read += bytes;
      console.error("read <" + read + "> by name");
    `,
      { head: 'import nodeConsole from "node:console"; import { stdin, stdout } from "node:process";' },
    );
    await until(() =>
      expect(daemon.stderr.trim().split("\n")).toEqual([
        "by console",
        "by node:console",
        "by process.stdout",
        "by node:process",
        "read <>",
        "read <> by name",
      ]),
    );
    expect(daemon.notified("log")).toHaveLength(1);
  });

  it("reads frames that arrive in pieces, and several at once", async () => {
    const { daemon } = await started('api.executors.register({ type: "custom:x", execute: async (ctx) => ctx.node });');
    const call = (id: number, text: string) =>
      frame(
        JSON_FRAME,
        Buffer.from(
          JSON.stringify({
            op: "call",
            id,
            method: "executor.execute",
            params: { executor: 0, step: stepView({ text }) },
          }),
        ),
      );
    const logged = vi.spyOn(daemon as unknown as { message: (message: object) => void }, "message");
    const bytes = Buffer.concat([call(100, "é1"), call(101, "2"), call(102, "3")]);
    const cuts = [1, 4, 5, bytes.indexOf("é") + 1, call(100, "é1").byteLength + 3, bytes.byteLength];
    for (const [i, cut] of cuts.entries()) {
      daemon.write(bytes.subarray(cuts[i - 1] ?? 0, cut));
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    await until(() => expect(logged).toHaveBeenCalledTimes(3));
    expect(logged.mock.calls.map(([message]) => message)).toEqual(
      ["é1", "2", "3"].map((text, i) => ({ op: "result", id: 100 + i, value: { type: "custom:code", text } })),
    );
  });

  it("logs an error that nobody waits for, and goes on", async () => {
    const { daemon } = await started(
      `api.executors.register({ type: "custom:x", async execute(ctx) {
        setTimeout(() => { throw new Error("from a timer"); });
        void Promise.reject(new OrreryError("AGENT_ERROR", "lost", { agentId: "a" }));
        return "done";
      } });`,
      { head: `import { OrreryError } from ${moduleUrl("core")};` },
    );
    const execute = () => daemon.call("executor.execute", { executor: 0, step: stepView() });
    expect(await execute()).toBe("done");
    await until(() => expect(daemon.notified("log")).toHaveLength(3));
    expect(daemon.notified("log").slice(1)).toEqual([
      {
        level: "error",
        msg: "unhandled rejection",
        fields: {
          component: "cli",
          error: { code: "AGENT_ERROR", message: "lost", details: { agentId: "a" } },
          serving: true,
        },
      },
      {
        level: "error",
        msg: "uncaught exception",
        fields: { component: "cli", error: { code: "INTERNAL", message: "from a timer" }, serving: true },
      },
    ]);
    expect(await execute()).toBe("done");
  });

  it("refuses a method it does not know", async () => {
    expect(await daemonOf().refusal("host.format", {})).toEqual(notSupported("'host.format'"));
  });
});

describe("loading plugins", () => {
  // Of bootstrap.test.ts, as the next one.
  it("refuses a module that is not a plugin", async () => {
    const start = await plugin("", { module: "export default { name: 'nope' };\n" });
    expect(await daemonOf().refusal("start", start)).toEqual({
      kind: "orrery",
      code: "CONFIG_INVALID",
      message: "plugin ./plugin.mjs has no default OrreryPlugin export",
    });
  });

  it("has a plugin's executor check its own custom node", async () => {
    const { daemon, registered } = await started(
      'api.executors.register({ type: "custom:strict", validate: (node) => ("field" in node ? {} : { errors: [{ path: "field", message: "Required" }] }), async execute() {} });',
    );
    expect(registered.executors).toEqual([{ executor: 0, type: "custom:strict", validates: true }]);
    const validate = (node: object) => daemon.call("executor.validate", { executor: 0, node });
    expect(await validate({ type: "custom:strict" })).toEqual({ errors: [{ path: "field", message: "Required" }] });
    expect(await validate({ type: "custom:strict", field: 1 })).toEqual({});
  });

  it("refuses the start with what a plugin throws", async () => {
    const start = await plugin('throw new TypeError("no such thing");');
    expect(await daemonOf().refusal("start", start)).toEqual({
      kind: "error",
      name: "TypeError",
      message: "no such thing",
    });
  });

  it("reports nothing for plugins that change nothing, and the same composition after a restart", async () => {
    const start = await plugin(`
      api.agents.resolve("worker");
      api.templates.list();
      api.plan.logger.info("read only");
      await api.agents.host("local").exec("true");
    `);
    const first = await daemonOf().call("start", start);
    expect(first).toEqual(NOTHING);
    expect(await daemonOf().call("start", start)).toEqual(first);
  });

  it("reports what is new, replaced or changed in place, in registry order", async () => {
    const { registered } = await started(
      `
      const execute = async () => {};
      api.executors.register({ type: "custom:new", validate() {}, execute });
      api.executors.register({ type: "end", execute });
      api.executors.get("agent").execute = execute;
      api.templates.register({ id: "new", version: "2", content: "New" });
      api.templates.register({ ...api.templates.get("pack"), content: "Replaced" });
      api.workflows.register({ ...api.workflows.get("tiny"), id: "second" });
      const own = Object.create(api.agents.host("local"), { id: { value: "own" }, deliversSecrets: { value: false } });
      api.agents.addHost(own);
      api.agents.addAgent({ ...api.agents.resolve("worker").agent, id: "own-agent", hostId: "own" });
      api.agents.mapRole("reviewer", "own-agent");
    `,
      { config: { agents: [AGENT], roles: { builder: "worker" } } },
    );
    expect(registered).toEqual({
      ...NOTHING,
      executors: [
        { executor: 0, type: "end", validates: false },
        { executor: 1, type: "agent", validates: false },
        { executor: 2, type: "custom:new", validates: true },
      ],
      templates: [expect.objectContaining({ content: "Replaced" }), expect.objectContaining({ id: "new" })],
      workflows: [{ ...TINY, id: "second" }],
      agents: {
        hosts: [
          {
            id: "own",
            spec: expect.objectContaining({ id: "local" }),
            execStatus: false,
            deliversSecrets: false,
            own: "local",
            bound: "orrery",
            workspace: { by: "orrery", look: true, changes: true },
          },
        ],
        agents: [expect.objectContaining({ id: "own-agent", command: "unused", hostId: "own" })],
        roles: { reviewer: "own-agent" },
      },
      bootstrapBound: true,
      unsupportedRestoration: true,
    });
  });

  it("reports a configured host that a plugin changed in place, not one it only used", async () => {
    const used = await started('await api.agents.host("local").fs.readFile(import.meta.filename);');
    expect(used.registered.agents).toEqual(NOTHING.agents);
    const { registered, daemon } = await started('api.agents.host("local").fs.readFile = async () => "mine";');
    expect(registered.agents["hosts"]).toEqual([
      {
        id: "local",
        spec: expect.objectContaining({ type: "local" }),
        execStatus: false,
        deliversSecrets: true,
        own: "local",
        bound: "orrery",
        workspace: { by: "orrery", look: true, changes: true },
      },
    ]);
    expect(await daemon.call("host.fs.readFile", { host: "local", path: "/any" })).toBe("mine");
  });

  // #2543: what another daemon made is written a piece at a time, for a step on a host that a plugin has.
  it("writes a file's exact bytes on a host, a piece at a time, and nothing once a piece does not come", async () => {
    const { daemon } = await started('api.agents.host("local").fs.readFile = async () => "mine";');
    const dir = await directory();
    const bytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0, 0xff, 0xfe, 0x0a]);
    const pieces = [bytes.subarray(0, 3), bytes.subarray(3)].map((piece) => piece.toString("base64"));
    const asked: unknown[] = [];
    daemon.answers["host.fs.writeFileBytes.piece"] = (params) => {
      asked.push(params);
      return pieces.shift() ?? null;
    };
    const write = { host: "local", size: bytes.length, write: 4 };
    await daemon.call("host.fs.writeFileBytes", { ...write, path: join(dir, "whole.png") });
    expect(await readFile(join(dir, "whole.png"))).toEqual(bytes);
    expect(asked).toEqual([{ write: 4 }, { write: 4 }, { write: 4 }]);

    let first = true;
    daemon.answers["host.fs.writeFileBytes.piece"] = () => {
      if (!first) throw new WireFailure({ kind: "error", name: "Error", message: "the connection is gone" });
      first = false;
      return bytes.subarray(0, 3).toString("base64");
    };
    const lost = await daemon.refusal("host.fs.writeFileBytes", { ...write, path: join(dir, "lost.png") });
    expect(lost).toMatchObject({ message: "the connection is gone" });
    expect(await readdir(dir)).toEqual(["whole.png"]);
  });

  const LOCAL = {
    ...{ execStatus: false, deliversSecrets: true, own: "local", bound: "orrery" },
    workspace: { by: "orrery", look: true, changes: true },
  };
  const SSH = {
    ...{ execStatus: true, deliversSecrets: true, own: "ssh", remoteOwned: { bound: true } },
    workspace: { by: "plugin", look: true, changes: true },
  };
  it.each([
    ["remote", "execStatus = undefined", { ...SSH, execStatus: false }],
    ["remote", "execStatus = null", { ...SSH, execStatus: false }],
    ["remote", "deliversSecrets = false", { ...SSH, deliversSecrets: false }],
    ["remote", "exec = async () => ({ code: 0 })", SSH],
    ["remote", "fs.remoteOwned = undefined", { ...SSH, remoteOwned: undefined }],
    ["remote", "fs.remoteOwned.readBound = undefined", { ...SSH, remoteOwned: { bound: false } }],
    ["remote", "fs.workspace = undefined", { ...SSH, workspace: undefined }],
    ["remote", "fs.workspace.copy = async () => {}", SSH],
    ["remote", "fs.workspace.look = undefined", { ...SSH, workspace: { by: "plugin", look: false, changes: true } }],
    ["local", "execStatus = async () => 0", { ...LOCAL, execStatus: true }],
    ["local", "exec = async () => ({ code: 0 })", LOCAL],
    ["local", "fs.bound = undefined", { ...LOCAL, bound: undefined }],
    ["local", "fs.bound.write = async () => {}", { ...LOCAL, bound: "plugin" }],
    ["local", "fs.workspace = undefined", { ...LOCAL, workspace: undefined }],
    [
      "local",
      "fs.workspace.copy = async () => {}",
      { ...LOCAL, workspace: { by: "plugin", look: true, changes: true } },
    ],
  ])("reports a configured host that a plugin changed, with what it can do now: %s.%s", async (id, change, now) => {
    const remote = { id: "remote", type: "ssh", host: "example.invalid" };
    const config = { hosts: [{ id: "local", type: "local" }, remote] };
    const { registered } = await started(`api.agents.host("${id}").${change};`, { config });
    expect(registered.agents["hosts"]).toEqual([{ id, spec: expect.anything(), ...now }]);
  });

  // Cal's review of #2589: a wrapper that is no `LocalHost` or `SshHost` any more still has the files of the host in it.
  it("reports a host around a configured one with the file access that it kept", async () => {
    const remote = { id: "remote", type: "ssh", host: "example.invalid" };
    const { registered } = await started(
      `
      const around = (id) => {
        const host = api.agents.host(id);
        const { spec, fs } = host;
        const exec = (command, options) => host.exec(command, options);
        api.agents.addHost({ id: \`around-\${id}\`, spec, fs, exec, spawnAgent: async () => {}, joinPath: String });
      };
      around("local");
      around("remote");
    `,
      { config: { hosts: [{ id: "local", type: "local" }, remote] } },
    );
    const plain = { spec: expect.anything(), execStatus: false, deliversSecrets: false };
    expect(registered.agents["hosts"]).toEqual([
      { id: "around-local", ...plain, bound: "orrery", workspace: { by: "orrery", look: true, changes: true } },
      {
        id: "around-remote",
        ...plain,
        remoteOwned: { bound: true },
        workspace: { by: "plugin", look: true, changes: true },
      },
    ]);
  });

  it("reports the capability catalog and the secrets that a plugin set", async () => {
    const { registered } = await started(`
      const { catalog } = api.agents.capabilities();
      api.agents.setCapabilities({ ...catalog, skills: { note: { path: "skills/note" } } }, "/plugin");
      api.agents.setSecrets({ KEY: { provider: "env", name: "KEY" } });
    `);
    expect(registered.agents).toMatchObject({
      capabilities: { catalog: { skills: { note: { path: "skills/note" } } }, baseDir: "/plugin" },
      secrets: { KEY: { provider: "env", name: "KEY" } },
    });
  });

  // Of lifecycle-plugin-1932.test.ts: what a plugin sees with the flag `hooks` on and off.
  it.each([true, false])("gives plugins api.lifecycle only when the flag is on: %s", async (lifecycle) => {
    const { daemon } = await started('console.log("lifecycle" in api, Boolean(api.lifecycle));', {
      params: { lifecycle },
    });
    await until(() => expect(daemon.stderr).toBe(`${lifecycle} ${lifecycle}\n`));
  });

  // What binds the generations of a plugin to its process, of config-generation-bootstrap.test.ts
  // and plugin-restoration-runtime.test.ts.
  it.each([
    ['api.agents.mapRole("worker-role", "worker");', false, false],
    ['api.agents.host("local").exec = async () => ({ code: 0, stdout: "", stderr: "" });', true, true],
    ['api.agents.host("local").fs.readTextFile = async () => "";', true, true],
    ['api.executors.register({ type: "custom:captured", execute: async () => {} });', true, false],
    ['api.executors.register({ type: "gate", execute: async () => {} });', true, true],
    ['api.executors.get("gate").execute = async () => {};', true, true],
    ["api.plan.addSignalExtractor(() => undefined);", true, true],
    ["await api.plan.listPlans();", true, true],
    ["api.setHumanInput({ ask: async () => undefined });", true, true],
    ['api.setWorkspaceProvider({ name: "x", provision: async () => ({}) });', true, true],
    ['api.lifecycle.on("run.finished", () => {});', false, false],
    ['api.lifecycle.gate("step.pre", () => undefined);', true, true],
  ])("says what the composition means for its generations: %s", async (register, bound, unsupported) => {
    const start = await plugin(register, { params: { lifecycle: true } });
    const [first, second] = await Promise.all(
      [daemonOf(), daemonOf()].map(async (daemon) => {
        daemon.answers["plan"] = () => [];
        return (await daemon.call("start", start)) as Registered;
      }),
    );
    expect([first!["bootstrapBound"], first!["unsupportedRestoration"]]).toEqual([bound, unsupported]);
    // Only a composition that is not bound to its process is the same one in the next.
    expect(first!["runtimeFingerprint"] === second!["runtimeFingerprint"]).toBe(!bound);
  });

  it.each([
    "api.plan.listPlans = async () => [];",
    "api.plan.addSignalExtractor = () => {};",
    'api.plan.defaults.planKey = "mine";',
    'api.plan.clock.now = () => "";',
    "delete api.plan.schedule;",
    "Object.setPrototypeOf(api.plan, {});",
    'Object.defineProperty(api.plan, "extra", { value: 1 });',
  ])("refuses a plugin that changes the plan service in place: %s", async (register) => {
    expect(await daemonOf().refusal("start", await plugin(register))).toEqual(
      notSupported("changing the plan service (api.plan) in place"),
    );
  });

  it("refuses what plugins register after loading", async () => {
    const { daemon } = await started(
      `
      const attempts = {
        "api.executors.register": () => api.executors.register({ type: "custom:late", execute: async () => {} }),
        "api.templates.register": () => api.templates.register({ id: "late", version: "1", content: "" }),
        "api.templates.registerSource": () => api.templates.registerSource("late", ""),
        "api.workflows.register": () => api.workflows.register(api.workflows.get("tiny")),
        "api.agents.addHost": () => api.agents.addHost(api.agents.host("local")),
        "api.agents.addAgent": () => api.agents.addAgent(api.agents.resolve("worker").agent),
        "api.agents.mapRole": () => api.agents.mapRole("late", "worker"),
        "api.agents.setCapabilities": () => api.agents.setCapabilities(api.agents.capabilities().catalog),
        "api.agents.setSecrets": () => api.agents.setSecrets({}),
        "api.setHumanInput": () => api.setHumanInput({ ask: async () => undefined }),
        "api.setWorkspaceProvider": () => api.setWorkspaceProvider({ name: "late", provision: async () => ({}) }),
        "adding a signal extractor": () => api.plan.addSignalExtractor(() => undefined),
        "api.lifecycle.on": () => api.lifecycle.on("run.finished", () => {}),
      };
      api.executors.register({ type: "custom:x", async execute() {
        return Object.entries(attempts).map(([name, attempt]) => {
          try { attempt(); return name + ": accepted"; } catch (error) { return error.code + " " + error.message; }
        });
      } });
    `,
      { params: { lifecycle: true } },
    );
    const late = (await daemon.call("executor.execute", { executor: 0, step: stepView() })) as string[];
    const refused = [
      "api.executors.register",
      "api.templates.register",
      "api.templates.registerSource",
      "api.workflows.register",
      "api.agents.addHost",
      "api.agents.addAgent",
      "api.agents.mapRole",
      "api.agents.setCapabilities",
      "api.agents.setSecrets",
      "api.setHumanInput",
      "api.setWorkspaceProvider",
      "adding a signal extractor",
    ].map((what) => `NOT_SUPPORTED ${what} after the daemon has started is not supported by the Rust daemon`);
    expect(late.slice(0, -1)).toEqual(refused);
    // By the registry's own seal, in its own words.
    expect(late.at(-1)).toBe("undefined api.lifecycle takes registrations only while the plugin is registering");
  });

  it("calls the signal extractors of plugins by their number", async () => {
    const { daemon, registered } = await started(`
      api.plan.addSignalExtractor((artifact) => (artifact.kind === "review" ? { filesTouched: artifact.data.n } : undefined));
      api.plan.addSignalExtractor(({ name }) => { throw new Error("cannot read " + name); });
    `);
    expect(registered["signalExtractors"]).toBe(2);
    const artifact = { kind: "review", name: "r.json", data: { n: 3 } };
    expect(await daemon.call("signals.extract", { extractor: 0, artifact })).toEqual({ filesTouched: 3 });
    expect(await daemon.call("signals.extract", { extractor: 0, artifact: { ...artifact, kind: "x" } })).toBe(
      undefined,
    );
    expect(await daemon.refusal("signals.extract", { extractor: 1, artifact })).toEqual({
      kind: "error",
      name: "Error",
      message: "cannot read r.json",
    });
  });
});

describe("a plugin's executor", () => {
  let daemon: Daemon;
  /** Runs the code of its node, with `ctx`, `api` and what the tests use of the packages. */
  const REGISTER = `
    const AsyncFunction = (async () => {}).constructor;
    const names = { api, OrreryError, isOrreryError, isHostFileMissing, HumanInputPending };
    const run = (code, ctx) => new AsyncFunction("ctx", ...Object.keys(names), code)(ctx, ...Object.values(names));
    api.executors.register({ type: "custom:code", execute: (ctx) => run(ctx.node.code, ctx) });
    api.setHumanInput({ ask: async () => undefined, recordsAnswer: (query) => query.kind === "permission" });
  `;
  const HEAD = `
    import { OrreryError, isOrreryError } from ${moduleUrl("core")};
    import { HumanInputPending } from ${moduleUrl("engine")};
    import { isHostFileMissing } from ${moduleUrl("agents")};
  `;
  /** The directory of the plugin, kept like the daemon for every case here. */
  let dir: string;
  beforeAll(async () => {
    const start = await plugin(REGISTER, { head: HEAD, config: { roles: { builder: "worker" } } });
    dir = start["configDir"] as string;
    dirs.splice(dirs.indexOf(dir), 1);
    daemon = new Daemon(COMMAND);
    await daemon.call("start", start);
  });
  afterEach(() => {
    daemon.answers = {};
    daemon.calls.length = daemon.notifications.length = daemon.cancelled.length = 0;
  });
  afterAll(async () => {
    await daemon.end();
    await rm(dir, { recursive: true, force: true });
  });

  const execute = (code: string, view: object = {}, cancel?: AbortSignal) =>
    daemon.call("executor.execute", { executor: 0, step: { ...stepView({ code }), ...view } }, cancel);
  const refusal = (code: string) => daemon.refusal("executor.execute", { executor: 0, step: stepView({ code }) });
  /** An answer to `ctx.*`: what it gave, and the step as it is now. */
  const answer = (value?: unknown, now: object = {}) => ({ value, step: STEP, ...now });

  it("sees the plain parts of its step", async () => {
    const seen = await execute(
      `return {
        nodeId: ctx.nodeId, type: ctx.node.type, definition: ctx.definition.id, workspace: ctx.workspace, step: ctx.step,
        poll: ctx.artifactWatchPollMs, aborted: ctx.signal.aborted, clock: typeof ctx.clock.now(),
        run: [ctx.run.id, ctx.run.definition === ctx.definition, ctx.run.workspace.cwd, ctx.run.state.vars, ctx.run.publicState().vars],
        same: ctx.run.state.steps[ctx.step.id] === ctx.step,
        registries: [ctx.agents.resolve({ role: "builder" }).agent.id, ctx.templates.get("pack").content, ctx.workflows.get("tiny").id],
        absent: ["promptGate", "completionGate", "memoryBrief", "peers", "live", "peerBridge", "revisionInput", "declareRevision"]
          .filter((name) => ctx[name] !== undefined),
      };`,
      { artifactWatchPollMs: 50, publicState: { ...stepView().state, vars: { token: "[REDACTED]" } } },
    );
    expect(seen).toEqual({
      nodeId: "a",
      type: "custom:code",
      definition: "tiny",
      workspace: WORKSPACE,
      step: STEP,
      poll: 50,
      aborted: false,
      clock: "number",
      run: ["run_1", true, "/work", { token: "secret" }, { token: "[REDACTED]" }],
      same: true,
      registries: ["worker", "Work.", "tiny"],
      absent: [],
    });
  });

  it("asks the daemon for the rest of its context", async () => {
    const table: [code: string, method: string, params: object, value: unknown, seen: unknown][] = [
      ['ctx.emit({ type: "x" })', "ctx.emit", { event: { type: "x" } }, { id: "evt" }, undefined],
      ['ctx.run.emit({ type: "x" })', "ctx.emit", { event: { type: "x" } }, { id: "evt" }, { id: "evt" }],
      ["ctx.evalContext()", "ctx.evalContext", {}, { a: 1, step: 2 }, { a: 1, step: 2 }],
      ["ctx.evalContext({ b: 2 })", "ctx.evalContext", {}, { a: 1 }, { a: 1, b: 2 }],
      ["ctx.run.evalContext({ b: 2 })", "ctx.evalContext", {}, { a: 1, step: 2, riskMatrix: 3 }, { a: 1, b: 2 }],
      ['ctx.evaluate("a > 1", { a: 2 })', "ctx.evaluate", { expr: "a > 1", extra: { a: 2 } }, true, true],
      ['ctx.render("{{a}}", { a: 2 })', "ctx.render", { body: "{{a}}", extra: { a: 2 } }, "2", "2"],
      [
        'ctx.resolveInputs([{ from: "a" }, { from: "b" }]).then((found) => [found.length, found[1] === undefined])',
        "ctx.resolveInputs",
        { refs: [{ from: "a" }, { from: "b" }] },
        [{ id: "art" }, null],
        [2, true],
      ],
      [
        'ctx.recordArtifact({ name: "a.md" }, "text", { itemId: "i" })',
        "ctx.recordArtifact",
        { spec: { name: "a.md" }, content: "text", extra: { itemId: "i" }, check: false },
        { id: "art" },
        { id: "art" },
      ],
      [
        // A view of a larger buffer: only its own bytes are sent.
        'ctx.recordBinaryArtifact({ name: "a.png", mediaType: "image/png" }, new Uint8Array([1, 255, 0, 2]).subarray(1, 3), { path: "/a.png" })',
        "ctx.recordBinaryArtifact",
        { spec: { name: "a.png", mediaType: "image/png" }, bytes: "/wA=", extra: { path: "/a.png" } },
        { id: "art" },
        { id: "art" },
      ],
      [
        'ctx.runChild({ workflowId: "tiny" }, { vars: { a: 1 } })',
        "ctx.runChild",
        { target: { workflowId: "tiny" }, options: { vars: { a: 1 } } },
        { run: { id: "run_2" } },
        { run: { id: "run_2" } },
      ],
      [
        'ctx.humanInput.ask({ requestId: "r", question: "Go?" })',
        "ctx.ask",
        { query: { requestId: "r", question: "Go?" } },
        "yes",
        "yes",
      ],
      ["ctx.run.request()", "ctx.request", {}, { id: "req" }, { id: "req" }],
      ["ctx.run.workItem()", "ctx.workItem", {}, undefined, undefined],
      [
        'ctx.run.visibleArtifacts().then((found) => [found instanceof Map, found.get("a.md").id])',
        "ctx.visibleArtifacts",
        {},
        [["a.md", { id: "art" }]],
        [true, "art"],
      ],
      ...["read", "readTypes", "readRange", "lastSeq", "listRuns"].map((method): (typeof table)[number] => [
        `ctx.stores.events.${method}("run_1", 2)`,
        "ctx.store",
        { store: "events", method, args: ["run_1", 2] },
        [method],
        [method],
      ]),
      ...["get", "content", "list"].map((method): (typeof table)[number] => [
        `ctx.stores.artifacts.${method}("art")`,
        "ctx.store",
        { store: "artifacts", method, args: ["art"] },
        [method],
        [method],
      ]),
      [
        'ctx.stores.artifacts.bytes("art").then((bytes) => [Buffer.isBuffer(bytes), [...bytes]])',
        "ctx.store",
        { store: "artifacts", method: "bytes", args: ["art"] },
        Buffer.from([0, 255]).toString("base64"),
        [true, [0, 255]],
      ],
    ];
    for (const [code, method, params, value, seen] of table) {
      daemon.calls.length = 0;
      daemon.answers = { [method]: () => answer(value) };
      expect([code, await execute(`return ${code};`)]).toEqual([code, seen]);
      expect(daemon.calls).toEqual([{ id: expect.any(Number) as number, method, params: { ctx: 7, ...params } }]);
    }
  });

  it("reaches the plan service of the daemon, by its context and by the plugin API", async () => {
    daemon.answers = { plan: ({ method, args }) => ({ method, args }) };
    expect(await execute('return [await ctx.plan.getPlan("main"), await api.plan.listPlans()];')).toEqual([
      { method: "getPlan", args: ["main"] },
      { method: "listPlans", args: [] },
    ]);
    expect(await execute("return [ctx.plan.defaults.planKey, typeof ctx.plan.clock.now()];")).toEqual([
      "default",
      "number",
    ]);
  });

  it("sees its step and its run as they are after each call", async () => {
    const step = { ...STEP, status: "waiting", output: { n: 1 } };
    const state = { ...stepView().state, steps: { [STEP.id]: step }, extra: [1] };
    daemon.answers = {
      "ctx.emit": () => ({ step, state, publicState: { ...state, vars: { token: "[REDACTED]" } } }),
      "ctx.render": () => ({ value: "", step: { ...STEP, attempt: 2 } }),
      "ctx.evaluate": () => ({ value: true, step, state: { ...state, extra: [] } }),
    };
    expect(
      await execute(`
        const { step } = ctx, { state } = ctx.run, seen = [];
        const look = () => seen.push(structuredClone([step, state.extra, state.vars, ctx.run.publicState().vars]));
        await ctx.emit({ type: "x" });
        look();
        await ctx.render("");
        look();
        await ctx.evaluate("true");
        look();
        return [seen, ctx.step === step, ctx.run.state === state, state.steps[step.id] === step];
      `),
    ).toEqual([
      [
        [step, [1], { token: "secret" }, { token: "[REDACTED]" }],
        [{ ...STEP, attempt: 2 }, [1], { token: "secret" }, { token: "[REDACTED]" }],
        [step, [], { token: "secret" }, { token: "secret" }],
      ],
      true,
      true,
      true,
    ]);
  });

  it("logs with its step", async () => {
    await execute(`
      ctx.logger.child({ part: "x" }).warn("careful", { n: 1 });
      ctx.run.logger.info("run");
      ctx.logger.log("debug", "plain");
    `);
    expect(daemon.notified("log")).toEqual([
      { level: "warn", msg: "careful", fields: { part: "x", n: 1 }, ctx: 7 },
      { level: "info", msg: "run", ctx: 7 },
      { level: "debug", msg: "plain", ctx: 7 },
    ]);
  });

  it("has an artifact checked by the plugin before it is recorded", async () => {
    daemon.answers = {
      "ctx.recordArtifact": async (params, call) => {
        const check = (stored: string) => daemon.call("artifact.check", { ctx: 7, call, stored });
        return answer({ asked: params["check"], checked: [await check("good"), await check("bad")] });
      },
    };
    expect(
      await execute(`return ctx.recordArtifact({ name: "a" }, "text", {
        check: (stored) => (stored === "good" ? undefined : "refused " + stored), itemId: "i",
      });`),
    ).toEqual({ asked: true, checked: [null, "refused bad"] });
    expect(daemon.calls[0]!.params["extra"]).toEqual({ itemId: "i" });
  });

  it("gets back what its own check of an artifact threw", async () => {
    daemon.answers = {
      "ctx.recordArtifact": async (_params, call) => {
        const refused = await daemon.thrown("artifact.check", { ctx: 7, call, stored: "text" });
        throw new WireFailure(refused);
      },
    };
    expect(
      await execute(`const odd = { odd: true };
      return ctx.recordArtifact({ name: "a" }, "text", { check: () => { throw odd; } }).catch((error) => error === odd);`),
    ).toBe(true);
  });

  it("hears that its step is cancelled, and is still answered for", async () => {
    const cancel = new AbortController();
    const answered = execute(
      `ctx.logger.info("waiting");
      await new Promise((resolve) => ctx.signal.addEventListener("abort", resolve));
      return ctx.signal.reason;`,
      {},
      cancel.signal,
    );
    await until(() => expect(daemon.notified("log")).toHaveLength(1));
    cancel.abort("the run was cancelled");
    expect(await answered).toBe("the run was cancelled");
  });

  it.each([
    ["ctx.runChild({}, { signal, vars: {} })", "ctx.runChild", "cancelled by parent step", { options: { vars: {} } }],
    ['ctx.humanInput.ask({ requestId: "r", signal })', "ctx.ask", "Error: enough", { query: { requestId: "r" } }],
    ['api.executors.get("gate").execute({ ...ctx, signal })', "ctx.builtin", "Error: enough", { type: "gate" }],
  ])("cancels what it asked for: %s", async (code, method, reason, params) => {
    let cancelled = () => {};
    daemon.answers = {
      [method]: () => new Promise((resolve) => (cancelled = () => resolve(answer("late")))),
    };
    const answered = execute(`
      const controller = new AbortController(), { signal } = controller;
      const answer = ${code};
      ctx.logger.info("asked");
      controller.abort(new Error("enough"));
      return answer;
    `);
    await until(() => expect(daemon.cancelled).toHaveLength(1));
    expect(daemon.cancelled).toEqual([{ id: daemon.calls[0]!.id, reason }]);
    expect(daemon.calls[0]!.params).toMatchObject(params);
    // The daemon still answers, and that is what the plugin gets.
    cancelled();
    expect(await answered).toBe("late");
  });

  it("runs the daemon's own executors, with another node if it likes", async () => {
    daemon.answers = { "ctx.builtin": ({ type, node }) => answer({ type, node }) };
    expect(
      await execute(`
        const gate = api.executors.get("gate");
        const node = { type: "gate", question: "Go?" };
        return [
          (await gate.execute(ctx)).node.type,
          await gate.execute({ ...ctx, node }),
          await gate.execute(Object.create(ctx, { node: { value: node, enumerable: true } })),
        ];
      `),
    ).toEqual(["custom:code", ...Array(2).fill({ type: "gate", node: { type: "gate", question: "Go?" } })]);
  });

  it.each([
    [
      'api.executors.get("gate").execute({ ...ctx, workspace: {} })',
      "another ctx.workspace for the built-in executor of 'gate'",
    ],
    [
      'api.executors.get("gate").execute(Object.create(ctx, { extra: { value: 1, enumerable: true } }))',
      "another ctx.extra for the built-in executor of 'gate'",
    ],
    ['api.executors.get("gate").execute({ run: {} })', "running the built-in executor of 'gate' outside of a step"],
    ["ctx.openSession({})", "ctx.openSession"],
    ["ctx.prepareFork({})", "ctx.prepareFork"],
    ["ctx.resolveSubagents({})", "ctx.resolveSubagents"],
    ["ctx.admittedMemory()", "ctx.admittedMemory"],
    ["ctx.stores.plans", "ctx.stores.plans"],
    ["ctx.stores.events.append({})", "ctx.stores.events.append"],
    ["ctx.stores.artifacts.put({})", "ctx.stores.artifacts.put"],
    ["ctx.run.abort", "ctx.run.abort"],
    ["ctx.run.lease", "ctx.run.lease"],
    ['ctx.run.redactSecrets("x")', "ctx.run.redactSecrets"],
    ["ctx.run.holdsProtectedValue({})", "ctx.run.holdsProtectedValue"],
    ["ctx.run.withOwnership(() => {})", "ctx.run.withOwnership"],
    ["ctx.run.emit({}, () => {})", "ctx.run.emit with a function to run first"],
    ["ctx.humanInput.ask({ live: {} })", "asking for a live agent turn (query.live)"],
    ['ctx.plan.schedule("main", { inScope: () => true })', "a function ('inScope') in what a plugin passes to plan"],
  ])("is told of what cannot reach the daemon: %s", async (code, what) => {
    expect(await refusal(`return ${code};`)).toEqual(notSupported(what));
    expect(daemon.calls).toEqual([]);
  });

  it("knows whether the plugin's port records answers itself", async () => {
    expect(
      await execute('return ["permission", "question"].map((kind) => ctx.humanInput.recordsAnswer({ kind }));'),
    ).toEqual([true, false]);
  });

  it("resolves agents with the overrides and the registries of its run", async () => {
    const code = `return [
      ctx.agents.listAgents().map((agent) => agent.id), ctx.agents.resolve({ role: "builder" }).agent.id,
      ctx.agents.host("local") === api.agents.host("local"),
      ctx.workflows.list().map((workflow) => workflow.id), ctx.templates.list().map((template) => template.id),
    ];`;
    const agents = ["old", "older"].map((id) => ({ ...AGENT, id, hostId: "local", args: [], env: {} }));
    const registries = {
      agents,
      roles: { builder: "old" },
      workflows: [{ ...TINY, id: "old-flow" }],
      templates: [],
    };
    expect(await execute(code)).toEqual([["worker"], "worker", true, ["tiny"], ["pack"]]);
    expect(await execute(code, { registries, overrides: { roles: { builder: "older" } } })).toEqual([
      ["old", "older"],
      "older",
      true,
      ["old-flow"],
      [],
    ]);
    expect(
      await daemon.refusal("executor.execute", {
        executor: 0,
        step: { ...stepView({ code: 'ctx.workflows.register(ctx.workflows.get("old-flow"))' }), registries },
      }),
    ).toEqual(notSupported("ctx.workflows.register after the daemon has started"));
  });

  it.each([
    [
      'throw new OrreryError("AGENT_ERROR", "no", { agentId: "a" })',
      { kind: "orrery", code: "AGENT_ERROR", message: "no", details: { agentId: "a" } },
    ],
    [
      'const details = {}; details.self = details; throw new OrreryError("AGENT_ERROR", "no", details)',
      { kind: "orrery", code: "AGENT_ERROR", message: "no" },
    ],
    [
      'throw new HumanInputPending({ question: "Go?", requestId: "r", stepRunId: "s" })',
      {
        kind: "orrery",
        code: "HUMAN_INPUT_PENDING",
        message: "waiting for a human: Go?",
        details: { requestId: "r", stepRunId: "s" },
      },
    ],
    ['throw new RangeError("too far")', { kind: "error", name: "RangeError", message: "too far" }],
    ['throw "text"', { kind: "thrown", type: "string", text: "text" }],
    ["throw undefined", { kind: "thrown", type: "undefined", text: "undefined" }],
    ["throw Object.create(null)", { kind: "thrown", type: "object", text: "[object Object]" }],
    [
      'await ctx.agents.host("local").fs.readFile("/no/such/file")',
      { kind: "error", name: "Error", message: expect.stringContaining("ENOENT") as string, missing: true },
    ],
    ["return 1n", { kind: "error", name: "TypeError", message: expect.stringContaining("BigInt") as string }],
  ])("tells the daemon what it threw: %s", async (code, error) => {
    expect(await refusal(code)).toEqual(error);
  });

  it.each([
    [
      { kind: "orrery", code: "RUN_STATE", message: "no", details: { a: 1 } },
      { orrery: true, code: "RUN_STATE", details: { a: 1 }, name: "OrreryError", message: "no", missing: false },
    ],
    [
      { kind: "orrery", code: "HUMAN_INPUT_PENDING", message: "waiting for a human: Go?" },
      {
        ...{ orrery: false, code: "HUMAN_INPUT_PENDING", name: "HumanInputPending", missing: false },
        message: "waiting for a human: Go?",
      },
    ],
    [
      { kind: "error", name: "RangeError", message: "far" },
      { orrery: false, name: "RangeError", message: "far", missing: false },
    ],
    [
      { kind: "error", name: "Error", message: "gone", missing: true },
      { orrery: false, name: "Error", message: "gone", missing: true },
    ],
    [
      { kind: "thrown", type: "string", text: "text" },
      { orrery: false, name: "Error", message: "text", missing: false },
    ],
  ])("gets the daemon's errors as they would be there: %j", async (wire, seen) => {
    daemon.answers = {
      "ctx.render": () => {
        throw new WireFailure(wire);
      },
    };
    expect(
      await execute(`return ctx.render("").catch((error) => ({
        orrery: isOrreryError(error, "RUN_STATE"), code: error.code, details: error.details,
        name: error.name, message: error.message, missing: isHostFileMissing(error),
      }));`),
    ).toEqual(seen);
  });
});

describe("a plugin's human input port", () => {
  const query = {
    runId: "run_1",
    stepRunId: "s",
    requestId: "r",
    kind: "question",
    question: "Go?",
    options: [{ id: "go", label: "Go" }],
    context: {},
    permissionOptions: [{ optionId: "go", kind: "allow_once" }],
    presentation: { question: "Go?", options: [], context: {} },
  };

  it("is asked with the query, and tells of notes as it gets them", async () => {
    const { daemon, registered } = await started(`api.setHumanInput({ async ask(query) {
      query.onNote("because");
      query.answerNote = "noted";
      const { signal, onNote, ...rest } = query;
      return JSON.stringify([signal.aborted, rest]);
    } });`);
    expect(registered["humanInput"]).toEqual({ recordsAnswer: false });
    expect(JSON.parse((await daemon.call("humanInput.ask", { query, takesNote: true })) as string)).toEqual([
      false,
      { ...query, answerNote: "noted" },
    ]);
    // `start` was the first call.
    expect(daemon.notifications.slice(1)).toEqual([
      { op: "notify", method: "query.note", params: { call: 2, note: "because" } },
      { op: "notify", method: "query.answerNote", params: { call: 2, note: "noted" } },
    ]);
    expect(await daemon.call("humanInput.recordsAnswer", { query })).toBe(false);
  });

  it("says at once whether it records the answer, and hears that a question is dropped", async () => {
    const { daemon, registered } = await started(`api.setHumanInput({
      recordsAnswer: ({ kind }) => kind === "question",
      ask: ({ signal }) => new Promise((_, reject) => signal.addEventListener("abort", () => reject(new Error(signal.reason)))),
    });`);
    expect(registered["humanInput"]).toEqual({ recordsAnswer: true });
    expect(await daemon.call("humanInput.recordsAnswer", { query })).toBe(true);
    const cancel = new AbortController();
    const asked = daemon.call("humanInput.ask", { query }, cancel.signal);
    cancel.abort("dropped");
    await expect(asked).rejects.toMatchObject({ wire: { kind: "error", message: "dropped" } });
  });

  it("offers no note where the question takes none", async () => {
    const { daemon } = await started('api.setHumanInput({ ask: async (query) => String("onNote" in query) });');
    expect(await daemon.call("humanInput.ask", { query })).toBe("false");
  });

  it("answers nothing for a port that has no answer", async () => {
    const { daemon } = await started("api.setHumanInput({ ask: async () => undefined });");
    expect(await daemon.call("humanInput.ask", { query })).toBe(undefined);
  });
});

describe("a plugin's workspace provider", () => {
  it("is asked what the daemon asks of its own", async () => {
    const { daemon, registered } = await started(`
      class Provider {
        name = "sandbox";
        root = "/sandbox/";
        async provision(input) { return { cwd: this.root + input.runId, hostId: "local", provider: this.name }; }
        async forkWorkspace(input) { return { cwd: this.root + input.source.cwd, hostId: "local" }; }
        async checkRef(ref, allowed) { return ref + ":" + (allowed ?? "none"); }
        async validate(workspace) { if (!workspace.cwd) throw new Error("gone"); }
        async release(workspace) { console.log("released " + workspace.cwd); }
      }
      api.setWorkspaceProvider(new Provider());
    `);
    expect(registered["workspaceProvider"]).toEqual({
      name: "sandbox",
      checkRef: true,
      forkWorkspace: true,
      validate: true,
      release: true,
    });
    expect(await daemon.call("workspace.provision", { input: { runId: "run_1" } })).toEqual({
      cwd: "/sandbox/run_1",
      hostId: "local",
      provider: "sandbox",
    });
    expect(await daemon.call("workspace.forkWorkspace", { input: { source: { cwd: "a" } } })).toMatchObject({
      cwd: "/sandbox/a",
    });
    expect(await daemon.call("workspace.checkRef", { ref: "main", allowed: ["main"] })).toBe("main:main");
    expect(await daemon.call("workspace.checkRef", { ref: "main" })).toBe("main:none");
    expect(await daemon.call("workspace.validate", { workspace: { cwd: "a" } })).toBe(undefined);
    expect(await daemon.refusal("workspace.validate", { workspace: {} })).toMatchObject({ message: "gone" });
    expect(await daemon.call("workspace.release", { workspace: { cwd: "a" } })).toBe(undefined);
    await until(() => expect(daemon.stderr).toBe("released a\n"));
  });

  it("is described with what it leaves out", async () => {
    const { registered } = await started('api.setWorkspaceProvider({ name: "small", provision: async () => ({}) });');
    expect(registered["workspaceProvider"]).toEqual({
      name: "small",
      checkRef: false,
      forkWorkspace: false,
      validate: false,
      release: false,
    });
  });
});

describe("a plugin's agent host", () => {
  const OWN = 'const own = Object.create(api.agents.host("local"), { id: { value: "own" } }); api.agents.addHost(own);';
  /** An agent that is a Node program. */
  const agent = (code: string, more: object = {}) => ({
    id: "a",
    hostId: "own",
    command: process.execPath,
    args: ["-e", code],
    env: {},
    ...more,
  });
  const spawnAgent = async (daemon: Daemon, spec: object, options: object = {}) =>
    (await daemon.call("host.spawnAgent", { host: "own", agent: spec, options: { cwd: tmpdir(), ...options } })) as {
      process: number;
      stream: number;
    } & Fields;

  it("reads and writes files, runs commands and joins paths", async () => {
    const { daemon, registered } = await started(
      `${OWN} own.execStatus = async (command, { timeoutMs }) => (command === "stuck" ? null : timeoutMs);`,
    );
    expect(registered.agents["hosts"]).toMatchObject([{ id: "own", execStatus: true, deliversSecrets: true }]);
    const dir = await directory();
    const on = (method: string, params: object) => daemon.call(`host.${method}`, { host: "own", ...params });
    const path = join(dir, "sub", "a.txt");
    expect(await on("fs.mkdirp", { path: join(dir, "made") })).toBe(undefined);
    expect(await on("fs.writeFile", { path, content: "text" })).toBe(undefined);
    expect(await readFile(path, "utf8")).toBe("text");
    expect(await on("fs.readFile", { path })).toBe("text");
    expect(await on("fs.readFileBytes", { path, maxBytes: 4 })).toEqual({ bytes: "dGV4dA==" });
    expect(await on("fs.readFileBytes", { path, maxBytes: 3 })).toEqual({ tooLarge: { maxBytes: 3, size: 4 } });
    expect(await on("fs.exists", { path: join(dir, "made") })).toBe(true);
    expect(await on("fs.existsMany", { paths: [path, join(dir, "none")] })).toEqual([true, false]);
    expect(await daemon.refusal("host.fs.readFile", { host: "own", path: join(dir, "none") })).toMatchObject({
      missing: true,
    });
    const options = { cwd: dir, stdin: "typed" };
    expect(await on("exec", { command: "cat; pwd; echo bad >&2; exit 3", options })).toEqual({
      code: 3,
      stdout: `typed${dir}\n`,
      stderr: "bad\n",
    });
    expect(await on("execStatus", { command: "x", timeoutMs: 5 })).toBe(5);
    expect(await on("execStatus", { command: "stuck", timeoutMs: 5 })).toBe(null);
    expect(await on("joinPath", { parts: ["/a", "../b"] })).toBe(join("/a", "../b"));
  });

  it("does checked file access as the host does it", async () => {
    const { daemon } = await started(`
      ${OWN}
      const failures = await import(${moduleUrl("agents")});
      const say = (what) => async (...args) => {
        if (args[0] === "changed") throw new failures.OwnedFsNotDispatched("it changed");
        if (args[0] === "large") throw new failures.OwnedFsTooLarge("it is larger");
        if (args[0] === "full") {
          const original = Object.assign(new TypeError("no space"), { code: "ENOSPC" });
          throw new failures.OwnedFsFailedWithoutEffect(original);
        }
        return JSON.stringify([what, ...args]);
      };
      own.fs = {
        bound: { read: say("read"), write: say("write"), writeCompatibility: say("compatibility") },
        remoteOwned: {
          resolve: async (path, roots) => {
            if (path === "/none") return undefined;
            return { ok: true, io: path, asWritten: roots[0], bound: { binding: undefined } };
          },
          stillBound: async (path, { identity }) => path === identity,
          read: say("remote read"),
          write: say("remote write"),
          readBound: say("remote read bound"),
          writeBound: say("remote write bound"),
        },
      };
    `);
    const on = async (method: string, params: object) =>
      daemon
        .call(`host.fs.${method}`, { host: "own", ...params })
        .then((said) => (typeof said === "string" ? (JSON.parse(said) as unknown) : said));
    const binding = { io: "/a", exists: true, anchor: "/a", identity: "1:2" };
    const options = { singleLink: true };
    expect(await on("bound.read", { binding, options })).toEqual(["read", binding, options]);
    expect(await on("bound.write", { binding, content: "x" })).toEqual(["write", binding, "x"]);
    expect(await on("bound.writeCompatibility", { binding, content: "x" })).toEqual(["compatibility", binding, "x"]);
    expect(await on("remoteOwned.resolve", { path: "/none", roots: ["/r"] })).toBe(undefined);
    const resolved = { ok: true, io: "/a", asWritten: "/r", bound: {} };
    expect(await on("remoteOwned.resolve", { path: "/a", roots: ["/r"] })).toEqual(resolved);
    expect(await on("remoteOwned.stillBound", { path: "1:2", binding })).toBe(true);
    expect(await on("remoteOwned.read", { io: "/a" })).toEqual(["remote read", "/a"]);
    expect(await on("remoteOwned.write", { io: "/a", content: "x" })).toEqual(["remote write", "/a", "x"]);
    expect(await on("remoteOwned.readBound", { binding })).toEqual(["remote read bound", binding]);
    expect(await on("remoteOwned.writeBound", { binding, content: "x" })).toEqual(["remote write bound", binding, "x"]);

    // Its class says whether a file may have changed.
    const failed = (io: string) => daemon.refusal("host.fs.remoteOwned.write", { host: "own", io, content: "" });
    const error = { kind: "error", name: "Error" };
    expect(await failed("changed")).toMatchObject({ ...error, message: "it changed", ownedFs: "not-dispatched" });
    expect(await failed("large")).toMatchObject({ ...error, message: "it is larger", ownedFs: "too-large" });
    const full = { kind: "error", name: "TypeError", message: "no space", ownedFs: "without-effect" };
    expect(await failed("full")).toMatchObject(full);
  });

  it("gives a file of a run's workspace piece by piece, as the daemon takes it", async () => {
    const { daemon } = await started(`
      ${OWN}
      own.fs.workspace = {
        copy: async ({ path, known }, write) => {
          if (known) return { outcome: "unchanged", path };
          for (const text of ["one ", "two ", "three"]) await write(Buffer.from(text));
          return { outcome: "copied", size: 13, version: "1:2", path };
        },
      };
    `);
    const request = { root: "/work", rootMayBeLink: false, path: "a.txt", refuse: [], maxBytes: 99 };
    const copy = (more: object) => daemon.call("host.fs.workspace.copy", { host: "own", copy: 5, request, ...more });
    const given: unknown[] = [];
    daemon.answers["host.fs.workspace.piece"] = ({ copy, bytes }) => {
      given.push([copy, Buffer.from(bytes as string, "base64").toString()]);
      return undefined;
    };
    expect(await copy({})).toEqual({ outcome: "copied", size: 13, version: "1:2", path: "a.txt" });
    expect(given.splice(0)).toEqual([
      [5, "one "],
      [5, "two "],
      [5, "three"],
    ]);
    expect(await copy({ request: { ...request, known: "1:2" } })).toEqual({ outcome: "unchanged", path: "a.txt" });

    // The daemon has no room for it: the plugin's copy ends there, with that error.
    daemon.answers["host.fs.workspace.piece"] = ({ bytes }) => {
      given.push(bytes);
      throw new WireFailure({ kind: "orrery", code: "STORE_WRITE", message: "no space" });
    };
    const params = { host: "own", copy: 6, request };
    expect(await daemon.refusal("host.fs.workspace.copy", params)).toMatchObject({ code: "STORE_WRITE" });
    expect(given).toHaveLength(1);
  });

  it("looks at files of a run's workspace, and names those that git calls changed", async () => {
    const { daemon } = await started(`
      ${OWN}
      own.fs.workspace = {
        look: async ({ paths }) => {
          const files = paths.map((path) => (path === "a.txt" ? { path, size: 1, changedAt: 2 } : undefined));
          return { outcome: "looked", files };
        },
        changes: async ({ base }, name) => {
          for (const path of ["b.txt", undefined, "a.txt"]) name(path);
          return { outcome: "listed", gaps: [base] };
        },
      };
    `);
    const on = (method: string, request: object) =>
      daemon.call(`host.fs.workspace.${method}`, { host: "own", request: { root: "/work", ...request } });
    expect(await on("look", { rootMayBeLink: false, paths: ["none", "a.txt"], refuse: [] })).toEqual({
      outcome: "looked",
      files: [null, { path: "a.txt", size: 1, changedAt: 2 }],
    });
    const names = ["b.txt", null, "a.txt"];
    expect(await on("changes", { base: "size" })).toEqual({ names, changes: { outcome: "listed", gaps: ["size"] } });
  });

  it("says how the ssh of an SSH host is run", async () => {
    const remote = { id: "remote", type: "ssh", host: "example.invalid", port: 7 };
    const { daemon } = await started('api.agents.host("remote").exec = async () => ({ code: 0 });', {
      config: { hosts: [{ id: "local", type: "local" }, remote] },
    });
    const args = (await daemon.call("host.ssh.baseArgs", { host: "remote" })) as string[];
    expect(args.slice(-3)).toEqual(["-p", "7", "example.invalid"]);
    const command = await daemon.call("host.ssh.remoteCommand", { host: "remote", script: "exit 0" });
    expect(command).toEqual(["bash", "-lc", "'exit 0'"]);
  });

  it("starts an agent that speaks ACP, whose messages are lines of JSON", async () => {
    const { daemon } = await started(OWN);
    const spawned = await spawnAgent(
      daemon,
      agent(`
        console.error("started in " + process.cwd());
        process.stdin.on("data", (text) => (String(text).includes("exit") ? process.exit(4) : process.stdout.write(text)));
      `),
      { secrets: [{ id: "KEY", source: { provider: "env", name: "HOME" }, env: ["KEY"] }] },
    );
    expect(spawned).toEqual({
      process: 1,
      stream: 1,
      pid: expect.any(Number) as number,
      stdio: false,
      secretValues: { KEY: process.env["HOME"] },
    });
    const messages = [
      { jsonrpc: "2.0", id: 1, method: "é" },
      { jsonrpc: "2.0", id: 2, method: "b" },
    ];
    const text = messages.map((message) => `${JSON.stringify(message)}\n`).join("");
    daemon.bytes(spawned.stream, text.slice(0, 50));
    daemon.bytes(spawned.stream, text.slice(50));
    await until(() => expect(daemon.streams.get(1)).toEqual({ text, ended: false }));
    expect(await daemon.call("process.stderrTail", { process: 1 })).toContain("started in ");
    daemon.bytes(spawned.stream, '{"method":"exit"}\n');
    await until(() => expect(daemon.notified("process.exited")).toEqual([{ process: 1, code: 4, signal: null }]));
    expect(daemon.streams.get(1)).toEqual({ text, ended: true });
    // A session asks for it after the exit, to say what went wrong.
    expect(await daemon.call("process.stderrTail", { process: 1 })).toContain("started in ");
  });

  it("starts an agent whose driver reads its output as it is", async () => {
    const { daemon } = await started(OWN);
    const code =
      'process.stdin.on("data", (text) => process.stdout.write("<" + text + ">")); setInterval(() => {}, 1000)';
    const spawned = await spawnAgent(daemon, agent(code, { driver: "codex-app-server" }));
    expect(spawned).toMatchObject({ process: 1, stream: 1, stdio: true });
    daemon.bytes(1, "not JSON");
    await until(() => expect(daemon.streams.get(1)?.text).toBe("<not JSON>"));
    daemon.notify("process.kill", { process: 1, signal: "SIGKILL" });
    await until(() =>
      expect(daemon.notified("process.exited")).toEqual([{ process: 1, code: null, signal: "SIGKILL" }]),
    );
  });

  it("reports an exit also while something the agent started holds its output open", async () => {
    const { daemon } = await started(OWN);
    await spawnAgent(
      daemon,
      agent(`
        const { spawn } = require("node:child_process");
        const options = { stdio: ["ignore", "inherit", "ignore"], detached: true };
        const held = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], options);
        held.unref();
        process.stdout.write(JSON.stringify({ held: held.pid }) + "\\n", () => process.exit(0));
      `),
    );
    await until(() => expect(daemon.notified("process.exited")).toEqual([{ process: 1, code: 0, signal: null }]));
    const { text, ended } = daemon.streams.get(1)!;
    process.kill((JSON.parse(text) as { held: number }).held, "SIGKILL");
    expect(ended).toBe(false);
  });

  it("uses the stream that a plugin put in the handle, and says how its exit failed", async () => {
    const { daemon } = await started(`${OWN}
      own.spawnAgent = async () => {
        let push;
        const readable = new ReadableStream({ start: (controller) => (push = controller) });
        const writable = new WritableStream({ write: (message) => push.enqueue({ got: message }), close: () => push.close() });
        const exited = new Promise((_, reject) => setTimeout(() => reject(new Error("lost the machine")), 300));
        return { stream: { readable, writable }, stdio() { throw new Error("past the plugin"); }, exited, pid: undefined,
          stderrTail: () => "", kill() {} };
      };`);
    expect(await spawnAgent(daemon, agent(""))).toEqual({ process: 1, stream: 1, stdio: false });
    daemon.bytes(1, '{"a":1}\n');
    await until(() => expect(daemon.streams.get(1)?.text).toBe('{"got":{"a":1}}\n'));
    daemon.bytes(1, "");
    await until(() =>
      expect(daemon.notified("process.exited")).toEqual([
        { process: 1, error: { kind: "error", name: "Error", message: "lost the machine", was: 1 } },
      ]),
    );
  });

  /** As `STREAM_WINDOW` of the program. */
  const WINDOW = 256 * 1024;
  const PIECES = Array.from({ length: 128 }, (_, i) => String.fromCharCode(97 + (i % 26)).repeat(65_535) + "\n");
  /** Writes 8 MiB, each piece after the last one was accepted, and says on standard error how many were. */
  const TALKS = `
    const pieces = Array.from({ length: 128 }, (_, i) => String.fromCharCode(97 + (i % 26)).repeat(65535) + "\\n");
    const next = (i) => i < pieces.length && process.stdout.write(pieces[i], () => (console.error(i + 1), next(i + 1)));
    next(0);`;
  const raw = (code: string) => agent(code, { driver: "codex-app-server" });
  /** Wait until the agent gets no more off its hands, and how many pieces it did. */
  const settled = async (daemon: Daemon): Promise<number> => {
    const count = async () =>
      Number(
        String(await daemon.call("process.stderrTail", { process: 1 }))
          .split("\n")
          .at(-1),
      );
    for (let last = -1; ;) {
      const now = await count();
      if (now === last) return now;
      last = now;
      await new Promise((resolve) => setTimeout(resolve, 300));
    }
  };

  it("holds an agent's output back while the daemon takes none, and loses nothing of it", async () => {
    const { daemon } = await started(`${OWN}
      own.fs = { ...own.fs, readFileBytes: (_, { signal }) => new Promise((_, refuse) =>
        signal.addEventListener("abort", () => refuse(new Error("told " + signal.reason)))) };`);
    daemon.takes = false;
    await spawnAgent(daemon, raw(TALKS));
    await until(() => expect(daemon.streams.get(1)?.text.length).toBe(WINDOW));
    // The rest is with the agent: only a window and what a few pipes hold is out of its hands.
    expect(await settled(daemon)).toBeLessThan(PIECES.length / 4);
    expect(daemon.streams.get(1)).toEqual({ text: PIECES.join("").slice(0, WINDOW), ended: false });

    // Nothing else waits behind it.
    const cancel = new AbortController();
    const read = daemon.call("host.fs.readFileBytes", { host: "own", path: "/x", maxBytes: 1 }, cancel.signal);
    cancel.abort("that is enough");
    await expect(read).rejects.toMatchObject({ wire: { message: "told that is enough" } });

    // As much more comes as was taken.
    daemon.take(1, 1000);
    await until(() => expect(daemon.streams.get(1)?.text.length).toBe(WINDOW + 1000));
    daemon.takes = true;
    daemon.take(1, WINDOW);
    await until(() => expect(daemon.notified("process.exited")).toEqual([{ process: 1, code: 0, signal: null }]));
    await until(() => expect(daemon.streams.get(1)!.ended).toBe(true));
    expect(daemon.streams.get(1)!.text === PIECES.join("")).toBe(true);
  });

  it("ends an agent whose output waits, and sends what it had said once that is taken", async () => {
    const { daemon } = await started(OWN);
    daemon.takes = false;
    await spawnAgent(daemon, raw(`${TALKS} setInterval(() => {}, 1000);`));
    await until(() => expect(daemon.streams.get(1)?.text.length).toBe(WINDOW));
    // Until then it may have said no more than the window holds, and nothing waits.
    await settled(daemon);
    daemon.notify("process.kill", { process: 1, signal: "SIGKILL" });
    await until(() =>
      expect(daemon.notified("process.exited")).toEqual([{ process: 1, code: null, signal: "SIGKILL" }]),
    );
    expect(daemon.streams.get(1)).toMatchObject({ ended: false });
    daemon.takes = true;
    daemon.take(1, WINDOW);
    await until(() => expect(daemon.streams.get(1)!.ended).toBe(true));
    const { text } = daemon.streams.get(1)!;
    expect(text.length).toBeGreaterThan(WINDOW);
    expect(PIECES.join("").startsWith(text)).toBe(true);
  });

  it("says that the agent's input was taken when the agent took it, or is gone", async () => {
    const { daemon } = await started(`${OWN}
      let release, exit;
      own.joinPath = (what) => (what === "read" ? release() : exit({ code: 0, signal: null }), what);
      own.spawnAgent = async () => {
        const read = new Promise((resolve) => (release = resolve));
        let count = 0;
        // It reads two messages once it is told to, and never a third.
        const writable = new WritableStream({ write: () => (++count <= 2 ? read : new Promise(() => {})) });
        const exited = new Promise((resolve) => (exit = resolve));
        return { stream: { readable: new ReadableStream(), writable }, exited, stderrTail: () => "", kill() {} };
      };`);
    await spawnAgent(daemon, agent(""));
    const message = `${JSON.stringify("x".repeat(100_000))}\n`;
    const tell = (what: string) => daemon.call("host.joinPath", { host: "own", parts: [what] });
    for (let i = 0; i < 4; i++) daemon.bytes(1, message);
    await daemon.call("process.stderrTail", { process: 1 });
    expect(daemon.taken.get(1)).toBe(undefined);
    await tell("read");
    await until(() => expect(daemon.taken.get(1)).toBe(2 * message.length));
    await tell("exit");
    await until(() => expect(daemon.taken.get(1)).toBe(4 * message.length));
    daemon.bytes(1, message);
    await until(() => expect(daemon.taken.get(1)).toBe(5 * message.length));
  });

  it("says why an agent cannot start", async () => {
    const { daemon } = await started(OWN);
    expect(
      await daemon.refusal("host.spawnAgent", {
        host: "own",
        agent: agent("", { command: "/no/such/program" }),
        options: { cwd: tmpdir() },
      }),
    ).toMatchObject({ kind: "orrery", code: "AGENT_TRANSPORT", details: { agentId: "a" } });
  });
});

describe("a plugin's observers and gates", () => {
  const event = { version: 1, name: "step.pre", runId: "run_1", payload: { inputArtifactIds: ["a"] } };

  it("get the daemon's events, which they cannot change", async () => {
    const { daemon, registered } = await started(
      `
      const stop = api.lifecycle.on("run.paused", () => {});
      api.lifecycle.on("run.finished", async (event, signal) => {
        await new Promise((resolve) => signal.addEventListener("abort", resolve));
        console.log("observed " + event.name + ", " + signal.reason);
      });
      api.lifecycle.gate("step.pre", (event, current, signal) => {
        const changes = [() => (event.name = "x"), () => event.payload.inputArtifactIds.push("b")];
        for (const change of changes) try { change(); return { decision: "block", reason: "changed" }; } catch {}
        if (current === "block") return { decision: "block", reason: "frozen for the release", aborted: signal.aborted };
      }, { id: "release-freeze", retainReason: true });
      api.lifecycle.gate("step.pre", () => { throw new Error("could not reach the freeze list"); });
      stop();
      const late = api.lifecycle.on("run.started", () => {});
      api.executors.register({ type: "custom:stop", execute: async () => { late(); late(); } });
    `,
      { params: { lifecycle: true } },
    );
    expect(registered["lifecycle"]).toEqual([
      { registration: 1, kind: "on", event: "run.finished" },
      { registration: 2, kind: "gate", event: "step.pre", id: "release-freeze", retainReason: true },
      { registration: 3, kind: "gate", event: "step.pre", retainReason: false },
      { registration: 4, kind: "on", event: "run.started" },
    ]);

    const cancel = new AbortController();
    const observed = daemon.call(
      "lifecycle.observe",
      { registration: 1, event: { ...event, name: "run.finished" } },
      cancel.signal,
    );
    cancel.abort("took too long");
    expect(await observed).toBe(undefined);
    await until(() => expect(daemon.stderr).toBe("observed run.finished, took too long\n"));

    const gate = (registration: number, current: string) => ({ registration, event, current });
    expect(await daemon.call("lifecycle.gate", gate(2, "continue"))).toBe(undefined);
    expect(await daemon.call("lifecycle.gate", gate(2, "block"))).toEqual({
      decision: "block",
      reason: "frozen for the release",
      aborted: false,
    });
    expect(await daemon.refusal("lifecycle.gate", gate(3, "continue"))).toEqual({
      kind: "error",
      name: "Error",
      message: "could not reach the freeze list",
    });

    // One stopped while the plugins registered was never reported, so its end is not either.
    expect(daemon.notified("lifecycle.stop")).toEqual([]);
    await daemon.call("executor.execute", { executor: 0, step: stepView() });
    expect(daemon.notified("lifecycle.stop")).toEqual([{ registration: 4 }]);
  });

  it("are refused by the TypeScript's own checks", async () => {
    const refused = (register: string) =>
      plugin(register, { params: { lifecycle: true } }).then((start) => daemonOf().refusal("start", start));
    expect(await refused('api.lifecycle.on("no.such.event", () => {});')).toMatchObject({
      kind: "error",
      message: expect.stringContaining("not a hook event") as string,
    });
    expect(await refused('api.lifecycle.gate("run.finished", () => {});')).toMatchObject({
      kind: "error",
      message: "run.finished is an observe event: register it with api.lifecycle.on",
    });
  });
});

// Of plugin-release-bootstrap.test.ts and plugin-restoration-runtime.test.ts: what the daemon is told,
// and what it gets for the records of an earlier process.
describe("restoring a plugin's executors", () => {
  /** What the plugin says of itself when no release vouches for it. */
  const OWN_IDENTITY = { id: "own", schemaVersion: 1, codeVersion: "1", dependencyIdentity: "none" };
  const RESTORABLE = `const executor = (model) => ({ type: "custom:release", execute: async () => ({ model }) });
    const plugin = { name: "release", register(api) {
      const model = process.env.ORRERY_TEST_MODEL;
      api.executors.register(executor(model));
      if (process.env.ORRERY_TEST_UNSUPPORTED) api.agents.host("local").fs.readTextFile = async () => "";
      const identity = api.restorationIdentity ?? ${JSON.stringify(OWN_IDENTITY)};
      plugin.restoration = {
        identity,
        capture: () => ({ model }),
        validate: (data) => typeof data.model === "string",
        restore(data, api) { api.executors.register(executor(data.model)); },
      };
    } };
    export default plugin;`;
  const refusedAs = (reason: string) => ({
    kind: "orrery",
    code: "RUN_STATE",
    details: { pluginRestorationReason: reason },
  });

  /** `start` for a plugin of a pinned release, as `serveWithInstalledPluginRelease` gives it. */
  async function release(): Promise<Fields> {
    const start = await plugin("", { module: RESTORABLE });
    const sha256 = (value: string) => createHash("sha256").update(value).digest("hex");
    const manifest = JSON.stringify({
      contractVersion: 1,
      runtime: { node: process.versions.node, platform: process.platform, arch: process.arch },
      plugins: [
        {
          spec: "./plugin.mjs",
          id: "release",
          schemaVersion: 1,
          closure: "closed-node-esm-bundle-v1",
          path: "plugin.mjs",
          sha256: sha256(RESTORABLE),
          externalImports: [],
        },
      ],
    });
    const root = start["configDir"] as string;
    await writeFile(join(root, "plugin-release.json"), manifest);
    const installedRelease = { root, manifestPath: "plugin-release.json", manifestSha256: sha256(manifest) };
    return { ...start, installedRelease };
  }
  const startedWith = async (start: Fields, env: Record<string, string>) => {
    const daemon = daemonOf(COMMAND, env);
    return { daemon, registered: (await daemon.call("start", start)) as Registered };
  };
  const model = (daemon: Daemon, executor: number) =>
    daemon.call("executor.execute", { executor, step: stepView() }).then((outcome) => (outcome as Fields)["model"]);

  it("gives a run of an earlier process the executors it began with, beside the current ones", async () => {
    const start = await release();
    const { registered } = await startedWith(start, { ORRERY_TEST_MODEL: "admitted" });
    expect(registered).toMatchObject({ bootstrapBound: true, unsupportedRestoration: false });
    const records = registered["pluginRestoration"];
    expect(records).toMatchObject([
      { spec: "./plugin.mjs", executors: ["custom:release"], data: { model: "admitted" }, identity: { id: "release" } },
    ]);

    const { daemon, registered: current } = await startedWith(start, { ORRERY_TEST_MODEL: "current" });
    expect(await daemon.call("restore", { records })).toEqual({
      executors: [{ executor: 1, type: "custom:release", validates: false }],
    });
    expect([await model(daemon, 0), await model(daemon, 1)]).toEqual(["current", "admitted"]);
    expect(current["pluginRestoration"]).toMatchObject([{ data: { model: "current" } }]);

    const altered = structuredClone(records) as { identity: Fields }[];
    altered[0]!.identity["codeVersion"] = "another";
    expect(await daemon.refusal("restore", { records: altered })).toMatchObject(refusedAs("incompatible_identity"));
    expect(await daemon.refusal("restore", { records: [{ contractVersion: 2 }] })).toMatchObject(
      refusedAs("invalid_descriptor"),
    );
  });

  it("refuses without a pinned release, and with a registration that nothing can restore", async () => {
    const start = await release();
    const { registered } = await startedWith(start, { ORRERY_TEST_MODEL: "admitted" });
    const records = registered["pluginRestoration"] as object[];
    const { installedRelease: _, ...plain } = start;
    const unpinned = await startedWith(plain, { ORRERY_TEST_MODEL: "current" });
    expect(unpinned.registered["pluginRestoration"]).toBe(undefined);
    const own = records.map((record) => ({ ...record, identity: OWN_IDENTITY }));
    expect(await unpinned.daemon.refusal("restore", { records: own })).toMatchObject(refusedAs("identity_unverified"));
    const unsupported = await startedWith(start, { ORRERY_TEST_MODEL: "current", ORRERY_TEST_UNSUPPORTED: "yes" });
    expect(unsupported.registered).toMatchObject({ unsupportedRestoration: true });
    expect(await unsupported.daemon.refusal("restore", { records })).toMatchObject(
      refusedAs("unsupported_registration"),
    );
  });

  it("refuses the start when the release is not the pinned one", async () => {
    const start = await release();
    const installedRelease = { ...(start["installedRelease"] as object), manifestSha256: "0".repeat(64) };
    expect(await daemonOf().refusal("start", { ...start, installedRelease })).toMatchObject(
      refusedAs("identity_unverified"),
    );
  });
});
