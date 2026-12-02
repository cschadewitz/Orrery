/**
 * Makes ZIP archives for the tests of the memory benchmark's artifact reader
 * (tools/benchmarks/memory/artifact.js): the kind GitHub's `upload-artifact` makes, and the
 * ways an archive can differ from it. An archive made here is bytes in memory. None is of a
 * run, and none is written anywhere by this file.
 */
import { crc32, deflateRawSync } from "node:zlib";

/**
 * An archive of `entries`, as bytes. An entry is `{ name, bytes }`, and is written as
 * `upload-artifact` writes one: deflated, made on Unix as an ordinary file, as a stream (the
 * record in front of the data leaves the checksum and the sizes at zero, and a descriptor
 * with its signature follows the data). To make it something else:
 *
 *   method, flags, needed   the method (8 deflated, 0 stored), the flags (0x8 says a
 *                           descriptor follows), the version needed to read it
 *   mode, unix, host, dos   a Unix mode; `unix: false` for an entry made on DOS, or `host` for
 *                           the number of any system; `dos` for the DOS attributes
 *   crc, packed, size       what every record says of the data, where that is not so
 *   pad                     bytes put behind the data, inside the span the records give
 *   extra, disk             the extra fields of both records; the disk the directory says
 *                           the entry starts on
 *   local                   `{ name, method, flags, needed, crc, packed, size, extra }`:
 *                           what the record in front of the data says, where it is to differ
 *                           from the directory
 *   descriptor              `{ crc, packed, size, signature }` for a descriptor that differs
 *                           (`signature: false` leaves its signature out, a number is written in its place), `false` for none,
 *                           `true` for one where the flags say there is none
 *
 * `comment` is put after the last record.
 */
export function zipOf(entries, { comment = "" } = {}) {
  const locals = [];
  const directory = [];
  let at = 0;
  for (const entry of entries) {
    const {
      name,
      bytes,
      method = 8,
      mode = 0o100644,
      unix = true,
      flags = 0x8,
      needed = 20,
      dos = 0,
      disk = 0,
    } = entry;
    const host = entry.host ?? (unix ? 3 : 0);
    const extra = entry.extra ?? Buffer.alloc(0);
    const data = Buffer.concat([method === 8 ? deflateRawSync(bytes) : bytes, entry.pad ?? Buffer.alloc(0)]);
    const said = {
      crc: entry.crc ?? crc32(bytes),
      packed: entry.packed ?? data.length,
      size: entry.size ?? bytes.length,
    };
    const named = Buffer.from(name, "utf8");
    const streamed = (flags & 0x8) !== 0;
    // What the record in front of the data says: as the directory does, or zero as a stream.
    const front = {
      name: named,
      method,
      flags,
      needed,
      extra,
      crc: streamed ? 0 : said.crc,
      packed: streamed ? 0 : said.packed,
      size: streamed ? 0 : said.size,
      ...entry.local,
    };
    if (typeof front.name === "string") front.name = Buffer.from(front.name, "utf8");

    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(front.needed, 4);
    local.writeUInt16LE(front.flags, 6);
    local.writeUInt16LE(front.method, 8);
    local.writeUInt32LE(front.crc, 14);
    local.writeUInt32LE(front.packed, 18);
    local.writeUInt32LE(front.size, 22);
    local.writeUInt16LE(front.name.length, 26);
    local.writeUInt16LE(front.extra.length, 28);

    const behind = entry.descriptor ?? streamed;
    const described = { ...said, signature: true, ...(behind === true ? {} : behind) };
    const after = Buffer.alloc(behind ? (described.signature ? 16 : 12) : 0);
    if (behind) {
      let to = 0;
      if (described.signature)
        to = after.writeUInt32LE(described.signature === true ? 0x08074b50 : described.signature, to);
      to = after.writeUInt32LE(described.crc, to);
      to = after.writeUInt32LE(described.packed, to);
      after.writeUInt32LE(described.size, to);
    }

    const listed = Buffer.alloc(46);
    listed.writeUInt32LE(0x02014b50, 0);
    listed.writeUInt8(20, 4);
    listed.writeUInt8(host, 5);
    listed.writeUInt16LE(needed, 6);
    listed.writeUInt16LE(flags, 8);
    listed.writeUInt16LE(method, 10);
    listed.writeUInt32LE(said.crc, 16);
    listed.writeUInt32LE(said.packed, 20);
    listed.writeUInt32LE(said.size, 24);
    listed.writeUInt16LE(named.length, 28);
    listed.writeUInt16LE(extra.length, 30);
    listed.writeUInt16LE(disk, 34);
    listed.writeUInt32LE((((host === 3 ? mode : 0) << 16) | (dos & 0xff)) >>> 0, 38);
    listed.writeUInt32LE(at, 42);

    locals.push(local, front.name, front.extra, data, after);
    directory.push(listed, named, extra);
    at += local.length + front.name.length + front.extra.length + data.length + after.length;
  }
  const listing = Buffer.concat(directory);
  const noted = Buffer.from(comment, "utf8");
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(listing.length, 12);
  end.writeUInt32LE(at, 16);
  end.writeUInt16LE(noted.length, 20);
  return Buffer.concat([...locals, listing, end, noted]);
}

/** One extra field: its number and its data. */
export function extraField(id, data = Buffer.alloc(0)) {
  const head = Buffer.alloc(4);
  head.writeUInt16LE(id, 0);
  head.writeUInt16LE(data.length, 2);
  return Buffer.concat([head, data]);
}
