/**
 * Host abstraction: where an agent process runs and how Orrery reaches its files.
 *
 * ACP's stdio transport is newline-delimited JSON-RPC over a child process's
 * stdin/stdout. That is exactly what `ssh -T host command` gives us, so a
 * remote agent is "just" a differently spawned process. The only other thing
 * the orchestrator needs from a host is file access, to pick up artifacts the
 * agent wrote and to serve ACP `fs/*` requests.
 */
import type { ChildProcess, ChildProcessByStdio } from "node:child_process";
import { Readable, Writable } from "node:stream";
import * as acp from "@agentclientprotocol/sdk";
import type { AgentSpec, HostSpec, SecretSource } from "@orrery/core";
import type { OwnedFsTarget } from "./owned-fs-gate.js";
import type { OwnedFsBinding } from "./owned-fs-io.js";
import type { WorkspaceReads } from "./workspace-read.js";

/** A child spawned with `stdio: ["pipe", "pipe", "pipe"]`: all three streams present. */
export type PipedChildProcess = ChildProcessByStdio<Writable, Readable, Readable>;

export interface ProcessExit {
  code: number | null;
  signal: NodeJS.Signals | null;
}

export interface AgentProcessHandle {
  /**
   * ndjson ACP stream bound to the process's stdio. Made on first use; a process whose stdio was
   * taken with `stdio()` has none.
   */
  stream: acp.Stream;
  /**
   * The process's stdin and stdout as they are, for an agent that does not speak ACP (the Codex
   * app-server driver, #1157). Taking them means the ACP `stream` is never made, and making the
   * stream first means they cannot be taken: one reader per stdout. Absent on a handle that
   * cannot give them.
   */
  stdio?(): { stdin: Writable; stdout: Readable };
  pid: number | undefined;
  exited: Promise<ProcessExit>;
  /** Last lines of stderr, for diagnostics when a handshake fails. */
  stderrTail(): string;
  kill(signal?: NodeJS.Signals): void;
  /** Each delivered secret's value by id, as the host read it to start this process (#336). */
  secretValues?: ReadonlyMap<string, string>;
}

/** One secret a host reads and delivers when it starts an agent (#336). */
export interface SecretDelivery {
  id: string;
  source: SecretSource;
  /** Agent environment variables it fills; may be empty when only MCP servers use it. */
  env: string[];
}

export interface ExecResult {
  code: number | null;
  stdout: string;
  stderr: string;
}

/**
 * Errors a host's `readFile` raised because the file is positively not there. Each host
 * decides that at its own file-system boundary and marks the error it already throws, so
 * the error keeps its shape and nothing else (a failed spawn, a lost connection, a refused
 * read) can be mistaken for absence by inspecting codes after the fact.
 */
const missingFiles = new WeakSet<object>();

/** Mark `error` as "this file does not exist", and return it for throwing. */
export function markHostFileMissing<E extends object>(error: E): E {
  missingFiles.add(error);
  return error;
}

/** Whether a host file-system call failed because the file is positively absent. */
export function isHostFileMissing(error: unknown): boolean {
  return typeof error === "object" && error !== null && missingFiles.has(error);
}

/** A `readFileBytes` of a file larger than its `maxBytes` (#2535): nothing of the file is returned. */
export class HostFileTooLarge extends Error {
  constructor(
    readonly maxBytes: number,
    /** The size the host reported, when that is how it was found out. */
    readonly size?: number,
  ) {
    super(`the file is ${size === undefined ? "" : `${size} bytes, `}over the ${maxBytes}-byte read limit`);
    this.name = "HostFileTooLarge";
  }
}

export interface ReadBytesOptions {
  maxBytes: number;
  signal?: AbortSignal;
}

/** What `writeFileBytes` writes: `pieces` in order, `size` bytes together. */
export interface WriteBytesSource {
  size: number;
  pieces: AsyncIterable<Uint8Array>;
  signal?: AbortSignal;
}

