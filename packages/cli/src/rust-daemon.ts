/**
 * `orrery serve` on the Rust daemon (incubating flag `rust-daemon`, #2519, rust/PORTING.md).
 *
 * With `ORRERY_DAEMON_IMPL=rust` and the flag on, `serve` hands over to the Rust daemon once the
 * command line has parsed, before any fence, lock or store is touched. That program does everything
 * `serveDaemon` does, given the same arguments. A release that carries it has it beside its one-file
 * bundle; `ORRERY_DAEMON_BIN` names it anywhere else. Asking for it without the flag, or without a
 * program, is refused: a TypeScript daemon that answers in its place would make a test of the Rust
 * one worthless.
 */
import { spawn } from "node:child_process";
import { accessSync, constants, existsSync, readdirSync, readFileSync, readlinkSync } from "node:fs";
import { constants as os } from "node:os";
import { dirname, extname, join, resolve } from "node:path";
import type { Readable } from "node:stream";
import { fileURLToPath } from "node:url";
import { describeError, featureEnabled, featureTurnOn, OrreryError } from "@orrery/core";
import { loaderFlags } from "./cli-command.js";
import { STOP_WITH_OWNER_ENV, takeLauncher, takeOwner, watchLauncher } from "./launcher-watch.js";
import type { InstalledPluginRelease } from "./plugin-release.js";
import { takeOneTimeEnv } from "./start-env.js";
import { startedForUpdate } from "./update-bootstrap.js";
import { readOrreryVersion } from "./version.js";

declare const __ORRERY_VERSION__: string | undefined;

/** Which daemon `serve` runs: `node` (the default) or `rust`. */
export const DAEMON_IMPL_ENV = "ORRERY_DAEMON_IMPL";
/** The Rust daemon's program, instead of the one this release carries. */
export const DAEMON_BIN_ENV = "ORRERY_DAEMON_BIN";
/** What the Rust daemon is told about the CLI it came from: a `DaemonHost` as JSON. */
export const DAEMON_HOST_ENV = "ORRERY_DAEMON_HOST";

const here = dirname(fileURLToPath(import.meta.url));
/** Whether this file is part of the one-file bundle, for which the bundler defines the version. */
const bundled = typeof __ORRERY_VERSION__ === "string";
/** Where a release that carries the program has it (packages/app/scripts/build-daemon.js). */
const carried = join(here, process.platform === "win32" ? "orrery-daemon.exe" : "orrery-daemon");

/** What a daemon that is not JavaScript cannot find out itself. */
export interface DaemonHost {
  /** The Node that runs this CLI, for the parts that stay JavaScript. */
  node: string;
  /** Module loader flags this process was started with: a source checkout runs through `tsx`. */
  nodeArgs: string[];
  /** The CLI's entry file: `node …nodeArgs cli mcp --toolset peers` is the peer tools' shim. */
  cli: string;
  /** The program that runs `config.plugins` for the daemon (plugin-host.ts), started with `node …nodeArgs`. */
  pluginHost: string;
  /** Where the CLI's own files are: the repository, or the directory of the one-file bundle. */
  assets: string;
  /** What `orrery --version` prints, for `hello` and the log. */
  version: string;
  /** A trusted launcher named an installed plugin release: the first line of standard input is the reference. */
  installedPluginRelease?: "stdin";
  /** The process that the daemon ends with: this one, whose child it is, or the launcher that this one has. */
  endsWith?: number;
}

/** The Rust daemon's program, or `undefined` for this process to serve itself. */
export function rustDaemonBinary(env: NodeJS.ProcessEnv = process.env): string | undefined {
  const impl = env[DAEMON_IMPL_ENV];
  if (!impl || impl === "node") return undefined;
  if (impl !== "rust")
    throw new OrreryError("CONFIG_INVALID", `${DAEMON_IMPL_ENV} must be 'node' or 'rust', got '${impl}'`);
  if (!featureEnabled("rust-daemon", { env }))
    throw new OrreryError("CONFIG_INVALID", `${DAEMON_IMPL_ENV}=rust needs ${featureTurnOn("rust-daemon")}`);
  const named = env[DAEMON_BIN_ENV] || (bundled && existsSync(carried) ? carried : undefined);
  if (!named)
    throw new OrreryError(
      "CONFIG_INVALID",
      `${DAEMON_IMPL_ENV}=rust needs ${DAEMON_BIN_ENV}, the Rust daemon's program: this Orrery carries none`,
    );
  const binary = resolve(named);
  try {
    // Asked now, because a failed `execve` ends this process with no error of ours.
    accessSync(binary, constants.X_OK);
  } catch (error) {
    throw new OrreryError("CONFIG_INVALID", `${DAEMON_BIN_ENV}: cannot run ${binary}: ${describeError(error).message}`);
  }
  return binary;
}

