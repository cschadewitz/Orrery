/**
 * SshHost - runs ACP agents on another machine over SSH.
 *
 * No daemon is needed on the remote side: `ssh -T user@host -- bash -lc 'cd
 * <cwd> && exec <agent>'` gives us the agent's stdin/stdout, which *is* the ACP
 * stdio transport. File access for artifact pickup and ACP `fs/*` goes over
 * one persistent SFTP session per host (`ssh -s <host> sftp`, see sftp.ts):
 * requests are pipelined on that one connection instead of paying an ssh
 * process per call. A session that drops is re-established once before the
 * call fails. If the remote refuses the SFTP subsystem (ssh reports
 * "subsystem request failed": no `sftp-server` configured), calls fall back to
 * short-lived `ssh` commands (`cat`, `test -e`, `mkdir -p`) and SFTP is tried
 * again after `SFTP_RETRY_MS`. Any other failure to open the session (ssh
 * cannot connect or authenticate, the handshake times out or does not
 * validate) fails the call with `AGENT_TRANSPORT` instead.
 *
 * Requirements: key-based auth (BatchMode=yes, no password prompts), the agent
 * binary on the remote PATH for a login shell, and the workspace already
 * present on the remote (see docs/INTEGRATIONS.md for syncing strategies).
 */
import { spawn } from "node:child_process";
import { posix } from "node:path";
import { OrreryError, literalEnv, type AgentSpec, type SshHost as SshHostSpec } from "@orrery/core";
import { secretText, sourceMissing } from "../secrets.js";
import {
  childExitStatus,
  collectChildProcess,
  HostFileTooLarge,
  type ReadBytesOptions,
  killIfRunning,
  isHostFileMissing,
  markHostFileMissing,
  StderrTail,
  type PipedChildProcess,
  shellQuote,
  wrapAgentProcess,
  type AgentHost,
  type AgentProcessHandle,
  type ExecResult,
  type HostFileSystem,
  type RemoteOwnedFs,
  type SecretDelivery,
  type SpawnAgentOptions,
  type WriteBytesSource,
} from "../host.js";

import {
  isDirectory,
  MAX_READ_BYTES,
  readAll,
  readExact,
  SftpClient,
  SftpClosedError,
  SftpConnectionError,
  SftpReadLimitError,
  SftpStatusError,
  SftpUnavailableError,
  SSH_FX_NO_SUCH_FILE,
  SSH_FXF_CREAT,
  SSH_FXF_TRUNC,
  SSH_FXF_WRITE,
  REQUEST_TIMEOUT_MS,
  writeAll,
} from "./sftp.js";
import { shellFileBytes } from "./ssh-file-bytes.js";
import { shellWriteBytes } from "./ssh-write-bytes.js";
import { untilAborted } from "./until-aborted.js";
import { sftpOwnedRead, sftpOwnedTarget, sftpOwnedWrite } from "./ssh-owned-fs.js";
import {
  OwnedFsFailedWithoutEffect,
  OwnedFsNotDispatched,
  OwnedFsTooLarge,
  type OwnedFsBinding,
} from "../owned-fs-io.js";
import {
  helperRead,
  helperResolve,
  helperStillBound,
  helperWrite,
  OwnedHelper,
  OwnedHelperUnavailableError,
  ownedHelperCommand,
} from "./ssh-owned-helper.js";
import { helperWorkspaceLook, sftpWorkspaceLook } from "./ssh-workspace-look.js";
import { helperWorkspaceCopy, sftpWorkspaceCopy } from "./ssh-workspace-read.js";
import { workspaceChanges } from "../workspace-changes.js";
import type { WorkspaceLook, WorkspaceLookRequest } from "../workspace-look.js";
import type { WorkspaceCopy, WorkspaceCopyRequest, WorkspaceReads } from "../workspace-read.js";

/** How long to stay on the per-command path after the SFTP subsystem could not be started. */
export const SFTP_RETRY_MS = 60_000;
/** An SFTP session with nothing in flight for this long is closed (its ssh process exits). */
export const SFTP_IDLE_MS = 30_000;

export interface SshHostOptions {
  /**
   * Starts the process that carries the SFTP session. Defaults to
   * `ssh <baseArgs> -s <host> sftp`; tests inject a local SFTP server.
   */
  openSftpChannel?: () => PipedChildProcess;
  /** `false` keeps every file call on the per-command path. Default `true`. */
  sftp?: boolean;
  idleMs?: number;
  retryMs?: number;
  /** Deadline for each SFTP request; a miss drops the session (then one retry). Default 60 s. */
  requestTimeoutMs?: number;
  /** Largest file `readFile` buffers over SFTP. Default: V8's string limit, as on the per-command path. */
  maxReadBytes?: number;
  /**
   * Starts the process that carries the `python3` helper for Orrery's own `fs/*` I/O (#1032).
   * Defaults to `ssh <baseArgs> <remote shell> 'exec python3 -I -u -c …'`; tests run it locally.
   */
  openOwnedHelper?: () => PipedChildProcess;
  /** `false` never starts the helper: `fs/*` I/O is only path-checked over SFTP. Default `true`. */
  ownedHelper?: boolean;
}

