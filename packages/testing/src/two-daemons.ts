/**
 * Two real daemons on one machine, for multi-machine tests (#885 phase 1).
 *
 * Each daemon is the compiled CLI's `orrery serve` in its own process, with its own store
 * directory, its own `HOME`, its own port and its own local bearer token, so nothing one
 * daemon writes can be read by the other and each can be stopped on its own. The tests that
 * build on this - the app watching several daemons (#879), remote host profiles (#882), a
 * parent daemon delegating to another (#883) and capacity-aware delegation (#884) - need two
 * peers that are as separate as two machines, short of two machines.
 *
 * `loopbackSshd` adds the transport between them where it can: a throwaway `sshd` for the
 * current user on `127.0.0.1`, with a fresh pinned host key and a client key limited to local
 * forwarding, through which a test forwards a port to the other daemon. The client reads only
 * a generated config, so no ambient `~/.ssh/config`, agent or control socket takes part. It needs `/usr/sbin/sshd`; without it the helper
 * answers `undefined` so a suite can skip, unless `ORRERY_REQUIRE_SSHD=1` says the run must
 * have it (the CI job that installs it sets that, so a missing sshd fails rather than skips).
 *
 * Needs `pnpm run build` first: it launches `packages/cli/dist/main.js`, the same entry the
 * desktop bundles, not the TypeScript sources. The environment is deliberately small - no
 * ambient Orrery endpoints, tokens, `NODE_OPTIONS` or agent credentials reach a daemon.
 */
import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { request } from "node:http";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { connect, createServer } from "node:net";
import { tmpdir, userInfo } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { repoRoot } from "./child-bundle.js";

/** The compiled CLI entry each daemon runs. */
export const CLI_ENTRY = join(repoRoot, "packages", "cli", "dist", "main.js");
/** Set to `1` where a run must have sshd: `loopbackSshd` then throws instead of answering `undefined`. */
export const REQUIRE_SSHD_ENV = "ORRERY_REQUIRE_SSHD";

const READY_MS = 20_000;

export interface TestDaemonOptions {
  /** A label for errors and the temp directory; also the daemon's name in a pair. */
  name: string;
  /** Extra `orrery serve` flags, such as `--read-only`. `--port 0` is always given. */
  args?: readonly string[];
  /** `orrery.config.yaml` for the store. Defaults to no workflows and no templates. */
  config?: string;
  /** Extra environment for the daemon process, on top of the minimal one. */
  env?: Readonly<Record<string, string>>;
  /** The script to run instead of the compiled CLI; for testing the fixture's own failure paths. */
  entry?: string;
  /** The executable that runs `entry`. Defaults to this Node. */
  executable?: string;
  /** How long `close` waits after SIGTERM, and again after SIGKILL. Defaults to 5 s. */
  stopMs?: number;
  /**
   * Runs once `orrery.config.yaml` is written and before the daemon starts, with the store's
   * working directory: for a fixture that needs more beside the config, such as the claim of a
   * workspace the desktop app set up in first-run (#1206).
   */
  prepare?: (dir: string) => Promise<void> | void;
  /**
   * The port to listen on instead of a free one the system picks: for a daemon that must come
   * back where another stood, such as a member whose store is replaced behind a hub's enrolled
   * route (#2014).
   */
  port?: number;
}

/** One JSON-RPC answer, as the daemon sent it. */
export type RpcAnswer =
  { ok: true; result: unknown } | { ok: false; error: { code: string; message: string; details?: unknown } };