/** Beside this file, in the form this file has: source, built, or the bundle's. */
const pluginHost = join(here, bundled ? "plugin-host.mjs" : `plugin-host${extname(import.meta.url)}`);

const cliEntry = () => (process.argv[1] ? resolve(process.argv[1]) : "");

function daemonHost(): DaemonHost {
  return {
    node: process.execPath,
    nodeArgs: loaderFlags(),
    cli: cliEntry(),
    pluginHost,
    // In a checkout this file is packages/cli/(src|dist)/rust-daemon.
    assets: bundled ? here : resolve(here, "../../.."),
    version: readOrreryVersion(),
  };
}

/** A program's environment: `env`, what the CLI tells the daemon, and nothing undefined. */
function handoverEnv(env: NodeJS.ProcessEnv, told?: Partial<DaemonHost>): Record<string, string> {
  const defined = Object.entries(env).filter((entry): entry is [string, string] => entry[1] !== undefined);
  return { ...Object.fromEntries(defined), [DAEMON_HOST_ENV]: JSON.stringify({ ...daemonHost(), ...told }) };
}

/**
 * The files that came with this process open and locked (`flock`), and that the program which takes
 * its place would not get: Node keeps them from every other program and passes on the standard
 * streams alone. A launcher that holds such a lock for as long as the daemon runs would lose it
 * without a word, and with it the one writer it stands for, so it gives the lock as standard input.
 */
function locksLeftBehind(): string[] {
  // Linux only, as those launchers are: docker/server/entrypoint and tools/deploy/orrery-release.py.
  const table = "/proc/self/fdinfo";
  if (!existsSync(table)) return [];
  const locks = (fd: number): string[] => {
    try {
      const info = readFileSync(`${table}/${fd}`, "utf8");
      return [...info.matchAll(/^lock:\s+\d+: FLOCK\s+\S+\s+(\S+)\s+\S+\s+(\S+)/gm)].map(
        ([, kind, file]) => `${kind} ${file}`,
      );
    } catch {
      return []; // closed since it was listed
    }
  };
  const kept = new Set([0, 1, 2].flatMap(locks));
  return readdirSync(table)
    .map(Number)
    .filter((fd) => fd > 2 && locks(fd).some((lock) => !kept.has(lock)))
    .map((fd) => readlinkSync(`/proc/self/fd/${fd}`));
}

/**
 * Put the Rust daemon in this process's place, for a process that is `orrery serve` and nothing
 * else: same process id, standard streams, arguments and signals, so a supervisor, a launcher and a
 * test see one process throughout. Windows cannot replace a process: there the daemon is a child
 * that shares the console, and closes once this process or its launcher is gone. Returns only there, with its
 * exit code.
 */
export async function becomeRustDaemon(binary: string, argv: readonly string[]): Promise<number> {
  const given = { ...process.env, ...takeOneTimeEnv() };
  // It goes by the CLI's name, as this process did: that is how the release and setup tools know a
  // running daemon and the release it belongs to (tools/deploy/orrery-release.py).
  if (process.platform !== "win32" && process.execve) {
    const lost = locksLeftBehind();
    if (lost.length > 0)
      throw new OrreryError(
        "CONFIG_INVALID",
        `the Rust daemon would lose the lock that its launcher holds on ${lost.join(", ")}: update the launcher, or start without ${DAEMON_IMPL_ENV}=rust`,
      );
    process.execve(binary, [cliEntry() || binary, ...argv], handoverEnv(given));
  }
  // Windows ends what Node started together with it. So the daemon itself looks whether the launcher of this
  // process still runs, and this process stays until the daemon has closed.
  const env = handoverEnv(given, { endsWith: takeLauncher() ?? process.pid });
  const child = spawn(binary, argv, { stdio: "inherit", env });
  // Ctrl+C reaches every process of the console: the daemon decides when it has stopped.
  const wait = () => {};
  process.on("SIGINT", wait);
  try {
    return await exitCodeOf(child, binary);
  } finally {
    process.off("SIGINT", wait);
  }
}

export interface RustDaemonContext {
  cwd: string;
  configPath?: string | undefined;
  flags: Readonly<Record<string, string | boolean | string[] | undefined>>;
  positionals: readonly string[];
  out: (line: string) => void;
  err: (line: string) => void;
}

/**
 * How a CLI hands a request to stop on to the daemon that is its child. A terminal, and systemd for a service,
 * signal every process of theirs, so the daemon may have had the same SIGINT or SIGTERM already, and a second
 * one would end it before it has closed. This one it hears as the same request, whichever comes first.
 */
const HANDED_ON = "SIGUSR2";

/**
 * Run the Rust daemon as a child of a process that goes on doing other things: one that called the
 * `serve` command as a function. It is asked to stop as that function would be, by SIGINT or
 * SIGTERM to this process or by the end of a launcher that asks for that, and ends when this process does.
 *
 * `installedPluginRelease` goes over standard input, which only this process can write to: no flag,
 * configuration, RPC or environment variable of `orrery serve` supplies that reference
 * (docs/contracts/installed-plugin-release-v1.md).
 */
