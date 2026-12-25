/** #1819: CPU and memory on Windows and macOS, from what Node reports to what the collector publishes. */
import { describe, expect, it, vi } from "vitest";
import { HostResourceSnapshotSchema } from "@orrery/protocol";
import { HostResourceCollector, type HostResourceSources } from "../src/host-resources/index.js";
import { osCpuCounters, osMemory, type CpuCounters, type OsMemory } from "../src/host-resources/node-os.js";
import { SourceError } from "../src/host-resources/parsers.js";

const core = (user: number, sys: number, idle: number, irq = 0) => ({ user, nice: 0, sys, idle, irq });
const GiB = 1024 ** 3;

describe("what Node's system calls mean", () => {
  it("sums every core, and does not count Windows interrupt time twice", () => {
    expect(osCpuCounters([core(10, 20, 70, 15), core(30, 0, 70, 5)])).toEqual({
      total: 200,
      idle: 140,
      logicalCores: 2,
    });
    expect(osCpuCounters([{ user: 1, nice: 2, sys: 3, idle: 4, irq: 0 }])).toMatchObject({ total: 10, idle: 4 });
  });

  it("reports a failed CPU call as a failure, never as an idle machine", () => {
    expect(() => osCpuCounters([])).toThrow(expect.objectContaining({ reason: "source-failed" }));
    for (const bad of [-1, NaN, 0.5, 2 ** 60])
      expect(() => osCpuCounters([core(bad, 0, 0)])).toThrow(expect.objectContaining({ reason: "invalid-source" }));
  });

  it("says Windows does not report free memory, rather than repeating what is available", () => {
    expect(osMemory("win32", "1.50.0", { total: 16 * GiB, available: 6 * GiB, free: 6 * GiB })).toEqual({
      totalBytes: 16 * GiB,
      availableBytes: 6 * GiB,
      freeBytes: null,
    });
  });

  it("reads macOS memory only from a libuv that counts what macOS can reclaim", () => {
    const read = { total: 16 * GiB, available: 6 * GiB, free: GiB };
    for (const libuv of ["1.52.0", "1.52.1", "1.60.0", "2.0.0"])
      expect(osMemory("darwin", libuv, read)).toEqual({
        totalBytes: 16 * GiB,
        availableBytes: 6 * GiB,
        freeBytes: GiB,
      });
    // Before 1.52 "available" was the free pages alone: most Macs would read as short of memory.
    for (const libuv of ["1.51.0", "1.50.0", "", undefined])
      expect(() => osMemory("darwin", libuv, read)).toThrow(expect.objectContaining({ reason: "unsupported-source" }));
  });

  it("treats a zero, which is how a failed call answers, as unknown", () => {
    for (const read of [
      { total: 0, available: 1, free: 1 },
      { total: 1, available: 0, free: 0 },
    ])
      expect(() => osMemory("darwin", "1.52.0", read)).toThrow(expect.objectContaining({ reason: "source-failed" }));
    expect(osMemory("darwin", "1.52.0", { total: 4, available: 2, free: 0 }).freeBytes).toBeNull();
    expect(() => osMemory("win32", "1.52.0", { total: 1, available: 2, free: 2 })).toThrow(SourceError);
    expect(() => osMemory("linux", "1.52.0", { total: 4, available: 2, free: 1 })).toThrow(SourceError);
  });
});

function harness(platform = "win32") {
  let mono = 0,
    wall = Date.parse("2026-12-25T06:00:00.000Z");
  const os = {
    cpu: vi.fn<() => Promise<CpuCounters>>(async () => ({ total: 1000, idle: 500, logicalCores: 8 })),
    memory: vi.fn<() => Promise<OsMemory>>(async () => ({
      totalBytes: 16 * GiB,
      availableBytes: 8 * GiB,
      freeBytes: null,
    })),
  };
  const unread = () => {
    throw new Error("a Linux source was read");
  };
  const sources: HostResourceSources = {
    platform,
    read: vi.fn(unread),
    pageSize: vi.fn(unread),
    cgroup: vi.fn(unread),
    storage: async () => ({ totalBytes: 100, availableBytes: 50, device: "1", backing: "unknown" }),
    os,
  };
  const collector = new HostResourceCollector({
    daemonInstanceId: "10000000-0000-4000-8000-000000000001",
    sources,
    storagePaths: { store: "s", workspace: "w", temp: "t" },
    clock: { monotonic: () => mono, wall: () => wall },
  });
  return {
    collector,
    os,
    sources,
    advance: (ms: number, wallMs = ms) => {
      mono += ms;
      wall += wallMs;
    },
  };
}