export interface TestDaemon {
  readonly name: string;
  /** `http://127.0.0.1:<port>`, as the daemon printed it. */
  readonly url: string;
  readonly port: number;
  /** The store's working directory (`orrery.config.yaml` and `.orrery/` live here). */
  readonly dir: string;
  /** The daemon's own local-owner bearer token, read from its token file at each start. */
  readonly token: string;
  /** Everything the current (or last) `orrery serve` process wrote to stdout and stderr so far. */
  readonly output: string;
  /** The running `orrery serve` process's id; undefined while it is stopped. */
  readonly pid: number | undefined;
  /** Call a method with this daemon's token, or with `token` (`null` sends none). */
  call(method: string, params: unknown, token?: string | null): Promise<RpcAnswer>;
  /**
   * Stop the process and keep its store, home and port (#2014): the daemon is down, as a machine
   * that stopped is, until `start`. Safe to call when it is already stopped.
   */
  stop(): Promise<void>;
  /**
   * Start it again from the same store and home, on the same port. Throws if it is running.
   * `env` is added to the environment for this start and every later one, as an owner changing
   * the daemon's environment before a restart would (an `ORRERY_EXPERIMENTAL` opt-in, #1856).
   */
  start(options?: { env?: Readonly<Record<string, string>> }): Promise<void>;
  /** Stop the process and remove its directories. Safe to call twice. */
  close(): Promise<void>;
}

export interface TwoDaemons {
  a: TestDaemon;
  b: TestDaemon;
  close(): Promise<void>;
}

/** Start one daemon and wait until it listens and has written its token. */
export async function startTestDaemon(options: TestDaemonOptions): Promise<TestDaemon> {
  const entry = options.entry ?? CLI_ENTRY;
  if (!existsSync(entry)) throw new Error(`${entry} is missing; run \`pnpm run build\` first`);
  const root = await mkdtemp(join(tmpdir(), `orrery-daemon-${options.name}-`));
  const dir = join(root, "store");
  const home = join(root, "home");
  await mkdir(dir);
  await mkdir(home);
  await writeFile(join(dir, "orrery.config.yaml"), options.config ?? "workflows: []\ntemplates: []\n");
  try {
    await options.prepare?.(dir);
  } catch (error) {
    await rm(root, { recursive: true, force: true });
    throw error;
  }

  /** The daemon's extra environment; a restart may add to it (`start({ env })`). */
  let extraEnv: Readonly<Record<string, string>> = { ...options.env };
  /** One `orrery serve` of this store, on `port` (0: a free one), ready. */
  const launch = async (port: number) => {
    const child = spawn(
      options.executable ?? process.execPath,
      [entry, "serve", "--port", String(port), "--cwd", dir, ...(options.args ?? [])],
      {
        cwd: dir,
        env: { PATH: process.env.PATH ?? "", LANG: "C.UTF-8", HOME: home, ...extraEnv },
        stdio: ["pipe", "pipe", "pipe"],
      },
    );
    // A spawn failure (a missing executable) arrives as `error`, never as `exit`; recorded here
    // so it is never unhandled, and `ready` fails on it at once.
    const failure = failureOf(child);
    const output: string[] = [];
    try {
      return { child, output, ...(await ready(child, failure, output, options.name)) };
    } catch (error) {
      await stop(child, options.stopMs);
      throw new Error(`daemon ${options.name} did not start: ${(error as Error).message}\n${output.join("")}`, {
        cause: error,
      });
    }
  };

  let running: ChildProcessWithoutNullStreams | undefined;
  let closing: Promise<void> | undefined;
  const halt = async () => {
    const child = running;
    running = undefined;
    if (child) await stop(child, options.stopMs);
  };
  const close = () =>
    (closing ??= (async () => {
      await halt();
      await rm(root, { recursive: true, force: true });
    })());

  let first: Awaited<ReturnType<typeof launch>>;
  try {
    first = await launch(options.port ?? 0);
  } catch (error) {
    await close();
    throw error;
  }
  running = first.child;
  let output = first.output;
  const { url, tokenFile } = first;
  const port = Number(new URL(url).port);
  let token = (await readFile(tokenFile, "utf8")).trim();
  const daemon: TestDaemon = {
    name: options.name,
    url,
    port,
    dir,
    // A start writes a new local token, so this is always the one the running daemon holds.
    get token() {
      return token;
    },
    get output() {
      return output.join("");
    },
    get pid() {
      return running?.pid;
    },
    call: (method, params, as) => rpc(url, method, params, as === undefined ? token : as),
    stop: halt,
    start: async (again?: { env?: Readonly<Record<string, string>> }) => {
      if (closing) throw new Error(`daemon ${options.name} is closed`);
      if (running) throw new Error(`daemon ${options.name} is already running`);
      if (again?.env) extraEnv = { ...extraEnv, ...again.env };
      const next = await launch(port);
      running = next.child;
      output = next.output;
      if (next.url !== url) throw new Error(`daemon ${options.name} came back at ${next.url}, not ${url}`);
      token = (await readFile(next.tokenFile, "utf8")).trim();
    },
    close,
  };
  return daemon;
}

