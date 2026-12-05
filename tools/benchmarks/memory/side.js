/**
 * The agents' side of a benchmark run, and the one door the harness has to it (#1392, step 3 of
 * the build order in docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 * Everything a run does where the agents do their work goes through a **side**: starting the
 * Orrery daemon, running `git` and the Orrery CLI, asking an agent for its version, and every file
 * the harness makes, changes, lists or removes in the run's directory. A side is
 *
 *   { kind, path, spawn(command, { cwd, env, stdio, lasting, timeoutMs }), view(dir, options), sweep(), work? }
 *
 * `spawn` starts a process there and returns it as a child process; `env` is the whole
 * environment of that process, and `path` is the `PATH` to give it. `lasting` says that the
 * caller will stop the process itself (`kill`), as it does a daemon. For any other command,
 * ending it is the side's to do: the child's `kill` ends the command and as much of what it
 * started as the side can contain, and `timeoutMs` is how long it may run, for a side that
 * has to end it itself. `view` gives the harness a directory of that side to read, as
 * `{ dir, left, leftOut, leftOutOfStore, release() }`: `dir` is where to read it, `left` some
 * of what is not there to be read (a list that is cut short), `leftOut` how many names are
 * not there, `leftOutOfStore` how many of those are of the directory's own `.git`, and
 * `release` ends the reading. `sweep` ends every process still running there when a
 * run is over. `work`, where a side has it, runs a command on such a view as an account that
 * is neither the agents' nor the harness's: `async (command, { cwd, probes, timeoutMs })`
 * resolves to `{ status, stdout }` as a check's probe is run (checks.js), and a side without
 * it has no way of running the work but as the harness. `probes` is the directory of the
 * task's probes, left out for a command that is none (`git` on the copy, leaks.js).
 *
 * Two sides ship here.
 *
 * `sameAccount`: the agents' side is the harness's own account and machine. A command there
 * leads a process group of its own and `kill` signals the group, so it contains what stayed
 * in the group and not a process that left it. A directory is read where it is, and nothing
 * is swept. Every report made this way is diagnostic.
 *
 * `sandboxSide`: the agents' side is a sandbox that is already there (sandbox/sandbox.js) and
 * an account of its own, and the harness is outside both. A process is put inside by the
 * launcher (sandbox/launch.js), which only root can run, so a harness that is not root asks
 * `sudo` for it; a caller that is not root cannot signal such a process, so the launcher ends
 * it: at its time limit, or, for a lasting one, when its standard input is closed. A directory
 * is read from a copy made outside by a program that follows no link (sandbox/copy-out.py),
 * because in place every name, link and mode in it is the agents' account's. `sweep` ends
 * every process of the account inside. Given the work's account, its views can be read by
 * that account's group, and `work` has root run the command on one as that account, in a
 * sandbox made for that one execution (sandbox/run-work.js).
 *
 * Nothing else in the harness has to know which side it is on: it never touches the run's
 * directory with its own hands, so the same steps run on either.
 *
 * `run` is one command there, with its output kept up to a limit. `files` is the run's file
 * work: a list of operations handed to a small program on that side (side-files.js), which
 * answers with one result for each. What comes back from either is data from the agents'
 * side, however it got there, and is read as data: sizes are limited and shapes are checked
 * here.
 */
import { execFile, spawn } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

import { accountIds } from "./sandbox/sandbox.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const FILES = join(HERE, "side-files.js");
const LAUNCH = join(HERE, "sandbox", "launch.js");
const COPY_OUT = join(HERE, "sandbox", "copy-out.py");
const RUN_WORK = join(HERE, "sandbox", "run-work.js");
/**
 * The most the program that runs the work can answer with: what the work may write (1 MiB,
 * run-work.js), as text in JSON, where one byte takes six at most, and the rest of its line.
 */
