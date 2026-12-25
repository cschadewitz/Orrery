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
 * another environment, or that Orrery may not read, is not found.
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

/** A live process's start time in clock ticks since boot: with its pid, that very process. A zombie is not live. */
function startOf(pid: number): string | undefined {
  try {
    const stat = readFileSync(`/proc/${pid}/stat`, "latin1");
    // The command name can hold anything, a closing bracket included: fields count from the last one.
    const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
    return fields[0] === "Z" || fields[0] === "X" ? undefined : fields[19];
  } catch {
    return undefined;
  }
}

function carries(pid: number, token: string): boolean {
  try {
    return readFileSync(`/proc/${pid}/environ`, "latin1")
      .split("\0")
      .includes(`${CLAUDE_SDK_LAUNCH_VARIABLE}=${token}`);
  } catch {
    // Gone, or not Orrery's to read.
    return false;
  }
}

/** The processes running now that carry this launch's token. Orrery's own is never one of them. */
export function claudeLaunchProcesses(token: string): number[] {
  try {
    return readdirSync("/proc")
      .filter((name) => /^\d+$/.test(name))
      .map(Number)
      .filter((pid) => pid !== process.pid && carries(pid, token));
  } catch {
    return [];
  }
}

/**
 * SIGKILL every process of this launch. A process can start another while the list is read, so it is
 * read again until one pass finds none, for a bounded number of passes.
 */
export function killClaudeLaunch(token: string): void {
  for (let pass = 0; pass < 10; pass++) {
    const found = claudeLaunchProcesses(token);
    if (found.length === 0) return;
    for (const pid of found)
      if (carries(pid, token))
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
  const place = here();
  const claude = startOf(launch.pid);
  const owner = startOf(process.pid);
  // Exited already: there is nothing to leave behind.
  if (!place || !claude || !owner) return () => undefined;
  const record: LaunchRecord = {
    version: 1,
    agentId: launch.agentId,
    ...place,
    claude: { pid: launch.pid, start: claude },
    owner: { pid: process.pid, start: owner },
  };
  try {
    mkdirSync(dir, { recursive: true, mode: 0o700 });
    writeFileSync(`${file}.new`, JSON.stringify(record), { mode: 0o600 });
    renameSync(`${file}.new`, file);
  } catch (error) {
    logger.warn("Orrery could not record this Claude Code; if Orrery crashes, it is not stopped at the next start", {
      agentId: launch.agentId,
      error: (error as NodeJS.ErrnoException).code ?? "unknown",
    });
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

function readRecord(path: string): LaunchRecord | undefined {
  try {
    const r = JSON.parse(readFileSync(path, "utf8")) as Partial<LaunchRecord> | null;
    return r?.version === 1 &&
      [r.agentId, r.boot, r.pidNamespace].every((field) => typeof field === "string") &&
      processId(r.claude) &&
      processId(r.owner)
      ? (r as LaunchRecord)
      : undefined;
  } catch {
    return undefined;
  }
}

/** Whether that very process is gone within `ms`. */
async function goneWithin(p: ProcessId, ms: number): Promise<boolean> {
  const end = Date.now() + ms;
  while (startOf(p.pid) === p.start) {
    if (Date.now() >= end) return false;
    await new Promise((r) => setTimeout(r, 25));
  }
  return true;
}

/**
 * Stop each Claude Code recorded in `dir` whose Orrery process is gone, and log what was stopped. A
 * launch of an Orrery process still running, or one recorded in another container, is left alone.
 * Never rejects.
 */
export async function stopLeftClaudeCode(dir: string, logger: Logger): Promise<{ stopped: number; left: number }> {
  const result = { stopped: 0, left: 0 };
  const place = readable() ? here() : undefined;
  if (!place) return result;
  let names: string[];
  try {
    names = readdirSync(dir).filter((name) => RECORD.test(name));
  } catch {
    // Nothing was ever recorded.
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
      if (!record || record.boot !== place.boot) return drop(path);
      // Pids mean something else in another container that shares this store.
      if (record.pidNamespace !== place.pidNamespace) return;
      if (startOf(record.owner.pid) === record.owner.start) return;
      const token = name.slice(0, -".json".length);
      const { claude, agentId } = record;
      const signal = (s: NodeJS.Signals) => {
        // Read right before the signal, so a reused pid is never signalled.
        if (startOf(claude.pid) !== claude.start || !carries(claude.pid, token)) return false;
        try {
          process.kill(claude.pid, s);
          return true;
        } catch {
          return false;
        }
      };
      if (!signal("SIGTERM")) {
        if (startOf(claude.pid) !== claude.start) return drop(path);
      } else if (!(await goneWithin(claude, LEFT_STOP_MS))) {
        signal("SIGKILL");
      }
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
