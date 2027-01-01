/**
 * How many pixels a PNG or JPEG says it has (#2542), read from its header: a few kilobytes can ask
 * for gigabytes of memory, so a picture is measured before anything decodes it.
 */

/** Room for an 8K screenshot. At four bytes a pixel this is 200 MB once decoded. */
export const COPIED_IMAGE_MAX_PIXELS = 50_000_000;

/** Width times height, or `undefined` when the header does not say. */
export function pictureSize(bytes: Buffer): number | undefined {
  if (
    bytes.length >= 24 &&
    bytes.toString("latin1", 0, 8) === "\x89PNG\r\n\x1a\n" &&
    bytes.toString("latin1", 12, 16) === "IHDR"
  )
    return bytes.readUInt32BE(16) * bytes.readUInt32BE(20) || undefined;
  if (bytes.length < 4 || bytes[0] !== 0xff || bytes[1] !== 0xd8) return undefined;
  let at = 2;
  while (at + 9 <= bytes.length) {
    if (bytes[at] !== 0xff) return undefined;
    const marker = bytes[at + 1]!;
    // A marker may be padded with 0xFF.
    if (marker === 0xff) {
      at += 1;
      continue;
    }
    // The frame headers: C0 to CF, less the three of them that are tables.
    if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker))
      return bytes.readUInt16BE(at + 5) * bytes.readUInt16BE(at + 7) || undefined;
    if (marker === 0xda || marker === 0xd9) return undefined;
    at += 2 + bytes.readUInt16BE(at + 2);
  }
  return undefined;
}