export interface HostFileSystem {
  /**
   * The file's text. A host that can tell the file does not exist marks the error with
   * `markHostFileMissing`; any other failure, including one it cannot classify, is unmarked.
   */
  readFile(path: string): Promise<string>;
  /**
   * The bytes of the file `readFile` would read, exactly and never decoded as text (#2535).
   * Whole or not at all: a file over `maxBytes` throws `HostFileTooLarge`, and one that gave more
   * or fewer bytes than the size the host reported for it (a cut transfer, a file still being
   * written) is an error. A missing file is marked as for `readFile`.
   *
   * A host that stops sending is an error too, after a time without a byte; a slow one that keeps
   * sending is not. Once `signal` aborts the read rejects with its reason, whatever the host does.
   */
  readFileBytes(path: string, options: ReadBytesOptions): Promise<Uint8Array>;
  writeFile(path: string, content: string): Promise<void>;
  /**
   * Writes a file's exact bytes a piece at a time, whole or not at all (#2543): into a staging file
   * beside `path` that only the host's account can read, which gets the name `path` once all of
   * `size` came. When the pieces fail, come short or are too many, or `signal` aborts before the
   * last one, it rejects and what was at `path` stays. The parent folder is made when missing. A
   * link at `path` is replaced, not followed.
   */
  writeFileBytes(path: string, source: WriteBytesSource): Promise<void>;
  exists(path: string): Promise<boolean>;
  /**
   * Existence of several paths at once, index-aligned with `paths`.
   *
   * Remote hosts pay a process (and a TCP handshake) per file-system call, so
   * anything that checks a set of paths repeatedly - the `artifact-present`
   * watcher above all - should ask once instead of once per path.
   */
  existsMany(paths: string[]): Promise<boolean[]>;
  mkdirp(path: string): Promise<void>;
  /**
   * Reads and writes bound to a file's identity (#703): only a host whose files are this
   * machine's has them. Orrery's own file executor uses them for a local host and refuses a
   * local `fs/*` request on a host without them, since the binding cannot be established.
   */
  readonly bound?: {
    /**
     * `singleLink`: the opened file must have one hard link before it is read (a judged read, #701). `maxBytes`:
     * never more than that read from it; a larger file throws `OwnedFsTooLarge` (`owned-fs-io.ts`).
     */
    read(binding: OwnedFsBinding, options?: { singleLink?: boolean; maxBytes?: number }): Promise<string>;
    /** Strict: an existing file, or a new one created bound to its checked directory. */
    write(binding: OwnedFsBinding, content: string): Promise<void>;
    /** Compatibility, best effort and outside the guarantee: a new file `write` cannot bind. */
    writeCompatibility(binding: OwnedFsBinding, content: string): Promise<void>;
  };
  /**
   * Orrery's own `fs/*` I/O on a remote host, checked on that host (#1032): the path resolved
   * physically and contained in the session roots, and only an ordinary file read or written.
   * Not bound to a file's identity (`ssh-owned-fs.ts` says what is not covered).
   */
  readonly remoteOwned?: RemoteOwnedFs;
  /**
   * Reads one file of a run's workspace whole, and shows it to be in that workspace (#2539,
   * `workspace-read.ts`). A host without it has no contained read, and none is served from it.
   */
  readonly workspace?: WorkspaceReads;
}

/**
 * A remote target. `bound` is present when the host's helper resolved it (#1032): the I/O is
 * then bound to `binding`, as on a local host, or refused when nothing could be bound.
 */
export type RemoteOwnedTarget = OwnedFsTarget & { bound?: { binding: OwnedFsBinding | undefined } };

export interface RemoteOwnedFs {
  /**
   * Where `path` lands on the host, as `resolveOwnedFsTarget` does locally. `undefined` when it
   * cannot be resolved there at all (a host with no SFTP subsystem and no helper): the path is
   * then used as written, as before #1032.
   */
  resolve(path: string, roots: readonly string[]): Promise<RemoteOwnedTarget | undefined>;
  /** With a helper: whether `path` still reaches exactly what `binding` was made for (`stillBound`). */
  stillBound?(path: string, binding: OwnedFsBinding): Promise<boolean>;
  /** With a helper: `readBound` on the host. */
  readBound?(binding: OwnedFsBinding, options?: { singleLink?: boolean; maxBytes?: number }): Promise<string>;
  /** With a helper: `writeBound` on the host, a new file created through the checked directory. */
  writeBound?(binding: OwnedFsBinding, content: string): Promise<void>;
  /** Read the resolved file; a missing one is marked with `markHostFileMissing`. */
  read(io: string): Promise<string>;
  /**
   * Write the resolved file. `OwnedFsNotDispatched` and `OwnedFsFailedWithoutEffect` say nothing
   * changed; any other failure may have changed something.
   */
  write(io: string, content: string): Promise<void>;
}

export interface SpawnAgentOptions {
  cwd: string;
  env?: Record<string, string>;
  /**
   * Secrets to read and deliver as part of starting the agent (#336). The host reads each
   * one where the agent will run, immediately before starting it, and returns the values on
   * the handle. A value is never put in a process argument list on either machine.
   */
  secrets?: SecretDelivery[];
  /** Variables the agent must not inherit from the host's environment (#336). */
  withheldEnv?: string[];
}

