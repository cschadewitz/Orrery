/**
 * Read a dm-log-writes log (the format of Linux's dm-log-writes target, and of QEMU's
 * blklogwrites driver), choose the disk states a power cut can leave, and write them out (#947).
 *
 * The log holds every write the guest issued, in completion order, with its data, and every
 * flush. A power cut can leave:
 * - every write that completed before a flush, and nothing after it: a "flush point";
 * - every write before a flush, every write after it that was forced to the medium (FUA), and
 *   any subset of the other writes that completed after it, up to the moment of the cut, in any
 *   order: a "cut". Writes not covered by a flush may reach the medium in any order, or not at all.
 * fstests replays the same states for its filesystem crash tests (src/log-writes/replay-log.c).
 */
import { closeSync, fstatSync, openSync, readSync, writeSync } from "node:fs";

export const LOG_MAGIC = 0x6a736677736872n;
export const FLUSH = 1n << 0n;
export const FUA = 1n << 1n;
export const DISCARD = 1n << 2n;
export const MARK = 1n << 3n;
export const METADATA = 1n << 4n;

/**
 * Parse the log's index: `{ sectorSize, entries }`, each entry `{ index, sector, sectors, flags,
 * data (file offset of its data), mark? }`. Offsets and sizes are in bytes. Entries past the
 * superblock's count are read too while their headers are plausible, since the count is only
 * brought up to date at flushes.
 */
export function readLog(path) {
  const fd = openSync(path, "r");
  try {
    const size = fstatSync(fd).size;
    const read = (position, length) => {
      const buffer = Buffer.alloc(length);
      const got = readSync(fd, buffer, 0, length, position);
      return got === length ? buffer : undefined;
    };
    const superblock = read(0, 28);
    if (!superblock || superblock.readBigUInt64LE(0) !== LOG_MAGIC) throw new Error(`${path} is not a write log`);
    const version = superblock.readBigUInt64LE(8);
    if (version !== 1n) throw new Error(`write log version ${version} is not supported`);
    const counted = Number(superblock.readBigUInt64LE(16));
    const sectorSize = superblock.readUInt32LE(24);
    if (![512, 4096].includes(sectorSize)) throw new Error(`write log sector size ${sectorSize}`);
    const entries = [];
    let position = sectorSize;
    for (let index = 0; position + sectorSize <= size; index++) {
      const header = read(position, sectorSize);
      const sector = header.readBigUInt64LE(0);
      const sectors = header.readBigUInt64LE(8);
      const flags = header.readBigUInt64LE(16);
      const dataLength = header.readBigUInt64LE(24);
      const blank = sector === 0n && sectors === 0n && flags === 0n && dataLength === 0n;
      if (index >= counted && (blank || flags & ~0x1fn)) break;
      if (flags & ~0x1fn) throw new Error(`write log entry ${index} has unknown flags ${flags}`);
      const entry = { index, sector: Number(sector) * sectorSize, sectors: Number(sectors) * sectorSize, flags };
      position += sectorSize;
      if (flags & MARK) entry.mark = header.toString("utf8", 32, 32 + Number(dataLength)).replace(/\0.*$/s, "");
      else if (dataLength > 0n) position += Math.ceil(Number(dataLength) / sectorSize) * sectorSize;
      if (!(flags & DISCARD) && entry.sectors > 0) {
        entry.data = position;
        position += entry.sectors;
        if (position > size) {
          if (index < counted) throw new Error(`write log entry ${index} runs past the end of the log`);
          break;
        }
      }
      entries.push(entry);
    }
    if (entries.length < counted)
      throw new Error(`write log holds ${entries.length} entries, its superblock ${counted}`);
    return { sectorSize, counted, entries };
  } finally {
    closeSync(fd);
  }
}

const writes = (entry) => entry.data !== undefined;
/** The unit a drive may persist on its own: a write larger than one can be torn between them. */
const BLOCK = 4096;
const tearable = (entry) => writes(entry) && !(entry.flags & FUA) && entry.sectors > BLOCK;

/** A small seeded PRNG (mulberry32), so a run's cuts can be chosen again from its seed. */
export function random(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * The states to verify, in replay order (by `base`). Each is `{ name, base, extra }`: every write
 * with index < `base` applied in order, then the writes listed in `extra`, in order.
 *
 * - One flush point per flush that has writes since the previous one (identical disks are
 *   verified once), plus the end of the log. More than `maxFlushPoints` are thinned evenly,
 *   always keeping those between the marks `focus` names (when given) and the last point.
 * - `cuts` random cuts: a flush window with at least two writes, a cut point inside it, and each
 *   write in the window kept with probability one half (FUA writes always kept). A kept write
 *   larger than one 4 KiB block that is not FUA is torn half the time: only a random subset of
 *   its blocks reaches the disk, as a drive's volatile cache may leave it (listed in `torn`, by
 *   entry index, as the kept block numbers). Every other
 *   cut picks its window by the bytes written in it rather than uniformly, so the few windows
 *   that carry a file's bulk data (the carryover's archive) are cut more than once.
 * - For the `bulkWindows` windows with the most data: every write kept but the largest, which is
 *   torn (its first half of blocks, and a random half): a file whose metadata is durable while
 *   its data is not all there.
 */
