import { readFileSync } from "node:fs";

/** What `alive` asks of the OS, so a test can stand in for a platform or a reaped process. */
export interface ProcessProbe {
  platform: NodeJS.Platform;
  /** Throws when the process is gone (`kill(pid, 0)`). */
  signal(pid: number): void;
  /** Throws when `/proc/<pid>/stat` cannot be read. */
  readStat(pid: number): string;
}

const OS_PROBE: ProcessProbe = {
  platform: process.platform,
  signal: (pid) => process.kill(pid, 0),
  readStat: (pid) => readFileSync(`/proc/${pid}/stat`, "utf8"),
};

/**
 * Running, not a zombie waiting for a parent that does not reap (a container's init).
 *
 * Only Linux has procfs to tell a zombie from a live process. Elsewhere the signal probe is the whole
 * answer: a missing `/proc` there says nothing about the process.
 */
export function aliveWith(probe: ProcessProbe, pid: number): boolean {
  try {
    probe.signal(pid);
  } catch {
    return false;
  }
  if (probe.platform !== "linux") return true;
  try {
    const stat = probe.readStat(pid);
    return stat.slice(stat.lastIndexOf(")") + 2, stat.lastIndexOf(")") + 3) !== "Z";
  } catch (error) {
    // Reaped between the two checks: gone. Only a read that failed for another reason says nothing.
    return (error as NodeJS.ErrnoException).code !== "ENOENT";
  }
}

/** `aliveWith` the real OS. One parameter, so it can be passed straight to `every` or `filter`. */
export function alive(pid: number): boolean {
  return aliveWith(OS_PROBE, pid);
}