export interface AgentHost {
  readonly id: string;
  readonly spec: HostSpec;
  readonly fs: HostFileSystem;
  spawnAgent(agent: AgentSpec, options: SpawnAgentOptions): Promise<AgentProcessHandle>;
  /** Run a shell command on the host (used by workspace providers, e.g. `git worktree add`). */
  exec(command: string, options?: { cwd?: string; stdin?: string; timeoutMs?: number }): Promise<ExecResult>;
  /**
   * Run a shell command on the host for its exit status alone: its output is discarded
   * rather than collected, and it is killed at `timeoutMs`. `null` when it was killed or
   * did not exit normally. For probes that need only an answer (#336).
   */
  execStatus?(command: string, options: { timeoutMs: number }): Promise<number | null>;
  /** Join path segments using the host's conventions. */
  joinPath(...parts: string[]): string;
  /**
   * True when `spawnAgent` honours `secrets` and `withheldEnv` (#336). A host without it
   * cannot run a session that uses a secret reference.
   */
  readonly deliversSecrets?: boolean;
}

/**
 * Send `signal` to `child` unless it has already exited.
 *
 * Deliberately does not consult `child.killed`: Node sets that flag as soon as
 * the first `kill()` call succeeds, so guarding on it would turn a later
 * SIGTERM -> SIGKILL escalation into a no-op while the process is still alive.
 * `exitCode`/`signalCode` only become non-null once the process has actually
 * exited, which is the condition we care about.
 */
export function killIfRunning(child: ChildProcess, signal: NodeJS.Signals = "SIGTERM"): void {
  if (child.exitCode !== null || child.signalCode !== null) return;
  try {
    child.kill(signal);
  } catch {
    /* process may have exited between the check and the signal */
  }
}

