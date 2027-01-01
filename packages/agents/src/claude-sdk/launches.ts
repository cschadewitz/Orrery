/**
 * Which processes on this machine belong to one local Claude Code launch, and what a daemon that
 * crashed left running (#1954, #1953). Linux only: everything here is read from `/proc`, and on any
 * other system nothing is marked, recorded or swept.
 *
 * **The marker.** Claude Code runs every Bash command in a session and process group of its own, so
 * killing Claude Code's group ends Claude Code and leaves its commands. Each launch therefore
 * carries a random token in its environment (`CLAUDE_SDK_LAUNCH_VARIABLE`, as on an SSH host,
 * `remote.ts`), which what it starts inherits: a stop that takes everything signals each process
 * whose environment holds that token, read again right before the signal. A process that was given
 * another environment is not found.
 *
 * **Not permitted to read.** Linux refuses the environment of another user's process, and of one of
 * Orrery's own user that is protected (some sandbox helpers are). Such a process counts as outside
 * the launch only on other evidence (`outside`); without it, it may be one of the launch's, and the
 * launch is not confirmed gone.
 *
 * **Unknown is not gone.** A read that fails for any other reason (no file descriptor left, an I/O
 * error) says nothing about the process. It is reported as unknown: nothing is signalled, nothing is
 * confirmed as stopped, and the record is kept for the next start.
 *
 * **Pids.** Orrery reads a process's identity and then signals its pid, as two operations. Reading
 * right before the signal leaves very little time for the process to exit and its pid to be given to another
 * one, but does not rule that out.
 *
 * **The record.** Nothing ends Claude Code when Orrery's own process dies without closing it. One
 * file per running launch, `<token>.json`, names Claude Code's process and Orrery's, each by pid and
 * start time, with the boot and pid namespace they were read in. It is removed once the process has exited.
 * `stopLeftClaudeCode` reads them when a daemon starts: where Orrery's process is gone and Claude
 * Code's is still that very process, carrying that token, Claude Code is stopped as a normal close
 * stops it (#1951): what it started is not signalled.
 */
import { randomBytes } from "node:crypto";
import { mkdirSync, readdirSync, readFileSync, readlinkSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Logger } from "@orrery/core";
import { CLAUDE_SDK_LAUNCH_VARIABLE } from "./remote.js";

/** How long a leftover Claude Code gets to exit after SIGTERM, and again after SIGKILL. */
const LEFT_STOP_MS = 2_000;
const RECORD = /^[0-9a-f]{32}\.json$/;

/** One process: its pid and its start time in clock ticks since boot, so a reused pid is another process. */
interface ProcessId {
  pid: number;
  start: string;
}
interface LaunchRecord {
  version: 1;
  agentId: string;
  boot: string;
  pidNamespace: string;
  /** Claude Code's own process, never one it started. */
  claude: ProcessId;
  /** The Orrery process that started it. */
  owner: ProcessId;
}

/** Whether processes can be told apart by what `/proc` says of them. */
const readable = (): boolean => process.platform === "linux";

/** A fresh launch token, or undefined where nothing could read it back. */
export function claudeLaunchToken(): string | undefined {
  return readable() ? randomBytes(16).toString("hex") : undefined;
}

const codeOf = (error: unknown): string => (error as NodeJS.ErrnoException).code ?? "unknown";
/** What reading a `/proc/<pid>` file says once that process is gone. */
const isGone = (error: unknown): boolean => ["ENOENT", "ESRCH"].includes(codeOf(error));

interface Stat {
  parent: number;
  /** In clock ticks since boot. */
  start: string;
  kernelThread: boolean;
  /** Whether it was started with an empty environment, which is not the same as having none at the moment. */
  bare: boolean;
}
/** `PF_KTHREAD` in the kernel's `include/linux/sched.h`. */
const KERNEL_THREAD = 0x00200000;