const WORK_ANSWER_BYTES = 6 * (1 << 20) + 4096;
/** How long after the work's own time that program is given to make and end its sandbox, in seconds. */
const WORK_SECONDS_MORE = 30;
const MAX_OUTPUT_BYTES = 64 * 1024 * 1024;
/** How much of a directory a view copies: names, and bytes of content. */
const VIEW_ENTRIES = 200_000;
const VIEW_BYTES = 1 << 30;
/** How long a view's copy may take, in seconds. The copier ends itself when they are over. */
const VIEW_SECONDS = 120;
const ROOT_PATH = "/usr/sbin:/usr/bin:/sbin:/bin";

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
    // The directory is read where it is: nothing of it was left anywhere.
    view: async (dir) => ({ dir, left: [], leftOut: 0, leftOutOfStore: 0, release: async () => {} }),
    sweep: async () => {},
  };
}

/**
 * The agents' side as a sandbox and an account of its own. `stateDir` is where the sandbox's
 * handle is kept (sandbox.js `createSandbox`), `account` the agents' account, and `base` a
 * directory of that side that the account cannot rename or replace, with the runs' directories
 * in it: a view is opened from there, one name at a time. `work` is the account the work is
 * run as to be graded, for a side that can do that: not root, and neither the agents' account
 * nor this process's.
 */
