/**
 * The beginning of a text file, for the page to show (#2541): the page cannot read what is behind
 * an address, and a file in a workspace has no other way there. One piece of it at most.
 *
 * What the daemon typed as text is decoded as UTF-8, and bytes that are not become the
 * replacement character. A file that fits is checked against its hash first. Of a longer one only
 * the first piece is fetched, and that **is not checked**: the hash is of the whole file.
 */
import { FILE_PIECE_MAX_BYTES, isTextMediaType } from "@orrery/protocol";
import type { FileText } from "../../files-bridge.js";
import type { ShownFile } from "./scheme.js";

export async function fileText({ view, transfer, ended }: ShownFile): Promise<FileText> {
  if (!isTextMediaType(view.mediaType)) throw new Error("This file is not text");
  const cut = view.size > FILE_PIECE_MAX_BYTES;
  if (cut) await transfer.piece(0, "interactive", ended);
  else await transfer.whole(ended);
  const bytes = await transfer.read(0, Math.min(view.size, FILE_PIECE_MAX_BYTES));
  // `stream`: a character the cut went through is left out rather than shown as a broken one.
  const text = new TextDecoder().decode(bytes, { stream: cut });
  return cut ? { text: wholeLines(text), cut } : { text, cut };
}

/** Without the line the cut went through, if there is another one. */
function wholeLines(text: string): string {
  const end = text.lastIndexOf("\n");
  return end === -1 ? text : text.slice(0, end);
}
