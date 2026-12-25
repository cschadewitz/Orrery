/**
 * The text of a file for the page, which never has a file's bytes: at most 1 MiB of it, from its
 * beginning for somebody who was pointed at a line (#2541), else its end (#2545).
 *
 * What the daemon typed as text is decoded as UTF-8, and bytes that are not become the replacement
 * character.
 */
import { FILE_PIECE_MAX_BYTES } from "@orrery/protocol";
import type { FileText } from "../../files-bridge.js";
import type { ShownFile } from "./scheme.js";
import type { FileTransfer } from "./transfer.js";

/** One piece, so that a beginning is one call. */
export const TEXT_SHOWN_MAX_BYTES = FILE_PIECE_MAX_BYTES;

const NEWLINE = 0x0a;
/** `bytes` go on a character that began before them. */
const continues = (byte: number | undefined) => byte !== undefined && (byte & 0xc0) === 0x80;

/**
 * A file that fits is checked against its hash first. Of a longer one only the first piece is
 * fetched, and that **is not checked**: the hash is of the whole file.
 */
export async function beginningOfText({ view, transfer, ended }: ShownFile): Promise<FileText> {
  const cut = view.size > TEXT_SHOWN_MAX_BYTES;
  if (cut) await transfer.piece(0, "interactive", ended);
  else await transfer.whole(ended);
  const bytes = await transfer.read(0, Math.min(view.size, TEXT_SHOWN_MAX_BYTES));
  // `stream`: a character the cut went through is left out rather than shown as a broken one.
  const text = new TextDecoder().decode(bytes, { stream: cut });
  return cut ? { text: wholeLines(text), before: 0, cut } : { text, before: 0 };
}

/** Without the line the cut went through, if there is another one. */
function wholeLines(text: string): string {
  const end = text.lastIndexOf("\n");
  return end === -1 ? text : text.slice(0, end);
}

/** From the start of a line where there is one, else of a character. For a transfer that is whole and checked. */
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