/** POSIX single-quote escaping for commands sent through a remote shell. */
export function shellQuote(s: string): string {
  if (/^[A-Za-z0-9_\-./=:@%+]+$/.test(s)) return s;
  return `'${s.replace(/'/g, `'\\''`)}'`;
}

export class StderrTail {
  private lines: string[] = [];
  constructor(private readonly max = 50) {}
  push(chunk: string): void {
    for (const line of chunk.split(/\r?\n/)) {
      if (!line) continue;
      this.lines.push(line);
      if (this.lines.length > this.max) this.lines.shift();
    }
  }
  text(): string {
    return this.lines.join("\n");
  }
}

/**
 * Frame an ACP ndjson stream over a pair of Node streams.
 *
 * `acp.ndJsonStream` speaks web streams, and `Readable.toWeb`/`Writable.toWeb`
 * are typed with `any`-ish chunk types, hence the casts. They live here once so
 * that every transport (child stdio, a process's own stdio) gets the same
 * framing and any future fix - EPIPE handling, backpressure - lands in one spot.
 */
export function stdioAcpStream(input: Readable, output: Writable): acp.Stream {
  return acp.ndJsonStream(
    Writable.toWeb(output) as WritableStream<Uint8Array>,
    Readable.toWeb(input) as ReadableStream<Uint8Array>,
  );
}

export interface WrapAgentProcessOptions {
  /** Turns a spawn failure into the host-specific error to throw. */
  onSpawnError(error: Error): Error;
  /**
   * Runs once the child has spawned and before its stdout becomes the ACP stream: a host
   * that has the process say something first (an SSH host reporting the secrets it read)
   * consumes it here. If it throws, the child is killed and the error is the spawn's.
   */
  beforeStream?(child: PipedChildProcess): Promise<void>;
}

/** Kills each agent process this one started that has not ended. */
const running = new Set<() => void>();
const killRunning = () => {
  for (const kill of running) kill();
};

/**
 * Kill `child` when this process exits before it. Closing a session ends its agent in order; this is
 * for an exit that does not wait for that, such as a daemon ended because its closing took too long.
 * A closed stdin alone does not end every agent, and one left behind goes on with its turn.
 */
export function endWithThisProcess(child: ChildProcess, kill: () => void): void {
  if (running.size === 0) process.on("exit", killRunning);
  running.add(kill);
  const ended = () => {
    if (running.delete(kill) && running.size === 0) process.off("exit", killRunning);
  };
  child.once("exit", ended);
  // A failed spawn has no process and no exit.
  child.once("error", () => {
    if (child.pid === undefined) ended();
  });
}

/**
 * Turn a freshly spawned child into an `AgentProcessHandle`.
 *
 * Resolves only once the child has actually spawned, so a bad command fails
 * here rather than as an unexplained handshake timeout later. The `exit`
 * listener is attached before that await: an exit can race the spawn callback
 * for a process that dies immediately.
 */
export async function wrapAgentProcess(
  child: PipedChildProcess,
  options: WrapAgentProcessOptions,
): Promise<AgentProcessHandle> {
  endWithThisProcess(child, () => killIfRunning(child, "SIGKILL"));
  const tail = new StderrTail();
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (d: string) => tail.push(d));
  const exited = new Promise<ProcessExit>((resolve) => {
    child.on("exit", (code, signal) => resolve({ code, signal }));
  });
  await new Promise<void>((resolve, reject) => {
    child.once("spawn", resolve);
    child.once("error", reject);
  }).catch((e: unknown) => {
    throw options.onSpawnError(e instanceof Error ? e : new Error(String(e)));
  });
  if (options.beforeStream)
    try {
      await options.beforeStream(child);
    } catch (error) {
      killIfRunning(child, "SIGKILL");
      throw error;
    }
  let framing: "acp" | "raw" | undefined;
  let stream: acp.Stream | undefined;
  const take = (as: "acp" | "raw") => {
    if (framing !== undefined && framing !== as)
      throw new Error(`agent process stdio is already in use as ${framing === "acp" ? "an ACP stream" : "raw stdio"}`);
    framing = as;
  };
  return {
    get stream() {
      take("acp");
      return (stream ??= stdioAcpStream(child.stdout, child.stdin));
    },
    // Assigning a stream behaves as it would on a plain property: a wrapper made with
    // Object.create(handle) gets its own, and the handle's stdio stays untouched.
    set stream(value: acp.Stream) {
      Object.defineProperty(this, "stream", { value, writable: true, enumerable: true, configurable: true });
    },
    stdio() {
      take("raw");
      return { stdin: child.stdin, stdout: child.stdout };
    },
    pid: child.pid,
    exited,
    stderrTail: () => tail.text(),
    kill: (signal = "SIGTERM") => killIfRunning(child, signal),
  };
}

export interface CollectChildProcessOptions {
  stdin?: string;
  timeoutMs?: number;
}

/**
 * Run a child to completion, collecting stdout/stderr.
 *
 * Shared by every host's `exec`; hosts differ only in how they build the argv.
 * `stdin` is always closed, otherwise a command that reads from it (`cat >
 * file`) would hang forever.
 *
 * Writes to stdin are best-effort: a command that never reads it (or has
 * already exited) makes the pipe fail with EPIPE, which is not an error for
 * us - the exit code and output are what matter - so it must not reject the
 * promise or bubble up as an unhandled stream error.
 *
 * Normally we resolve on `close` (all output flushed) rather than `exit`. On
 * timeout we SIGKILL - a SIGTERM the command may ignore would leave us waiting
 * - and then resolve on `exit`, because a grandchild that survived the kill
 * (`sh -c` forks one) still holds the stdout pipe open and `close` would not
 * fire until it finished, which is exactly what the timeout exists to prevent.
 */
/** Wait for `child`'s exit status, killing it at `timeoutMs`; its output is not read. */
export function childExitStatus(child: ChildProcess, timeoutMs: number): Promise<number | null> {
  return new Promise((resolve, reject) => {
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      killIfRunning(child, "SIGKILL");
    }, timeoutMs);
    child.on("error", (e) => {
      clearTimeout(timer);
      reject(e);
    });
    child.on("exit", (code) => {
      clearTimeout(timer);
      resolve(timedOut ? null : code);
    });
  });
}

export function collectChildProcess(
  child: PipedChildProcess,
  options: CollectChildProcessOptions = {},
): Promise<ExecResult> {
  return new Promise((resolve, reject) => {
    let stdout = "";
    let stderr = "";
    child.stdout.setEncoding("utf8").on("data", (d: string) => (stdout += d));
    child.stderr.setEncoding("utf8").on("data", (d: string) => (stderr += d));
    let timedOut = false;
    const timer = options.timeoutMs
      ? setTimeout(() => {
          timedOut = true;
          killIfRunning(child, "SIGKILL");
        }, options.timeoutMs)
      : undefined;
    const done = (code: number | null): void => {
      if (timer) clearTimeout(timer);
      resolve({ code, stdout, stderr });
    };
    child.on("error", (e) => {
      if (timer) clearTimeout(timer);
      reject(e);
    });
    child.on("exit", (code) => {
      if (timedOut) done(code);
    });
    child.on("close", done);
    child.stdin.on("error", () => {});
    if (options.stdin !== undefined) child.stdin.end(options.stdin);
    else child.stdin.end();
  });
}