/** Two independent daemons, `a` and `b`, started side by side. */
export async function startTwoDaemons(
  options: { a?: Partial<TestDaemonOptions>; b?: Partial<TestDaemonOptions> } = {},
): Promise<TwoDaemons> {
  const [a, b] = await Promise.allSettled([
    startTestDaemon({ name: "a", ...options.a }),
    startTestDaemon({ name: "b", ...options.b }),
  ]);
  if (a.status === "rejected" || b.status === "rejected") {
    for (const started of [a, b]) if (started.status === "fulfilled") await started.value.close();
    throw (a.status === "rejected" ? a.reason : (b as PromiseRejectedResult).reason) as Error;
  }
  return {
    a: a.value,
    b: b.value,
    close: async () => {
      await Promise.all([a.value.close(), b.value.close()]);
    },
  };
}

/**
 * A JSON-RPC call over HTTP, the way the CLI and the app make one. Each call has a connection
 * of its own (no keep-alive pool): a pooled socket the daemon has just closed as idle would
 * fail a call with "other side closed", and a call that may mutate cannot simply be retried.
 */
export async function rpc(url: string, method: string, params: unknown, token: string | null): Promise<RpcAnswer> {
  const payload = JSON.stringify({ kind: "request", id: 1, method, params });
  const { status, text } = await new Promise<{ status: number; text: string }>((resolve, reject) => {
    const req = request(
      new URL("/rpc", url),
      {
        method: "POST",
        agent: false,
        headers: {
          "content-type": "application/json",
          "content-length": Buffer.byteLength(payload),
          connection: "close",
          ...(token ? { authorization: `Bearer ${token}` } : {}),
        },
        signal: AbortSignal.timeout(10_000),
      },
      (res) => {
        const chunks: Buffer[] = [];
        res.on("data", (chunk: Buffer) => chunks.push(chunk));
        res.on("end", () => resolve({ status: res.statusCode ?? 0, text: Buffer.concat(chunks).toString("utf8") }));
        res.on("error", reject);
      },
    );
    req.on("error", reject);
    req.end(payload);
  });
  let body: RpcAnswer | undefined;
  try {
    body = JSON.parse(text) as RpcAnswer;
  } catch {
    body = undefined;
  }
  if (!body || typeof body.ok !== "boolean") throw new Error(`${method}: HTTP ${status} with no Orrery answer`);
  return body;
}

