/** The power-cut test's write-log reader and the cut states it chooses (#947, tools/power-cut). */
import { closeSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, it } from "vitest";
import { applyEntries, chooseStates, FLUSH, FUA, LOG_MAGIC, MARK, readLog } from "../power-cut/write-log.mjs";

const dirs = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

/** A log in dm-log-writes' layout: superblock, then per entry a header sector and its data. */
function makeLog(entries, { counted = entries.length } = {}) {
  const sectors = [];
  const superblock = Buffer.alloc(512);
  superblock.writeBigUInt64LE(LOG_MAGIC, 0);
  superblock.writeBigUInt64LE(1n, 8);
  superblock.writeBigUInt64LE(BigInt(counted), 16);
  superblock.writeUInt32LE(512, 24);
  sectors.push(superblock);
  for (const entry of entries) {
    const header = Buffer.alloc(512);
    header.writeBigUInt64LE(BigInt(entry.sector ?? 0), 0);
    header.writeBigUInt64LE(BigInt(entry.fill === undefined ? 0 : (entry.count ?? 1)), 8);
    header.writeBigUInt64LE(entry.flags ?? 0n, 16);
    if (entry.mark) {
      header.writeBigUInt64LE(BigInt(entry.mark.length), 24);
      header.write(entry.mark, 32);
    }
    sectors.push(header);
    if (entry.fill !== undefined) sectors.push(Buffer.alloc(512 * (entry.count ?? 1), entry.fill));
  }
  const dir = mkdtempSync(join(tmpdir(), "power-cut-log-"));
  dirs.push(dir);
  const path = join(dir, "write.log");
  writeFileSync(path, Buffer.concat([...sectors, Buffer.alloc(4096)]));
  return path;
}

const LOG = [
  { sector: 0, fill: 1 }, // 0
  { sector: 1, fill: 2 }, // 1
  { flags: FLUSH }, // 2
  { mark: "workload-start", flags: MARK }, // 3
  { sector: 0, fill: 3 }, // 4
  { sector: 2, fill: 4, flags: FUA }, // 5
  { sector: 3, fill: 5 }, // 6
  { flags: FLUSH }, // 7
  { flags: FLUSH }, // 8: nothing written since 7
  { sector: 1, fill: 6 }, // 9
];

it("reads entries, marks and data offsets", () => {
  const { entries, sectorSize } = readLog(makeLog(LOG));
  expect(sectorSize).toBe(512);
  expect(entries).toHaveLength(LOG.length);
  expect(entries[3].mark).toBe("workload-start");
  expect(entries[5]).toMatchObject({ sector: 1024, sectors: 512 });
  expect(entries.filter((e) => e.data !== undefined).map((e) => e.index)).toEqual([0, 1, 4, 5, 6, 9]);
});

it("reads entries past a stale superblock count, and stops at a blank header", () => {
  expect(readLog(makeLog(LOG, { counted: 3 })).entries).toHaveLength(LOG.length);
});

it("refuses a file that is not a write log", () => {
  const dir = mkdtempSync(join(tmpdir(), "power-cut-log-"));
  dirs.push(dir);
  writeFileSync(join(dir, "x"), Buffer.alloc(1024));
  expect(() => readLog(join(dir, "x"))).toThrow(/not a write log/);
});

it("chooses each distinct flush point and the end, and cuts that keep every FUA write", () => {
  const { entries } = readLog(makeLog(LOG));
  const states = chooseStates(entries, { cuts: 50, seed: 7 });
  const points = states.filter((s) => !s.name.startsWith("cut")).map((s) => s.base);
  // Flush 8 has nothing new since flush 7, so the same disk is not verified twice.
  expect(points).toEqual([2, 7, 10]);
  const cuts = states.filter((s) => s.name.startsWith("cut"));
  expect(cuts).toHaveLength(50);
  for (const cut of cuts) {
    // The two windows with two or more writes: before the first flush, and between 2 and 7.
    expect([0, 2]).toContain(cut.base);
    const window = cut.base === 0 ? [0, 1] : [4, 5, 6];
    expect(cut.extra.every((i) => window.includes(i))).toBe(true);
    // A cut after the FUA write (5) keeps it.
    const cutAt = Number(/\.\.(\d+):/.exec(cut.name)[1]);
    if (cut.base === 2 && cutAt > 5) expect(cut.extra).toContain(5);
  }
  // Seeded: the same seed chooses the same cuts.
  expect(chooseStates(entries, { cuts: 50, seed: 7 })).toEqual(states);
  expect(states.map((s) => s.base)).toEqual([...states.map((s) => s.base)].sort((a, b) => a - b));
});

it("thins flush points beyond the cap but keeps those between the focus marks", () => {
  const many = [];
  for (let i = 0; i < 20; i++) many.push({ sector: i, fill: i }, { flags: FLUSH });
  many.splice(20, 0, { mark: "a", flags: MARK });
  many.splice(31, 0, { mark: "b", flags: MARK });
  const { entries } = readLog(makeLog(many));
  const states = chooseStates(entries, { cuts: 0, maxFlushPoints: 8, focus: ["a", "b"] });
  const a = entries.find((e) => e.mark === "a").index;
  const b = entries.find((e) => e.mark === "b").index;
  const focused = entries.filter((e) => e.flags & FLUSH && e.index > a && e.index < b).map((e) => e.index);
  expect(states.map((s) => s.base)).toEqual(expect.arrayContaining(focused));
  expect(states.length).toBeLessThanOrEqual(8 + 1);
});

