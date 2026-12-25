/**
 * The files of a run on a paired phone (#2548, protocol 2.198): the pictures, sounds, videos and
 * PDFs a step made, behind both incubating flags `mobile-companion` and `remote-files`. With either
 * off, neither method exists and no packet names a file.
 *
 * | Method | Answers |
 * | --- | --- |
 * | `mobile.fileStat { ref }` | what the file is, and whether its bytes may come to this phone |
 * | `mobile.filePiece { ref, contentHash, offset, length }` | one piece of exactly that version |
 *
 * Both are the phone's side of `files.stat` and `files.read` (`files.ts`) under the grant
 * `mobile.read`, and answer a method result, not a packet: `context` is there so that a phone makes
 * the same identity check it makes on a packet. The rules that are easy to get wrong:
 *
 * - **Two kinds of ref and no more.** {@link MobileFileRefSchema} (in `mobile.ts`, beside the lists
 *   that carry it) is a list of its own. A kind `FileRefSchema` gains later is refused here until
 *   somebody adds it on purpose.
 * - **Bytes need the owner's grant** (`artifactBodies: "allowlisted"`), and are only ever of a type
 *   in {@link MOBILE_FILE_TYPES}. Without either, a phone gets the name, type and size, with the
 *   state `withheld` and no content hash.
 * - **A failure is one of the mobile errors** and never says why. `ARTIFACT_MISSING` answers a file
 *   that does not exist, one of a run this device may not see, and a piece of a version that is not
 *   the current one. A phone that gets it in the middle of a file describes the file again.
 * - **A piece reply is larger than a packet.** {@link MOBILE_FILE_PIECE_BYTES} in base64 does not
 *   fit `MOBILE_PACKET_BYTES`, so a consumer reads this one reply under
 *   {@link MOBILE_FILE_PIECE_REPLY_BYTES} and every other one under the packet cap.
 */
import { z } from "zod";
import { FileContentHashSchema } from "./files.js";
import { MobileContextSchema, MobileFileRefSchema } from "./mobile.js";

export const MOBILE_FILE_STAT_METHOD = "mobile.fileStat";
export const MOBILE_FILE_PIECE_METHOD = "mobile.filePiece";
/** The device's file methods: kept apart from `MOBILE_METHODS`, which every mobile daemon has. */
export const MOBILE_FILE_METHODS = [MOBILE_FILE_STAT_METHOD, MOBILE_FILE_PIECE_METHOD] as const;
export type MobileFileMethod = (typeof MOBILE_FILE_METHODS)[number];

/** Listed when the daemon names files to phones: `mobile.fileStat`, and `files` in run and attention items. */
export const MOBILE_FILES_CAPABILITY = "files";
/** Listed as well when the owner granted this enrollment artifact bodies: `mobile.filePiece`. */
export const MOBILE_FILE_BODIES_CAPABILITY = "fileBodies";

/** The most bytes of a file in one `mobile.filePiece`, before base64. */
export const MOBILE_FILE_PIECE_BYTES = 256 * 1024;
/** The largest `mobile.filePiece` result: a whole piece in base64, and room for what is around it. */
export const MOBILE_FILE_PIECE_REPLY_BYTES = 352 * 1024;
/**
 * The pieces one enrollment may ask for in a minute: a bucket of its own, so a download neither
 * spends the allowance the other reads have nor is stopped by it. A 25 MiB file is 100 pieces and
 * fits in one full bucket; after that, two pieces (512 KiB) come back every second.
 */
export const MOBILE_FILE_PIECES_PER_MINUTE = 120;

/**
 * The media types whose bytes a phone may have. The daemon holds each to the file's first bytes, so
 * a file is never of one of these on its producer's word alone. Text is not one: `mobile.artifact`
 * sends it, bounded and with protected values replaced.
 */
export const MOBILE_FILE_TYPES = [
  "image/png",
  "image/jpeg",
  "image/gif",
  "image/webp",
  "image/avif",
  "audio/mpeg",
  "audio/mp4",
  "audio/wav",
  "audio/ogg",
  "audio/webm",
  "video/mp4",
  "video/webm",
  "video/ogg",
  "application/ogg",
  "application/pdf",
] as const;
export type MobileFileType = (typeof MOBILE_FILE_TYPES)[number];

const count = z.number().int().min(0).max(Number.MAX_SAFE_INTEGER);
const instant = z.iso.datetime().regex(/T\d{2}:\d{2}:\d{2}(?:\.\d{3})?Z$/);

/**
 * What a phone may do with a file. `available`: ask for its bytes. `withheld`: it is there, and
 * this phone gets no bytes of it, for the owner's policy or for its type. The rest are the reasons
 * `files.stat` has (`FILE_OMITTED_REASONS`): nobody is sent these bytes. Fixed words, and never
 * with the daemon's sentence about why.
 */
export const MOBILE_FILE_STATES = ["available", "withheld", "tooLarge", "protected", "gone"] as const;
export type MobileFileState = (typeof MOBILE_FILE_STATES)[number];

/** A file as it would be sent. */
export const MobileFileDescriptionSchema = z.object({
  /** A file name without folders, with the run's protected values replaced. Untrusted text. */
  name: z.string().min(1).max(255),
  /** Held to the file's first bytes for the types in {@link MOBILE_FILE_TYPES}. */
  mediaType: z.string().min(1).max(255),
  size: count,
});
export type MobileFileDescription = z.infer<typeof MobileFileDescriptionSchema>;

/** The ref as a request names it: strict, like every other parameter of the facade. */
const [artifactRef, mediaRef] = MobileFileRefSchema.options;
const requestedRef = z.discriminatedUnion("kind", [artifactRef.strict(), mediaRef.strict()]);

export const MobileFileStatParamsSchema = z.strictObject({ ref: requestedRef });
export type MobileFileStatParams = z.infer<typeof MobileFileStatParamsSchema>;

const described = { context: MobileContextSchema, asOf: instant, ref: MobileFileRefSchema };
export const MobileFileStatResultSchema = z.discriminatedUnion("state", [
  z.object({
    ...described,
    state: z.literal("available"),
    file: MobileFileDescriptionSchema,
    /** SHA-256 of the whole file, 64 lower-case hex digits. Check it before anything is shown. */
    contentHash: FileContentHashSchema,
  }),
  // Without `file` when the daemon has nothing it would send anybody; the lists still name it.
  z.object({ ...described, state: z.literal("withheld"), file: MobileFileDescriptionSchema.optional() }),
  z.object({ ...described, state: z.enum(["tooLarge", "protected", "gone"]) }),
]);
export type MobileFileStatResult = z.infer<typeof MobileFileStatResultSchema>;

export const MobileFilePieceParamsSchema = z.strictObject({
  ref: requestedRef,
  /** The version `mobile.fileStat` described. */
  contentHash: FileContentHashSchema,
  /** The first byte wanted. Past the end is refused; exactly the end answers an empty piece. */
  offset: count,
  length: z.number().int().positive().max(MOBILE_FILE_PIECE_BYTES),
});
export type MobileFilePieceParams = z.infer<typeof MobileFilePieceParamsSchema>;

export const MobileFilePieceResultSchema = z.object({
  context: MobileContextSchema,
  contentHash: FileContentHashSchema,
  offset: count,
  /** The piece in base64. Shorter than asked only when the file ends. */
  data: z.base64().max(4 * Math.ceil(MOBILE_FILE_PIECE_BYTES / 3)),
  /** The whole file's size. */
  size: count,
});
export type MobileFilePieceResult = z.infer<typeof MobileFilePieceResultSchema>;
