/**
 * Puts one command into a sandbox that is already there, for a caller that is not root (#1392):
 * the harness runs as the workflow's account, outside the sandbox, and starts every process of
 * the agents' side through this program (side.js `sandboxSide`).
 *
 *   sudo -n node tools/benchmarks/memory/sandbox/launch.js <state dir> <account> <spec> -- command...
 *
 * `<state dir>` is where the sandbox's handle is kept (sandbox.js `createSandbox`), `<account>`
 * the account the command runs as, and `<spec>` is JSON: `{ cwd, env, lasting, timeoutMs }`.
 * The command gets exactly `env`, as with every launch.
 *
 * A caller that is not root cannot signal a process that `sudo` started for it. So what ends a
 * command early is decided here, where it can be done:
 *
 * - `timeoutMs`: the command is ended when it has run that long. Its standard input, output
 *   and error are the caller's own.
 * - `lasting`: the command runs until the caller closes this program's standard input, and
 *   gets none itself. It is then asked to end (SIGTERM), and ended (SIGKILL) if it has not a
 *   few seconds later. That is also what happens when the caller is gone, however it went.
 *
 * Either way it is the command's whole process group that is signalled: the launcher starts a
 * command as the leader of a session of its own. A process the command put in another session
 * is not reached this way; the harness ends every process of the account when a run is over.
 *
 * It exits with the command's status, with 124 when it ended the command for its time, and
 * with 125 when the command was never started.
 */
import { execFileSync } from "node:child_process";
import { once } from "node:events";

import { launch, sandboxAt } from "./sandbox.js";

const TIMED_OUT = 124;
const NOT_STARTED = 125;
const GRACE_MS = 3_000;

/** The processes `pid` has started that are still there. */
const childrenOf = (pid) => {
  try {
    return execFileSync("ps", ["-o", "pid=", "--ppid", String(pid)], { encoding: "utf8" })
      .split("\n")
      .map((line) => Number(line.trim()))
      .filter((child) => Number.isInteger(child) && child > 1);
  } catch {
    return [];
  }
};

async function main() {
  const at = process.argv.indexOf("--");
  const [stateDir, account, specText] = process.argv.slice(2, at < 0 ? undefined : at);
  const command = at < 0 ? [] : process.argv.slice(at + 1);
  if (!stateDir || !account || !specText || command.length === 0)
    throw new Error("usage: launch.js <state dir> <account> <spec> -- command...");
  const spec = JSON.parse(specText);
  const lasting = spec.lasting === true;
  const timeoutMs = spec.timeoutMs;
  if (timeoutMs !== undefined && !(Number.isInteger(timeoutMs) && timeoutMs > 0 && timeoutMs < 2 ** 31))
    throw new Error("timeoutMs is not a number of milliseconds");

  const entering = launch(sandboxAt(stateDir), {
    account,
    command,
    cwd: spec.cwd ?? "/",
    env: spec.env ?? {},
    stdio: [lasting ? "ignore" : "inherit", "inherit", "inherit"],
  });
  let over = false;
  const closed = once(entering, "close").then(([status, signal]) => {
    over = true;
    return status ?? `signal ${signal}`;
  });

  /**
   * Signal the command's process group. `nsenter` stays as the parent of the one process it
   * put inside, which is the command: every step after it replaces itself with the next.
   */
  const signalCommand = (signal) => {
    for (const pid of childrenOf(entering.pid)) {
      for (const target of [-pid, pid]) {
        try {
          process.kill(target, signal);
          break;
        } catch {
          // Not a group of its own yet, or already gone.
        }
      }
    }
  };
  let timedOut = false;
  const end = () => {
    if (over) return;
    signalCommand("SIGTERM");
    setTimeout(() => !over && signalCommand("SIGKILL"), GRACE_MS).unref();
  };
  if (timeoutMs !== undefined)
    setTimeout(() => {
      if (over) return;
      timedOut = true;
      signalCommand("SIGKILL");
    }, timeoutMs).unref();
  if (lasting) {
    process.stdin.on("error", end);
    process.stdin.on("end", end);
    process.stdin.on("close", end);
    process.stdin.resume();
  }
  // Asked to end itself, this program ends the command first: nothing it started is left to run.
  for (const signal of ["SIGTERM", "SIGINT", "SIGHUP"]) process.on(signal, end);

  const status = await closed;
  process.exit(timedOut ? TIMED_OUT : Number.isInteger(status) ? status : 1);
}

try {
  await main();
} catch (error) {
  process.stderr.write(`launch: ${error.message}\n`);
  process.exit(NOT_STARTED);
}
