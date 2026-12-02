/**
 * Reads the files of a job's evidence out of a run's artifact (#1392, step 5: "The job's
 * evidence" in docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 * An artifact is data. It is a ZIP archive some run uploaded, and what reads it here takes
 * nothing from it but the bytes of files it asks for by name: no entry is written to a disk,
 * no name in the archive is used as a path, nothing in it is run. `filesOf` is given the
 * archive's bytes and the names it wants, and returns the bytes of each, or null for one that
 * is not there as an ordinary file of at most `limit` bytes.
 *
 * **What it reads.** A ZIP archive says everything about a file twice or three times: in its
 * directory, in the record in front of the file's data, and, where the archive was written as
 * a stream, in a descriptor behind the data. Readers differ in which of these they go by, so
 * an archive in which they differ is two archives. This reads an entry only where all of them
 * say the same, in one of two forms:
 *
 *   as a stream   (flag bit 3, the form GitHub's `upload-artifact` makes) the record in front
 *                 of the data leaves the checksum and both sizes at zero, and a descriptor
 *                 with its signature follows the data and gives the three as the directory
 *                 does
 *   in place      (the form the `zip` program makes of a file) the record in front of the
 *                 data gives the checksum and both sizes as the directory does, and no
 *                 descriptor follows
 *
 * In both, the record's name, method, flags and the version it says is needed are the
 * directory's. The data is the whole of the span the directory gives for it: a stored file's
 * span is its size, and a deflated file's stream ends exactly where the span does, inflates to
 * exactly the size the directory gives and has its checksum. Nothing is inflated past one byte
 * more than that size.
 *
 * **What is not there** (null), by what the entry says of itself: anything but an ordinary
 * file, a password, a method other than stored or deflated, a flag this does not know, a
 * version needed above 2.0, the 64-bit format (a size of all ones, or the field of it among
 * the entry's extra fields), extra fields that cannot be read to their end, or a size above
 * the limit. An ordinary file is one made on Unix whose mode says it is a regular file, or
 * one made on a system that keeps DOS attributes (`DOS_HOSTS`); in both, the DOS attributes
 * say neither directory nor volume label, and the name does not end in a slash. An entry made
 * on any other system is not there: this does not know what its attributes say.
 *
 * **What is refused whole** (it throws): an archive whose directory cannot be read to the
 * end. It does not end with the directory's record (so nothing follows that record, and a
 * comment is refused), it is split over several files or has an entry that starts on another
 * one, it needs the 64-bit format, the directory is not where the last record says or does
 * not end where that record starts, something in it is no entry, or a name that was asked for
 * is there twice.
 *
 * So a file is the bytes every record of the archive names for it, whole, or it is not there.
 *
 * What it throws is a sentence of this file's own. The one thing of a caller's in any of them
 * is a name the caller asked for, and nothing of the archive is.
 */
import { crc32, inflateRawSync } from "node:zlib";

const END = 0x06054b50;
const ENTRY = 0x02014b50;
const LOCAL = 0x04034b50;
const DESCRIPTOR = 0x08074b50;
const END_BYTES = 22;
const ENTRY_BYTES = 46;
const LOCAL_BYTES = 30;
const DESCRIPTOR_BYTES = 16;
/** The kinds of file a Unix mode can name, and the one that is an ordinary file. */
const KIND = 0o170000;
const ORDINARY = 0o100000;
/** The system an entry says it was made on: Unix, and those whose attributes are DOS's. */
const UNIX_HOST = 3;
export const DOS_HOSTS = [0, 10, 14];
/** The DOS attributes that say an entry is no file: a volume label, a directory. */
const DOS_NO_FILE = 0x08 | 0x10;
/** The flags an entry may have: how hard it was deflated (1, 2), a descriptor (3), a UTF-8 name (11). */
const STREAMED = 0x0008;
const FLAGS = 0x0002 | 0x0004 | STREAMED | 0x0800;
/** The methods read: stored, deflated. */
const STORED = 0;
const DEFLATED = 8;
/** The highest version an entry may say is needed to read it: 2.0, which has no 64-bit format. */
const NEEDED = 20;
/** The extra field of the 64-bit format. */
const ZIP64 = 0x0001;
const ALL_ONES = 0xffffffff;