async function ready(
  child: ChildProcessWithoutNullStreams,
  failure: { current: Error | undefined },
  output: string[],
  name: string,
): Promise<{ url: string; tokenFile: string }> {
  return new Promise((resolve, reject) => {
    if (failure.current) return reject(failure.current);
    let url: string | undefined;
    let buffered = "";
    const timer = setTimeout(() => reject(new Error(`not ready within ${READY_MS} ms`)), READY_MS);
    const done = (error?: Error, value?: { url: string; tokenFile: string }) => {
      clearTimeout(timer);
      if (error) reject(error);
      else resolve(value!);
    };
    child.stderr.on("data", (chunk: Buffer) => output.push(chunk.toString()));
    child.stdout.on("data", (chunk: Buffer) => {
      const text = chunk.toString();
      output.push(text);
      buffered += text;
      let newline: number;
      while ((newline = buffered.indexOf("\n")) !== -1) {
        const line = buffered.slice(0, newline);
        buffered = buffered.slice(newline + 1);
        url ??= /listening on (\S+)/.exec(line)?.[1];
        const tokenFile = /^authentication: token; local token file: (.+)$/.exec(line)?.[1];
        if (tokenFile && url) done(undefined, { url, tokenFile });
        else if (line.startsWith("authentication:") && !tokenFile)
          done(new Error(`daemon ${name} is not in token mode: ${line}`));
      }
    });
    child.once("error", (error) => done(error));
    child.once("exit", (code, signal) => done(new Error(`exited before readiness (code ${code}, signal ${signal})`)));
  });
}

export interface LoopbackSshd {
  /** The port sshd listens on, on 127.0.0.1. */
  readonly port: number;
  /** The generated private key a client logs in with, as the current user. */
  readonly identity: string;
  readonly user: string;
  /**
   * `ssh` arguments for this fixture alone: `-F` a generated client config that pins the
   * fixture's host key, uses only the generated identity, and turns off the agent, control
   * sockets and every other ambient option a developer's `~/.ssh/config` could add.
   */
  readonly sshArgs: readonly string[];
  /** The generated host key as `<type> <base64>`, for a client that keeps its own pin. */
  readonly hostKey: string;
  /** The host key's fingerprint as `ssh-keygen -l` prints it (`SHA256:…`), for enrollment. */
  readonly hostKeyFingerprint: string;
  /**
   * Forward a free local port through sshd to `127.0.0.1:remotePort` - another daemon, as a
   * remote machine's port would be reached - and answer the local port.
   */
  forward(remotePort: number): Promise<number>;
  /** Stop every forward and sshd, and remove the keys. */
  close(): Promise<void>;
}

const SSHD = "/usr/sbin/sshd";

export interface LoopbackSshdOptions {
  /**
   * Let the client key run remote commands, as an SSH execution host needs (#336). Off by
   * default: the daemon fixtures only forward ports, and their key can do nothing else.
   */
  commands?: boolean;
  /** Serve the SFTP subsystem (sshd's own `internal-sftp`). Off by default: a client is refused it. */
  sftp?: boolean;
  /**
   * The command every session of the generated key runs instead of what the client asked for
   * (`authorized_keys` `command=`); the client's request is in `SSH_ORIGINAL_COMMAND`. Defaults
   * to `true`. A test stands in a server-side program this way without opening a shell (#879).
   * Not with `commands`.
   */
  forcedCommand?: string;
}
/** How long one ssh probe, one forward or one process's shutdown may take. */
const SSH_STEP_MS = 5_000;

/**
 * A throwaway sshd for the current user on loopback, or `undefined` where there is no sshd
 * and `ORRERY_REQUIRE_SSHD` is not `1`. Linux and macOS only: Windows has no `/usr/sbin/sshd`.
 *
 * The boundary is the current user on this machine, not a second machine: sshd logs in as
 * the same account, so it isolates *configuration*, not privilege. What it does limit is what
 * the generated key can do - its `authorized_keys` entry is `restrict`ed to local port
 * forwarding to `127.0.0.1` and a forced `true` (or the caller's `forcedCommand`), so the key
 * opens no shell, runs no other command, gets no pty, agent, X11 or remote forwarding - and the
 * client side trusts only the generated host key and reads no ambient SSH configuration.
 */
