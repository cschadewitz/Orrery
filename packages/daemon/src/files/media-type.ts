/**
 * The media type a file is sent with (#2534).
 *
 * A producer says what its file is, and a client shows a picture or plays a sound on that word. So
 * for the types a client displays, the claim is held to the first bytes, and one that does not match
 * is sent as `application/octet-stream`. The check reads a signature and no more: it says the file
 * starts like a PNG, not that it is a sound one, and MP3's is only a dozen bits.
 *
 * Any other type is the producer's claim, passed on. SVG is one of those: it is text.
 */
import { OPAQUE_MEDIA_TYPE } from "@orrery/protocol";

/** How many of a file's first bytes the check reads. */
export const MEDIA_HEAD_BYTES = 4096;

const at = (head: Buffer, offset: number, text: string): boolean =>
  head.toString("latin1", offset, offset + text.length) === text;

/** The brands an ISO media file (`ftyp`, its first box) says it follows; none when it is not one. */
function isoBrands(head: Buffer): string[] {
  if (head.length < 16 || !at(head, 4, "ftyp")) return [];
  const end = Math.min(head.readUInt32BE(0), head.length);
  const brands = [head.toString("latin1", 8, 12)];
  // The four bytes after the major brand are its version.
  for (let offset = 16; offset + 4 <= end; offset += 4) brands.push(head.toString("latin1", offset, offset + 4));
  return brands;
}

const isMp4 = (head: Buffer): boolean =>
  isoBrands(head).some((brand) => /^(?:iso\w|mp4\w|avc1|dash|MSNV|M4[ABPV] )$/.test(brand));

/** An EBML header whose DocType is `webm`; `matroska` is the same container and not a match. */
function isWebm(head: Buffer): boolean {
  if (!head.subarray(0, 4).equals(Buffer.from([0x1a, 0x45, 0xdf, 0xa3]))) return false;
  const docType = head.indexOf(Buffer.from([0x42, 0x82]));
  if (docType === -1) return false;
  // Its size comes first, in one to eight bytes: as many as the leading zero bits of the first, and one more.
  const sizeBytes = Math.clz32(head[docType + 2] ?? 0) - 24 + 1;
  return at(head, docType + 2 + sizeBytes, "webm");
}

const isOgg = (head: Buffer): boolean => at(head, 0, "OggS");

/** An ID3 tag, or the header of an MPEG layer III frame with a rate the format defines. */
function isMp3(head: Buffer): boolean {
  if (at(head, 0, "ID3")) return true;
  if (head.length < 4) return false;
  const version = head[1]!;
  const rates = head[2]!;
  return (
    head[0] === 0xff &&
    (version & 0xe0) === 0xe0 &&
    (version & 0x18) !== 0x08 &&
    (version & 0x06) === 0x02 &&
    (rates & 0xf0) !== 0xf0 &&
    (rates & 0x0c) !== 0x0c
  );
}

/** The types a client displays, and what their files start with. */
const SIGNATURES: Readonly<Record<string, (head: Buffer) => boolean>> = {
  "image/png": (head) => at(head, 0, "\x89PNG\r\n\x1a\n"),
  "image/jpeg": (head) => at(head, 0, "\xff\xd8\xff"),
  "image/gif": (head) => at(head, 0, "GIF87a") || at(head, 0, "GIF89a"),
  "image/webp": (head) => at(head, 0, "RIFF") && at(head, 8, "WEBP"),
  "image/avif": (head) => isoBrands(head).some((brand) => brand === "avif" || brand === "avis"),
  "video/mp4": isMp4,
  "audio/mp4": isMp4,
  "video/webm": isWebm,
  "audio/webm": isWebm,
  "video/ogg": isOgg,
  "audio/ogg": isOgg,
  "application/ogg": isOgg,
  "audio/mpeg": isMp3,
  "audio/wav": (head) => at(head, 0, "RIFF") && at(head, 8, "WAVE"),
  "application/pdf": (head) => at(head, 0, "%PDF-"),
};

/** Other spellings producers use, as the name a client knows. */
const ALIASES: Readonly<Record<string, string>> = {
  "image/jpg": "image/jpeg",
  "audio/mp3": "audio/mpeg",
  "audio/x-m4a": "audio/mp4",
  "audio/wave": "audio/wav",
  "audio/x-wav": "audio/wav",
};

/** `type/subtype`, lower case and without parameters. */
export function mediaTypeEssence(mediaType: string): string {
  return (mediaType.split(";")[0] ?? "").trim().toLowerCase();
}

/** The type to send for a file whose producer says `declared` and that starts with `head`. */
export function servedMediaType(declared: string, head: Buffer): string {
  const claimed = mediaTypeEssence(declared);
  const essence = Object.hasOwn(ALIASES, claimed) ? ALIASES[claimed]! : claimed;
  if (Object.hasOwn(SIGNATURES, essence)) return SIGNATURES[essence]!(head) ? essence : OPAQUE_MEDIA_TYPE;
  // A client may put this in a header: anything that is not a media type is not passed on.
  return /^[\w!#$&^.+-]+\/[\w!#$&^.+-]+[ \t]*(?:;[\x20-\x7e]*)?$/.test(declared) ? declared : OPAQUE_MEDIA_TYPE;
}
