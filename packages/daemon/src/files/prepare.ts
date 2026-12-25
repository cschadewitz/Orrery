/**
 * Bytes made ready to send (#2534, #2539): the run's protected values taken out of text, or the file
 * withheld when it is not text and holds one. One way for every file whose bytes this daemon holds
 * whole, whoever recorded it.
 *
 * Text is what is said to be text and is valid UTF-8; the rest is searched as it is, whatever its
 * type (`protected-bytes.ts` says what a search does not find).
 */
import { isUtf8 } from "node:buffer";
import { sha256 } from "@orrery/core";
import { FILE_MAX_BYTES, isTextMediaType, type FileOmitted } from "@orrery/protocol";
import { MEDIA_HEAD_BYTES, servedMediaType } from "./media-type.js";
import type { Prepared } from "./prepared-bodies.js";
import { holdsProtected, redactTextBytes } from "./protected-bytes.js";

export const tooLarge = (what: string): { omitted: FileOmitted } => ({
  omitted: { reason: "tooLarge", detail: `${what}, more than the ${FILE_MAX_BYTES} bytes a daemon sends` },
});

const PROTECTED: FileOmitted = {
  reason: "protected",
  detail: "this file holds a value its run protects, and is not text that the value could be taken out of",
};

/** `bytes` as they are sent when `mediaType` is what they are said to be. No needle may be empty. */
export async function prepareBytes(bytes: Buffer, mediaType: string, needles: readonly string[]): Promise<Prepared> {
  if (bytes.length > FILE_MAX_BYTES) return tooLarge(`${bytes.length} bytes`);
  let sent = bytes;
  if (needles.length) {
    if (isTextMediaType(mediaType) && isUtf8(bytes)) {
      const safe = await redactTextBytes(bytes, needles, FILE_MAX_BYTES);
      if (!safe) return tooLarge("with its protected values replaced this file is");
      sent = safe;
    } else if (await holdsProtected(bytes, needles)) return { omitted: PROTECTED };
  }
  return {
    bytes: sent,
    contentHash: sha256(sent),
    mediaType: servedMediaType(mediaType, sent.subarray(0, MEDIA_HEAD_BYTES)),
    ...(sent === bytes ? {} : { redacted: true }),
  };
}