/** What `/proc/<pid>/stat` says of a process, `gone` when there is no such process, or `unknown`. */
function statOf(pid: number): Stat | "gone" | "unknown" {
  let stat: string;
  try {
    stat = readFileSync(`/proc/${pid}/stat`, "latin1");
  } catch (error) {
    if (!isGone(error)) return "unknown";
    // `/proc` can hide other users' processes, so the kernel is asked as well.
    try {
      process.kill(pid, 0);
      return "unknown";
    } catch (probe) {
      return codeOf(probe) === "ESRCH" ? "gone" : "unknown";
    }
  }
  // The command name can hold anything, a closing bracket included: fields count from the last one.
  const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
  // A zombie has exited; only its parent has not read that yet.
  if (fields[0] === "Z" || fields[0] === "X") return "gone";
  const [parent, flags, start] = [fields[1], fields[6], fields[19]];
  if (![parent, flags, start].every((field) => field !== undefined && /^\d+$/.test(field))) return "unknown";
  return {
    parent: Number(parent),
    start: start!,
    kernelThread: (Number(flags) & KERNEL_THREAD) !== 0,
    // `env_start` and `env_end`, where its environment is in memory: both 0 while it has none.
    bare: Number(fields[48] ?? 0) !== 0 && fields[47] === fields[48],
  };
}

/** Whether that very process still runs. Its pid with another start time is another process. */
function look(p: ProcessId): "runs" | "gone" | "unknown" {
  const now = statOf(p.pid);
  if (typeof now === "string") return now;
  return now.start === p.start ? "runs" : "gone";
}

/**
 * The launch token in a process's environment, `none`, `gone` when it exited, `between` while it has no
 * environment (it is starting another program, whose environment can hold the token, or is exiting),
 * `denied` when Orrery may not read it, or `unknown`.
 */
function tokenOf(pid: number): { token: string } | "none" | "gone" | "between" | "denied" | "unknown" {
  try {
    const prefix = `${CLAUDE_SDK_LAUNCH_VARIABLE}=`;
    const environment = readFileSync(`/proc/${pid}/environ`, "latin1");
    if (environment === "") {
      const stat = statOf(pid);
      if (typeof stat === "string") return stat;
      return stat.kernelThread || stat.bare ? "none" : "between";
    }
    const entry = environment.split("\0").find((e) => e.startsWith(prefix));
    return entry === undefined ? "none" : { token: entry.slice(prefix.length) };
  } catch (error) {
    if (isGone(error)) return "gone";
    return ["EACCES", "EPERM"].includes(codeOf(error)) ? "denied" : "unknown";
  }
}

function carries(pid: number, token: string): boolean {
  const found = tokenOf(pid);
  return typeof found === "object" && found.token === token;
}

/** One launch: its token, and when its Claude Code started, where that could be read. */
export interface ClaudeLaunch {
  token: string;
  start: string | undefined;
}

/** When a process just started began, for `ClaudeLaunch`. */
export function claudeLaunchStart(pid: number): string | undefined {
  const stat = readable() ? statOf(pid) : "unknown";
  return typeof stat === "string" ? undefined : stat.start;
}

/**
 * Orrery's process, its ancestors and init. When a parent exits, Linux gives its children to one of
 * their own ancestors, or to init. So the parent of a process of the launch is another process of the
 * launch or one of these. Undefined when a read failed.
 */
function adopters(): Set<number> | undefined {
  const found = new Set([1]);
  for (let pid = process.pid; pid > 1 && !found.has(pid);) {
    found.add(pid);
    const stat = statOf(pid);
    if (typeof stat === "string") return undefined;
    pid = stat.parent;
  }
  return found;
}

/**
 * Whether there is evidence, without its environment, that a process is none of this launch's: it has
 * exited; it is a kernel thread; it started before the launch's Claude Code; or its parent is not one
 * a process of the launch can have, and is itself outside, or belongs to another launch.
 */
function outside(pid: number, launch: ClaudeLaunch, adopting: Set<number> | undefined, depth = 0): boolean {
  const stat = statOf(pid);
  if (stat === "gone") return true;
  if (stat === "unknown") return false;
  if (stat.kernelThread) return true;
  if (launch.start !== undefined && BigInt(stat.start) < BigInt(launch.start)) return true;
  // 0 is a parent in another pid namespace, which says nothing here.
  if (!adopting || stat.parent === 0 || adopting.has(stat.parent) || depth >= 64) return false;
  const parentToken = tokenOf(stat.parent);
  if (typeof parentToken === "object" && parentToken.token === launch.token) return false;
  if (typeof parentToken !== "object" && !outside(stat.parent, launch, adopting, depth + 1)) return false;
  // Still its parent, so what was read above was that process, and not another one given its pid.
  const again = statOf(pid);
  return again === "gone" || (again !== "unknown" && again.start === stat.start && again.parent === stat.parent);
}

/** The most readings of the process list one look takes; after the first, each reads only new processes. */
const READINGS = 50;

