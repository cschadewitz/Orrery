/**
 * Makes ZIP archives for the tests of the memory benchmark's artifact reader
 * (tools/benchmarks/memory/artifact.js): the kind GitHub's `upload-artifact` makes, and the
 * ways an archive can differ from it.
 */
import { crc32, deflateRawSync } from "node:zlib";

/**
 * An archive of `entries`, as bytes. An entry is `{ name, bytes }` and, to make it something
 * else than `upload-artifact` would: `method` (8 deflated, 0 stored), `mode` (a Unix mode),
 * `unix` (false for an entry made on another system), `flags`, and `size`, `crc` or `packed`
 * to have the directory say something that is not so. `comment` is put after the last record.
 */
export function zipOf(entries, { comment = "" } = {}) {
  const locals = [];
  const directory = [];
  let at = 0;
  for (const entry of entries) {
    const { name, bytes, method = 8, mode = 0o100644, unix = true, flags = 0x8 } = entry;
    const data = method === 8 ? deflateRawSync(bytes) : bytes;
    const said = {
      crc: entry.crc ?? crc32(bytes),
      packed: entry.packed ?? data.length,
      size: entry.size ?? bytes.length,
    };
    const named = Buffer.from(name, "utf8");
    const streamed = (flags & 0x8) !== 0;

    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(flags, 6);
    local.writeUInt16LE(method, 8);
    // An archive written as a stream has the checksum and the sizes after the data.
    local.writeUInt32LE(streamed ? 0 : said.crc, 14);
    local.writeUInt32LE(streamed ? 0 : said.packed, 18);
    local.writeUInt32LE(streamed ? 0 : said.size, 22);
    local.writeUInt16LE(named.length, 26);
    const after = Buffer.alloc(streamed ? 16 : 0);
    if (streamed) {
      after.writeUInt32LE(0x08074b50, 0);
      after.writeUInt32LE(said.crc, 4);
      after.writeUInt32LE(said.packed, 8);
      after.writeUInt32LE(said.size, 12);
    }

    const listed = Buffer.alloc(46);
    listed.writeUInt32LE(0x02014b50, 0);
    listed.writeUInt8(20, 4);
    listed.writeUInt8(unix ? 3 : 0, 5);
    listed.writeUInt16LE(20, 6);
    listed.writeUInt16LE(flags, 8);
    listed.writeUInt16LE(method, 10);
    listed.writeUInt32LE(said.crc, 16);
    listed.writeUInt32LE(said.packed, 20);
    listed.writeUInt32LE(said.size, 24);
    listed.writeUInt16LE(named.length, 28);
    listed.writeUInt32LE(unix ? (mode << 16) >>> 0 : 0, 38);
    listed.writeUInt32LE(at, 42);

    locals.push(local, named, data, after);
    directory.push(listed, named);
    at += local.length + named.length + data.length + after.length;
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