export class SshHost implements AgentHost {
  readonly fs: HostFileSystem;
  /** The per-command file system: the fallback, and the baseline for benchmarks. */
  readonly execFs: HostFileSystem;
  private readonly sftpFs: SftpFileSystem | undefined;
  private readonly helper: OwnedHelper | undefined;
  constructor(
    readonly spec: SshHostSpec,
    options: SshHostOptions = {},
  ) {
    const execFs = new SshFileSystem(this, options.requestTimeoutMs ?? REQUEST_TIMEOUT_MS);
    this.execFs = execFs;
    this.sftpFs = options.sftp === false ? undefined : new SftpFileSystem(this, this.execFs, options);
    this.helper =
      options.ownedHelper === false
        ? undefined
        : new OwnedHelper({
            start:
              options.openOwnedHelper ??
              (() =>
                spawn(
                  this.spec.sshBinary,
                  [...this.baseArgs(), ...this.remoteCommand(ownedHelperCommand(shellQuote))],
                  {
                    stdio: ["pipe", "pipe", "pipe"],
                  },
                )),
            requestTimeoutMs: options.requestTimeoutMs ?? REQUEST_TIMEOUT_MS,
            idleMs: options.idleMs ?? SFTP_IDLE_MS,
            retryMs: options.retryMs ?? SFTP_RETRY_MS,
          });
    const fs = this.sftpFs ?? execFs;
    fs.remoteOwned = sshRemoteOwned(this, this.helper, this.sftpFs?.sftpOwned, execFs);
    fs.workspace = sshWorkspaceReads(this, this.helper, this.sftpFs);
    this.fs = fs;
  }

  /** Close the SFTP and helper sessions, if open. The next file call opens new ones. */
  close(): void {
    this.sftpFs?.close();
    this.helper?.close();
  }
  get id(): string {
    return this.spec.id;
  }
  joinPath(...parts: string[]): string {
    return posix.join(...parts);
  }

  /** ssh CLI arguments up to (not including) the remote command. */
  baseArgs(): string[] {
    const s = this.spec;
    const args = [
      "-T",
      "-o",
      "BatchMode=yes",
      "-o",
      `ConnectTimeout=${Math.ceil(s.connectTimeoutMs / 1000)}`,
      ...s.sshArgs,
    ];
    if (s.port) args.push("-p", String(s.port));
    if (s.identityFile) args.push("-i", s.identityFile);
    args.push(s.user ? `${s.user}@${s.host}` : s.host);
    return args;
  }

  /** ssh CLI arguments that start the remote `sftp` subsystem instead of a shell command. */
  sftpArgs(): string[] {
    const args = this.baseArgs();
    const destination = args.pop()!;
    return [...args, "-s", destination, "--", "sftp"];
  }

  /** Wrap a shell snippet for the remote login shell. */
  remoteCommand(script: string): string[] {
    const [shell, ...shellArgs] = this.spec.remoteShell.split(/\s+/);
    return [shell!, ...shellArgs, shellQuote(script)];
  }

  readonly deliversSecrets = true;

  /**
   * Secrets (#336) are read by the same remote shell that then execs the agent, over this one
   * SSH connection: the machine that read a value is the machine the agent runs on, whatever
   * a host label resolves to at another moment. The shell reads each source, removes every
   * variable a secret on this host is read from, exports the agent's own, reports the values
   * back on stdout (base64, after a marker) for redaction, and execs the agent, whose stdout
   * is ACP from then on. Values go through shell variables and builtins only, never an
   * argument list, on either machine.
   */
  async spawnAgent(agent: AgentSpec, options: SpawnAgentOptions): Promise<AgentProcessHandle> {
    const env = { ...literalEnv(agent.env), ...(options.env ?? {}) };
    const envPrefix = Object.entries(env)
      .map(([k, v]) => `${k}=${shellQuote(v)}`)
      .join(" ");
    const deliveries = options.secrets ?? [];
    const names = [
      ...deliveries.flatMap((d) => [...d.env, ...(d.source.provider === "env" ? [d.source.name] : [])]),
      ...(options.withheldEnv ?? []),
    ];
    for (const name of names)
      if (!VARIABLE.test(name))
        throw new OrreryError("CONFIG_INVALID", `environment variable name '${name}' cannot carry a secret`, {
          hostId: this.id,
        });
    const script = `${secretPreamble(deliveries, options.withheldEnv ?? [])}cd ${shellQuote(options.cwd)} && exec ${
      envPrefix ? `env ${envPrefix} ` : ""
    }${shellQuote(agent.command)} ${agent.args.map(shellQuote).join(" ")}`.trim();
    const child = this.spawnSsh(script);
    const values = new Map<string, string>();
    const handle = await wrapAgentProcess(child, {
      onSpawnError: (e) =>
        new OrreryError(
          "AGENT_TRANSPORT",
          `cannot start ssh for host '${this.id}': ${e.message}`,
          { hostId: this.id },
          { cause: e },
        ),
      ...(deliveries.length
        ? { beforeStream: (c: PipedChildProcess) => this.readReported(c, deliveries, values) }
        : {}),
    });
    if (values.size) handle.secretValues = values;
    return handle;
  }