export function sandboxSide({ stateDir, account, base, work, node = process.execPath, viewSeconds = VIEW_SECONDS }) {
  // A name, or `uid:gid`, as the launcher takes it.
  for (const given of work === undefined ? [account] : [account, work])
    if (typeof given !== "string" || !/^(\d+:\d+|[a-z_][a-z0-9_-]*)$/.test(given))
      throw new Error(`not an account: ${JSON.stringify(given)}`);
  for (const [what, path] of Object.entries({ "state directory": stateDir, base }))
    if (typeof path !== "string" || resolve(path) !== path)
      throw new Error(`the sandbox's ${what} needs an absolute path`);
  // What only root can do is asked of `sudo`, with no prompt, by a harness that is not root.
  const asRoot = process.getuid() === 0 ? [] : ["sudo", "-n"];
  const root = (command, options) =>
    new Promise((done) => {
      execFile(
        [...asRoot, ...command][0],
        [...asRoot, ...command].slice(1),
        { env: { PATH: ROOT_PATH }, maxBuffer: 1 << 20, ...options },
        (error, stdout) => done({ error, stdout: String(stdout) }),
      );
    });
  /** The agents' account by number, asked of the system once, when it is first needed. */
  let ids;
  const agents = () => (ids ??= accountIds(account));
  /** The work's account by number. It is none of the three accounts it is kept apart from. */
  let workIds;
  const working = () => {
    if (workIds) return workIds;
    const found = accountIds(work);
    if (found.uid === 0 || found.gid === 0) throw new Error("the work's account is root");
    if (found.uid === agents().uid || found.gid === agents().gid)
      throw new Error("the work's account is the agents' account, or of its group");
    if (found.uid === process.getuid() || found.gid === process.getgid())
      throw new Error("the work's account is the harness's account, or of its group");
    return (workIds = found);
  };
  const side = {
    kind: "sandbox",
    path: `${dirname(node)}:/usr/bin:/bin`,
    spawn(command, { cwd = "/", env = {}, stdio = ["ignore", "pipe", "pipe"], lasting = false, timeoutMs } = {}) {
      const spec = JSON.stringify({ cwd, env, lasting, ...(timeoutMs === undefined ? {} : { timeoutMs }) });
      const [program, ...args] = [...asRoot, node, LAUNCH, stateDir, account, spec, "--", ...command];
      // A lasting process is stopped by closing the launcher's standard input.
      const child = spawn(program, args, {
        stdio: lasting ? ["pipe", stdio[1], stdio[2]] : stdio,
        env: { PATH: ROOT_PATH },
      });
      if (lasting) child.stdin.on("error", () => {});
      // This process cannot signal one that `sudo` started. The launcher ends the command.
      child.kill = () => {
        if (lasting) child.stdin.end();
        return true;
      };
      return child;
    },
    async view(dir, { skip = [] } = {}) {
      const within = relative(base, dir);
      if (!within || isAbsolute(within) || within.split(sep).includes(".."))
        throw new Error("a directory to read is not under the sandbox side's base");
      const { uid } = agents();
      // A copy the work is run on can be read by the work's account, through its group.
      const readers = work === undefined ? [process.getgid(), "owner"] : [working().gid, "group"];
      const copy = await mkdtemp(join(tmpdir(), "orrery-memory-bench-view-"));
      const release = () => rm(copy, { recursive: true, force: true });
      // The copier ends itself at its time, whatever it is doing, and this waits for its end:
      // when the answer is read here, no process of the copy is left. Should it not have ended
      // well after that time, it is ended from here where this process can do that (as root),
      // and the copy fails either way.
      const { error, stdout } = await root(
        [
          "python3",
          "-I",
          COPY_OUT,
          base,
          within,
          copy,
          String(process.getuid()),
          ...readers.map(String),
          String(uid),
          String(VIEW_ENTRIES),
          String(VIEW_BYTES),
          String(viewSeconds),
          ...skip,
        ],
        { timeout: (viewSeconds + 10) * 1000, killSignal: "SIGKILL" },
      );
      let answer;
      try {
        answer = JSON.parse(stdout);
      } catch {
        answer = null;
      }
      // An answer counts only from a copier that ended by itself and well: a copy that was cut
      // short, by its limits or its time, is not read, whatever is in it.
      const count = (value) => Number.isSafeInteger(value) && value >= 0;
      const counted =
        count(answer?.leftOut) && count(answer?.leftOutOfStore) && answer.leftOutOfStore <= answer.leftOut;
      if (error || answer?.ok !== true || !Array.isArray(answer.left) || !counted) {
        await release().catch(() => {});
        const why =
          typeof answer?.error === "string"
            ? answer.error
            : error?.signal === "SIGALRM"
              ? `the copy did not finish within ${viewSeconds} seconds`
              : error?.killed || error?.code === "EPERM"
                ? `the copier had not ended ${viewSeconds + 10} seconds after it was started`
                : "the copier gave no answer";
        throw new Error(`the directory could not be copied out to be read: ${why}`);
      }
      return {
        dir: copy,
        left: answer.left,
        leftOut: answer.leftOut,
        leftOutOfStore: answer.leftOutOfStore,
        release,
      };
    },
    async sweep() {
      // Every process of the account in the sandbox, but the one that asks: the next run finds none.
      // Where there is no other, the signal reaches nothing, which is not a failure.
      await succeed(side, ["/bin/sh", "-c", "kill -KILL -1 2>/dev/null; true"], { timeoutMs: 10_000 });
    },
  };
  if (work !== undefined)
    side.work = (command, { cwd, probes, timeoutMs }) =>
      new Promise((done, failed) => {
        working();
        // The program ends the work at its time and answers. Should the program itself not
        // end, `timeout` ends it as root a while later, and its sandbox goes with it.
        const seconds = Math.ceil(timeoutMs / 1000) + WORK_SECONDS_MORE;
        const spec = JSON.stringify({ account: work, view: cwd, probes, command, timeoutMs });
        const [program, ...args] = [...asRoot, "timeout", "--signal=KILL", String(seconds), node, RUN_WORK, spec];
        const child = spawn(program, args, { stdio: ["ignore", "pipe", "ignore"], env: { PATH: ROOT_PATH } });
        const chunks = [];
        let bytes = 0;
        let settled = false;
        // No answer: the program could not be run or did not end, which says nothing about
        // the work. It is settled here and now, and nothing more the program writes is read.
        const none = (why) => {
          if (settled) return;
          settled = true;
          clearTimeout(limit);
          child.stdout.destroy();
          failed(new Error(why));
        };
        const limit = setTimeout(
          () => none(`the program that runs the work had not ended ${seconds + 10} seconds after it was started`),
          (seconds + 10) * 1000,
        );
        child.stdout.on("data", (chunk) => {
          bytes += chunk.length;
          if (bytes > WORK_ANSWER_BYTES) none("the program that runs the work wrote more than its answer can be");
          else chunks.push(chunk);
        });
        child.on("error", (error) => none(`the program that runs the work could not be started: ${error.message}`));
        child.on("close", (status, signal) => {
          if (settled) return;
          settled = true;
          clearTimeout(limit);
          try {
            done(workAnswer({ status, signal, text: Buffer.concat(chunks).toString("utf8"), timeoutMs }));
          } catch (error) {
            failed(error);
          }
        });
      });
  return side;
}

