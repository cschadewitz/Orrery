/**
 * CPU and memory on Windows and macOS (#1819), read through Node's own system calls: no process is
 * started and no native addon is needed. The worker calls `readOsCpu` and `readOsMemory`; the two
 * pure functions beneath them decide what a reading means and are what the tests drive.
 */
import { cpus, freemem, totalmem } from "node:os";
import { safe, SourceError } from "./parsers.js";

/** Cumulative counters over every logical CPU the call reports, in milliseconds. */
export interface CpuCounters {
  total: number;
  idle: number;
  logicalCores: number;
}
export interface OsMemory {
  totalBytes: number;
  availableBytes: number;
  /** `null` where the system call does not say: Windows reports available memory only. */
  freeBytes: number | null;
}
export interface OsCpuTimes {
  user: number;
  nice: number;
  sys: number;
  idle: number;
  irq: number;
}

/**
 * `irq` is left out on purpose: Windows counts interrupt time inside kernel time, so libuv's `sys`
 * already has it, and macOS always reports zero. Node answers a failed call with an empty list,
 * which is a failure here and never "no load".
 */
export function osCpuCounters(times: readonly OsCpuTimes[]): CpuCounters {
  if (times.length === 0) throw new SourceError("source-failed");
  let busy = 0,
    idle = 0;
  for (const t of times) {
    busy += safe(t.user) + safe(t.nice) + safe(t.sys);
    idle += safe(t.idle);
  }
  return { total: safe(busy + idle), idle: safe(idle), logicalCores: times.length };
}

/**
 * libuv answers zero for a failed call, so a zero total or available is a failure, not a reading.
 *
 * On macOS, libuv before 1.52 answers "available" with free pages alone. macOS keeps few pages
 * free by design, so that would report almost every Mac as short of memory: it is unsupported.
 */
export function osMemory(
  platform: string,
  libuv: string | undefined,
  read: { total: number; available: number; free: number },
): OsMemory {
  if (platform !== "win32" && platform !== "darwin") throw new SourceError("unsupported-source");
  if (platform === "darwin" && !countsReclaimable(libuv)) throw new SourceError("unsupported-source");
  const totalBytes = safe(read.total),
    availableBytes = safe(read.available);
  if (totalBytes === 0 || availableBytes === 0) throw new SourceError("source-failed");
  // Windows' "free" is the same available figure under another name, so it is not repeated as one.
  const freeBytes = platform === "win32" || read.free === 0 ? null : safe(read.free);
  if (availableBytes > totalBytes || (freeBytes !== null && freeBytes > totalBytes))
    throw new SourceError("invalid-source");
  return { totalBytes, availableBytes, freeBytes };
}
function countsReclaimable(libuv: string | undefined): boolean {
  const [major, minor] = (libuv ?? "").split(".").map(Number);
  return major !== undefined && minor !== undefined && (major > 1 || (major === 1 && minor >= 52));
}

export const readOsCpu = (): CpuCounters => osCpuCounters(cpus().map((cpu) => cpu.times));
export const readOsMemory = (): OsMemory =>
  osMemory(process.platform, process.versions.uv, {
    total: totalmem(),
    available: process.availableMemory(),
    free: freemem(),
  });
