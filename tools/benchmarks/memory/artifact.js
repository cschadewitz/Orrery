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
 * It reads the archives GitHub's `upload-artifact` makes and is strict about the rest. The
 * whole archive is refused (it throws) where its directory cannot be read to the end: where
 * it is split over several files or needs the 64-bit format, where the directory is not where
 * the archive says or does not end where the archive's last record starts, or where a name
 * that was asked for is there twice. A file that was asked for is not there (null) where its
 * entry is anything but an ordinary file stored or deflated without a password, where it is
 * larger than the limit, where the record at the place the directory gives for it is of
 * another name or method than the directory says (two readers of such an archive would not
 * agree on whose bytes those are), or where its bytes do not inflate to the size and the
 * checksum the directory gives. So a file is the bytes the directory names, whole, or it is
 * not there.
 *
 * What it throws is a sentence of this file's own. The one thing of a caller's in any of them
 * is a name the caller asked for, and nothing of the archive is.
 */
import { crc32, inflateRawSync } from "node:zlib";

const END = 0x06054b50;
const ENTRY = 0x02014b50;
const LOCAL = 0x04034b50;
const END_BYTES = 22;
const ENTRY_BYTES = 46;
const LOCAL_BYTES = 30;
/** The kinds of file a Unix mode can name, and the one that is an ordinary file. */
const KIND = 0o170000;
const ORDINARY = 0o100000;

/**
 * The entries of the archive's directory: `{ name, flags, method, crc, packed, size, mode,
 * unix, at }` for each, in the directory's order. Throws where the archive is not one this
 * reads to the end.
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
  if (count === 0xffff || bytes === 0xffffffff || start === 0xffffffff)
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
    entries.push({
      // A name is compared byte for byte with the one asked for, and is never a path here.
      name: zip.toString("latin1", at + ENTRY_BYTES, at + ENTRY_BYTES + nameBytes),
      unix: zip.readUInt8(at + 5) === 3,
      flags: zip.readUInt16LE(at + 8),
      method: zip.readUInt16LE(at + 10),
      crc: zip.readUInt32LE(at + 16),
      packed: zip.readUInt32LE(at + 20),
      size: zip.readUInt32LE(at + 24),
      mode: zip.readUInt32LE(at + 38) >>> 16,
      at: zip.readUInt32LE(at + 42),
    });
    at = next;
  }
  if (at !== end) throw new Error("the archive's directory does not end where its last record starts");
  return { entries, start };
}

/** The bytes of `entry`, whole and as the directory describes them, or null. */
function bytesOf(zip, entry, { start, limit }) {
  const encrypted = (entry.flags & 0x1) !== 0;
  const ordinary = entry.unix ? (entry.mode & KIND) === ORDINARY : !entry.name.endsWith("/");
  if (encrypted || !ordinary || ![0, 8].includes(entry.method) || entry.size > limit) return null;
  if (entry.packed === 0xffffffff || entry.size === 0xffffffff || entry.at === 0xffffffff) return null;
  if (entry.at + LOCAL_BYTES > start || zip.readUInt32LE(entry.at) !== LOCAL) return null;
  const nameBytes = zip.readUInt16LE(entry.at + 26);
  const from = entry.at + LOCAL_BYTES + nameBytes + zip.readUInt16LE(entry.at + 28);
  if (from + entry.packed > start) return null;
  // The record at that place has to be this entry's own: the same name, method and password bit.
  if (zip.toString("latin1", entry.at + LOCAL_BYTES, entry.at + LOCAL_BYTES + nameBytes) !== entry.name) return null;
  if (zip.readUInt16LE(entry.at + 8) !== entry.method || (zip.readUInt16LE(entry.at + 6) & 0x1) !== 0) return null;
  const packed = zip.subarray(from, from + entry.packed);
  let bytes;
  try {
    // One byte past the size is the most that is inflated: more than the directory says is not the file.
    bytes = entry.method === 0 ? packed : inflateRawSync(packed, { maxOutputLength: entry.size + 1 });
  } catch {
    return null;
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