  /** Consume the preamble's report from stdout, leaving the rest of it for ACP. */
  private readReported(
    child: PipedChildProcess,
    deliveries: SecretDelivery[],
    values: Map<string, string>,
  ): Promise<void> {
    const ready = Buffer.from(`\n${READY}\n`);
    return new Promise<void>((resolve, reject) => {
      let buffered = Buffer.alloc(0);
      let failed = false;
      let malformed = false;
      const finish = (error?: Error) => {
        clearTimeout(timer);
        child.stdout.off("data", onData);
        child.off("exit", onExit);
        if (error) reject(error);
        else resolve();
      };
      const parse = (text: string) => {
        let missing: number | undefined;
        for (const line of text.split("\n")) {
          const [marker, index, encoded, ...extra] = line.trimEnd().split(" ");
          // The environment failure carries no index: read it before the indexed markers.
          if (marker === FAILED_MARKER) {
            failed = true;
            continue;
          }
          const d = deliveries[Number(index)];
          if (!d) continue;
          if (marker === MISSING_MARKER) missing = Number(index);
          else if (marker === VALUE_MARKER) {
            // A report the wrapper cannot use to redact is no report: the agent must not start.
            // The report must be canonical base64 of UTF-8 text that round-trips exactly
            // (`secretText`): what is redacted is then byte-for-byte what the agent gets.
            const valid =
              encoded !== undefined &&
              !extra.length &&
              BASE64.test(encoded) &&
              Buffer.from(encoded, "base64").toString("base64") === encoded;
            const value = valid ? secretText(Buffer.from(encoded, "base64")) : undefined;
            if (value && !values.has(d.id)) values.set(d.id, value);
            else malformed = true;
          }
        }
        return missing;
      };
      const onData = (chunk: Buffer) => {
        buffered = Buffer.concat([buffered, chunk]);
        const at = buffered.indexOf(ready);
        if (at < 0) return;
        child.stdout.pause();
        parse(buffered.subarray(0, at).toString("utf8"));
        const rest = buffered.subarray(at + ready.length);
        if (failed || malformed || !deliveries.every((d) => values.has(d.id))) {
          // No go: the remote shell is still waiting, so the agent never starts.
          values.clear();
          finish(
            new OrreryError(
              "AGENT_TRANSPORT",
              `host '${this.id}' did not report every secret it read; the agent was not started`,
              { hostId: this.id, reason: "report" },
            ),
          );
          return;
        }
        child.stdin.write(`${GO}\n`);
        finish();
        if (rest.length) child.stdout.unshift(rest);
      };
      const onExit = (code: number | null) => {
        const missing = parse(buffered.toString("utf8"));
        values.clear();
        const d = missing === undefined ? undefined : deliveries[missing];
        finish(
          d
            ? sourceMissing(d.id, d.source, this.id)
            : failed
              ? new OrreryError(
                  "AGENT_TRANSPORT",
                  `host '${this.id}' could not withhold or set the agent's environment, or report a secret it read; the agent was not started`,
                  { hostId: this.id, reason: "environment" },
                )
              : new OrreryError(
                  "AGENT_TRANSPORT",
                  `the connection to host '${this.id}' ended (exit ${code}) before the agent started`,
                  { hostId: this.id },
                ),
        );
      };
      const timer = setTimeout(
        () =>
          finish(
            new OrreryError("AGENT_TRANSPORT", `host '${this.id}' did not start the agent in time`, {
              hostId: this.id,
            }),
          ),
        this.spec.connectTimeoutMs + 15_000,
      );
      child.stdout.on("data", onData);
      child.once("exit", onExit);
    });
  }

  exec(command: string, options: { cwd?: string; stdin?: string; timeoutMs?: number } = {}): Promise<ExecResult> {
    const script = options.cwd ? `cd ${shellQuote(options.cwd)} && ${command}` : command;
    return collectChildProcess(this.spawnSsh(script), options);
  }

  /** `script` for its exit status alone: no stdin, and stdout and stderr go nowhere (#336). */
  execStatus(script: string, options: { timeoutMs: number }): Promise<number | null> {
    const args = [...this.baseArgs(), "--", ...this.remoteCommand(script)];
    return childExitStatus(spawn(this.spec.sshBinary, args, { stdio: "ignore" }), options.timeoutMs);
  }

  /** Run `script` through the remote login shell; stdin/stdout carry the payload. */
  spawnSsh(script: string): PipedChildProcess {
    const args = [...this.baseArgs(), "--", ...this.remoteCommand(script)];
    return spawn(this.spec.sshBinary, args, { stdio: ["pipe", "pipe", "pipe"] });
  }
}

/**
 * Orrery's own `fs/*` I/O on this host (#1032): bound through the `python3` helper where it runs,
 * else path-checked over SFTP, else (no SFTP subsystem) the path as written.
 */
