/**
 * The sandbox for the agents' side of a scheduled memory benchmark run, and the one launcher
 * that puts a process into it (#1392). docs/performance/memory-benchmark/CREDENTIALS.md is the
 * design this builds; claims 2 and 3 there are what it has to make true.
 *
 * A sandbox is a set of namespaces held by one process (sandbox.py `init`):
 *
 * - a network namespace whose only interface is its own `lo`;
 * - a process namespace with its own `/proc`;
 * - a mount namespace in which every mount of the runner is read-only; `/run`, `/tmp`,
 *   `/var/tmp` and `/dev/shm` are empty and the sandbox's own; `/dev` holds six devices and
 *   terminals of its own, and no other mount carries devices; the directories named in `hide`
 *   are empty; and the directories named in `binds` are there at their own paths, read-only
 *   where said, without the directories named in `empty`;
 * - an IPC namespace, so no shared memory or message queue of the runner is there either.
 *
 * A process gets in through `launch` and no other way. `launch` sets the account, clears the
 * supplementary groups, drops every capability from every set, sets "no new privileges", closes
 * every open file but the three standard ones and starts the command in a session of its own
 * with exactly the environment it is given.
 *
 * `joinNetwork` is for the trusted side, the harness and the gateway: it enters the network
 * namespace and nothing else, so a process started with it listens on the sandbox's loopback
 * while it stays, as a process and as files, where the sandbox cannot see it.
 *
 * A sandbox outlives the process that made it, until `destroySandbox`, unless it was made
 * `tied`: then the kernel ends its first process, and with it every process inside, when the
 * process that made it is gone, however it went.
 *
 * Creating a sandbox and entering one need root. This file asks for nothing: it is run with
 * `sudo` by the job, and refuses to start as anyone else. It uses `unshare`, `nsenter` and
 * `setpriv` from util-linux and `python3`, all on the GitHub-hosted Ubuntu runner.
 */
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const INSIDE = join(dirname(fileURLToPath(import.meta.url)), "sandbox.py");
const NAMESPACES = ["--net", "--pid", "--mount", "--ipc"];

/** Why a sandbox cannot be made here, or null when it can. */
export function unavailable() {
  if (process.platform !== "linux") return "the sandbox is Linux namespaces";
  if (process.getuid() !== 0) return "making and entering a sandbox needs root";
  for (const tool of ["unshare", "nsenter", "setpriv", "python3"]) {
    try {
      execFileSync("sh", ["-c", `command -v ${tool}`], { stdio: "ignore" });
    } catch {
      return `${tool} is not installed`;
    }
  }
  return null;
}

function mustBeAvailable() {
  const reason = unavailable();
  if (reason) throw new Error(`no sandbox: ${reason}`);
}

