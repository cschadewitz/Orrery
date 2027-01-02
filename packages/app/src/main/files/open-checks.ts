/**
 * What a file on the open list may still hold that would run (#2542): macros in an office file, and
 * formulas in a CSV. Read from the checked file, before a copy is made for another program.
 *
 * - **Office files** are ZIP archives, and the daemon passes their type on as the agent claimed it.
 *   The list of an archive's parts is read, and a file is refused when a part is where macros are
 *   kept, or when the list cannot be read. That is a check of names: what a part holds, and links
 *   and embedded objects, are left to the office program, which the mark of `marks.ts` warns.
 * - **CSV.** A spreadsheet reads a field that starts with `=`, `+`, `-` or `@` as a formula, and a
 *   formula can fetch an address or, with a person's consent, start a program. There is no way to
 *   say in a CSV that a field is only text, and changing the fields would open another file than
 *   the one the run made. So a CSV with such a field is not opened; signed numbers are fine. Every
 *   separator a spreadsheet might use counts, quoted or not, so a few harmless files are refused.
 */
import { mediaTypeEssence } from "../../file-types.js";
import type { CheckedFile } from "./copies.js";

const NOT_READ = "This file could not be checked for macros, so it can be saved but not opened from here.";
const MACROS = "This file holds macros, so it can be saved but not opened from here.";
const FORMULAS = "This table holds formulas a spreadsheet would run, so it can be saved but not opened from here.";
const NOT_TEXT = "This table is not plain text, so it can be saved but not opened from here.";

/** One sentence when the file is not opened, or `undefined`. */
export async function whyNotOpened(mediaType: string, file: CheckedFile): Promise<string | undefined> {
  const type = mediaTypeEssence(mediaType);
  if (/^application\/vnd\.(?:openxmlformats|oasis)/.test(type)) {
    const parts = await zipParts(file);
    if (!parts) return NOT_READ;
    return parts.some(holdsMacros) ? MACROS : undefined;
  }
  return type === "text/csv" ? csvProblem(file) : undefined;
}

/** Where Office and OpenDocument keep macros and the dialogs that run them. */
const holdsMacros = (part: string): boolean =>
  /(?:^|\/)(?:vba[^/]*|macrosheets|dialogsheets|activex)(?:\/|$)|^(?:basic|scripts|dialogs)\//i.test(
    part.replaceAll("\\", "/"),
  );

/** The names in a ZIP's central directory, or `undefined` when it cannot be read whole. */
async function zipParts(file: CheckedFile): Promise<string[] | undefined> {
  // The end record is 22 bytes and may be followed by a comment of up to 65,535.
  const tailLength = Math.min(file.size, 22 + 0xffff);
  const tail = Buffer.from(await file.read(file.size - tailLength, tailLength));
  const at = tail.lastIndexOf(Buffer.from("PK\x05\x06", "latin1"));
  if (at < 0 || at + 22 > tail.length || at + 22 + tail.readUInt16LE(at + 20) !== tail.length) return undefined;
  const count = tail.readUInt16LE(at + 10);
  const length = tail.readUInt32LE(at + 12);
  const start = tail.readUInt32LE(at + 16);
  // A larger archive says so elsewhere (ZIP64), and no document of this size has that many parts.
  if (count === 0xffff || start + length !== file.size - tailLength + at || length > 16 * 1024 * 1024) return undefined;
  const list = Buffer.from(await file.read(start, length));
  const names: string[] = [];
  let offset = 0;
  while (offset < list.length) {
    if (offset + 46 > list.length || list.readUInt32LE(offset) !== 0x02014b50) return undefined;
    const [name, extra, comment] = [28, 30, 32].map((field) => list.readUInt16LE(offset + field)) as [
      number,
      number,
      number,
    ];
    if (offset + 46 + name > list.length) return undefined;
    names.push(list.toString("utf8", offset + 46, offset + 46 + name));
    offset += 46 + name + extra + comment;
  }
  return names.length === count && count > 0 ? names : undefined;
}

const CHUNK_BYTES = 1024 * 1024;
/** What a spreadsheet skips before the character that decides. */
const BEFORE = /[\s"'\p{Cc}\ufeff]/u;

async function csvProblem(file: CheckedFile): Promise<string | undefined> {
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const separators = new Set(",;\t|\r\n");
  let field: "start" | "signed" | "text" = "start";
  try {
    for (let at = 0; at < file.size; at += CHUNK_BYTES) {
      const bytes = await file.read(at, Math.min(CHUNK_BYTES, file.size - at));
      const text = decoder.decode(bytes, { stream: at + CHUNK_BYTES < file.size });
      // Excel takes the separator from a first line that says so.
      const own = at === 0 ? /^[\s"']*sep=(.)/iu.exec(text)?.[1] : undefined;
      if (own) separators.add(own);
      for (const character of text) {
        if (separators.has(character)) field = "start";
        else if (field === "text" || BEFORE.test(character)) continue;
        else if (field === "start" && "=@＝＠".includes(character)) return FORMULAS;
        else if (field === "start") field = "+-＋－".includes(character) ? "signed" : "text";
        // "-1.5", "+3 %" and "-2E5" are numbers. Anything else after a sign is worked out.
        else if (!"0123456789.eE%+-".includes(character)) return FORMULAS;
      }
    }
  } catch (error) {
    if (error instanceof TypeError) return NOT_TEXT;
    throw error;
  }
  return undefined;
}
