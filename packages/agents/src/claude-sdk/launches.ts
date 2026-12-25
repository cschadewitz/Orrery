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
 * another environment is not found, nor is one whose environment Orrery is not allowed to read:
 * every other user's process is like that, so it cannot count as unknown.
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

/** A process's start time in clock ticks since boot, `gone` when there is no such process, or `unknown`. */
function startOf(pid: number): { start: string } | "gone" | "unknown" {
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
  const start = fields[19];
  return start !== undefined && /^\d+$/.test(start) ? { start } : "unknown";
}

/** Whether that very process still runs. Its pid with another start time is another process. */
function look(p: ProcessId): "runs" | "gone" | "unknown" {
  const now = startOf(p.pid);
  if (typeof now === "string") return now;
  return now.start === p.start ? "runs" : "gone";
}

function carries(pid: number, token: string): "yes" | "no" | "unknown" {
  try {
    const entries = readFileSync(`/proc/${pid}/environ`, "latin1").split("\0");
    return entries.includes(`${CLAUDE_SDK_LAUNCH_VARIABLE}=${token}`) ? "yes" : "no";
  } catch (error) {
    // Gone, or not Orrery's to read (see above). Anything else says nothing.
    return isGone(error) || ["EACCES", "EPERM"].includes(codeOf(error)) ? "no" : "unknown";
  }
}

/**
 * The processes running now that carry this launch's token; Orrery's own is never one of them.
 * `complete` is false when a read failed, so that there may be others.
 */
export function claudeLaunchProcesses(token: string): { pids: number[]; complete: boolean } {
  let names: string[];
  try {
    names = readdirSync("/proc");
  } catch {
    return { pids: [], complete: false };
  }
  const pids: number[] = [];
  let complete = true;
  for (const name of names) {
    const pid = Number(name);
    if (!/^\d+$/.test(name) || pid === process.pid) continue;
    const found = carries(pid, token);
    if (found === "yes") pids.push(pid);
    else if (found === "unknown") complete = false;
  }
  return { pids, complete };
}

/**
 * SIGKILL every process of this launch. A process can start another while the list is read, so it is
 * read again until one complete pass finds none, for a bounded number of passes.
 */
export function killClaudeLaunch(token: string): void {
  for (let pass = 0; pass < 10; pass++) {
    const { pids, complete } = claudeLaunchProcesses(token);
    if (pids.length === 0 && complete) return;
    for (const pid of pids)
      if (carries(pid, token) === "yes")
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
  const claude = startOf(launch.pid);
  const owner = startOf(process.pid);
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
        if (look(claude) !== "runs" || carries(claude.pid, token) !== "yes") return false;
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