function sshRemoteOwned(
  host: SshHost,
  helper: OwnedHelper | undefined,
  sftp: RemoteOwnedFs | undefined,
  exec: HostFileSystem,
): RemoteOwnedFs {
  const transport = (op: string, path: string, e: unknown) =>
    e instanceof OrreryError
      ? e
      : new OrreryError(
          "AGENT_TRANSPORT",
          `ssh ${op} failed for ${path}: ${reason(e)}`,
          { hostId: host.id, path },
          { cause: e },
        );
  const passes = (e: unknown) =>
    e instanceof OwnedFsNotDispatched ||
    e instanceof OwnedFsFailedWithoutEffect ||
    e instanceof OwnedFsTooLarge ||
    isHostFileMissing(e);
  return {
    resolve: async (path, roots) => {
      if (helper && !helper.unavailable) {
        try {
          const { target, binding } = await helperResolve(helper, path, roots);
          return target.ok ? { ...target, bound: { binding } } : target;
        } catch (e) {
          if (!(e instanceof OwnedHelperUnavailableError)) throw transport("resolve", path, e);
        }
      }
      return sftp ? sftp.resolve(path, roots) : undefined;
    },
    read: (io) => (sftp ? sftp.read(io) : exec.readFile(io)),
    write: (io, content) => (sftp ? sftp.write(io, content) : exec.writeFile(io, content)),
    ...(helper
      ? {
          stillBound: async (path: string, binding: OwnedFsBinding) => {
            try {
              return await helperStillBound(helper, path, binding);
            } catch (e) {
              throw passes(e) ? e : transport("check", path, e);
            }
          },
          readBound: async (binding: OwnedFsBinding, options?: { singleLink?: boolean; maxBytes?: number }) => {
            try {
              return await helperRead(helper, binding, options);
            } catch (e) {
              throw passes(e) ? e : transport("read", binding.io, e);
            }
          },
          writeBound: async (binding: OwnedFsBinding, content: string) => {
            try {
              await helperWrite(helper, binding, content);
            } catch (e) {
              throw passes(e) ? e : transport("write", binding.io, e);
            }
          },
        }
      : {}),
  };
}

/** A run's workspace files on this host (#2539): through the helper where it runs, else over SFTP. */
function sshWorkspaceReads(
  host: SshHost,
  helper: OwnedHelper | undefined,
  sftp: SftpFileSystem | undefined,
): WorkspaceReads {
  const noWay: { outcome: "unsupported"; detail: string } = {
    outcome: "unsupported",
    detail: "this SSH host has neither python3 nor SFTP, one of which a contained read needs",
  };
  const either = async <T>(
    byHelper: (helper: OwnedHelper) => Promise<T | undefined>,
    bySftp: () => Promise<T | undefined> | undefined,
    own?: { error?: unknown },
  ): Promise<T | typeof noWay> => {
    try {
      if (helper && !helper.unavailable) {
        try {
          const answer = await byHelper(helper);
          if (answer) return answer;
        } catch (e) {
          if (!(e instanceof OwnedHelperUnavailableError)) throw e;
        }
      }
      return (await bySftp()) ?? noWay;
    } catch (e) {
      if (own && "error" in own) throw own.error;
      // Without the path: where it leads on the host is not the caller's to learn.
      throw new OrreryError(
        "AGENT_TRANSPORT",
        "the SSH host did not answer a read of the workspace",
        { hostId: host.id },
        { cause: e },
      );
    }
  };
  return {
    copy: (request, give) => {
      // What the caller does with a piece fails for its own reasons, which are not the host's.
      const own: { error?: unknown } = {};
      const write = (piece: Uint8Array) =>
        give(piece).catch((error: unknown) => {
          own.error = error;
          throw error;
        });
      return either<WorkspaceCopy>(
        (h) => helperWorkspaceCopy(h, request, write),
        () => sftp?.workspaceCopy(request, write),
        own,
      );
    },
    look: (request) =>
      either<WorkspaceLook>(
        (h) => helperWorkspaceLook(h, request),
        () => sftp?.workspaceLook(request),
      ),
    changes: (request, name) =>
      workspaceChanges(request, name, (script, args) =>
        host.spawnSsh(`exec sh -c ${shellQuote(script)} orrery ${args.map(shellQuote).join(" ")}`),
      ),
  };
}

