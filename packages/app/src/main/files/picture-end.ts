/**
 * Whether a picture stops before its own end (#2545), as one does that is still being written.
 *
 * Chromium draws what there is of a PNG, a JPEG or a GIF and calls it loaded, so `decode()` in the
 * page does not tell. These formats say where they end, and AVIF how long its parts are: the parts
 * are followed one after the other, and nothing is decoded. That says a file was cut off. It does
 * not say that what is in it is sound: that is the decoder's to find out, which also refuses a WebP
 * or an SVG that was cut. For any other type the answer is no.
 */
import type { FileTransfer } from "./transfer.js";

type Walk = (bytes: Buffer) => boolean;

/** Chunks of a length, a type and a checksum, up to `IEND`. */
const png: Walk = (bytes) => {
  for (let at = 8; at + 12 <= bytes.length;) {
    const end = at + 12 + bytes.readUInt32BE(at);
    if (bytes.toString("latin1", at + 4, at + 8) === "IEND") return end <= bytes.length;
    at = end;
  }
  return false;
};

/** Segments with a length, and after a scan's the coded data, up to the end marker. */
const jpeg: Walk = (bytes) => {
  let at = 2;
  while (at + 1 < bytes.length) {
    // Coded data, or bytes that fill up to the next marker: 0xff before 0x00 is a byte of the data.
    if (bytes[at] !== 0xff) at = bytes.indexOf(0xff, at);
    if (at < 0) return false;
    const marker = bytes[at + 1];
    if (marker === undefined) return false;
    if (marker === 0xd9) return true;
    if (marker === 0xff) at += 1;
    else if (marker === 0x00 || marker === 0x01 || (marker >= 0xd0 && marker <= 0xd8)) at += 2;
    else {
      if (at + 4 > bytes.length) return false;
      at += 2 + bytes.readUInt16BE(at + 2);
    }
  }
  return false;
};

/** Blocks of sub-blocks, each with its length, up to the trailer. */
const gif: Walk = (bytes) => {
  const table = (flags: number | undefined) => (flags !== undefined && flags & 0x80 ? 3 * 2 ** ((flags & 7) + 1) : 0);
  let at = 13 + table(bytes[10]);
  while (at < bytes.length) {
    const block = bytes[at];
    if (block === 0x3b) return true;
    if (block === 0x21) at += 2;
    else if (block === 0x2c) at += 11 + table(bytes[at + 9]);
    // Not a block: whatever it is, it was not cut off here.
    else return true;
    while (at < bytes.length && bytes[at] !== 0) at += 1 + bytes[at]!;
    at += 1;
  }
  return false;
};

/** Boxes with a length; the last may go to the end of the file. */
const avif: Walk = (bytes) => {
  let at = 0;
  while (at + 8 <= bytes.length) {
    const size = bytes.readUInt32BE(at);
    if (size === 0) return true;
    if (size === 1 && at + 16 > bytes.length) return false;
    const length = size === 1 ? Number(bytes.readBigUInt64BE(at + 8)) : size;
    if (length < 8) return true;
    at += length;
  }
  return at === bytes.length;
};

const WALKS: Readonly<Record<string, Walk>> = {
  "image/png": png,
  "image/apng": png,
  "image/jpeg": jpeg,
  "image/gif": gif,
  "image/avif": avif,
};

/** `type` is a media type without parameters, whose signature the daemon has checked. */
export async function pictureCutOff(type: string, file: Pick<FileTransfer, "read" | "size">): Promise<boolean> {
  const walk = WALKS[type];
  return walk !== undefined && !walk(await file.read(0, file.size));
}
