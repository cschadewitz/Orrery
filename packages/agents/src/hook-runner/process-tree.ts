/**
 * Hooks (#1935, incubating flag `hooks`; docs/hooks.md "The `command` handler's contract"): a
 * command hook's process and everything it starts, as one tree that can be stopped together.
 *
 * - POSIX: the program leads a new process group (`detached`), and a signal goes to the whole
 *   group (`kill(-pid)`), the way the Claude Agent SDK route stops its `claude`
 *   (`claude-sdk/process.ts`).
 * - Windows: there are no signals to send. Each stop is `taskkill /PID <pid> /T /F`, which ends
 *   the program and every descendant it can still trace through a live parent. A descendant whose
 *   parent has already exited is beyond its reach; the runner then reports the end as unknown.
 *
 * `hookProcessHandle` gives the shape `processCleanup` stops (SIGTERM, then SIGKILL after two
 * seconds, then "not observed"), with `exited` settling only when the program has exited and both
 * of its output pipes have closed: a descendant that still holds one is still running.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { join } from "node:path";
import type { ProcessExit } from "../host.js";
import type { HookCommandLine } from "./command-line.js";

/** Start `line` in `cwd` with exactly `env`, in a tree of its own. Throws when Node refuses at once. */
export function spawnHookProcess(
  line: HookCommandLine,
  o: { readonly cwd: string; readonly env: Readonly<Record<string, string>> },
): ChildProcess {
  return spawn(line.file, [...line.args], {
    cwd: o.cwd,
    env: { ...o.env },
    stdio: ["pipe", "pipe", "pipe"],
    shell: false,
    detached: process.platform !== "win32",
    windowsHide: true,
    windowsVerbatimArguments: line.windowsVerbatimArguments,
  });
}

/** The daemon's `taskkill.exe`, by absolute path so no `PATH` entry can stand in for it. */
function taskkillPath(): string {
  return join(process.env.SystemRoot ?? process.env.SYSTEMROOT ?? "C:\\Windows", "System32", "taskkill.exe");
}

/** Signal `child`'s whole tree. Nothing when it never started or the tree is already gone. */
export function signalHookProcessTree(child: ChildProcess, signal: "SIGTERM" | "SIGKILL"): void {
  const pid = child.pid;
  if (pid === undefined) return;
  if (process.platform !== "win32") {
    try {
      process.kill(-pid, signal);
    } catch {
      // ESRCH: every process in the group has exited.
    }
    return;
  }
  const taskkill = spawn(taskkillPath(), ["/PID", String(pid), "/T", "/F"], { stdio: "ignore", windowsHide: true });
  taskkill.once("error", () => {
    // No taskkill: end the program itself at least.
    child.kill("SIGKILL");
  });
}

/** The program's end as `processCleanup` waits for it: exit observed and both output pipes closed. */
export function hookProcessHandle(child: ChildProcess, closed: Promise<ProcessExit>) {
  return {
    exited: closed,
    kill: (signal?: NodeJS.Signals) => signalHookProcessTree(child, signal === "SIGKILL" ? "SIGKILL" : "SIGTERM"),
  };
}