export async function loopbackSshd(options: LoopbackSshdOptions = {}): Promise<LoopbackSshd | undefined> {
  // First: on Windows the path of a caller's script has backslashes.
  if (!existsSync(SSHD) || process.platform === "win32") {
    if (process.env[REQUIRE_SSHD_ENV] === "1") throw new Error(`${REQUIRE_SSHD_ENV}=1 but ${SSHD} is not installed`);
    return undefined;
  }
  const forced = options.forcedCommand ?? "true";
  if (/["\\\n]/.test(forced)) throw new Error("forcedCommand cannot hold quotes, backslashes or newlines");
  if (options.commands && options.forcedCommand !== undefined)
    throw new Error("forcedCommand and commands do not combine");
  const root = await mkdtemp(join(tmpdir(), "orrery-sshd-"));
  const processes: ChildProcessWithoutNullStreams[] = [];
  const close = async () => {
    await Promise.all(processes.map((child) => stop(child)));
    await rm(root, { recursive: true, force: true });
  };
  try {
    const user = userInfo().username;
    const hostKey = join(root, "hostkey");
    const identity = join(root, "client");
    await run("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", "orrery-fixture-host", "-f", hostKey]);
    await run("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", "orrery-fixture-client", "-f", identity]);
    const authorized = join(root, "authorized_keys");
    const clientKey = (await readFile(`${identity}.pub`, "utf8")).trim();
    const restrictions = options.commands
      ? "restrict"
      : `restrict,port-forwarding,permitopen="127.0.0.1:*",command="${forced}"`;
    await writeFile(authorized, `${restrictions} ${clientKey}\n`, { mode: 0o600 });
    const port = await freePort();
    const config = join(root, "sshd_config");
    await writeFile(
      config,
      [
        `Port ${port}`,
        "ListenAddress 127.0.0.1",
        `HostKey ${hostKey}`,
        `PidFile ${join(root, "sshd.pid")}`,
        `AuthorizedKeysFile ${authorized}`,
        `AllowUsers ${user}`,
        "PubkeyAuthentication yes",
        "PasswordAuthentication no",
        "KbdInteractiveAuthentication no",
        // The keys live in a temp directory whose parents this user does not own.
        "StrictModes no",
        "AllowTcpForwarding local",
        "PermitOpen 127.0.0.1:*",
        "AllowAgentForwarding no",
        "AllowStreamLocalForwarding no",
        "X11Forwarding no",
        "PermitTunnel no",
        "PermitTTY no",
        "PermitUserEnvironment no",
        ...(options.sftp ? ["Subsystem sftp internal-sftp"] : []),
        "",
      ].join("\n"),
    );
    // Pin the generated host key: the client trusts this key for this port and nothing else.
    const knownHosts = join(root, "known_hosts");
    const hostPub = (await readFile(`${hostKey}.pub`, "utf8")).trim().split(" ").slice(0, 2).join(" ");
    await writeFile(knownHosts, `[127.0.0.1]:${port} ${hostPub}\n`, { mode: 0o600 });
    const clientConfig = join(root, "ssh_config");
    await writeFile(
      clientConfig,
      [
        "Host 127.0.0.1",
        "  HostName 127.0.0.1",
        `  Port ${port}`,
        `  User ${user}`,
        `  IdentityFile ${identity}`,
        "  IdentitiesOnly yes",
        "  IdentityAgent none",
        "  AddKeysToAgent no",
        "  ForwardAgent no",
        "  ForwardX11 no",
        "  ControlMaster no",
        "  ControlPath none",
        "  ControlPersist no",
        "  BatchMode yes",
        "  PasswordAuthentication no",
        "  KbdInteractiveAuthentication no",
        "  StrictHostKeyChecking yes",
        `  UserKnownHostsFile ${knownHosts}`,
        "  GlobalKnownHostsFile /dev/null",
        "  UpdateHostKeys no",
        "  CheckHostIP no",
        "  ProxyCommand none",
        "  ProxyJump none",
        "  PermitLocalCommand no",
        `  ConnectTimeout ${SSH_STEP_MS / 1000}`,
        "  ServerAliveInterval 5",
        "  ServerAliveCountMax 2",
        "  LogLevel ERROR",
        "",
      ].join("\n"),
      { mode: 0o600 },
    );
    const sshArgs = ["-F", clientConfig, "127.0.0.1"];
    // -D: stay in the foreground, so this process owns sshd and `close` stops it.
    const sshd = spawn(SSHD, ["-D", "-f", config, "-E", join(root, "sshd.log")], { stdio: ["pipe", "pipe", "pipe"] });
    processes.push(sshd);
    const spawnFailure = failureOf(sshd);
    const log = () => readFile(join(root, "sshd.log"), "utf8").catch(() => "");
    await until(
      async () => {
        const failed = spawnFailure.current;
        if (failed) throw new Fatal(`sshd could not start: ${failed.message}`);
        // An sshd that refused to start (a bad config, root without /run/sshd) says why in its log.
        if (sshd.exitCode !== null) throw new Fatal(`sshd exited ${sshd.exitCode}: ${(await log()).trim()}`);
        await run("ssh", [...sshArgs, "true"]);
      },
      "sshd to accept a login",
      log,
    );
    return {
      port,
      identity,
      user,
      sshArgs,
      hostKey: hostPub,
      hostKeyFingerprint: `SHA256:${createHash("sha256")
        .update(Buffer.from(hostPub.split(" ")[1]!, "base64"))
        .digest("base64")
        .replace(/=+$/, "")}`,
      async forward(remotePort) {
        const local = await freePort();
        const tunnel = spawn(
          "ssh",
          [
            "-F",
            clientConfig,
            "-N",
            "-o",
            "ExitOnForwardFailure=yes",
            "-L",
            `127.0.0.1:${local}:127.0.0.1:${remotePort}`,
            "127.0.0.1",
          ],
          { stdio: ["pipe", "pipe", "pipe"] },
        );
        processes.push(tunnel);
        const failure = failureOf(tunnel);
        let stderr = "";
        tunnel.stderr.on("data", (chunk: Buffer) => (stderr += chunk.toString()));
        try {
          await until(
            async () => {
              if (failure.current) throw new Fatal(`ssh could not start: ${failure.current.message}`);
              if (tunnel.exitCode !== null || tunnel.signalCode !== null)
                throw new Fatal(`ssh exited ${tunnel.exitCode ?? tunnel.signalCode}: ${stderr.trim()}`);
              await connects(local);
            },
            `the forward to ${remotePort}`,
            undefined,
            SSH_STEP_MS,
          );
        } catch (error) {
          // A forward that failed is torn down now, not left for `close`.
          await stop(tunnel);
          throw error;
        }
        return local;
      },
      close,
    };
  } catch (error) {
    await close();
    throw error;
  }
}