it("always keeps the last point, even when the focus fills the cap", () => {
  const many = [{ mark: "a", flags: MARK }];
  for (let i = 0; i < 10; i++) many.push({ sector: i, fill: i }, { flags: FLUSH });
  many.push({ mark: "b", flags: MARK });
  for (let i = 10; i < 20; i++) many.push({ sector: i, fill: i }, { flags: FLUSH });
  const { entries } = readLog(makeLog(many));
  const last = entries.filter((e) => e.flags & FLUSH).at(-1).index;
  const states = chooseStates(entries, { cuts: 0, maxFlushPoints: 10, focus: ["a", "b"] });
  expect(states.map((s) => s.base)).toContain(last);
  expect(states.filter((s) => s.base > entries.find((e) => e.mark === "b").index)).toHaveLength(1);
});

it("cuts the windows that carry bulk data more often", () => {
  // Ten small windows of two one-sector writes, and one window of two 64-sector writes (an archive).
  const log = [];
  for (let i = 0; i < 10; i++) log.push({ sector: 2 * i, fill: 1 }, { sector: 2 * i + 1, fill: 1 }, { flags: FLUSH });
  log.push({ sector: 100, fill: 2, count: 64 }, { sector: 164, fill: 2, count: 64 }, { flags: FLUSH });
  const { entries } = readLog(makeLog(log));
  const cuts = chooseStates(entries, { cuts: 40, seed: 3 }).filter((s) => s.name.startsWith("cut"));
  // The bulk window opens at the tenth flush (index 29). Uniformly it would get 40 / 11 cuts,
  // about 4; by bytes, about half of them.
  expect(cuts.filter((s) => s.base === 29).length).toBeGreaterThanOrEqual(15);
});

it("applies entries to a disk image", () => {
  const path = makeLog(LOG);
  const { entries } = readLog(path);
  const disk = join(dirs[0], "disk.img");
  writeFileSync(disk, Buffer.alloc(4 * 512));
  const logFd = openSync(path, "r");
  const diskFd = openSync(disk, "r+");
  applyEntries(logFd, diskFd, [entries[0], entries[1], entries[4], entries[6]]);
  closeSync(logFd);
  closeSync(diskFd);
  const bytes = readFileSync(disk);
  expect([0, 1, 2, 3].map((s) => bytes[s * 512])).toEqual([3, 2, 0, 5]);
});

it("tears large non-FUA writes into a subset of 4 KiB blocks, and applies only those", () => {
  // One 32 KiB data write (8 blocks) and a FUA write of the same size, between two flushes.
  const path = makeLog([
    { flags: FLUSH },
    { sector: 0, fill: 7, count: 64 },
    { sector: 64, fill: 8, count: 64, flags: FUA },
    { flags: FLUSH },
  ]);
  const { entries } = readLog(path);
  const cuts = chooseStates(entries, { cuts: 200, seed: 11 }).filter((s) => s.name.startsWith("cut"));
  const torn = cuts.filter((s) => s.torn);
  expect(torn.length).toBeGreaterThan(20);
  for (const state of torn) {
    // Only the plain write tears; the FUA one is whole when kept.
    expect(Object.keys(state.torn)).toEqual(["1"]);
    expect(state.torn[1].every((b) => b >= 0 && b < 8)).toBe(true);
  }
  // Some torn states keep part of the write: neither none nor all of its blocks.
  expect(torn.some((s) => s.torn[1].length > 0 && s.torn[1].length < 8)).toBe(true);

  const disk = join(dirs.at(-1), "torn.img");
  writeFileSync(disk, Buffer.alloc(64 * 512));
  const logFd = openSync(path, "r");
  const diskFd = openSync(disk, "r+");
  applyEntries(logFd, diskFd, [entries[1]], { 1: [0, 5] });
  closeSync(logFd);
  closeSync(diskFd);
  const bytes = readFileSync(disk);
  expect(Array.from({ length: 8 }, (_, b) => bytes[b * 4096])).toEqual([7, 0, 0, 0, 0, 7, 0, 0]);
});

it("tears the largest write of the bulkiest windows while keeping the rest of the window", () => {
  const { entries } = readLog(
    makeLog([
      { flags: FLUSH },
      { sector: 0, fill: 1 }, // 1: small metadata
      { sector: 8, fill: 2, count: 64 }, // 2: 32 KiB of data
      { sector: 100, fill: 3 }, // 3: small metadata
      { flags: FLUSH },
    ]),
  );
  const torn = chooseStates(entries, { cuts: 0, bulkWindows: 1 }).filter((s) => s.name.startsWith("torn"));
  expect(torn).toHaveLength(2);
  for (const state of torn) {
    expect(state.extra).toEqual([1, 2, 3]);
    expect(Object.keys(state.torn)).toEqual(["2"]);
  }
  expect(torn.find((s) => s.name.endsWith("h")).torn[2]).toEqual([0, 1, 2, 3]);
});
