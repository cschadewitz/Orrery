/**
 * The agents' side of a benchmark run, and the one door the harness has to it (#1392, step 3 of
 * the build order in docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 * Everything a run does where the agents do their work goes through a **side**: starting the
 * ORCA daemon, running `git` and the ORCA CLI, asking an agent for its version, and every file
 * the harness makes, changes, lists or removes in the run's directory. A side is
 *
 *   { kind, path, spawn(command, { cwd, env, stdio, lasting }) }
 *
 * `spawn` starts a process there and returns it as a child process; `env` is the whole
 * environment of that process, and `path` is the `PATH` to give it. `lasting` says that the
 * caller will stop the process itself (`kill`), as it does a daemon. For any other command,
 * ending it is the side's to do: the child's `kill` ends the command and as much of what it
 * started as the side can contain.
 *
 * This file ships one side, `sameAccount`: the agents' side is the harness's own account and
 * machine. A command there leads a process group of its own and `kill` signals the group, so
 * it contains what stayed in the group and not a process that left it. That is every run made
 * today, and it is why every report is diagnostic. The side that puts those processes in the
 * sandbox, as another account, is the next part of step 3. Nothing else in the harness has to
 * know which side it is on: it never touches the run's directory with its own hands, so the
 * same steps run on either.
 *
 * `run` is one command there, with its output kept up to a limit. `files` is the run's file
 * work: a list of operations handed to a small program on that side (side-files.js), which
 * answers with one result for each. What comes back from either is data from the agents'
 * side, however it got there, and is read as data: sizes are limited and shapes are checked
 * here.
 */
import { spawn } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const FILES = join(dirname(fileURLToPath(import.meta.url)), "side-files.js");
const MAX_OUTPUT_BYTES = 64 * 1024 * 1024;

/** The agents' side as the harness's own account: a process there is a child of this one. */
export function sameAccount() {
  return {
    kind: "same-account",
    path: process.env.PATH ?? "",
    spawn([program, ...args], { cwd, env, stdio, lasting = false }) {
      // A command that is not a lasting one leads a process group of its own, and ending it
      // ends the group: what it started goes with it, unless that left the group itself.
      const child = spawn(program, args, { cwd, env, stdio, detached: !lasting });
      if (lasting) return child;
      const itself = child.kill.bind(child);
      child.kill = (signal) => {
        try {
          process.kill(-child.pid, signal);
          return true;
        } catch {
          return itself(signal);
        }
      };
      return child;
    },
  };
}

/** The environment of a process on `side`: its `PATH`, a fixed locale, and `extra`. */
export const environment = (side, extra = {}) => ({ PATH: side.path, LANG: "C.UTF-8", ...extra });

/**
 * Run `command` on `side` to its end. Resolves to `{ status, signal, stdout, stderr }`, whatever
 * the status; rejects when the command could not be started, did not end within `timeoutMs`,
 * or wrote more than `maxBytes`. `env` is added to `environment(side)`.
 *
 * A command has ended when its output has: a process it started that still holds its output
 * is part of it. At either limit the promise is settled there and then. The command is ended
 * through the side (`kill`), which ends as much of what it started as the side can reach, and
 * its output is no longer read, so a process the side could not reach holds nothing of the
 * harness's and is waited for by no one.
 */
export function run(side, command, { cwd = "/", env = {}, input = "", timeoutMs = 30_000, maxBytes = 8 << 20 } = {}) {
  return new Promise((resolve, reject) => {
    const child = side.spawn(command, { cwd, env: environment(side, env), stdio: ["pipe", "pipe", "pipe"] });
    const out = { stdout: [], stderr: [] };
    let bytes = 0;
    let ended = null;
    const end = (why) => {
      if (ended) return;
      ended = why;
      clearTimeout(limit);
      child.kill("SIGKILL");
      for (const stream of [child.stdin, child.stdout, child.stderr]) stream.destroy();
      reject(new Error(`${command[0]} ${ended}`));
    };
    const limit = setTimeout(() => end(`did not end within ${timeoutMs} ms`), timeoutMs);
    for (const name of ["stdout", "stderr"])
      child[name].on("data", (chunk) => {
        bytes += chunk.length;
        if (bytes > maxBytes) end(`wrote more than ${maxBytes} bytes`);
        else out[name].push(chunk);
      });
    child.on("error", (error) => {
      clearTimeout(limit);
      reject(error);
    });
    child.on("close", (status, signal) => {
      clearTimeout(limit);
      if (ended) return;
      resolve({
        status,
        signal,
        stdout: Buffer.concat(out.stdout).toString("utf8"),
        stderr: Buffer.concat(out.stderr).toString("utf8"),
      });
    });
    // A command that ends without reading what it was given is judged by how it ended.
    child.stdin.on("error", () => {});
    child.stdin.end(input);
  });
}