class SshFileSystem implements HostFileSystem {
  remoteOwned?: RemoteOwnedFs;
  workspace?: WorkspaceReads;
  constructor(
    private readonly host: SshHost,
    /** How long a byte read waits without a byte, as long as SFTP waits for one answer. */
    private readonly idleMs: number,
  ) {}
  async readFile(path: string): Promise<string> {
    const r = await this.host.exec(`cat ${shellQuote(path)}`);
    if (r.code !== 0)
      throw new OrreryError("AGENT_TRANSPORT", `ssh read failed for ${path}: ${r.stderr.trim()}`, {
        hostId: this.host.id,
        path,
      });
    return r.stdout;
  }
  async readFileBytes(path: string, options: ReadBytesOptions): Promise<Uint8Array> {
    try {
      return await shellFileBytes((script) => this.host.spawnSsh(script), path, { ...options, idleMs: this.idleMs });
    } catch (e) {
      if (e instanceof HostFileTooLarge || options.signal?.aborted) throw e;
      throw new OrreryError(
        "AGENT_TRANSPORT",
        `ssh read failed for ${path}: ${reason(e)}`,
        { hostId: this.host.id, path },
        { cause: e },
      );
    }
  }
  async writeFile(path: string, content: string): Promise<void> {
    const dir = posix.dirname(path);
    const r = await this.host.exec(`mkdir -p ${shellQuote(dir)} && cat > ${shellQuote(path)}`, { stdin: content });
    if (r.code !== 0)
      throw new OrreryError("AGENT_TRANSPORT", `ssh write failed for ${path}: ${r.stderr.trim()}`, {
        hostId: this.host.id,
        path,
      });
  }
  async writeFileBytes(path: string, source: WriteBytesSource): Promise<void> {
    // What the source throws is its own failure, not the host's.
    let own: { error: unknown } | undefined;
    const pieces = (async function* () {
      try {
        yield* source.pieces;
      } catch (error) {
        own = { error };
        throw error;
      }
    })();
    try {
      await shellWriteBytes((script) => this.host.spawnSsh(script), path, { ...source, pieces }, this.idleMs);
    } catch (e) {
      if (own) throw own.error;
      if (source.signal?.aborted) throw e;
      throw new OrreryError(
        "AGENT_TRANSPORT",
        `ssh write failed for ${path}: ${reason(e)}`,
        { hostId: this.host.id, path },
        { cause: e },
      );
    }
  }
  async exists(path: string): Promise<boolean> {
    const r = await this.host.exec(`test -e ${shellQuote(path)}`);
    return r.code === 0;
  }
  /**
   * One ssh process for the whole set: the remote shell prints `1`/`0` per path,
   * in order. A malformed reply (truncated output, a shell that failed to start)
   * is reported as "nothing exists yet" rather than as a spurious hit, so a
   * poller keeps waiting instead of concluding an artifact has landed.
   */
  async existsMany(paths: string[]): Promise<boolean[]> {
    if (paths.length === 0) return [];
    const script = `for p in ${paths.map(shellQuote).join(" ")}; do if test -e "$p"; then echo 1; else echo 0; fi; done`;
    const r = await this.host.exec(script);
    const lines = r.stdout.split("\n").filter((l) => l.trim() !== "");
    if (lines.length !== paths.length) return paths.map(() => false);
    return lines.map((l) => l.trim() === "1");
  }
  async mkdirp(path: string): Promise<void> {
    const r = await this.host.exec(`mkdir -p ${shellQuote(path)}`);
    if (r.code !== 0)
      throw new OrreryError("AGENT_TRANSPORT", `ssh mkdir failed for ${path}: ${r.stderr.trim()}`, {
        hostId: this.host.id,
        path,
      });
  }
}

/** The message of whatever went wrong, for the "ssh <op> failed for <path>: …" errors. */
function reason(e: unknown): string {
  return (e instanceof Error ? e.message : String(e)).trim();
}

/**
 * `HostFileSystem` over one persistent SFTP session per host.
 *
 * Errors keep the per-command path's shape: `AGENT_TRANSPORT` with
 * `{ hostId, path }` and "ssh <op> failed for <path>: <reason>", and
 * `exists`/`existsMany` answer `false` rather than throw.
 */
class SftpFileSystem implements HostFileSystem {
  private session: { client: SftpClient | undefined; ready: Promise<SftpClient> } | undefined;
  private unavailableUntil = 0;
  private active = 0;
  private idleTimer: NodeJS.Timeout | undefined;

  constructor(
    private readonly host: SshHost,
    private readonly fallback: HostFileSystem,
    private readonly options: SshHostOptions,
  ) {}

  /** Set by `SshHost`: the helper first, then `sftpOwned`. */
  remoteOwned?: RemoteOwnedFs;
  /** Set by `SshHost`: the helper first, then `workspaceCopy`. */
  workspace?: WorkspaceReads;

  /** A workspace file over SFTP (#2539); undefined on a host that has no SFTP. */
  workspaceCopy(
    request: WorkspaceCopyRequest,
    write: (piece: Uint8Array) => Promise<void>,
  ): Promise<WorkspaceCopy | undefined> {
    let given = false;
    return this.run<WorkspaceCopy | undefined>(
      (c) => {
        // A lost session is tried once more, but not after a piece was passed on.
        if (given) throw new SftpClosedError("the sftp session was lost while a file was copied");
        return sftpWorkspaceCopy(c, request, (piece) => {
          given = true;
          return write(piece);
        });
      },
      () => Promise.resolve(undefined),
    );
  }

  /** Which paths may be served, over SFTP (#2544); undefined on a host that has no SFTP. */
  workspaceLook(request: WorkspaceLookRequest): Promise<WorkspaceLook | undefined> {
    return this.run<WorkspaceLook | undefined>(
      (c) => sftpWorkspaceLook(c, request),
      () => Promise.resolve(undefined),
    );
  }

