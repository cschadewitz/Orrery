/**
 * Hooks (#1935, kept by #2073 for diagnostics only; docs/hooks.md "Containment"): a command
 * hook's process and everything it starts, and what Orrery can observe of their end by scanning
 * `/proc`.
 *
 * This is an observation, not containment. It is never chosen to run a hook for a dispatch
 * (`hookContainment` chooses only a cgroup or a pid namespace, and refuses where there is
 * neither); it is the `proc-scan` route a caller asks for by name (`hookProcScanObservation`), and
 * the most it gives is `completion: observed`, which never authorizes a dispatch (`completion.ts`).
 *
 * The program leads a new session and process group (`detached`), and the kernel's process
 * table (`/proc`) is scanned to find what is left of it. A process belongs to the hook when it
 * started no earlier than the program and is in the program's session or process group, or
 * carries this run's `ORRERY_HOOK_SCRATCH` in its environment, or has its working directory
 * inside the scratch directory. So a descendant that closes its output, calls `setsid` or moves to
 * another process group is still found. Zombies hold nothing and are not counted.
 *
 * What it cannot see: a descendant that leaves the session and the process group, and also
 * drops the scratch path from its environment and its working directory (for example `setsid`
 * then `exec` with a cleared environment from another directory). The test suite starts one and
 * checks that it is missed here and that the result is still only `observed`; the cgroup and pid
 * namespace routes catch it.
 *
 * A stop (`stopHookProcessTree`) signals the program's group while the program is not yet
 * reaped, and every member found by pid after checking its start time again, SIGTERM then
 * SIGKILL two seconds later, and reports whether the program's exit, both output pipes closing
 * and an empty scan were all seen within the grace.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { readFileSync, realpathSync } from "node:fs";
import { readdir, readFile, readlink } from "node:fs/promises";
import { sep } from "node:path";
import type { ProcessExit } from "../host.js";
import type { HookCommandLine } from "./command-line.js";
import type { HookContainment, HookLaunch, HookLaunchSettled } from "./containment.js";

/** Start `line` in `cwd` with exactly `env`, leading a session of its own. Throws when Node refuses at once. */
export function spawnHookProcess(
  line: HookCommandLine,
  o: { readonly cwd: string; readonly env: Readonly<Record<string, string>> },
): ChildProcess {
  return spawn(line.file, [...line.args], {
    cwd: o.cwd,
    env: { ...o.env },
    stdio: ["pipe", "pipe", "pipe"],
    shell: false,
    detached: true,
    windowsHide: true,
    windowsVerbatimArguments: line.windowsVerbatimArguments,
  });
}

/** The fields of `/proc/<pid>/stat` the runner reads. */
export interface ProcStat {
  readonly state: string;
  readonly pgrp: number;
  readonly session: number;
  /** Clock ticks after boot. */
  readonly start: number;
}

/** `/proc/<pid>/stat`'s text, or `undefined` when it cannot be read as one. */
export function parseProcStat(text: string): ProcStat | undefined {
  // The command name is in parentheses and may hold anything, parentheses and spaces included.
  const close = text.lastIndexOf(")");
  if (close < 0) return undefined;
  const fields = text
    .slice(close + 2)
    .trim()
    .split(" ");
  // fields[0] is field 3 (state); pgrp is 5, session 6, starttime 22.
  const state = fields[0];
  const pgrp = Number(fields[2]);
  const session = Number(fields[3]);
  const start = Number(fields[19]);
  if (!state || !Number.isInteger(pgrp) || !Number.isInteger(session) || !Number.isInteger(start)) return undefined;
  return { state, pgrp, session, start };
}

async function procStat(pid: number): Promise<ProcStat | undefined> {
  try {
    return parseProcStat(await readFile(`/proc/${pid}/stat`, "utf8"));
  } catch {
    return undefined;
  }
}

/** One process found to belong to the hook, known by its pid and start time. */
export interface HookTreeMember {
  readonly pid: number;
  readonly start: number;
}

/** A hook's process tree on Linux, from its program's pid and the run's scratch directory. */
export interface HookProcessTree {
  /** Every process still running that belongs to the hook. Throws when `/proc` cannot be listed. */
  members(): Promise<HookTreeMember[]>;
}

/**
 * The tree led by `leader`. Call it in the same turn of the event loop as the spawn: its start
 * time is read at once, synchronously, while the program cannot yet have been reaped (Node reaps
 * a child only on a later turn).
 */
