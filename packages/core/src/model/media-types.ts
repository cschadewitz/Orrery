/**
 * Which media types are text, and the media type of a file that is not (#226, #2535).
 *
 * One rule for every reader of an artifact: the engine when it collects one, the daemon when it
 * is asked for one, and a client that shows one. Node-free, because the protocol passes
 * `isTextMediaType` on to the app's renderer.
 */

/** Media types that are text without saying `text/`. */
const TEXT_MEDIA_TYPES = new Set([
  "application/json",
  "application/xml",
  "application/yaml",
  "application/x-yaml",
  "application/toml",
  "application/javascript",
  "application/typescript",
  "application/x-ndjson",
  "application/jsonl",
  "application/x-jsonlines",
  "application/markdown",
  "application/x-tex",
  "application/x-latex",
  "application/sql",
  "application/x-sh",
  "application/x-patch",
]);

/**
 * Whether a body of this media type is text a client can render. Generous with the
 * structured suffixes (`+json`, `+xml`, `+yaml`): a media type nobody registered is still
 * text when it says so.
 */
export function isTextMediaType(mediaType: string): boolean {
  const type = (mediaType.split(";")[0] ?? "").trim().toLowerCase();
  if (type.startsWith("text/")) return true;
  if (/\+(json|xml|yaml)$/.test(type)) return true;
  return TEXT_MEDIA_TYPES.has(type);
}

/**
 * Whether a body of this media type is bytes that must not be decoded as text. A value with no
 * `/` in it (`markdown`, or nothing) is no media type and says nothing about the body, so it is
 * not binary: a workflow that wrote one has always had its deliverable read as text.
 */
export function isBinaryMediaType(mediaType: string): boolean {
  return mediaType.includes("/") && !isTextMediaType(mediaType);
}

/** Common image, audio, video, PDF and archive files, by extension. */
const BINARY_EXTENSIONS: ReadonlyMap<string, string> = new Map([
  ["png", "image/png"],
  ["jpg", "image/jpeg"],
  ["jpeg", "image/jpeg"],
  ["gif", "image/gif"],
  ["webp", "image/webp"],
  ["avif", "image/avif"],
  ["heic", "image/heic"],
  ["bmp", "image/bmp"],
  ["tif", "image/tiff"],
  ["tiff", "image/tiff"],
  ["ico", "image/vnd.microsoft.icon"],
  ["mp3", "audio/mpeg"],
  ["m4a", "audio/mp4"],
  ["aac", "audio/aac"],
  ["wav", "audio/wav"],
  ["flac", "audio/flac"],
  ["ogg", "audio/ogg"],
  ["opus", "audio/ogg"],
  ["mp4", "video/mp4"],
  ["m4v", "video/mp4"],
  ["mov", "video/quicktime"],
  ["webm", "video/webm"],
  ["mkv", "video/matroska"],
  ["avi", "video/x-msvideo"],
  ["pdf", "application/pdf"],
  ["zip", "application/zip"],
  ["gz", "application/gzip"],
  ["tgz", "application/gzip"],
  ["tar", "application/x-tar"],
  ["bz2", "application/x-bzip2"],
  ["xz", "application/x-xz"],
  ["zst", "application/zstd"],
  ["7z", "application/x-7z-compressed"],
]);

/**
 * The media type of a binary file by its name's extension, or undefined for any other name. It
 * is what the name says, not a look at the bytes. Two extensions are left out on purpose: `.svg`
 * is text, and `.ts` is TypeScript far more often than an MPEG transport stream.
 */
export function binaryMediaTypeOfPath(path: string): string | undefined {
  const extension = /[^/\\]\.([A-Za-z0-9]+)$/.exec(path)?.[1];
  return extension === undefined ? undefined : BINARY_EXTENSIONS.get(extension.toLowerCase());
}