/** A failure `until` must not retry: the process it waits on is gone. */
class Fatal extends Error {}

/** Record a spawn `error` (a missing binary, a bad cwd) instead of letting it go unhandled. */
function failureOf(child: ChildProcessWithoutNullStreams): { current: Error | undefined } {
  const failure: { current: Error | undefined } = { current: undefined };
  child.once("error", (error) => (failure.current = error));
  return failure;
}

/**
 * SIGTERM, then SIGKILL if the process has not exited within `within`, then at most `within`
 * again: shutdown is bounded even for a process that ignores both. A child that never
 * spawned (no pid) has nothing to stop.
 */
async function stop(child: ChildProcessWithoutNullStreams, within = SSH_STEP_MS): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null || child.pid === undefined) return;
  const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
  child.kill("SIGTERM");
  if (await Promise.race([exited.then(() => true), delay(within).then(() => false)])) return;
  child.kill("SIGKILL");
  await Promise.race([exited, delay(within)]);
}

/** Run a command to completion, killing it if it outlives `SSH_STEP_MS`. */
function run(command: string, args: readonly string[]): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ["ignore", "ignore", "pipe"] });
    let stderr = "";
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      reject(new Error(`${command} did not finish within ${SSH_STEP_MS} ms`));
    }, SSH_STEP_MS);
    child.stderr.on("data", (chunk: Buffer) => (stderr += chunk.toString()));
    child.once("error", (error) => {
      clearTimeout(timer);
      reject(error);
    });
    child.once("exit", (code) => {
      clearTimeout(timer);
      if (code === 0) resolve();
      else reject(new Error(`${command} exited ${code}: ${stderr.trim()}`));
    });
  });
}