export function hookProcessTree(leader: number, scratch: string): HookProcessTree {
  let leaderStat: ProcStat | undefined;
  try {
    leaderStat = parseProcStat(readFileSync(`/proc/${leader}/stat`, "utf8"));
  } catch {
    leaderStat = undefined;
  }
  // Unread, no process is passed over for its start time: more are looked at, none is missed.
  const since = leaderStat?.start ?? 0;
  const NUL = Buffer.from([0]);
  const marker = Buffer.from(`\0ORRERY_HOOK_SCRATCH=${scratch}\0`);
  // The kernel names a working directory by its real path.
  let real = scratch;
  try {
    real = realpathSync(scratch);
  } catch {
    // Kept as given.
  }
  const inScratch = (dir: string) => dir === real || dir.startsWith(real + sep);
  const carries = async (pid: number): Promise<boolean> => {
    try {
      // Entries are NUL-terminated; a leading NUL lets the first one match like the rest.
      if (Buffer.concat([NUL, await readFile(`/proc/${pid}/environ`)]).includes(marker)) return true;
    } catch {
      // Another user's process, or gone.
    }
    try {
      return inScratch(await readlink(`/proc/${pid}/cwd`));
    } catch {
      return false;
    }
  };
  return {
    async members() {
      const found: HookTreeMember[] = [];
      for (const name of await readdir("/proc")) {
        if (!/^\d+$/.test(name)) continue;
        const pid = Number(name);
        if (pid === process.pid) continue;
        const stat = await procStat(pid);
        if (!stat || stat.state === "Z" || stat.state === "X" || stat.start < since) continue;
        if (stat.pgrp === leader || stat.session === leader || (await carries(pid)))
          found.push({ pid, start: stat.start });
      }
      return found;
    },
  };
}

/** The grace each signal gets before the next. */
export const HOOK_STOP_GRACE_MS = 2000;
const POLL_MS = 50;

/**
 * Stop everything of the hook's: SIGTERM, then SIGKILL after the grace. True once the program's
 * exit, both pipes closing (`closed`) and an empty member list have all been seen; false when the
 * grace ran out first or `/proc` could not be read.
 */
export async function stopHookProcessTree(
  child: ChildProcess,
  tree: HookProcessTree,
  closed: Promise<unknown>,
  graceMs: number = HOOK_STOP_GRACE_MS,
): Promise<boolean> {
  let isClosed = false;
  void closed.then(() => (isClosed = true));
  const leader = child.pid!;
  for (const signal of ["SIGTERM", "SIGKILL"] as const) {
    const signalled = new Set<string>();
    const until = Date.now() + graceMs;
    for (;;) {
      // While the program is unreaped its pid is its group's, so the group is the hook's.
      if (child.exitCode === null && child.signalCode === null && !signalled.has("group")) {
        signalled.add("group");
        try {
          process.kill(-leader, signal);
        } catch {
          // ESRCH: the group is empty.
        }
      }
      let members: HookTreeMember[];
      try {
        members = await tree.members();
      } catch {
        return false;
      }
      for (const member of members) {
        const key = `${member.pid}:${member.start}`;
        if (signalled.has(key)) continue;
        signalled.add(key);
        // The pid still names the process found, not a later one given the same pid.
        if ((await procStat(member.pid))?.start !== member.start) continue;
        try {
          process.kill(member.pid, signal);
        } catch {
          // Gone already.
        }
      }
      if (isClosed && members.length === 0) return true;
      if (Date.now() >= until) break;
      await new Promise((resolve) => setTimeout(resolve, POLL_MS));
    }
  }
  return false;
}

/**
 * The `/proc` scan as a route, for diagnostics and tests only: never chosen for a dispatch, and
 * the most it gives is `observed`.
 */
export const hookProcScanObservation: HookContainment = {
  kind: "proc-scan",
  best: "observed",
  completionReason:
    "proc scan only: nothing of the hook's was found in its session, process group or by its markers, but a descendant that left them all is not seen",
  launch(line, o): HookLaunch {
    let exit: ProcessExit = { code: null, signal: null };
    let settle: (value: HookLaunchSettled) => void = () => undefined;
    const settled = new Promise<HookLaunchSettled>((resolve) => (settle = resolve));
    let child: ChildProcess;
    try {
      child = spawnHookProcess(line, o);
    } catch (error) {
      const reason = (error as NodeJS.ErrnoException).code ?? "an error";
      settle({ kind: "not-started", reason, completion: "not-started" });
      return {
        child: { pid: undefined, stdout: null, stderr: null, stdin: null } as unknown as ChildProcess,
        settled,
        exit: () => exit,
        stop: async () => "not-started",
        dispose: async () => undefined,
      };
    }
    // In this turn, before Node can reap the program.
    const tree = child.pid === undefined ? undefined : hookProcessTree(child.pid, o.cwd);
    child.once("error", (error: NodeJS.ErrnoException) => {
      // Only a failed start matters here; a running process's errors end in `close`.
      if (child.pid === undefined)
        settle({ kind: "not-started", reason: error.code ?? "an error", completion: "not-started" });
    });
    const closed = new Promise<void>((resolve) => child.once("close", () => resolve()));
    const left = async () => {
      try {
        return (await tree!.members()).length > 0;
      } catch {
        return true;
      }
    };
    child.once("exit", (code, signal) => {
      exit = { code, signal };
      // Anything of the hook's still running once the program has exited is left behind; it may
      // be what holds the pipes open, so it is looked for now, not at the timeout.
      if (tree) void left().then((found) => found && settle({ kind: "left", when: "exit" }));
    });
    void closed.then(async () => {
      if (!tree) return;
      // The pipes closing says only that nothing holds them; what closed them may still run.
      settle((await left()) ? { kind: "left", when: "close" } : { kind: "ended", completion: "observed" });
    });
    return {
      child,
      settled,
      exit: () => exit,
      stop: async () => (tree && (await stopHookProcessTree(child, tree, closed)) ? "observed" : "unknown"),
      dispose: async () => undefined,
    };
  },
};