describe("the collector on Windows and macOS", () => {
  it.each(["win32", "darwin"])("measures %s CPU over an interval, and memory at once", async (platform) => {
    const h = harness(platform);
    const first = await h.collector.snapshot();
    expect(HostResourceSnapshotSchema.safeParse(first).success).toBe(true);
    expect(first.capabilities).toEqual(["cpu", "memory", "storage"]);
    expect(first.cpu).toEqual({ status: "unavailable", source: "node-os-cpus", reason: "warming-up" });
    expect(first.memory).toMatchObject({
      status: "available",
      source: "node-os-memory",
      precision: "estimate",
      value: { availableBytes: 8 * GiB, freeBytes: null },
    });
    h.advance(5000);
    h.os.cpu.mockResolvedValue({ total: 2000, idle: 750, logicalCores: 8 });
    const second = await h.collector.snapshot();
    expect(second.cpu).toMatchObject({
      status: "available",
      source: "node-os-cpus",
      value: { utilizationRatio: 0.75, intervalMs: 5000, logicalCores: 8 },
    });
    // What these platforms do not measure stays unsupported, and nothing under /proc is read.
    for (const metric of [second.bootId, second.swap, second.swapActivity, second.cpuLimit, second.memoryLimit])
      expect(metric).toMatchObject({ status: "unsupported", reason: "unsupported-platform" });
    expect(h.sources.read).not.toHaveBeenCalled();
    expect(h.sources.cgroup).not.toHaveBeenCalled();
  });

  it("warns of CPU and memory pressure as on Linux", async () => {
    const h = harness();
    await h.collector.snapshot();
    h.advance(5000);
    h.os.cpu.mockResolvedValue({ total: 2000, idle: 510, logicalCores: 8 });
    h.os.memory.mockResolvedValue({ totalBytes: 16 * GiB, availableBytes: GiB, freeBytes: null });
    expect((await h.collector.snapshot()).warnings.map((w) => w.code)).toEqual([
      "cpu-pressure",
      "memory-pressure",
      "partial-data",
    ]);
  });

  it("starts a new interval after counters go backwards, the core count changes or the clock jumps", async () => {
    const h = harness();
    await h.collector.snapshot();
    h.advance(5000);
    h.os.cpu.mockResolvedValue({ total: 100, idle: 50, logicalCores: 8 });
    expect((await h.collector.snapshot()).cpu).toMatchObject({ reason: "counter-reset" });
    h.advance(5000);
    h.os.cpu.mockResolvedValue({ total: 200, idle: 100, logicalCores: 4 });
    expect((await h.collector.snapshot()).cpu).toMatchObject({ reason: "counter-reset" });
    h.advance(5000, 60_000);
    h.os.cpu.mockResolvedValue({ total: 300, idle: 150, logicalCores: 4 });
    expect((await h.collector.snapshot()).cpu).toMatchObject({ reason: "clock-discontinuity" });
  });

  it("keeps the last reading as stale when a later one fails, and fails each on its own", async () => {
    const h = harness();
    await h.collector.snapshot();
    h.advance(5000);
    h.os.cpu.mockResolvedValue({ total: 2000, idle: 1000, logicalCores: 8 });
    h.os.memory.mockRejectedValue(new SourceError("source-failed"));
    const s = await h.collector.snapshot();
    expect(s.cpu.status).toBe("available");
    expect(s.memory).toMatchObject({ status: "stale", reason: "source-failed", ageMs: 5000 });
  });

  it("does not read these sources on Linux or on a platform nobody checked", async () => {
    const h = harness("freebsd");
    const s = await h.collector.snapshot();
    expect(s.capabilities).toEqual(["storage"]);
    expect(s.cpu).toMatchObject({ status: "unsupported", source: "linux-proc-stat" });
    expect(h.os.cpu).not.toHaveBeenCalled();
    expect(h.os.memory).not.toHaveBeenCalled();
  });
});
