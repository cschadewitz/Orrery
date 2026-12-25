/**
 * Which files of a run Orrery hands to another program, and which it copies as a picture (#2542).
 * The main process decides with this and the page says it beforehand, from the same list.
 *
 * It is a list of what may be opened. A file is on it by its media type, which the daemon held to
 * the file's first bytes for the types a client displays, and by its name: a name that ends in
 * anything the type's files do not is refused. The copy that is opened is named by its type, so
 * the program the system starts is the one for that type and never one the name asked for.
 *
 * Not here, so saved only: programs, scripts, installers, shortcuts, HTML, SVG (a page with
 * scripts), playlists (a list of other addresses), and office formats that hold macros.
 */

/** The extensions a type's files have, the usual one first. */
const OPENABLE: Readonly<Record<string, readonly string[]>> = {
  "image/png": ["png"],
  "image/apng": ["png", "apng"],
  "image/jpeg": ["jpg", "jpeg", "jfif"],
  "image/gif": ["gif"],
  "image/webp": ["webp"],
  "image/avif": ["avif"],
  "image/bmp": ["bmp"],
  "image/tiff": ["tiff", "tif"],
  "image/heic": ["heic"],
  "image/heif": ["heif"],
  "audio/mpeg": ["mp3"],
  "audio/mp4": ["m4a", "mp4"],
  "audio/wav": ["wav"],
  "audio/webm": ["weba", "webm"],
  "audio/ogg": ["ogg", "oga", "opus"],
  "audio/flac": ["flac"],
  "audio/aac": ["aac"],
  "video/mp4": ["mp4", "m4v"],
  "video/webm": ["webm"],
  "video/ogg": ["ogv", "ogg"],
  "video/quicktime": ["mov"],
  "video/x-matroska": ["mkv"],
  "application/ogg": ["ogx", "ogg"],
  "application/pdf": ["pdf"],
  "text/plain": ["txt", "text", "log"],
  "text/markdown": ["md", "markdown"],
  "text/csv": ["csv"],
  "application/json": ["json"],
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document": ["docx"],
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet": ["xlsx"],
  "application/vnd.openxmlformats-officedocument.presentationml.presentation": ["pptx"],
  "application/vnd.oasis.opendocument.text": ["odt"],
  "application/vnd.oasis.opendocument.spreadsheet": ["ods"],
  "application/vnd.oasis.opendocument.presentation": ["odp"],
};

/** The type without its parameters, as it is compared. */
export const mediaTypeEssence = (mediaType: string): string => (mediaType.split(";")[0] ?? "").trim().toLowerCase();

/** What follows the last dot, or nothing. A leading dot starts a name, not an extension. */
export const extensionOf = (name: string): string | undefined => /.\.([^.\s]+)$/.exec(name)?.[1];

/** The extensions of a type that may be opened, or `undefined`. */
export function openableExtensions(mediaType: string): readonly string[] | undefined {
  const type = mediaTypeEssence(mediaType);
  return Object.hasOwn(OPENABLE, type) ? OPENABLE[type] : undefined;
}

/** The extension the opened copy gets, or `undefined` for a file that is only saved. */
export function openedExtension(mediaType: string, name: string): string | undefined {
  const extensions = openableExtensions(mediaType);
  const own = extensionOf(name)?.toLowerCase();
  if (own === undefined) return extensions?.[0];
  return extensions?.includes(own) ? own : undefined;
}

/** The pictures the system's clipboard takes from this app. */
export function copiesAsImage(mediaType: string): boolean {
  return ["image/png", "image/jpeg"].includes(mediaTypeEssence(mediaType));
}
