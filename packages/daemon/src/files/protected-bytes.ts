/**
 * A run's protected values in a file's bytes (#2534): taken out of text, looked for in the rest.
 *
 * Text gets the redaction every other read gives (`redactExecutionValue`), a segment at a time: a
 * file may be 256 MiB, and one replace over all of it holds the daemon for seconds and takes
 * gigabytes. The result is the same as redacting it whole, wherever a value lies.
 *
 * A file that is not text cannot have a value taken out of it, so it is only searched, for each
 * value's UTF-8 bytes. A value that is compressed, encrypted, in another text encoding or written
 * as base64 or hexadecimal is not found. A very short value is found by chance in almost any file.
 */
import { setImmediate as nextTurn } from "node:timers/promises";
import { protectedPattern } from "@orrery/store";

const SEGMENT_BYTES = 1_048_576;

/** The first place at or after `at` where a character starts, so a cut never splits one. */
function characterStart(bytes: Buffer, at: number): number {
  let start = at;
  while (start < bytes.length && (bytes[start]! & 0xc0) === 0x80) start++;
  return Math.min(start, bytes.length);
}

/**
 * `text`, which is valid UTF-8, with every value in `needles` replaced: `text` itself when it holds
 * none, and `undefined` when the result would be past `maxBytes`. `needles` is longest first, as
 * `protectedNeedles` gives them, and none may be empty.
 */
export async function redactTextBytes(
  text: Buffer,
  needles: readonly string[],
  maxBytes: number,
  segmentBytes = SEGMENT_BYTES,
): Promise<Buffer | undefined> {
  const pattern = protectedPattern(needles);
  if (!pattern) return text;
  const reach = needles.reduce((most, needle) => Math.max(most, Buffer.byteLength(needle)), 0);
  const step = Math.max(segmentBytes, reach);
  const out: Buffer[] = [];
  let size = 0;
  let changed = false;
  for (let start = 0; start < text.length;) {
    // A value that starts in this segment may end past it: enough of what follows is read to see it.
    const end = characterStart(text, start + step);
    const own = text.toString("utf8", start, end);
    const seen = own + text.toString("utf8", end, characterStart(text, end + reach));
    const parts: string[] = [];
    let from = 0;
    pattern.lastIndex = 0;
    for (let hit = pattern.exec(seen); hit && hit.index < own.length; hit = pattern.exec(seen)) {
      parts.push(seen.slice(from, hit.index), "[REDACTED]");
      from = hit.index + hit[0].length;
    }
    // The next segment starts after the last value taken out here, as one pass over the whole would.
    const upTo = Math.max(from, own.length);
    let piece = text.subarray(start, end);
    if (parts.length) {
      changed = true;
      piece = Buffer.from(parts.join("") + seen.slice(from, upTo), "utf8");
    }
    size += piece.length;
    if (size > maxBytes) return undefined;
    out.push(piece);
    start = end + Buffer.byteLength(seen.slice(own.length, upTo));
    // Everything else this daemon does gets a turn between segments.
    await nextTurn();
  }
  return changed ? Buffer.concat(out, size) : text;
}

/** Whether `bytes` holds the UTF-8 bytes of any of `needles`. */
export async function holdsProtected(bytes: Buffer, needles: readonly string[]): Promise<boolean> {
  for (const needle of needles) {
    // As bytes: Node ends the whole process over a string that holds half of a surrogate pair.
    if (bytes.includes(Buffer.from(needle, "utf8"))) return true;
    await nextTurn();
  }
  return false;
}