  /** Orrery's own `fs/*` I/O, path-checked on the host over SFTP (#1032, `ssh-owned-fs.ts`). */
  readonly sftpOwned: RemoteOwnedFs = {
    resolve: async (path, roots) => {
      try {
        return await this.run(
          (c) => sftpOwnedTarget(c, path, roots),
          () => Promise.resolve(undefined),
        );
      } catch (e) {
        throw this.transportError("resolve", path, e);
      }
    },
    read: async (io) => {
      try {
        return await this.run(
          (c) => sftpOwnedRead(c, io, this.options.maxReadBytes),
          () => this.fallback.readFile(io),
        );
      } catch (e) {
        if (e instanceof OwnedFsNotDispatched || isHostFileMissing(e)) throw e;
        throw this.transportError("read", io, e);
      }
    },
    write: async (io, content) => {
      try {
        // Never retried on a new session: a write that was under way when one dropped may
        // have changed the file, and is not run again as if it had not.
        return await this.run(
          (c) => sftpOwnedWrite(c, io, content),
          () => this.fallback.writeFile(io, content),
          false,
        );
      } catch (e) {
        if (e instanceof OwnedFsNotDispatched || e instanceof OwnedFsFailedWithoutEffect) throw e;
        throw this.transportError("write", io, e);
      }
    },
  };

  /** Close the session. Calls in flight on it are cancelled with the typed error, not retried. */
  close(): void {
    this.session?.client?.fail(new SftpClosedError());
    this.session = undefined;
  }

  async readFile(path: string): Promise<string> {
    try {
      return await this.run(
        async (c) => (await readAll(c, path, this.options.maxReadBytes)).toString("utf8"),
        () => this.fallback.readFile(path),
      );
    } catch (e) {
      throw this.readError(path, e);
    }
  }

  async readFileBytes(path: string, options: ReadBytesOptions): Promise<Uint8Array> {
    // `maxReadBytes` caps every read over SFTP, so it still holds here when it is the smaller one.
    const maxBytes = Math.min(options.maxBytes, this.options.maxReadBytes ?? MAX_READ_BYTES);
    try {
      // A request the server never answers is given up on by the client's own timeout.
      return await untilAborted(options.signal, () =>
        this.run(
          (c) => readExact(c, path, { ...options, maxBytes }),
          () => this.fallback.readFileBytes(path, options),
        ),
      );
    } catch (e) {
      if (e instanceof HostFileTooLarge || options.signal?.aborted) throw e;
      if (e instanceof SftpReadLimitError) throw new HostFileTooLarge(maxBytes, e.size);
      throw this.readError(path, e);
    }
  }

  async writeFile(path: string, content: string): Promise<void> {
    const data = Buffer.from(content, "utf8");
    try {
      await this.run(
        async (c) => {
          const flags = SSH_FXF_WRITE | SSH_FXF_CREAT | SSH_FXF_TRUNC;
          // Open first: the parent usually exists, so the common case is one round trip.
          const handle = await c.open(path, flags).catch(async (e: unknown) => {
            if (!(e instanceof SftpStatusError) || e.status !== SSH_FX_NO_SUCH_FILE) throw e;
            await this.mkdirpWith(c, posix.dirname(path));
            return c.open(path, flags);
          });
          try {
            await writeAll(c, handle, data);
          } catch (e) {
            c.close(handle).catch(() => {});
            throw e;
          }
          // Awaited: a server may only report a failed flush (a full disk) on close.
          await c.close(handle);
        },
        () => this.fallback.writeFile(path, content),
      );
    } catch (e) {
      throw this.transportError("write", path, e);
    }
  }

  /** Through a command, also where there is SFTP: its rename does not replace a file on every server. */
  writeFileBytes(path: string, source: WriteBytesSource): Promise<void> {
    return this.fallback.writeFileBytes(path, source);
  }

  async exists(path: string): Promise<boolean> {
    return (await this.existsMany([path]))[0]!;
  }

  /** Every stat in flight at once on the one session; a lost session answers "nothing exists yet". */
  async existsMany(paths: string[]): Promise<boolean[]> {
    if (paths.length === 0) return [];
    try {
      return await this.run(
        (c) =>
          Promise.all(
            paths.map((p) =>
              c.stat(p).then(
                () => true,
                (e: unknown) => {
                  if (e instanceof SftpConnectionError) throw e;
                  return false;
                },
              ),
            ),
          ),
        () => (paths.length === 1 ? this.fallback.exists(paths[0]!).then((x) => [x]) : this.fallback.existsMany(paths)),
      );
    } catch {
      return paths.map(() => false);
    }
  }

  async mkdirp(path: string): Promise<void> {
    try {
      await this.run(
        (c) => this.mkdirpWith(c, path),
        () => this.fallback.mkdirp(path),
      );
    } catch (e) {
      throw this.transportError("mkdir", path, e);
    }
  }

  /** `mkdir -p`: try the leaf first (one round trip when only it is missing), then recurse upward. */
  private async mkdirpWith(c: SftpClient, path: string): Promise<void> {
    try {
      await c.mkdir(path);
      return;
    } catch (e) {
      if (e instanceof SftpConnectionError) throw e;
    }
    const attrs = await c.stat(path).catch((e: unknown) => {
      if (e instanceof SftpConnectionError) throw e;
      return undefined;
    });
    if (attrs) {
      if (isDirectory(attrs)) return;
      throw new SftpStatusError(SSH_FX_NO_SUCH_FILE, `${path} exists and is not a directory`);
    }
    const parent = posix.dirname(path);
    if (parent === path) throw new SftpStatusError(SSH_FX_NO_SUCH_FILE, `cannot create ${path}`);
    await this.mkdirpWith(c, parent);
    await c.mkdir(path).catch(async (e: unknown) => {
      if (e instanceof SftpConnectionError) throw e;
      const again = await c.stat(path).catch(() => undefined);
      if (!again || !isDirectory(again)) throw e;
    });
  }