/**
 * What a side makes of the program that ran the work as an account of its own
 * (sandbox/run-work.js): `text` is what the program wrote, and `status` and `signal` how it
 * ended. It gives the command's `{ status, stdout }` when the command was started and ended by
 * itself, whatever its status: that is an answer, and a check is judged from it. Everything
 * else is thrown, and is no answer about the work:
 *
 * - the command could not be started, or the program did not say what came of it;
 * - the command was ended at its time, or because it wrote more than it may. The error then
 *   has `noAnswer`. Nothing came back to judge, and whether that is the work's doing or the
 *   machine's is not something a limit can tell, so it fails no check and passes none.
 *
 * A probe that was run this way and has an answer was run to its own end, as that account.
 */
export function workAnswer({ status, signal, text, timeoutMs }) {
  let answer;
  try {
    answer = JSON.parse(text);
  } catch {
    answer = null;
  }
  if (answer?.ok === false && typeof answer.error === "string") throw new Error(answer.error.slice(0, 500));
  const whole =
    status === 0 &&
    answer?.ok === true &&
    ["exit", "time", "output"].includes(answer.ended) &&
    typeof answer.stdout === "string" &&
    (answer.status === null || Number.isInteger(answer.status)) &&
    // A command that was cut off is said to have no status and to have written nothing.
    (answer.ended === "exit" || (answer.status === null && answer.stdout === ""));
  if (!whole) throw new Error(`the program that runs the work ended with ${status ?? signal} and no answer`);
  if (answer.ended === "time")
    throw Object.assign(new Error(`the work had not ended after ${timeoutMs} ms, and was ended`), { noAnswer: true });
  if (answer.ended === "output")
    throw Object.assign(new Error("the work wrote more than it may, and was ended"), { noAnswer: true });
  return { status: answer.status, stdout: answer.stdout };
}

/** The environment of a process on `side`: its `PATH`, a fixed locale, and `extra`. */
export const environment = (side, extra = {}) => ({ PATH: side.path, LANG: "C.UTF-8", ...extra });

/**
 * Run `command` on `side` to its end. Resolves to `{ status, signal, stdout, stderr }`, whatever
 * the status; rejects when the command could not be started, did not end within `timeoutMs`,
 * or wrote more than `maxBytes` (an error with `limit` set, for those two). `env` is added to
 * `environment(side)`.
 *
 * A command has ended when its output has: a process it started that still holds its output
 * is part of it. At either limit the promise is settled there and then. The command is ended
 * through the side (`kill`), which ends as much of what it started as the side can reach, and
 * its output is no longer read, so a process the side could not reach holds nothing of the
 * harness's and is waited for by no one.
 */
export function run(side, command, { cwd = "/", env = {}, input = "", timeoutMs = 30_000, maxBytes = 8 << 20 } = {}) {
  return new Promise((resolve, reject) => {
    const child = side.spawn(command, {
      cwd,
      env: environment(side, env),
      stdio: ["pipe", "pipe", "pipe"],
      // A side that cannot be signalled from here ends the command itself, a moment after
      // this has given up on it.
      timeoutMs: timeoutMs + 1000,
    });
    const out = { stdout: [], stderr: [] };
    let bytes = 0;
    let ended = null;
    const end = (why) => {
      if (ended) return;
      ended = why;
      clearTimeout(limit);
      child.kill("SIGKILL");
      // Not waited for: on a side this process cannot signal, the command is ended by that
      // side, and nothing more it writes is read.
      for (const stream of [child.stdin, child.stdout, child.stderr]) stream.destroy();
      reject(Object.assign(new Error(`${command[0]} ${ended}`), { limit: true }));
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
