/**
 * What to call a file (#2534): a file name without folders, made from an artifact's name or path.
 *
 * Both are an agent's words, so the result is a name and nothing else: the last part of a path, with
 * no control or text-direction characters (which can make `gpj.exe` read as `exe.jpg`) and none of
 * the characters Windows gives a meaning. It is still untrusted text: a client that writes it to a
 * disk applies that disk's own rules.
 */
import { mediaTypeEssence } from "./media-type.js";

/** The extensions a type's files have, the usual one first. */
const EXTENSIONS: Readonly<Record<string, readonly string[]>> = {
  "image/png": ["png"],
  "image/jpeg": ["jpg", "jpeg", "jfif"],
  "image/gif": ["gif"],
  "image/webp": ["webp"],
  "image/avif": ["avif"],
  "image/svg+xml": ["svg"],
  "video/mp4": ["mp4", "m4v"],
  "audio/mp4": ["m4a", "mp4"],
  "video/webm": ["webm"],
  "audio/webm": ["weba", "webm"],
  "video/ogg": ["ogv", "ogg"],
  "audio/ogg": ["ogg", "oga", "opus"],
  "application/ogg": ["ogx", "ogg"],
  "audio/mpeg": ["mp3"],
  "audio/wav": ["wav"],
  "application/pdf": ["pdf"],
  "application/zip": ["zip"],
  "application/json": ["json"],
  "application/x-ndjson": ["ndjson", "jsonl"],
  "application/yaml": ["yaml", "yml"],
  "application/x-yaml": ["yaml", "yml"],
  "application/xml": ["xml"],
  "text/xml": ["xml"],
  "text/markdown": ["md", "markdown"],
  "text/html": ["html", "htm"],
  "text/csv": ["csv"],
};

/** The first type above whose files have this name's extension, or undefined. What a name says, no more. */
export function mediaTypeOfName(name: string): string | undefined {
  const extension = extensionOf(name)?.toLowerCase();
  if (extension === undefined) return undefined;
  return Object.keys(EXTENSIONS).find((type) => EXTENSIONS[type]!.includes(extension));
}

/** Room for a suffix a client adds, inside the 255 bytes most file systems allow. */
const MAX_NAME_BYTES = 200;

/** The extension without its dot, or nothing: a leading dot starts a name, not an extension. */
const extensionOf = (name: string): string | undefined => /.\.([A-Za-z0-9]{1,16})$/.exec(name)?.[1];

/** Remove what would change how the name reads, before a protected value is looked for in it. */
const plain = (text: string): string => text.replace(/[\p{Cc}\p{Cs}\p{Zl}\p{Zp}\p{Bidi_Control}]/gu, "");

function baseName(text: string): string {
  const base = (text.split(/[/\\]/).findLast((part) => part.trim() !== "") ?? "")
    .replace(/[<>:"|?*]/g, "_")
    .replace(/[. ]+$/, "")
    .trimStart();
  return /[^.]/.test(base) ? base : "";
}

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
 * The name of a file sent as `mediaType`. Its extension is one that type's files have; for a type
 * without a known one it is the name's own, else the path's. `redact` takes out the run's protected
 * values, and runs again on what the removal of characters may have joined up.
 */
export function safeFileName(
  file: { name: string; path?: string | undefined; mediaType: string },
  redact: (text: string) => string,
): string {
  const clean = (text: string): string => baseName(redact(plain(redact(text))));
  const path = clean(file.path ?? "");
  const name = clean(file.name) || path || "file";
  const own = extensionOf(name);
  const type = mediaTypeEssence(file.mediaType);
  const known = Object.hasOwn(EXTENSIONS, type) ? EXTENSIONS[type] : undefined;
  const wanted = known
    ? own !== undefined && known.includes(own.toLowerCase())
      ? own
      : known[0]
    : (own ?? extensionOf(path) ?? (type === "text/plain" ? "txt" : undefined));
  const suffix = wanted === undefined ? "" : `.${wanted}`;
  const stem = suffix !== "" && wanted === own ? name.slice(0, -suffix.length) : name;
  return fit(stem, MAX_NAME_BYTES - suffix.length) + suffix;
}