/** `run`, for a command that has to succeed: resolves to its output, rejects with what it said. */
export async function succeed(side, command, options) {
  const { status, signal, stdout, stderr } = await run(side, command, options);
  if (status !== 0)
    throw new Error(
      `${command[0]} ended with ${status ?? signal}${stderr.trim() ? `: ${stderr.trim().slice(-2000)}` : ""}`,
    );
  return stdout;
}

/**
 * The file work of a run, on `side`: `operations` is a list of
 *
 *   { op: "mkdtemp", prefix }                 a new directory whose path starts with `prefix`
 *   { op: "mkdir", path }                     a directory, and those above it
 *   { op: "write", path, text, append? }      a file with this text, or the text added to it
 *   { op: "tree", path, entries }             a directory holding `entries`, each
 *                                             `{ path, kind: "directory" }` or
 *                                             `{ path, kind: "file", mode, data }` (base64)
 *   { op: "remove", path }                    a file or a directory with all in it; absent is fine
 *   { op: "read", path, maxBytes? }           the text of a file
 *   { op: "match", path, pattern }            the directories under `path` that `pattern` names
 *   { op: "list", path }                      the ordinary files under `path`, with their sizes
 *
 * done in order, stopping at the first that fails. Resolves to one result for each; rejects
 * with the failing operation's own error (its `code` kept) when one failed. Paths are absolute.
 */
export async function files(side, operations, { timeoutMs = 120_000 } = {}) {
  const { status, signal, stdout, stderr } = await run(side, [process.execPath, FILES], {
    input: JSON.stringify(operations),
    timeoutMs,
    maxBytes: MAX_OUTPUT_BYTES,
  });
  let answer;
  try {
    answer = JSON.parse(stdout);
  } catch {
    answer = null;
  }
  if (answer?.ok === false && typeof answer.error?.message === "string")
    throw Object.assign(new Error(answer.error.message), { code: text(answer.error.code) });
  if (status !== 0 || answer?.ok !== true || !Array.isArray(answer.results))
    throw new Error(
      `the file work on the agents' side ended with ${status ?? signal} and no answer` +
        (stderr.trim() ? `: ${stderr.trim().slice(-2000)}` : ""),
    );
  if (answer.results.length !== operations.length)
    throw new Error("the file work on the agents' side answered for another number of operations");
  return operations.map((operation, index) => checked(operation, answer.results[index]));
}

const text = (value) => (typeof value === "string" ? value : undefined);
const relativeInside = (path) =>
  typeof path === "string" &&
  path.length > 0 &&
  !path.startsWith("/") &&
  !path.includes("\0") &&
  !path.split("/").some((part) => part === "" || part === "." || part === "..");

/** One result, held to the shape its operation has: it is the agents' side's word. */
function checked(operation, result) {
  const wrong = () => new Error(`the agents' side answered ${operation.op} with something else than its result`);
  if (operation.op === "mkdtemp") {
    // The new directory is where it was asked for, and nowhere else.
    if (typeof result !== "string" || !result.startsWith(operation.prefix)) throw wrong();
    if (!/^[A-Za-z0-9]{6}$/.test(result.slice(operation.prefix.length))) throw wrong();
    return result;
  }
  if (operation.op === "read") {
    if (typeof result !== "string") throw wrong();
    return result;
  }
  if (operation.op === "match") {
    if (!Array.isArray(result) || !result.every(relativeInside)) throw wrong();
    return result;
  }
  if (operation.op === "list") {
    if (!Array.isArray(result)) throw wrong();
    for (const entry of result)
      if (!relativeInside(entry?.file) || !Number.isSafeInteger(entry.bytes) || entry.bytes < 0) throw wrong();
    return result.map(({ file, bytes }) => ({ file, bytes }));
  }
  return null;
}