async function until(
  attempt: () => Promise<unknown>,
  what: string,
  diagnostics?: () => Promise<string>,
  within = 15_000,
): Promise<void> {
  const deadline = Date.now() + within;
  let last: unknown;
  while (Date.now() < deadline) {
    try {
      await attempt();
      return;
    } catch (error) {
      last = error;
      if (error instanceof Fatal) break;
      await delay(100);
    }
  }
  const more = diagnostics ? `\n${await diagnostics()}` : "";
  throw new Error(`timed out waiting for ${what}: ${(last as Error | undefined)?.message ?? "no attempt"}${more}`);
}

function connects(port: number): Promise<void> {
  return new Promise((resolve, reject) => {
    const socket = connect(port, "127.0.0.1");
    socket.setTimeout(1_000, () => socket.destroy(new Error("connect timed out")));
    socket.once("connect", () => {
      socket.destroy();
      resolve();
    });
    socket.once("error", reject);
  });
}

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      server.close(() =>
        address && typeof address === "object" ? resolve(address.port) : reject(new Error("no port")),
      );
    });
  });
}

/**
 * The Claude Agent SDK stand-in (`packages/agents/test/fixtures/claude-sdk-stand-in.mjs`): a process
 * that speaks the SDK's control protocol as `claude` does and plays a script, with no account and no
 * model. The coordinator's one qualifying route is the SDK's (#1904), so this is how a real
 * `orrery serve` hosts a coordinator in a test.
 */
export const CLAUDE_SDK_STAND_IN = join(repoRoot, "packages", "agents", "test", "fixtures", "claude-sdk-stand-in.mjs");

/** The coordinator's in-process tool server, as Claude Code is told its name (`COORDINATOR_MCP_SERVER`). */
const COORDINATOR_SERVER = "orrery-coordinator";

/** A coordinator agent for a compiled daemon, played by the SDK stand-in, turn by turn (#1902). */
export interface StandInCoordinator {
  /** The `agents[]` entry to configure, and to name in `coordinator.agent`. */
  readonly agent: { id: string; driver: "claude-agent-sdk"; command: string };
  /** What the daemon needs in its environment for the coordinator and its route. */
  readonly env: Readonly<Record<string, string>>;
  /** The next turn calls `tool` with `args` on the coordinator's own server, then says what came of it. */
  next(tool: string, args?: Record<string, unknown>): Promise<void>;
  close(): Promise<void>;
}

/** The `claude` wrapper `standInCoordinator` describes, for the machine these paths are on. */
export function standInClaude(paths: { node: string; standIn: string; script: string }): string {
  return [
    "#!/bin/sh",
    'if [ "$1" = "--version" ]; then echo "2.1.358 (Claude Code)"; exit 0; fi',
    `if [ "$1" = "auth" ]; then echo '{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}'; exit 0; fi`,
    `STAND_IN_INIT_SDK=1 STAND_IN_SCRIPT_FILE='${paths.script}' exec '${paths.node}' '${paths.standIn}' "$@"`,
    "",
  ].join("\n");
}

/** The script file's text for a turn that calls `tool` on the coordinator's own server. */
export function standInTurn(tool: string, args: Record<string, unknown> = {}): string {
  return `mcpcall ${JSON.stringify({ server: COORDINATOR_SERVER, name: tool, arguments: args })}`;
}

/**
 * A coordinator agent played by the SDK stand-in. `claude` is a wrapper that answers the launch checks
 * (`--version`, `auth status`) as a signed-in Claude Code does and otherwise runs the stand-in, which
 * plays the script file at each turn: one `mcpcall` of the coordinator's own tools, so a test scripts a
 * long-lived session one turn at a time. No credential, no model, no network.
 */