export async function runRustDaemon(
  binary: string,
  ctx: RustDaemonContext,
  installedPluginRelease?: InstalledPluginRelease,
): Promise<number> {
  // An update watches the very process it has started, and the daemon would be another. In silence it would serve
  // outside of that update.
  if (startedForUpdate())
    throw new OrreryError(
      "CONFIG_INVALID",
      `an update starts the Rust daemon as the orrery command itself, not from inside another program: start 'orrery serve', or start without ${DAEMON_IMPL_ENV}=rust`,
    );
  const release = installedPluginRelease ? { installedPluginRelease: "stdin" as const } : {};
  const owner = takeOwner();
  // As `serve` does in this process, the daemon ends with a launcher that asks for it. On Windows it looks itself:
  // a signal from here would leave it no time to close, and it ends with this process there anyway.
  const given = { ...process.env, ...(owner && { [STOP_WITH_OWNER_ENV]: "1" }) };
  const launcher = takeLauncher();
  const looksItself = process.platform === "win32" && launcher !== undefined;
  const env = handoverEnv(given, { ...release, endsWith: looksItself ? launcher : process.pid });
  const child = spawn(binary, serveArguments(ctx), { cwd: ctx.cwd, env, stdio: ["pipe", "pipe", "pipe"] });
  // A daemon that ended before it read this says why itself.
  child.stdin.on("error", () => {});
  if (installedPluginRelease) {
    const { root, manifestPath, manifestSha256 } = installedPluginRelease;
    child.stdin.write(`${JSON.stringify({ root, manifestPath, manifestSha256 })}\n`);
  }
  if (owner) {
    // The daemon's standard input ends with this process's, which is how it learns that the desktop app is gone.
    for (const event of ["end", "close", "error"]) owner.on(event, () => child.stdin.end());
    owner.resume();
    owner.unref?.();
  } else child.stdin.end();
  const ended = Promise.all([eachLine(child.stdout, ctx.out), eachLine(child.stderr, ctx.err)]);
  let told: NodeJS.Signals | undefined;
  // From then on a second signal ends this process, as it does with the daemon in it.
  const stop = (signal: NodeJS.Signals) => {
    process.off("SIGINT", stop);
    process.off("SIGTERM", stop);
    told = signal;
    // On Windows a Ctrl+C has reached the daemon as well, and what is sent from here ends it at once.
    if (process.platform !== "win32") child.kill(HANDED_ON);
    else if (signal !== "SIGINT") child.kill(signal);
  };
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
  if (launcher !== undefined && !looksItself)
    watchLauncher(launcher, { end: () => void child.kill("SIGKILL") }).serving(() => stop("SIGTERM"));
  try {
    const code = await exitCodeOf(child, binary);
    await ended;
    // It had not begun to serve.
    return told && code === 128 + os.signals[HANDED_ON] ? 128 + os.signals[told] : code;
  } finally {
    process.off("SIGINT", stop);
    process.off("SIGTERM", stop);
  }
}

/** Hand each line of `stream` to `sink`, until it ends. */
function eachLine(stream: Readable, sink: (line: string) => void): Promise<void> {
  let rest = "";
  stream.setEncoding("utf8").on("data", (text: string) => {
    const lines = (rest + text).split("\n");
    rest = lines.pop()!;
    lines.forEach(sink);
  });
  return new Promise((done) =>
    stream.once("close", () => {
      if (rest) sink(rest);
      done();
    }),
  );
}

/** `ctx` as the command line it was parsed from. */
export function serveArguments(ctx: Pick<RustDaemonContext, "cwd" | "configPath" | "flags" | "positionals">): string[] {
  const argv = ["--cwd", ctx.cwd, ...(ctx.configPath ? ["--config", ctx.configPath] : []), "serve", ...ctx.positionals];
  for (const [name, value] of Object.entries(ctx.flags)) {
    if (name === "cwd" || name === "config" || value === undefined || value === false) continue;
    if (value === true) argv.push(`--${name}`);
    // One word each, so a value that starts with `-` is not read as a flag.
    else for (const one of Array.isArray(value) ? value : [value]) argv.push(`--${name}=${one}`);
  }
  return argv;
}

function exitCodeOf(child: ReturnType<typeof spawn>, binary: string): Promise<number> {
  return new Promise((done, fail) => {
    child.once("error", (error) =>
      fail(
        new OrreryError("CONFIG_INVALID", `cannot start the Rust daemon ${binary}: ${describeError(error).message}`),
      ),
    );
    child.once("exit", (code, signal) => done(code ?? 128 + (signal ? os.signals[signal] : 0)));
  });
}