/** Whether `extra` is a run of fields to its end, none of them the 64-bit format's. */
function plainExtra(extra) {
  let at = 0;
  while (at < extra.length) {
    if (at + 4 > extra.length) return false;
    if (extra.readUInt16LE(at) === ZIP64) return false;
    at += 4 + extra.readUInt16LE(at + 2);
  }
  return at === extra.length;
}

/**
 * The entries of the archive's directory, in the directory's order, each as what the
 * directory says of it. Throws where the archive is not one this reads to the end.
 */
function directory(zip) {
  // The last record is the archive's end: this reads no archive with a comment after it.
  const end = zip.length - END_BYTES;
  if (end < 0 || zip.readUInt32LE(end) !== END || zip.readUInt16LE(end + 20) !== 0)
    throw new Error("the archive does not end with the record of its directory");
  const [disk, firstDisk, here, count, bytes, start] = [
    zip.readUInt16LE(end + 4),
    zip.readUInt16LE(end + 6),
    zip.readUInt16LE(end + 8),
    zip.readUInt16LE(end + 10),
    zip.readUInt32LE(end + 12),
    zip.readUInt32LE(end + 16),
  ];
  if (disk !== 0 || firstDisk !== 0 || here !== count) throw new Error("the archive is split over several files");
  if (count === 0xffff || bytes === ALL_ONES || start === ALL_ONES)
    throw new Error("the archive is in the 64-bit format");
  if (start + bytes !== end) throw new Error("the archive's directory is not where its last record says");
  const entries = [];
  let at = start;
  for (let i = 0; i < count; i++) {
    if (at + ENTRY_BYTES > end || zip.readUInt32LE(at) !== ENTRY)
      throw new Error("the archive's directory holds something that is not an entry");
    const [nameBytes, extraBytes, commentBytes] = [
      zip.readUInt16LE(at + 28),
      zip.readUInt16LE(at + 30),
      zip.readUInt16LE(at + 32),
    ];
    const next = at + ENTRY_BYTES + nameBytes + extraBytes + commentBytes;
    if (next > end) throw new Error("the archive's directory runs past its end");
    // An entry that starts in another file of a split archive is not in these bytes.
    if (zip.readUInt16LE(at + 34) !== 0) throw new Error("the archive is split over several files");
    const attributes = zip.readUInt32LE(at + 38);
    entries.push({
      // A name is compared byte for byte with the one asked for, and is never a path here.
      name: zip.toString("latin1", at + ENTRY_BYTES, at + ENTRY_BYTES + nameBytes),
      host: zip.readUInt8(at + 5),
      needed: zip.readUInt16LE(at + 6),
      flags: zip.readUInt16LE(at + 8),
      method: zip.readUInt16LE(at + 10),
      crc: zip.readUInt32LE(at + 16),
      packed: zip.readUInt32LE(at + 20),
      size: zip.readUInt32LE(at + 24),
      extra: zip.subarray(at + ENTRY_BYTES + nameBytes, at + ENTRY_BYTES + nameBytes + extraBytes),
      dos: attributes & 0xff,
      mode: attributes >>> 16,
      at: zip.readUInt32LE(at + 42),
    });
    at = next;
  }
  if (at !== end) throw new Error("the archive's directory does not end where its last record starts");
  return { entries, start };
}

