/** Agent hosts that plugins supply: the Rust daemon reads files, runs commands and starts agents on them here. */
import { Readable, Writable } from "node:stream";
import { StringDecoder } from "node:string_decoder";
import { setTimeout as sleep } from "node:timers/promises";
import {
  codexAppServerRequested,
  HostFileTooLarge,
  LocalHost,
  localFileSystem,
  readBound,
  SshHost,
  writeBound,
  writeCompatibility,
  type AgentHost,
  type AgentProcessHandle,
  type OwnedFsBinding,
  type SpawnAgentOptions,
  type WorkspaceChangesRequest,
  type WorkspaceCopyRequest,
  type WorkspaceLookRequest,
} from "@orrery/agents";
import type { AgentSpec, HostSpec } from "@orrery/core";
import { base64, type DaemonLink } from "./rpc.js";

/**
 * How long the end of an agent's output may come after its exit: a process it started can hold it open, and
 * the daemon may be slow to take it.
 */
const OUTPUT_GRACE_MS = 1_000;
/** For how many processes that have exited `process.stderrTail` still answers. */
const EXITED_KEPT = 100;

/** Orrery's own reads of a run's workspace on this machine, as they are before a plugin can have changed one. */
const OWN_WORKSPACE = { ...localFileSystem.workspace! };

/** What the daemon knows of a host without asking: what it is, and which of the optional things it can do. */
export interface RegisteredHost {
  id: string;
  spec: HostSpec;
  execStatus: boolean;
  deliversSecrets: boolean;
  /** Orrery's own class for this machine or for SSH, as `instanceof` has it. */
  own?: "local" | "ssh";
  /**
   * That it has `fs.bound`: `orrery` when that is Orrery's own, which is the same on every host and which the
   * daemon has too, or else what a plugin made of it.
   */
  bound?: "orrery" | "plugin";
  /** That it has `fs.remoteOwned`, and whether with all that keeps to the identity of a file. */
  remoteOwned?: { bound: boolean };
  /**
   * That it has `fs.workspace`, and whose: `orrery` when it is Orrery's own for this machine, as for `bound`. And
   * whether with what a list of files asks.
   */
  workspace?: { by: "orrery" | "plugin"; look: boolean; changes: boolean };
}

/**
 * A capability that is not told of here is one that the daemon takes the host not to have. It then refuses, or for
 * the files of a remote host goes without a check, as for any host that never had it.
 */
export function describeHost(host: AgentHost): RegisteredHost {
  const { bound, remoteOwned, workspace } = host.fs;
  const own = host instanceof LocalHost ? "local" : host instanceof SshHost ? "ssh" : undefined;
  const has = (method: "stillBound" | "readBound" | "writeBound") => typeof remoteOwned?.[method] === "function";
  const orrerys =
    bound?.read === readBound && bound.write === writeBound && bound.writeCompatibility === writeCompatibility;
  const reads = Object.entries(OWN_WORKSPACE) as [keyof typeof OWN_WORKSPACE, unknown][];
  const ownReads = reads.every(([name, does]) => workspace?.[name] === does);
  return {
    id: host.id,
    spec: host.spec,
    execStatus: typeof host.execStatus === "function",
    deliversSecrets: host.deliversSecrets === true,
    ...(own && { own }),
    ...(bound && { bound: orrerys ? "orrery" : "plugin" }),
    ...(remoteOwned && { remoteOwned: { bound: has("stillBound") && has("readBound") && has("writeBound") } }),
    ...(workspace && {
      workspace: {
        by: ownReads ? "orrery" : "plugin",
        look: typeof workspace.look === "function",
        changes: typeof workspace.changes === "function",
      },
    }),
  };
}

