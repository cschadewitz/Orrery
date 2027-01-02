/**
 * What a file is shown as, decided by its media type and by nothing in its name: a picture, a
 * recording, a video, or a card that says what it is.
 *
 * A picture is one of the types Chromium draws in an `img`; another `image/*` (HEIC, TIFF) would
 * only fail there, so it is a card. Audio and video are taken by their prefix: whether one plays
 * depends on the codecs inside it, which only the element finds out.
 */
import { isTextMediaType } from "@orrery/protocol";

export type FileKind = "image" | "audio" | "video" | "other";

const PICTURES: ReadonlySet<string> = new Set([
  "image/png",
  "image/apng",
  "image/jpeg",
  "image/gif",
  "image/webp",
  "image/avif",
  "image/bmp",
  "image/x-icon",
  "image/vnd.microsoft.icon",
  "image/svg+xml",
]);

/**
 * The picture types that can hold an animation. The page never has a picture's bytes, so it
 * cannot look; the type is all there is to go by. A PNG can hold one too and is not here: a
 * still PNG is far too common to put behind a control.
 */
const CAN_MOVE: ReadonlySet<string> = new Set(["image/gif", "image/webp", "image/avif", "image/apng", "image/svg+xml"]);

/** The type without its parameters, as it is compared. */
const essence = (mediaType: string): string => (mediaType.split(";")[0] ?? "").trim().toLowerCase();

export function fileKind(mediaType: string): FileKind {
  const type = essence(mediaType);
  if (PICTURES.has(type)) return "image";
  if (type.startsWith("audio/")) return "audio";
  if (type.startsWith("video/")) return "video";
  return "other";
}

/** Whether a picture of this type may move, so it starts only when asked under reduced motion. */
export const mayMove = (mediaType: string): boolean => CAN_MOVE.has(essence(mediaType));

/**
 * Whether a small preview may be drawn that nobody asked for. Not an SVG: it is drawn by what it says to
 * draw, and a few hundred bytes of one can keep the page busy for minutes. It waits to be opened.
 */
export const drawnUnasked = (mediaType: string): boolean =>
  fileKind(mediaType) === "image" && essence(mediaType) !== "image/svg+xml";

/** SVG is the one type that is both: a picture to look at and text an agent wrote. */
export const isPictureAndText = (mediaType: string): boolean =>
  fileKind(mediaType) === "image" && isTextMediaType(mediaType);