  /**
   * What a failed read throws. Only the server's own "no such file" status for it is marked as a
   * missing file; a lost session, a failed ssh or any other status stays a transport error. The
   * per-command fallback cannot tell a missing file from a failed `cat`, so it never marks one.
   */
  private readError(path: string, e: unknown): OrreryError {
    const error = this.transportError("read", path, e);
    return e instanceof SftpStatusError && e.status === SSH_FX_NO_SUCH_FILE ? markHostFileMissing(error) : error;
  }

  private transportError(op: string, path: string, e: unknown): OrreryError {
    if (e instanceof OrreryError) return e;
    return new OrreryError(
      "AGENT_TRANSPORT",
      `ssh ${op} failed for ${path}: ${reason(e)}`,
      { hostId: this.host.id, path },
      { cause: e },
    );
  }

  /**
   * Run `op` on the session. A remote that refuses the SFTP subsystem sends
   * this call (and the next ones, for `retryMs`) down the per-command path;
   * any other failure to start the session is this call's error. A session
   * that drops under `op` is re-established once and `op` retried; a second
   * loss propagates as the error the caller turns into `AGENT_TRANSPORT`.
   *
   * Only a lost session (`SftpConnectionError`: the channel closed, a request
   * passed its deadline, a malformed reply) is retried; a status from the
   * server (no such file, permission denied, disk full) is final. A lost
   * session leaves the op's outcome ambiguous - a write may have landed in
   * part - so every op here is one that is safe to repeat from the start:
   * reads, stats, mkdir -p, and whole-file writes that reopen with TRUNC and
   * rewrite from offset 0. If the retry is lost too, the caller gets
   * `AGENT_TRANSPORT` and a written file's content is unspecified, as it is
   * when `cat > file` dies mid-stream on the per-command path.
   */
  private async run<T>(op: (c: SftpClient) => Promise<T>, fallback: () => Promise<T>, retry = true): Promise<T> {
    if (Date.now() < this.unavailableUntil) return fallback();
    this.active++;
    if (this.idleTimer) clearTimeout(this.idleTimer);
    this.idleTimer = undefined;
    try {
      let client: SftpClient;
      try {
        client = await this.client();
      } catch (e) {
        // Only a positive "no sftp subsystem here" falls back. A timeout, a
        // refused or failed ssh, or a handshake that does not validate is a
        // transport failure, reported as one.
        if (!(e instanceof SftpUnavailableError)) throw e;
        this.unavailableUntil = Date.now() + (this.options.retryMs ?? SFTP_RETRY_MS);
        return await fallback();
      }
      try {
        return await op(client);
      } catch (e) {
        if (!retry || !(e instanceof SftpConnectionError) || e instanceof SftpClosedError) throw e;
        return await op(await this.client());
      }
    } finally {
      if (--this.active === 0) this.armIdle();
    }
  }

  private armIdle(): void {
    if (!this.session) return;
    this.idleTimer = setTimeout(() => {
      this.idleTimer = undefined;
      if (this.active === 0) this.close();
    }, this.options.idleMs ?? SFTP_IDLE_MS);
    this.idleTimer.unref();
  }

  /** The live session, or a new one. */
  private client(): Promise<SftpClient> {
    const s = this.session;
    if (s && !s.client?.isClosed) return s.ready;
    const session: NonNullable<typeof this.session> = { client: undefined, ready: undefined as never };
    session.ready = this.connect((c) => (session.client = c)).catch((e: unknown) => {
      if (this.session === session) this.session = undefined;
      throw e;
    });
    this.session = session;
    return session.ready;
  }

  private async connect(onClient: (c: SftpClient) => void): Promise<SftpClient> {
    const child =
      this.options.openSftpChannel?.() ??
      spawn(this.host.spec.sshBinary, this.host.sftpArgs(), { stdio: ["pipe", "pipe", "pipe"] });
    const tail = new StderrTail(10);
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (d: string) => tail.push(d));
    const client = new SftpClient(
      child.stdout,
      child.stdin,
      this.options.requestTimeoutMs === undefined ? {} : { requestTimeoutMs: this.options.requestTimeoutMs },
    );
    onClient(client);
    const lost = (what: string): SftpConnectionError => {
      const diag = tail.text();
      return new SftpConnectionError(diag ? `${what}: ${diag}` : what);
    };
    let handshaken = false;
    child.once("error", (e) => client.fail(lost(`cannot start ssh for host '${this.host.id}': ${e.message}`)));
    // `close`, not `exit`: by then stderr has been read, so the reason makes it into the error.
    child.once("close", (code, signal) => {
      const e = lost(`sftp session ended (${signal ?? `exit ${code}`})`);
      // OpenSSH's own words when the server has no (or refuses the) sftp subsystem.
      const refused = !handshaken && /subsystem request failed/i.test(tail.text());
      client.fail(refused ? new SftpUnavailableError(e.message) : e);
    });
    void client.closed.then(() => {
      killIfRunning(child);
      child.stdin.destroy();
    });
    // ssh's own connect timeout, then one request deadline (at most 5 s) for VERSION.
    const handshakeMs = this.host.spec.connectTimeoutMs + Math.min(this.options.requestTimeoutMs ?? 5_000, 5_000);
    const timer = setTimeout(() => client.fail(lost(`sftp handshake timed out after ${handshakeMs} ms`)), handshakeMs);
    try {
      await client.init();
      handshaken = true;
    } finally {
      clearTimeout(timer);
    }
    return client;
  }
}