/** Serve `host.*` and `process.*` over the hosts that `host` finds. */
export function serveHosts(link: DaemonLink, host: (id: string) => AgentHost): void {
  /** By their number, which is also the number of the stream that carries their input and output. */
  const processes = new Map<number, AgentProcessHandle>();
  const exited: number[] = [];
  let last = 0;

  type OnHost<P = unknown> = { host: string } & P;
  link.answer("host.fs.readFile", async (p: OnHost<{ path: string }>) => host(p.host).fs.readFile(p.path));
  link.answer("host.fs.readFileBytes", async (p: OnHost<{ path: string; maxBytes: number }>, { signal }) => {
    try {
      return { bytes: base64(await host(p.host).fs.readFileBytes(p.path, { maxBytes: p.maxBytes, signal })) };
    } catch (error) {
      if (!(error instanceof HostFileTooLarge)) throw error;
      // The daemon tells it from other errors, and an error on the wire has no fields of its own.
      return { tooLarge: { maxBytes: error.maxBytes, size: error.size } };
    }
  });
  link.answer("host.fs.writeFile", async (p: OnHost<{ path: string; content: string }>) =>
    host(p.host).fs.writeFile(p.path, p.content),
  );
  link.answer(
    "host.fs.writeFileBytes",
    async (p: OnHost<{ path: string; size: number; write: number }>, { signal }) => {
      /** The daemon holds the bytes, and gives the next piece when it is asked for. */
      async function* pieces(): AsyncGenerator<Buffer, void, undefined> {
        for (;;) {
          const piece = (await link.call("host.fs.writeFileBytes.piece", { write: p.write }, signal)) as string | null;
          if (piece === null) return;
          yield Buffer.from(piece, "base64");
        }
      }
      await host(p.host).fs.writeFileBytes(p.path, { size: p.size, pieces: pieces(), signal });
    },
  );
  link.answer("host.fs.exists", async (p: OnHost<{ path: string }>) => host(p.host).fs.exists(p.path));
  link.answer("host.fs.existsMany", async (p: OnHost<{ paths: string[] }>) => host(p.host).fs.existsMany(p.paths));
  link.answer("host.fs.mkdirp", async (p: OnHost<{ path: string }>) => host(p.host).fs.mkdirp(p.path));
  serveCheckedFiles(link, host);
  serveWorkspace(link, host);
  link.answer("host.exec", async (p: OnHost<{ command: string; options?: Parameters<AgentHost["exec"]>[1] }>) =>
    host(p.host).exec(p.command, p.options),
  );
  link.answer("host.execStatus", async (p: OnHost<{ command: string; timeoutMs: number }>) =>
    host(p.host).execStatus!(p.command, { timeoutMs: p.timeoutMs }),
  );
  link.answerNow("host.joinPath", (p: OnHost<{ parts: string[] }>) => host(p.host).joinPath(...p.parts));
  // For a driver that starts its own `ssh`. The daemon asks only what is an `SshHost`.
  link.answerNow("host.ssh.baseArgs", (p: OnHost) => (host(p.host) as SshHost).baseArgs());
  link.answerNow("host.ssh.remoteCommand", (p: OnHost<{ script: string }>) =>
    (host(p.host) as SshHost).remoteCommand(p.script),
  );

  link.answer("host.spawnAgent", async (p: OnHost<{ agent: AgentSpec; options: SpawnAgentOptions }>) => {
    const handle = await host(p.host).spawnAgent(p.agent, p.options);
    // The one an open session would use. A plugin may have put a stream of its own in the handle,
    // which `stdio()` would go past.
    const stdio = codexAppServerRequested(p.agent) && handle.stdio !== undefined;
    const { stdin, stdout } = stdio ? handle.stdio!() : jsonLines(handle.stream);
    const process = ++last;
    processes.set(process, handle);
    // A write that fails is an agent that is gone, which `exited` says.
    stdin.on("error", () => undefined);
    link.onStream(process, (bytes, taken) => void (bytes ? stdin.write(bytes, taken) : stdin.end()));
    // After the answer, so that the daemon knows the process when it hears of it.
    setImmediate(() => report(process, handle, stdout));
    return {
      process,
      stream: process,
      pid: handle.pid,
      stdio,
      ...(handle.secretValues ? { secretValues: Object.fromEntries(handle.secretValues) } : {}),
    };
  });
  link.answerNow("process.stderrTail", (p: { process: number }) => processes.get(p.process)?.stderrTail() ?? "");
  link.onNotify("process.kill", (p: { process: number; signal: NodeJS.Signals }) =>
    processes.get(p.process)?.kill(p.signal),
  );

  /** Send the agent's output, and then its exit. */
  function report(process: number, handle: AgentProcessHandle, stdout: Readable): void {
    const send = async () => {
      for await (const bytes of stdout as AsyncIterable<Buffer | string>)
        await link.sendBytes(process, typeof bytes === "string" ? Buffer.from(bytes) : bytes);
    };
    // An error, or a stream that is closed before its end: there is no more output.
    const ended = send()
      .catch(() => undefined)
      .then(() => link.endStream(process));
    const over = async (how: object) => {
      await Promise.race([ended, sleep(OUTPUT_GRACE_MS)]);
      link.notify("process.exited", { process, ...how });
      link.closeStream(process);
      exited.push(process);
      if (exited.length > EXITED_KEPT) processes.delete(exited.shift()!);
    };
    void handle.exited.then(over, (error: unknown) => over({ error: link.describe(error) }));
  }
}