/**
 * The processes running now that carry this launch's token; Orrery's own is never one of them.
 * `complete` is false when there may be others: a read failed, or was refused for a process that
 * nothing shows to be outside the launch.
 *
 * A process that exits between the listing and its read can leave a child that is not in that
 * listing. Finding none therefore counts only after a reading that met no newly exited process, and
 * none whose environment was not in place. One ruled out is not read again: what it starts later is not the launch's either. Without that, this
 * would never end on a machine where processes start and exit all the time. It relies on no pid being
 * given to another process during one look.
 */
export function claudeLaunchProcesses(launch: ClaudeLaunch): { pids: number[]; complete: boolean } {
  const ruledOut = new Set([process.pid]);
  let adopting: { pids: Set<number> | undefined } | undefined;
  for (let reading = 0; reading < READINGS; reading++) {
    let names: string[];
    try {
      names = readdirSync("/proc");
    } catch {
      return { pids: [], complete: false };
    }
    const pids: number[] = [];
    // Init is always there: one that is not listed means that `/proc` hides other users' processes.
    let complete = names.includes("1");
    let again = false;
    for (const name of names) {
      const pid = Number(name);
      if (!/^\d+$/.test(name) || ruledOut.has(pid)) continue;
      const found = tokenOf(pid);
      if (typeof found === "object" && found.token === launch.token) pids.push(pid);
      else if (found === "unknown") complete = false;
      else if (found === "between") again = true;
      else if (found === "denied" && !outside(pid, launch, (adopting ??= { pids: adopters() }).pids)) complete = false;
      else {
        ruledOut.add(pid);
        // The next listing has whatever this one started before it exited.
        if (found === "gone" || (found === "denied" && statOf(pid) === "gone")) again = true;
      }
    }
    if (pids.length > 0 || !complete) return { pids, complete };
    if (!again) return { pids, complete };
  }
  return { pids: [], complete: false };
}

/**
 * SIGKILL every process of this launch. A process can start another while the list is read, so it is
 * read again until a pass finds none, for a bounded number of passes; one with a failed read is tried once more.
 */
export function killClaudeLaunch(launch: ClaudeLaunch): void {
  for (let pass = 0; pass < 10; pass++) {
    const { pids, complete } = claudeLaunchProcesses(launch);
    if (pids.length === 0 && (complete || pass > 0)) return;
    for (const pid of pids)
      if (carries(pid, launch.token))
        try {
          process.kill(pid, "SIGKILL");
        } catch {
          // Gone in the meantime, or not Orrery's to signal.
        }
  }
}

function here(): { boot: string; pidNamespace: string } | undefined {
  try {
    return {
      boot: readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim(),
      pidNamespace: readlinkSync("/proc/self/ns/pid"),
    };
  } catch {
    return undefined;
  }
}

/**
 * Record a launch in `dir`, in the same turn of the event loop that started it. The answer removes
 * the record. A record that cannot be written costs only the cleanup after a crash, never the
 * launch: it is logged.
 */
export function recordClaudeLaunch(
  dir: string,
  launch: { token: string; pid: number; agentId: string },
  logger: Logger,
): () => void {
  const file = join(dir, `${launch.token}.json`);
  const unrecorded = (error: string) =>
    logger.warn("Orrery could not record this Claude Code; if Orrery crashes, it is not stopped at the next start", {
      agentId: launch.agentId,
      error,
    });
  const place = here();
  const claude = statOf(launch.pid);
  const owner = statOf(process.pid);
  // Exited already: there is nothing to leave behind.
  if (claude === "gone") return () => undefined;
  if (!place || typeof claude === "string" || typeof owner === "string") {
    unrecorded("a read of /proc failed");
    return () => undefined;
  }
  const record: LaunchRecord = {
    version: 1,
    agentId: launch.agentId,
    ...place,
    claude: { pid: launch.pid, start: claude.start },
    owner: { pid: process.pid, start: owner.start },
  };
  try {
    mkdirSync(dir, { recursive: true, mode: 0o700 });
    writeFileSync(`${file}.new`, JSON.stringify(record), { mode: 0o600 });
    renameSync(`${file}.new`, file);
  } catch (error) {
    unrecorded(codeOf(error));
  }
  return () => {
    for (const path of [file, `${file}.new`])
      try {
        rmSync(path, { force: true });
      } catch {
        // A record of a process that is gone is dropped by the next sweep.
      }
  };
}