const VARIABLE = /^[A-Za-z_][A-Za-z0-9_]*$/;
const VALUE_MARKER = "__orrery_secret_value__";
const MISSING_MARKER = "__orrery_secret_missing__";
const READY = "__orrery_ready__";
const FAILED_MARKER = "__orrery_secret_failed__";
/** What the wrapper writes to the remote shell once every report checked out. */
const GO = "__orrery_go__";
const BASE64 = /^[A-Za-z0-9+/]+={0,2}$/;

/**
 * The remote half of secret delivery (#336), in POSIX sh. Each source is read into a shell
 * variable (the `x` sentinel keeps trailing newlines, so exactly one is dropped, as a local
 * host does); a missing or empty one reports its index and exits. Then every withheld
 * variable is removed, the agent's own are exported, and each value is reported in base64.
 * Leading newlines keep each marker at the start of a line whatever a login profile printed.
 *
 * The boundary is controlled and fails closed: tracing is switched off and the shell's
 * stderr goes to /dev/null while values are in variables, so no diagnostic (an `xtrace` a
 * profile turned on, a readonly variable's error) can carry a value or its encoding; every
 * withholding and every export is checked afterwards, and any that did not take reports a
 * failure and exits before the agent starts. Stderr is restored only for the agent itself.
 */
export function secretPreamble(deliveries: readonly SecretDelivery[], withheld: readonly string[]): string {
  const parts: string[] = [];
  if (!deliveries.length && !withheld.length) return "";
  const failed = `{ printf '\\n${FAILED_MARKER}\\n'; exit 96; }`;
  parts.push(`set +xv`, `exec 3>&2 2>/dev/null`);
  if (deliveries.length) parts.push(`__orrery_nl='\n'`, `__orrery_cr=$(printf '\\r')`);
  deliveries.forEach((d, i) => {
    const missing = `{ printf '\\n${MISSING_MARKER} ${i}\\n'; exit 97; }`;
    const read =
      d.source.provider === "env"
        ? `printenv ${d.source.name} && printf x`
        : `cat -- ${shellQuote(d.source.path)} && printf x`;
    parts.push(
      `__orrery_v=$(${read}) || ${missing}`,
      `__orrery_v=\${__orrery_v%x}`,
      d.source.provider === "env"
        ? `__orrery_v=\${__orrery_v%"$__orrery_nl"}`
        : `case $__orrery_v in *"$__orrery_cr$__orrery_nl") __orrery_v=\${__orrery_v%??};; *"$__orrery_nl") __orrery_v=\${__orrery_v%?};; esac`,
      `[ -n "$__orrery_v" ] || ${missing}`,
      `__orrery_s${i}=$__orrery_v`,
    );
  });
  for (const name of withheld) parts.push(`unset ${name}`, `[ -z "\${${name}+x}" ] || ${failed}`);
  deliveries.forEach((d, i) => {
    for (const name of d.env)
      parts.push(
        `export ${name}="$__orrery_s${i}" || ${failed}`,
        `[ "\${${name}-}" = "$__orrery_s${i}" ] || ${failed}`,
      );
    // An encoder that is missing or fails, whatever it printed, leaves nothing trustworthy to
    // report: stop rather than start an agent whose value the wrapper could not redact.
    parts.push(
      // Encode, then normalize, as two steps: a pipeline's status is its last command's, so
      // the encoder's own failure is only seen when it is the last command.
      `__orrery_e=$(printf '%s' "$__orrery_s${i}" | base64) || ${failed}`,
      `__orrery_e=$(printf '%s' "$__orrery_e" | tr -d '\\n') || ${failed}`,
      `[ -n "$__orrery_e" ] || ${failed}`,
      `printf '\\n${VALUE_MARKER} ${i} %s\\n' "$__orrery_e"`,
    );
  });
  if (deliveries.length)
    parts.push(
      `unset __orrery_v __orrery_e __orrery_nl __orrery_cr ${deliveries.map((_, i) => `__orrery_s${i}`).join(" ")}`,
      `printf '\\n${READY}\\n'`,
      // The agent starts only once the wrapper has checked every report and says so.
      `IFS= read -r __orrery_go || exit 95`,
      `[ "$__orrery_go" = ${GO} ] || exit 95`,
      `unset __orrery_go`,
    );
  parts.push(`exec 2>&3 3>&-`);
  return parts.map((p) => `${p}; `).join("");
}
