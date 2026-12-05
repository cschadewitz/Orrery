/**
 * Runs one command as the work's account in a sandbox made for that one execution, and ends
 * the sandbox with it (#1392, step 4 of the build order in
 * docs/performance/memory-benchmark/CREDENTIALS.md: "Running the work to grade it"). It is how
 * a check's probe is run where the work is not trusted: the probe loads the work, so the probe
 * is the work.
 *
 *   sudo -n timeout --signal=KILL <seconds> node tools/benchmarks/memory/sandbox/run-work.js '<spec>'
 *
 * `<spec>` is JSON: `{ account, view, probes, command, timeoutMs }`. `account` is the work's
 * account, by name or as `uid:gid`. `view` is the directory to run in: the harness's copy of
 * the repository under test. `probes` is the directory of the task's probes. `command` is what
 * to run, and `timeoutMs` how long it may take. `probes` is left out for a command that is no
 * probe and needs nothing of the benchmark: `git`, asked for the objects of the repository
 * (leaks.js). The repository is the work's, and `git` does what a repository tells it to.
 *
 * **What the command is given.** A sandbox of its own (sandbox.js), which no other execution
 * and no agent has been in:
 *
 * - a network namespace whose only interface is a loopback nothing listens on, so neither the
 *   gateway, the daemon nor anything the harness listens on can be reached from it;
 * - a process namespace that holds this execution's processes and no other, and ends with it;
 * - a mount namespace with the system's directories, read-only, and four directories bound in
 *   read-only: Node, `probing/` of the benchmark, `probes`, and `view` (without `probes`,
 *   Node and `view` only). Nothing else of the checkout is there: not the tasks, their
 *   graders or the values they expect, not the harness. `/tmp` is empty and can be written,
 *   and is gone with the sandbox;
 * - the account `account`, which is not root and not the account `view` belongs to, with no
 *   supplementary group, no capability and "no new privileges", in a session of its own;
 * - `PATH`, `HOME` (`/tmp`) and `LANG` as its whole environment, and three open files: no
 *   input, one end of a channel to this program for its output, and nothing for its errors.
 *
 * It is given no limit on memory or processors: work that uses up the machine fails the run
 * it is part of, and changes no grade.
 *
 * **What comes back** is one line of JSON on this program's standard output:
 * `{ "ok": true, "ended", "status", "stdout" }`. `ended` is `exit` (the command ended by
 * itself, with `status`, and `stdout` is what it wrote), `time` (it had not ended after
 * `timeoutMs`) or `output` (it wrote more than 1 MiB); for the last two `status` is null and
 * `stdout` empty. A command that wrote more than that is `output` even when it had ended by
 * itself before the last of it was read: `stdout` is all of what a command wrote, or nothing.
 * Whoever reads it treats `stdout` as data. When the command could not be run
 * at all, the line is `{ "ok": false, "error" }` and this program exits with 1. That is also
 * what comes back when the command was not started in the sandbox (its view cannot be read by
 * the work's account, say), however the attempt ended: it is no answer about the work. Whether
 * it was started is not read from its status or from anything it wrote. The last step of the
 * launch says so, on an open file that is closed by the start of the command (sandbox.py,
 * `enter-telling`), so no command can say it of itself, and none can take it back.
 *
 * **Nothing is left.** The sandbox is ended as soon as the command has: a process it left
 * running is killed with the process namespace, and what it holds open is closed. The sandbox
 * is tied to this process, so it is also ended when this process is killed, which is what the
 * `timeout` in front of it does should it ever not end by itself. A caller that is not root
 * cannot signal what `sudo` started for it, and has to take an end without an answer for
 * what it is.
 */
