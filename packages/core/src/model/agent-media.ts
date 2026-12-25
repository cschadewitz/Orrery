/**
 * A picture or recording an agent returned from a tool or in a message (#2536, incubating flag
 * `remote-files`), as the run's log names it. The bytes are never in the log: they are in the
 * store's `media/` folder under `contentHash`, and an event that names them is appended only once
 * they are there. Node-free: the protocol builds its wire schemas from this.
 */
import { z } from "zod";

/** The most bytes of one item that are kept. */
export const AGENT_MEDIA_ITEM_MAX_BYTES = 20 * 1024 * 1024;
/** The most bytes kept for one run. The same bytes returned again count once. */
export const AGENT_MEDIA_RUN_MAX_BYTES = 200 * 1024 * 1024;
/** The most items one update names or lists as left out, so no update can fill the log with them. */
export const AGENT_MEDIA_PER_UPDATE = 32;

/** `med_` and a ULID, as `newId("med")` makes it: what may be looked up in a log. */
export const AGENT_MEDIA_ID = /^med_[0-9A-HJKMNP-TV-Z]{26}$/;

export const AgentMediaSchema = z.object({
  id: z.string(),
  /** Checked against the first bytes (`checkedMediaType`), never only what the agent declared. */
  mediaType: z.string(),
  size: z.number().int().nonnegative(),
  /** SHA-256 of the bytes, 64 lower-case hex digits. */
  contentHash: z.string(),
  /** A file name without folders, where the agent gave one. Untrusted text. */
  name: z.string().optional(),
});
export type AgentMedia = z.infer<typeof AgentMediaSchema>;

/**
 * Why an item was left out. `tooLarge`: past `AGENT_MEDIA_ITEM_MAX_BYTES`. `runLimit`: the run
 * already keeps as much as it may. `tooMany`: past `AGENT_MEDIA_PER_UPDATE`. `malformed`: it was
 * not base64. `protected`: its bytes hold a value the run protects. `notStored`: the store could
 * not write it. `notCopied`: it was returned on another daemon, and did not come from there (#2543).
 * The log's own schema takes any string, so a log with a later reason still loads.
 */
export const AGENT_MEDIA_OMITTED_REASONS = [
  "tooLarge",
  "runLimit",
  "tooMany",
  "malformed",
  "protected",
  "notStored",
  "notCopied",
] as const;
export type AgentMediaOmittedReason = (typeof AGENT_MEDIA_OMITTED_REASONS)[number];

export const AgentMediaOmittedSchema = z.object({
  reason: z.string(),
  /** One sentence to show where the item would have been. Never quotes a protected value. */
  detail: z.string(),
});
export type AgentMediaOmitted = z.infer<typeof AgentMediaOmittedSchema>;

/** Bytes that are not what they were declared to be, or that are of no type checked here. */
const OPAQUE = "application/octet-stream";

/** Other names agents use for the types checked here. */
const SAME_TYPE: Readonly<Record<string, string>> = {
  "image/jpg": "image/jpeg",
  "audio/mp3": "audio/mpeg",
  "audio/wave": "audio/wav",
  "audio/x-wav": "audio/wav",
  "audio/vnd.wave": "audio/wav",
};

const ascii = (bytes: Uint8Array, at: number, text: string): boolean => {
  if (bytes.length < at + text.length) return false;
  for (let i = 0; i < text.length; i++) if (bytes[at + i] !== text.charCodeAt(i)) return false;
  return true;
};

/** The type the first bytes show: PNG, JPEG, GIF, WebP, MP3, WAV or Ogg; undefined for any other. */
function shownType(bytes: Uint8Array): string | undefined {
  if (bytes[0] === 0x89 && ascii(bytes, 1, "PNG\r\n\x1a\n")) return "image/png";
  if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) return "image/jpeg";
  if (ascii(bytes, 0, "GIF87a") || ascii(bytes, 0, "GIF89a")) return "image/gif";
  if (ascii(bytes, 0, "RIFF") && ascii(bytes, 8, "WEBP")) return "image/webp";
  if (ascii(bytes, 0, "RIFF") && ascii(bytes, 8, "WAVE")) return "audio/wav";
  if (ascii(bytes, 0, "OggS")) return "audio/ogg";
  // An ID3 tag, or an MPEG frame header of layer III.
  if (ascii(bytes, 0, "ID3") || (bytes[0] === 0xff && ((bytes[1] ?? 0) & 0xe6) === 0xe2)) return "audio/mpeg";
  return undefined;
}

/**
 * The media type `bytes` may be shown as: the declared one when it is a type checked here and the
 * first bytes agree, else `application/octet-stream`. A producer that names no exact type
 * (nothing, or a range such as `image/*`) gets the type the bytes show, if it is in that range.
 */
export function checkedMediaType(declared: string | undefined, bytes: Uint8Array): string {
  const shown = shownType(bytes);
  if (shown === undefined) return OPAQUE;
  const named = (declared ?? "").split(";")[0]!.trim().toLowerCase();
  const exact = SAME_TYPE[named] ?? named;
  const agrees = exact === "" || exact === shown || (exact.endsWith("/*") && shown.startsWith(exact.slice(0, -1)));
  return agrees ? shown : OPAQUE;
}