export async function standInCoordinator(id = "coordinator"): Promise<StandInCoordinator> {
  const root = await mkdtemp(join(tmpdir(), "orrery-coordinator-stand-in-"));
  const script = join(root, "script");
  const claude = join(root, "claude");
  await writeFile(script, "hello");
  await writeFile(claude, standInClaude({ node: process.execPath, standIn: CLAUDE_SDK_STAND_IN, script }), {
    mode: 0o755,
  });
  return {
    agent: { id, driver: "claude-agent-sdk", command: claude },
    env: { ORRERY_INCUBATING: "coordinator-remote", ORRERY_EXPERIMENTAL: "claude-agent-sdk,coordinator" },
    next: (tool, args = {}) => writeFile(script, standInTurn(tool, args)),
    close: () => rm(root, { recursive: true, force: true }),
  };
}

/** A coordinator action as `coordinator.actions.list` shows it, the fields a test reads. */
export interface ThreadAction {
  id: string;
  tool: string;
  status: string;
  argsDigest: string;
  daemon?: string;
  outcome?: string;
  args?: Record<string, unknown>;
}

/** One coordinator thread on a daemon, driven through `call` (a daemon's own, or one through a tunnel). */
export interface CoordinatorThread {
  readonly id: string;
  /** Play one turn that calls `tool`; answers what the tool answered the agent, parsed. */
  use(tool: string, args?: Record<string, unknown>): Promise<Record<string, unknown>>;
  actions(): Promise<ThreadAction[]>;
  /** Approve an action as the thread's owner, by its digest. */
  approve(action: ThreadAction): Promise<RpcAnswer>;
}

/** Open a thread with `call` (the owner's), whose turns `agent` plays. */
export async function openCoordinatorThread(
  call: (method: string, params: unknown) => Promise<RpcAnswer>,
  agent: StandInCoordinator,
  turnMs = 30_000,
): Promise<CoordinatorThread> {
  const ok = async (method: string, params: unknown) => {
    const answer = await call(method, params);
    if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
    return answer.result as Record<string, unknown>;
  };
  type Thread = { runningTurn?: string; messages: { role: string; text: string; turnId?: string }[] };
  const opened = (await ok("coordinator.threads.open", {})) as { thread: { id: string } };
  const id = opened.thread.id;
  const thread = async () => ((await ok("coordinator.threads.get", { threadId: id })) as { thread: Thread }).thread;
  return {
    id,
    async use(tool, args = {}) {
      await agent.next(tool, args);
      const sent = (await ok("coordinator.send", { threadId: id, text: `use ${tool}` })) as { turnId?: string };
      if (!sent.turnId) throw new Error(`${tool}: no turn started; is coordinator.agent configured?`);
      const deadline = Date.now() + turnMs;
      for (;;) {
        const now = await thread();
        if (now.runningTurn === undefined) {
          // The stand-in says `{"result": <the tools/call result>}` (or `{"denied": true}`) as its turn's text.
          const said = now.messages.filter((m) => m.role === "agent" && m.turnId === sent.turnId).at(-1)?.text ?? "";
          const came = JSON.parse(said || "{}") as { result?: { content?: { text: string }[] }; denied?: boolean };
          if (!came.result) throw new Error(`${tool}: the tool was not called: ${said}`);
          return JSON.parse(came.result.content?.[0]?.text ?? "null") as Record<string, unknown>;
        }
        if (Date.now() > deadline) throw new Error(`${tool}: the turn did not end within ${turnMs} ms`);
        await delay(100);
      }
    },
    actions: async () =>
      ((await ok("coordinator.actions.list", { threadId: id })) as { actions: ThreadAction[] }).actions,
    approve: (action) =>
      call("coordinator.actions.decide", {
        threadId: id,
        actionId: action.id,
        decision: "approve",
        argsDigest: action.argsDigest,
      }),
  };
}
