/**
 * `files.stat`, `files.read` - a file's bytes, in pieces (#2533, incubating flag `remote-files`).
 *
 * A file is named by what it is, never by a bare host path: a `FileRef` says which record of
 * which run it is, so the daemon always knows who may see it. `stat` answers what the file is
 * and the hash of the version it would send. `read` answers one piece of exactly that version:
 * it names the hash, and a file that has changed since is refused (`FILE_CHANGED`), so pieces of
 * two versions are never joined.
 *
 * Both are ordinary calls, not a download route: they work over every connection a client
 * already has, each piece is authorized on its own, and a dropped connection resumes at the
 * next piece. A client learns whether a daemon has them from `hello.methods`, never the minor.
 */
import { z } from "zod";

export const FILES_STAT_METHOD = "files.stat";
export const FILES_READ_METHOD = "files.read";
export const FILE_METHODS = [FILES_STAT_METHOD, FILES_READ_METHOD] as const;

/** The most bytes one `files.read` answers, before base64. */
export const FILE_PIECE_MAX_BYTES = 1_048_576;

/** The largest file a daemon serves. A bigger one is `omitted` (`tooLarge`). */
export const FILE_MAX_BYTES = 268_435_456;

/** The media type of bytes that are not what their name or producer says they are. */
export const OPAQUE_MEDIA_TYPE = "application/octet-stream";

/** A version of an artifact. Its id already names one version, so its bytes never change. */
export const ArtifactFileRefSchema = z.strictObject({
  kind: z.literal("artifact"),
  artifactId: z.string().min(1),
});
export type ArtifactFileRef = z.infer<typeof ArtifactFileRefSchema>;

/**
 * A picture or recording an agent returned from a tool or in a message (#2536): the `id` that an
 * `agent.update` of the run gives it in `media`. Its bytes never change.
 */
export const MediaFileRefSchema = z.strictObject({
  kind: z.literal("media"),
  runId: z.string().min(1),
  mediaId: z.string().min(1),
});
export type MediaFileRef = z.infer<typeof MediaFileRefSchema>;

/** The longest path a workspace file ref may carry, in characters. */
export const WORKSPACE_PATH_MAX = 4096;

/** Whether a text holds NUL or another control character (C0, DEL, C1), or half a surrogate pair. */
function hasControlCharacter(text: string): boolean {
  return Array.from(text).some((char) => {
    const code = char.codePointAt(0)!;
    return code < 0x20 || (code >= 0x7f && code <= 0x9f) || (code >= 0xd800 && code <= 0xdfff);
  });
}

/**
 * A file in a run's workspace (#2539), as it is now: the bytes may change between two calls, and
 * `contentHash` names the version. `path` is relative to the workspace, or absolute and inside it.
 * `stepRunId` asks for the folder of one step, for a step that worked in a folder of its own.
 */
export const WorkspaceFileRefSchema = z.strictObject({
  kind: z.literal("workspace"),
  runId: z.string().min(1),
  stepRunId: z.string().min(1).optional(),
  path: z
    .string()
    .min(1)
    .max(WORKSPACE_PATH_MAX)
    .refine((path) => !hasControlCharacter(path), { message: "a path holds no control characters" }),
});
export type WorkspaceFileRef = z.infer<typeof WorkspaceFileRefSchema>;

/** What a file is. Strict: a kind this build does not know is refused, not read as another. */
export const FileRefSchema = z.discriminatedUnion("kind", [
  ArtifactFileRefSchema,
  MediaFileRefSchema,
  WorkspaceFileRefSchema,
]);
export type FileRef = z.infer<typeof FileRefSchema>;

/** SHA-256 as 64 lower-case hex digits, as `ArtifactView.contentHash`. */
export const FileContentHashSchema = z.string().regex(/^[0-9a-f]{64}$/);

/**
 * Why a file is not sent. `tooLarge`: past `FILE_MAX_BYTES`. `protected`: it holds a value the
 * run protects and cannot be sent with it taken out. `gone`: the record is there and its bytes
 * are not; of a workspace file, the whole workspace is not there any more. A later minor may add
 * one: show `detail`.
 */
export const FILE_OMITTED_REASONS = ["tooLarge", "protected", "gone"] as const;
export type FileOmittedReason = (typeof FILE_OMITTED_REASONS)[number];

export const FileOmittedSchema = z.object({
  reason: z.enum(FILE_OMITTED_REASONS),
  /** One sentence to show where the file would have been. Never quotes a protected value. */
  detail: z.string(),
});
export type FileOmitted = z.infer<typeof FileOmittedSchema>;

/** A file as this caller may have it: size and hash are of the bytes `files.read` sends. */
export const FileViewSchema = z.object({
  ref: FileRefSchema,
  /** What to call it: a file name without folders. Untrusted text. */
  name: z.string(),
  /** Checked against the first bytes for the types a client shows; else `OPAQUE_MEDIA_TYPE`. */
  mediaType: z.string(),
  size: z.number().int().nonnegative(),
  contentHash: FileContentHashSchema,
  /** The bytes are text with the run's protected values replaced by `[REDACTED]`. */
  redacted: z.literal(true).optional(),
});
export type FileView = z.infer<typeof FileViewSchema>;

export const FilesStatParamsSchema = z.strictObject({ ref: FileRefSchema });
export type FilesStatParams = z.infer<typeof FilesStatParamsSchema>;

/** Exactly one of `file` and `omitted`. */
export const FilesStatResultSchema = z
  .object({ file: FileViewSchema.optional(), omitted: FileOmittedSchema.optional() })
  .refine((r) => (r.file === undefined) !== (r.omitted === undefined), {
    message: "a file is either described or omitted",
  });
export type FilesStatResult = z.infer<typeof FilesStatResultSchema>;

export const FilesReadParamsSchema = z.strictObject({
  ref: FileRefSchema,
  /** The version `files.stat` described. Any other one is refused as `FILE_CHANGED`. */
  contentHash: FileContentHashSchema,
  /** The first byte wanted. Past the end is refused; exactly the end answers an empty piece. */
  offset: z.number().int().nonnegative(),
  length: z.number().int().positive().max(FILE_PIECE_MAX_BYTES),
});
export type FilesReadParams = z.infer<typeof FilesReadParamsSchema>;

export const FilesReadResultSchema = z.object({
  contentHash: FileContentHashSchema,
  offset: z.number().int().nonnegative(),
  /** The piece, base64. Shorter than asked only when the file ends. */
  data: z.base64(),
  /** The whole file's size, so the last piece is known without a flag. */
  size: z.number().int().nonnegative(),
});
export type FilesReadResult = z.infer<typeof FilesReadResultSchema>;