/** Whether the directory's `entry` says it is an ordinary file this reads, of at most `limit` bytes. */
function readable(entry, limit) {
  if (entry.name.endsWith("/") || (entry.dos & DOS_NO_FILE) !== 0) return false;
  if (entry.host === UNIX_HOST ? (entry.mode & KIND) !== ORDINARY : !DOS_HOSTS.includes(entry.host)) return false;
  if ((entry.flags & ~FLAGS) !== 0 || ![STORED, DEFLATED].includes(entry.method) || entry.needed > NEEDED) return false;
  if (entry.packed === ALL_ONES || entry.size === ALL_ONES || entry.at === ALL_ONES) return false;
  return plainExtra(entry.extra) && entry.size <= limit;
}

/** The bytes of `entry`, whole and as every record of the archive describes them, or null. */
function bytesOf(zip, entry, { start, limit }) {
  if (!readable(entry, limit)) return null;
  // The record in front of the data: it is this entry's own, and says what the directory says.
  if (entry.at + LOCAL_BYTES > start || zip.readUInt32LE(entry.at) !== LOCAL) return null;
  const nameBytes = zip.readUInt16LE(entry.at + 26);
  const named = entry.at + LOCAL_BYTES + nameBytes;
  const from = named + zip.readUInt16LE(entry.at + 28);
  const to = from + entry.packed;
  if (to > start) return null;
  if (zip.toString("latin1", entry.at + LOCAL_BYTES, named) !== entry.name) return null;
  if (!plainExtra(zip.subarray(named, from))) return null;
  const said = (at) => [zip.readUInt32LE(at), zip.readUInt32LE(at + 4), zip.readUInt32LE(at + 8)];
  const same = (three, crc, packed, size) => three[0] === crc && three[1] === packed && three[2] === size;
  if (
    zip.readUInt16LE(entry.at + 4) !== entry.needed ||
    zip.readUInt16LE(entry.at + 6) !== entry.flags ||
    zip.readUInt16LE(entry.at + 8) !== entry.method
  )
    return null;
  if ((entry.flags & STREAMED) !== 0) {
    // Written as a stream: nothing in front of the data, and a descriptor behind it.
    if (!same(said(entry.at + 14), 0, 0, 0)) return null;
    if (to + DESCRIPTOR_BYTES > start || zip.readUInt32LE(to) !== DESCRIPTOR) return null;
    if (!same(said(to + 4), entry.crc, entry.packed, entry.size)) return null;
  } else if (!same(said(entry.at + 14), entry.crc, entry.packed, entry.size)) return null;

  const packed = zip.subarray(from, to);
  let bytes;
  if (entry.method === STORED) {
    if (entry.packed !== entry.size) return null;
    bytes = packed;
  } else {
    let inflated;
    try {
      // One byte past the size is the most that is inflated: more than the directory says is
      // not the file. `info` gives the engine, which says how much of the span the stream took.
      inflated = inflateRawSync(packed, { maxOutputLength: entry.size + 1, info: true });
    } catch {
      return null;
    }
    // A stream that ends before the span does leaves bytes of the span that are no one's.
    if (inflated.engine.bytesWritten !== entry.packed) return null;
    bytes = inflated.buffer;
  }
  return bytes.length === entry.size && crc32(bytes) === entry.crc ? Buffer.from(bytes) : null;
}

/**
 * The files named `names` in the archive `zip` (its bytes): `{ <name>: bytes or null }`. A
 * name is the whole of an entry's name, as it is written in the archive. Throws where the
 * archive cannot be read, or holds one of the names twice.
 */
export function filesOf(zip, names, { limit }) {
  if (!Buffer.isBuffer(zip)) throw new Error("an archive is given as its bytes");
  if (!Number.isInteger(limit) || limit < 0) throw new Error("a limit is a whole number of bytes");
  const { entries, start } = directory(zip);
  const files = {};
  for (const name of names) {
    const found = entries.filter((entry) => entry.name === Buffer.from(name, "utf8").toString("latin1"));
    if (found.length > 1) throw new Error(`the archive holds ${JSON.stringify(name)} more than once`);
    files[name] = found.length === 1 ? bytesOf(zip, found[0], { start, limit }) : null;
  }
  return files;
}