/** The numeric user and group of an account, given by name or as `uid:gid`. */
export function accountIds(account) {
  const numeric = /^(\d+):(\d+)$/.exec(account);
  if (numeric) return { uid: Number(numeric[1]), gid: Number(numeric[2]) };
  if (!/^[a-z_][a-z0-9_-]*$/.test(account)) throw new Error(`not an account name: ${JSON.stringify(account)}`);
  // What `id` says of an account that is none names what was given, and is not passed on.
  const id = (flag) =>
    Number(execFileSync("id", [flag, account], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim());
  return { uid: id("-u"), gid: id("-g") };
}

/**
 * Make a sandbox and return its handle, `{ pid, writable }`: the sandbox's first process, as
 * the runner numbers it, and the directories inside that are not read-only. `stateDir` is where
 * the handle is kept for `launch` calls from other processes.
 *
 * `binds` is `[{ path, readOnly }]`, `hide` and `empty` are lists of directories; every path is
 * absolute. `hide` is applied before `binds` are put back, so a bound directory may lie inside
 * a hidden one (the checkout inside the runner's home). `empty` is applied last, so it may lie
 * inside a bound one (the benchmark's tasks inside the checkout).
 *
 * `tied` is for a sandbox that must not outlive its maker: `unshare` is started with a
 * parent-death signal and gives its child one (`--kill-child`), so when this process ends,
 * killed or not, the kernel kills `unshare` and then the sandbox's first process.
 */
export async function createSandbox({ stateDir, binds = [], hide = [], empty = [], tied = false }) {
  mustBeAvailable();
  for (const path of [...binds.map((bind) => bind.path), ...hide, ...empty]) {
    if (resolve(path) !== path) throw new Error(`not an absolute, normal path: ${JSON.stringify(path)}`);
  }
  mkdirSync(stateDir, { recursive: true, mode: 0o700 });
  const spec = join(stateDir, "spec.json");
  writeFileSync(spec, JSON.stringify({ binds, hide, empty }), { mode: 0o600 });

  // The first process starts from an empty environment: it holds nothing worth reading.
  const [program, ...args] = [
    ...(tied ? ["setpriv", "--pdeathsig", "KILL", "--"] : []),
    "env",
    "-i",
    "PATH=/usr/sbin:/usr/bin:/sbin:/bin",
    "unshare",
    ...NAMESPACES,
    "--fork",
    ...(tied ? ["--kill-child=KILL"] : []),
    "--mount-proc",
    "python3",
    "-I",
    INSIDE,
    "init",
    spec,
  ];
  const outer = spawn(program, args, { stdio: ["ignore", "pipe", "inherit"], detached: true });
  const writable = await new Promise((done, failed) => {
    let said = "";
    outer.stdout.on("data", (chunk) => {
      said += chunk;
      const line = /^ready (.*)\n/m.exec(said);
      if (line) done(JSON.parse(line[1]));
    });
    outer.on("error", failed);
    outer.on("exit", (code) => failed(new Error(`the sandbox's first process ended with ${code} before it was ready`)));
  });
  outer.stdout.destroy();
  outer.unref();

  // `unshare --fork` stays as the parent of the first process; the namespaces are the child's.
  const pid = Number(
    execFileSync("ps", ["-o", "pid=", "--ppid", String(outer.pid)], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim(),
  );
  if (!Number.isInteger(pid) || pid <= 1) throw new Error("could not find the sandbox's first process");
  writeFileSync(join(stateDir, "sandbox.json"), JSON.stringify({ pid, writable }), { mode: 0o600 });
  return { pid, writable };
}

/** The handle of the sandbox kept in `stateDir`. */
export function sandboxAt(stateDir) {
  return JSON.parse(readFileSync(join(stateDir, "sandbox.json"), "utf8"));
}

/**
 * The command line that runs `command` inside `sandbox` as `account`. `env` is the whole
 * environment of the command: nothing of the caller's is added to it.
 *
 * The last step before the command is a part of sandbox.py, which a sandbox usually has in
 * view with the checkout. `inline` is for one that has not: the step is handed to `python3` as
 * text, read here, and nothing of this directory has to be there. `telling` is for a caller
 * that has to know whether the command was started from something the command cannot write:
 * the step is given a fourth open file by the caller, and what it says on it is `STARTED`
 * exactly when the command was started (sandbox.py, `enter-telling`).
 */
export function launchCommand(sandbox, { account, command, cwd = "/", env = {}, inline = false, telling = false }) {
  const { uid, gid } = accountIds(account);
  if (uid === 0 || gid === 0) throw new Error("nothing is launched into the sandbox as root");
  for (const [name, value] of Object.entries(env)) {
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name) || String(value).includes("\0")) {
      throw new Error(`not an environment variable: ${JSON.stringify(name)}`);
    }
  }
  const entries = Object.entries(env).map(([name, value]) => `${name}=${value}`);
  return [
    "nsenter",
    ...NAMESPACES,
    "--target",
    String(sandbox.pid),
    "--",
    "setpriv",
    `--reuid=${uid}`,
    `--regid=${gid}`,
    "--clear-groups",
    "--no-new-privs",
    "--inh-caps=-all",
    "--ambient-caps=-all",
    "--bounding-set=-all",
    "--",
    "python3",
    "-I",
    ...(inline ? ["-c", readFileSync(INSIDE, "utf8")] : [INSIDE]),
    telling ? "enter-telling" : "enter",
    cwd,
    String(entries.length),
    ...entries,
    ...command,
  ];
}

/** What the last step of a `telling` launch has said when the command was started. */
export const STARTED = "exec\n";

/** Start `command` inside `sandbox` as `account`. Returns the child process. */
export function launch(sandbox, { account, command, cwd, env, inline, telling, stdio = ["ignore", "pipe", "pipe"] }) {
  mustBeAvailable();
  const [file, ...args] = launchCommand(sandbox, { account, command, cwd, env, inline, telling });
  // The launcher's own steps run with a fixed environment; the command gets `env` and no more.
  return spawn(file, args, { stdio, env: { PATH: "/usr/sbin:/usr/bin:/sbin:/bin" } });
}

/**
 * Start `command` as `account` (a trusted one) in the sandbox's network namespace and in
 * nothing else of it. It keeps the caller's environment unless `env` is given.
 */
export function joinNetwork(sandbox, { account, command, env = process.env, stdio = ["ignore", "pipe", "pipe"] }) {
  mustBeAvailable();
  const { uid, gid } = accountIds(account);
  const drop = uid === 0 ? [] : ["setpriv", `--reuid=${uid}`, `--regid=${gid}`, "--init-groups", "--"];
  return spawn("nsenter", ["--net", "--target", String(sandbox.pid), "--", ...drop, ...command], { stdio, env });
}

/** End the sandbox: its first process, and with it every process inside. */
export function destroySandbox(sandbox) {
  try {
    process.kill(sandbox.pid, "SIGKILL");
  } catch (error) {
    if (error.code !== "ESRCH") throw error;
  }
}