function processId(value: unknown): value is ProcessId {
  const p = value as Partial<ProcessId> | null | undefined;
  // Never 0, 1 or a negative number, which would name a group or everything.
  return Number.isSafeInteger(p?.pid) && p!.pid! > 1 && typeof p!.start === "string" && /^\d+$/.test(p!.start);
}

/** The record in this file, `none` when it holds none, or `unknown` when it cannot be read now. */
function readRecord(path: string): LaunchRecord | "none" | "unknown" {
  let text: string;
  try {
    text = readFileSync(path, "utf8");
  } catch (error) {
    return codeOf(error) === "ENOENT" ? "none" : "unknown";
  }
  try {
    const r = JSON.parse(text) as Partial<LaunchRecord> | null;
    return r?.version === 1 &&
      [r.agentId, r.boot, r.pidNamespace].every((field) => typeof field === "string") &&
      processId(r.claude) &&
      processId(r.owner)
      ? (r as LaunchRecord)
      : "none";
  } catch {
    return "none";
  }
}

/** Whether that very process is seen to be gone within `ms`; not being able to tell is not that. */
async function goneWithin(p: ProcessId, ms: number): Promise<boolean> {
  const end = Date.now() + ms;
  while (look(p) !== "gone") {
    if (Date.now() >= end) return false;
    await new Promise((r) => setTimeout(r, 25));
  }
  return true;
}

/**
 * Stop each Claude Code recorded in `dir` whose Orrery process is gone, and log what was stopped. A
 * launch of an Orrery process still running, or one recorded in another container, is left alone. So
 * is one that Orrery cannot tell about: it gets no signal, its record is kept, and that is logged.
 * Never rejects.
 */
export async function stopLeftClaudeCode(dir: string, logger: Logger): Promise<{ stopped: number; left: number }> {
  const result = { stopped: 0, left: 0 };
  if (!readable()) return result;
  let names: string[];
  try {
    names = readdirSync(dir).filter((name) => RECORD.test(name));
  } catch (error) {
    // ENOENT: nothing was ever recorded.
    if (codeOf(error) !== "ENOENT")
      logger.warn("Orrery could not look for a Claude Code left running by an Orrery process that ended", {
        error: codeOf(error),
      });
    return result;
  }
  if (names.length === 0) return result;
  const untold = (about: Record<string, unknown>) => {
    result.left++;
    logger.warn(
      "Orrery could not tell whether an Orrery process left a Claude Code running; it stopped nothing",
      about,
    );
  };
  const place = here();
  if (!place) {
    untold({ records: names.length });
    return result;
  }
  const drop = (path: string) => {
    try {
      rmSync(path, { force: true });
    } catch {
      // Looked at again by the next sweep.
    }
  };
  await Promise.all(
    names.map(async (name) => {
      const path = join(dir, name);
      const record = readRecord(path);
      // Another boot's processes are all gone; a file that is no record names none.
      if (record === "unknown") return untold({ records: 1 });
      if (record === "none" || record.boot !== place.boot) return drop(path);
      // Pids mean something else in another container that shares this store.
      if (record.pidNamespace !== place.pidNamespace) return;
      const { claude, owner, agentId } = record;
      const ownerNow = look(owner);
      if (ownerNow === "runs") return;
      if (ownerNow === "unknown") return untold({ agentId, pid: claude.pid });
      const token = name.slice(0, -".json".length);
      const signal = (s: NodeJS.Signals) => {
        // Read right before the signal; see "Pids" above for what that leaves.
        if (look(claude) !== "runs" || !carries(claude.pid, token)) return false;
        try {
          process.kill(claude.pid, s);
          return true;
        } catch {
          return false;
        }
      };
      if (!signal("SIGTERM")) {
        if (look(claude) === "gone") return drop(path);
        return untold({ agentId, pid: claude.pid });
      }
      if (!(await goneWithin(claude, LEFT_STOP_MS))) signal("SIGKILL");
      if (await goneWithin(claude, LEFT_STOP_MS)) {
        drop(path);
        result.stopped++;
        logger.warn("stopped a Claude Code that an Orrery process left running when it ended without closing it", {
          agentId,
          pid: claude.pid,
        });
      } else {
        result.left++;
        logger.warn("Orrery could not stop a Claude Code left running by an Orrery process that ended", {
          agentId,
          pid: claude.pid,
        });
      }
    }),
  );
  return result;
}
