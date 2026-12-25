/**
 * What a file of a run is called on this computer (#2542). The daemon already sends a plain name
 * (`packages/daemon/src/files/name.ts`), but it is still an agent's words from another machine, so
 * nothing here depends on that.
 *
 * The rules are one set for every platform: a file saved on Linux is mailed to someone on Windows.
 * The result is one path part. It is never `.` or `..`, holds no separator, no control character
 * and none that changes the direction text is read in (which can make `gpj.exe` read as
 * `exe.jpg`), does not end in the dots and spaces Windows drops, is not a name Windows keeps for a
 * device, and is short enough for every file system the app runs on with a number added.
 */
import { extensionOf } from "../../file-types.js";

/** File systems allow 255 bytes; this leaves room for " (123)". */
export const MAX_NAME_BYTES = 200;

const HIDDEN = /[\p{Cc}\p{Cs}\p{Zl}\p{Zp}\p{Bidi_Control}\u200b\u2060\ufeff]/gu;

/** Windows' device names, alone or before any extension, and two files its folders read settings from. */
const RESERVED =
  /^(?:(?:con|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³]|conin\$|conout\$) *(?:\.|$)|(?:desktop\.ini|thumbs\.db)$)/i;

/** As much of `text` as fits in `bytes` bytes of UTF-8, cut between characters. */
function fit(text: string, bytes: number): string {
  let out = "";
  let size = 0;
  for (const character of text) {
    size += Buffer.byteLength(character);
    if (size > bytes) break;
    out += character;
  }
  return out;
}

/**
 * `extension`, without its dot, is one the name must end in: it is added when the name ends in
 * another. Without it the name keeps its own.
 */
export function safeName(name: string, extension?: string, maxBytes = MAX_NAME_BYTES): string {
  const plain = name.normalize("NFC").replace(HIDDEN, "");
  const last = plain.split(/[/\\]/).findLast((part) => part.trim() !== "") ?? "";
  // A leading dot would hide the file from the person who saved it.
  const base = last
    .replace(/[<>:"|?*]/g, "_")
    .trim()
    .replace(/[. ]+$/, "")
    .replace(/^\.+/, "_");
  const own = extensionOf(base);
  const keeps = own !== undefined && (extension === undefined || own.toLowerCase() === extension.toLowerCase());
  const ending = keeps ? own : extension;
  // An ending of its own that is longer than this is not one, only the end of a name.
  const suffix = ending === undefined || ending.length > 16 ? "" : `.${ending}`;
  const whole = keeps && suffix !== "" ? base.slice(0, -suffix.length) : base;
  const stem = fit(/[^._]/.test(whole) ? whole : "file", maxBytes - Buffer.byteLength(suffix) - 1).replace(
    /[. ]+$/,
    "",
  );
  const safe = `${stem}${suffix}`;
  return RESERVED.test(safe) ? `_${safe}` : safe;
}

/** `plot.png`, `plot (1).png`, `plot (2).png` and so on. */
export function numbered(name: string, count: number): string {
  if (count === 0) return name;
  const extension = extensionOf(name);
  const stem = extension === undefined ? name : name.slice(0, -extension.length - 1);
  return `${stem} (${count})${extension === undefined ? "" : `.${extension}`}`;
}