export function chooseStates(entries, { cuts = 64, seed = 1, maxFlushPoints = 400, focus, bulkWindows = 2 } = {}) {
  const flushes = entries.filter((e) => e.flags & FLUSH).map((e) => e.index);
  const inFocus = (() => {
    if (!focus) return () => true;
    const start = entries.find((e) => e.mark === focus[0])?.index;
    const end = entries.find((e) => e.mark === focus[1])?.index;
    if (start === undefined || end === undefined) return () => true;
    return (index) => index >= start && index <= end;
  })();
  const points = [];
  let last = -1;
  for (const f of [...flushes, entries.length]) {
    if (points.length && !entries.slice(last, f).some(writes)) continue;
    points.push(f);
    last = f;
  }
  let kept = points;
  if (points.length > maxFlushPoints) {
    const focused = points.filter(inFocus);
    const rest = points.filter((p) => !inFocus(p));
    const room = Math.max(0, maxFlushPoints - focused.length);
    const thin = (list, n) =>
      n >= list.length ? list : Array.from({ length: n }, (_, i) => list[Math.floor((i * list.length) / n)]);
    // The last point (the whole log) is always kept: thinning outside the focus must not drop the final state.
    const final = points[points.length - 1];
    kept = [...new Set([...thin(focused, maxFlushPoints), ...thin(rest, room), final])].sort((a, b) => a - b);
  }
  const states = kept.map((base) => ({
    name: base === entries.length ? "end" : `flush@${base}`,
    base,
    extra: [],
  }));
  // Windows between consecutive flushes, with the writes that may be lost.
  const windows = [];
  const bounds = [0, ...flushes, entries.length];
  for (let i = 0; i + 1 < bounds.length; i++) {
    const from = i === 0 ? 0 : bounds[i];
    const to = bounds[i + 1];
    const open = entries.slice(from, to).filter(writes);
    if ((open.length >= 2 || open.some(tearable)) && inFocus(from))
      windows.push({ from, to, open, bytes: open.reduce((n, e) => n + e.sectors, 0) });
  }
  const totalBytes = windows.reduce((n, w) => n + w.bytes, 0);
  const byBytes = (r) => {
    let left = r * totalBytes;
    for (const w of windows) if ((left -= w.bytes) < 0) return w;
    return windows[windows.length - 1];
  };
  const next = random(seed);
  for (let i = 0; i < cuts && windows.length; i++) {
    const window = i % 2 && totalBytes > 0 ? byBytes(next()) : windows[Math.floor(next() * windows.length)];
    // Cut after at least the second write, or after any write when the window has one to tear.
    const first = window.open.some(tearable) ? 0 : 1;
    const cut = window.open[first + Math.floor(next() * (window.open.length - first))].index + 1;
    const extra = window.open.filter((e) => e.index < cut && (e.flags & FUA || next() < 0.5)).map((e) => e.index);
    const torn = {};
    for (const index of extra) {
      const entry = entries[index];
      if (!tearable(entry) || next() >= 0.5) continue;
      const blocks = Math.ceil(entry.sectors / BLOCK);
      torn[index] = Array.from({ length: blocks }, (_, b) => b).filter(() => next() < 0.5);
    }
    const tornCount = Object.keys(torn).length;
    states.push({
      name: `cut@${window.from}..${cut}:${extra.length}${tornCount ? `t${tornCount}` : ""}`,
      base: window.from,
      extra,
      ...(tornCount ? { torn } : {}),
    });
  }
  // The torn-file case on purpose: in the windows that carry the most data, every write kept
  // except the largest one, of which only some blocks arrived (the file's metadata durable, its
  // data not all there). Random cuts rarely keep every small write of such a window at once.
  const bulky = [...windows].sort((a, b) => b.bytes - a.bytes).slice(0, bulkWindows);
  for (const window of bulky) {
    const largest = window.open.filter(tearable).sort((a, b) => b.sectors - a.sectors)[0];
    if (!largest) continue;
    const blocks = Math.ceil(largest.sectors / BLOCK);
    const variants = [
      Array.from({ length: Math.floor(blocks / 2) }, (_, b) => b), // its first half
      Array.from({ length: blocks }, (_, b) => b).filter(() => next() < 0.5), // a random half
    ];
    for (const [v, kept] of variants.entries())
      states.push({
        name: `torn@${window.from}..${window.to}:${largest.index}${v ? "r" : "h"}`,
        base: window.from,
        extra: window.open.map((e) => e.index),
        torn: { [largest.index]: kept },
      });
  }
  return states.sort((a, b) => a.base - b.base || a.extra.length - b.extra.length);
}

/**
 * Apply log entries to an open disk image file descriptor. `torn` (entry index -> kept 4 KiB
 * block numbers) applies only those blocks of a torn write.
 */
export function applyEntries(logFd, diskFd, entries, torn = {}) {
  for (const entry of entries) {
    if (!writes(entry)) continue;
    const buffer = Buffer.alloc(entry.sectors);
    if (readSync(logFd, buffer, 0, entry.sectors, entry.data) !== entry.sectors)
      throw new Error(`short read of entry ${entry.index}`);
    const kept = torn[entry.index];
    const pieces = kept
      ? kept.map((b) => [b * BLOCK, Math.min(BLOCK, entry.sectors - b * BLOCK)])
      : [[0, entry.sectors]];
    for (const [offset, length] of pieces)
      if (writeSync(diskFd, buffer, offset, length, entry.sector + offset) !== length)
        throw new Error(`short write of entry ${entry.index}`);
  }
}