import { lstatSync, mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { closedSpec } from "./run-inside.js";
import { accountIds, createSandbox, destroySandbox, launch, STARTED } from "./sandbox.js";

const here = dirname(fileURLToPath(import.meta.url));
/** What a probe imports: the one directory of the benchmark a sandbox for work holds. */
export const PROBING = resolve(here, "../probing");
/** The most a command may write. */
export const WORK_BYTES = 1 << 20;
const MOST_MS = 10 * 60 * 1000;
/** How long the command's output is waited for once the sandbox has been ended. */
const CLOSE_MS = 5_000;

const isDirectory = (path) => {
  try {
    return lstatSync(path).isDirectory();
  } catch {
    return false;
  }
};

/**
 * What came of a command that was launched into a sandbox: `{ ended, status, stdout }`, or a
 * rejection when it was not started. `child` is the launch's process, with the command's
 * output as `child.stdout`; `telling` is the stream on which the launch's last step says
 * whether it started the command; `endSandbox()` ends every process of the sandbox.
 *
 * The answer is given when the process has exited and both streams have closed, and it is
 * made then, from all of it. What the command wrote can still arrive after its exit was seen,
 * so whether it wrote more than it may is kept apart from how it ended: output over the limit
 * is the answer `output`, with no status and nothing of what was written, whenever it came. A
 * command that exited has its output given back only when that output was read to its end.
 *
 * It is a function of its own so that the order its events can come in is tested without a
 * sandbox (tools/test/memory-benchmark-work.test.js).
 */
export function outcomeOf({ child, telling, timeoutMs, endSandbox, most = WORK_BYTES, closeMs = CLOSE_MS }) {
  return new Promise((done, failed) => {
    let chunks = [];
    let bytes = 0;
    let ended = null;
    let status = null;
    let exited = false;
    let closed = false;
    // The command wrote more than it may. Not a way of ending: it can be found out after one.
    let over = false;
    // The output was given up on, or broke, before its end: what was read of it is not all.
    let unread = false;
    // What the last step of the launch said, and whether it can say no more.
    let told = "";
    let toldAll = false;
    // Ending the sandbox ends every process in it, and so the command and its output.
    const end = (why) => {
      if (ended) return;
      ended = why;
      clearTimeout(limit);
      endSandbox();
      // Should the output not end even so, it is no longer waited for.
      setTimeout(() => {
        if (!closed) unread = true;
        child.stdout.destroy();
        telling.destroy();
      }, closeMs).unref();
    };
    // The answer is given when the command has ended and its output has: not before.
    const answer = () => {
      if (!exited || !closed || !toldAll) return;
      // Whatever ended it, there is an answer about the command only when it was started.
      if (told !== STARTED) failed(new Error("the command could not be started in the sandbox as the work's account"));
      else if (over) done({ ended: "output", status: null, stdout: "" });
      else if (ended !== "exit") done({ ended, status: null, stdout: "" });
      else if (unread) failed(new Error("the command ended and its output was not read to its end"));
      else done({ ended, status, stdout: Buffer.concat(chunks).toString("utf8") });
    };
    const limit = setTimeout(() => end("time"), timeoutMs);
    child.stdout.on("data", (chunk) => {
      if (over) return;
      bytes += chunk.length;
      if (bytes > most) {
        over = true;
        chunks = [];
        end("output");
      } else chunks.push(chunk);
    });
    child.stdout.on("error", () => {
      unread = true;
    });
    child.on("error", (error) => {
      end("error");
      failed(error);
    });
    // The command has ended by itself, unless a limit ended it first. What it left running
    // holds its output open: it goes now.
    child.on("exit", (code) => {
      exited = true;
      if (!ended) status = code;
      end("exit");
      answer();
    });
    child.stdout.on("close", () => {
      closed = true;
      answer();
    });
    // A few bytes at most are said there: more than that is not what the launch says.
    telling.on("data", (chunk) => {
      if (told.length <= STARTED.length + 16) told += chunk.toString("latin1");
    });
    telling.on("error", () => {});
    telling.on("close", () => {
      toldAll = true;
      answer();
    });
  });
}

/**
 * Run `command` in `view` as `account`, in a sandbox of its own: `{ ended, status, stdout }`.
 * Throws when it could not be run.
 */
export async function runWork({ account, view, probes, command, timeoutMs }) {
  for (const [what, path] of Object.entries(probes === undefined ? { view } : { view, probes })) {
    if (typeof path !== "string" || resolve(path) !== path || path === "/")
      throw new Error(`${what} is not an absolute, normal path`);
    if (!isDirectory(path)) throw new Error(`${what} is not a directory, or is a link to one`);
  }
  if (
    !Array.isArray(command) ||
    command.length === 0 ||
    command.some((part) => typeof part !== "string" || part.includes("\0")) ||
    command[0] === ""
  )
    throw new Error("command is not [program, ...arguments]");
  if (!(Number.isInteger(timeoutMs) && timeoutMs > 0 && timeoutMs <= MOST_MS))
    throw new Error("timeoutMs is not a time a command may take");
  if (typeof account !== "string") throw new Error("account is not an account");
  const { uid, gid } = accountIds(account);
  if (uid === 0 || gid === 0) throw new Error("work is not run as root");
  if (uid === lstatSync(view).uid) throw new Error("work is not run as the account its view belongs to");

  const node = process.execPath;
  const roots = readdirSync("/", { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => `/${entry.name}`);
  const benchmark = probes === undefined ? [] : [PROBING, probes];
  const spec = closedSpec({ roots, readOnly: [dirname(dirname(node)), ...benchmark, view] });
  // Root's own, closed to every other account: the sandbox's handle.
  const stateDir = mkdtempSync(join(tmpdir(), "orrery-run-work-"));
  let sandbox;
  try {
    sandbox = await createSandbox({ stateDir, ...spec, tied: true });
    const child = launch(sandbox, {
      account,
      command,
      cwd: view,
      env: { PATH: `${dirname(node)}:/usr/bin:/bin`, HOME: "/tmp", LANG: "C.UTF-8" },
      inline: true,
      telling: true,
      stdio: ["ignore", "pipe", "ignore", "pipe"],
    });
    return await outcomeOf({ child, telling: child.stdio[3], timeoutMs, endSandbox: () => destroySandbox(sandbox) });
  } finally {
    if (sandbox) destroySandbox(sandbox);
    rmSync(stateDir, { recursive: true, force: true });
  }
}

async function main() {
  let answer;
  try {
    if (process.argv.length !== 3) throw new Error("usage: run-work.js '<spec>'");
    answer = { ok: true, ...(await runWork(JSON.parse(process.argv[2]))) };
  } catch (error) {
    answer = { ok: false, error: String(error?.message ?? error) };
  }
  process.stdout.write(`${JSON.stringify(answer)}\n`, () => process.exit(answer.ok ? 0 : 1));
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) await main();
