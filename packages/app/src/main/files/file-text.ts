/**
 * The end of a text file for the page (#2545), which never has a file's bytes: at most the last
 * 1 MiB of it, from the start of a line where there is one, else of a character. Read from a
 * transfer that is whole and checked.
 */
import type { FileText } from "../../files-bridge.js";
import type { FileTransfer } from "./transfer.js";

export const TEXT_SHOWN_MAX_BYTES = 1024 * 1024;

const NEWLINE = 0x0a;
/** `bytes` go on a character that began before them. */
const continues = (byte: number | undefined) => byte !== undefined && (byte & 0xc0) === 0x80;

export async function endOfText(
  transfer: Pick<FileTransfer, "read" | "size">,
  maxBytes = TEXT_SHOWN_MAX_BYTES,
): Promise<FileText> {
  const { size } = transfer;
  const from = Math.max(0, size - maxBytes);
  const bytes = await transfer.read(from, size - from);
  let start = 0;
  if (from > 0) {
    const line = bytes.indexOf(NEWLINE) + 1;
    // A last line that is longer than what is shown is cut in the middle.
    if (line > 0 && line < bytes.length) start = line;
    else while (start < 3 && continues(bytes[start])) start++;
  }
  return { text: new TextDecoder().decode(bytes.subarray(start)), before: from + start };
}

/** How many lines end in the bytes from `from` on. */
export async function lineEnds(transfer: Pick<FileTransfer, "read" | "size">, from: number): Promise<number> {
  let lines = 0;
  for (let at = from; at < transfer.size;) {
    const bytes = await transfer.read(at, Math.min(1024 * 1024, transfer.size - at));
    for (let next = bytes.indexOf(NEWLINE); next >= 0; next = bytes.indexOf(NEWLINE, next + 1)) lines++;
    at += bytes.length;
  }
  return lines;
}