/**
 * The checked file access of a host, which the daemon uses for an agent's `fs/*` requests and for Orrery's own file
 * tool. It asks only what `describeHost` said is there.
 */
function serveCheckedFiles(link: DaemonLink, host: (id: string) => AgentHost): void {
  type On<P> = { host: string } & P;
  type Bound = On<{ binding: OwnedFsBinding }>;
  type BoundRead = Bound & { options?: { singleLink?: boolean; maxBytes?: number } };
  type BoundWrite = Bound & { content: string };
  const bound = (p: Bound) => host(p.host).fs.bound!;
  link.answer("host.fs.bound.read", async (p: BoundRead) => bound(p).read(p.binding, p.options));
  link.answer("host.fs.bound.write", async (p: BoundWrite) => bound(p).write(p.binding, p.content));
  link.answer("host.fs.bound.writeCompatibility", async (p: BoundWrite) =>
    bound(p).writeCompatibility(p.binding, p.content),
  );
  const remote = (p: { host: string }) => host(p.host).fs.remoteOwned!;
  link.answer("host.fs.remoteOwned.resolve", async (p: On<{ path: string; roots: string[] }>) =>
    remote(p).resolve(p.path, p.roots),
  );
  link.answer("host.fs.remoteOwned.read", async (p: On<{ io: string }>) => remote(p).read(p.io));
  link.answer("host.fs.remoteOwned.write", async (p: On<{ io: string; content: string }>) =>
    remote(p).write(p.io, p.content),
  );
  link.answer("host.fs.remoteOwned.stillBound", async (p: Bound & { path: string }) =>
    remote(p).stillBound!(p.path, p.binding),
  );
  link.answer("host.fs.remoteOwned.readBound", async (p: BoundRead) =>
    p.options ? remote(p).readBound!(p.binding, p.options) : remote(p).readBound!(p.binding),
  );
  link.answer("host.fs.remoteOwned.writeBound", async (p: BoundWrite) => remote(p).writeBound!(p.binding, p.content));
}

/** The files of a run's workspace (#2539, #2544), of a host whose reads the daemon does not have itself. */
function serveWorkspace(link: DaemonLink, host: (id: string) => AgentHost): void {
  // The next piece is given once the daemon has done with this one, and what fails there fails here.
  const pieces = (copy: number) => async (piece: Uint8Array) =>
    void (await link.call("host.fs.workspace.piece", { copy, bytes: base64(piece) }));
  link.answer("host.fs.workspace.copy", async (p: { host: string; copy: number; request: WorkspaceCopyRequest }) =>
    host(p.host).fs.workspace!.copy(p.request, pieces(p.copy)),
  );
  link.answer("host.fs.workspace.look", async (p: { host: string; request: WorkspaceLookRequest }) =>
    host(p.host).fs.workspace!.look!(p.request),
  );
  link.answer("host.fs.workspace.changes", async (p: { host: string; request: WorkspaceChangesRequest }) => {
    const names: (string | undefined)[] = [];
    const changes = await host(p.host).fs.workspace!.changes!(p.request, (name) => void names.push(name));
    return { names, changes };
  });
}

/** An ACP message stream as the lines of JSON that the daemon reads and writes. */
function jsonLines(stream: AgentProcessHandle["stream"]): { stdin: Writable; stdout: Readable } {
  const writer = stream.writable.getWriter();
  const decoder = new StringDecoder("utf8");
  let rest = "";
  const write = async (bytes: Buffer) => {
    const lines = (rest + decoder.write(bytes)).split("\n");
    rest = lines.pop()!;
    for (const line of lines) if (line) await writer.write(JSON.parse(line) as Parameters<typeof writer.write>[0]);
  };
  const settle = (done: (error?: Error) => void, work: Promise<unknown>) => void work.then(() => done(), done);
  async function* lines() {
    for await (const message of stream.readable) yield Buffer.from(`${JSON.stringify(message)}\n`);
  }
  return {
    stdin: new Writable({
      write: (bytes: Buffer, _encoding, done) => settle(done, write(bytes)),
      final: (done) => settle(done, writer.close()),
    }),
    stdout: Readable.from(lines(), { objectMode: false }),
  };
}
