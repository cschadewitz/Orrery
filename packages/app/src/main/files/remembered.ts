/**
 * What a connection was last given (#2546), so that a file it already has can be shown while its
 * machine cannot be asked: which record of a run it was, on which daemon, which file that was, and
 * when the daemon last said so. Kept in the cache's index (`cache-index.ts`), beside the files.
 *
 * It is a memory of an answer and never a permission. It exists only for a file that is in the
 * cache, and it goes with the file, with the connection, with a refused credential, and with any
 * later answer that is not that file. **A permission withdrawn on the daemon while this app cannot
 * reach it is not known here** until the connection is back and the daemon is asked again.
 *
 * It holds no host, no run id and no path: the connection, the daemon and the record are digests,
 * which can be compared and not read. The file's own name is there in words, because a file shown
 * without its daemon has nobody else to ask for it.
 */
import { createHash } from "node:crypto";
import { FileContentHashSchema, type FileRef, type FileView } from "@orrery/protocol";
import { z } from "zod";

/** The ones whose daemon was asked longest ago go first past this. The index is one file, written whole. */
export const MAX_REMEMBERED = 2_000;

const DigestSchema = z.string().regex(/^[0-9a-f]{64}$/);

export const RememberedSchema = z.strictObject({
  /** The connection, a digest already (`holders.ts`). */
  holder: z.string().min(1).max(200),
  /** The workspace the daemon proved to be when it answered. Another one's answer says nothing about this one. */
  workspace: DigestSchema,
  hash: FileContentHashSchema,
  /** The daemon's words, not checked by anyone: bounded, and only ever shown. */
  name: z.string().max(1_000),
  mediaType: z.string().max(200),
  redacted: z.literal(true).optional(),
  /** This computer's clock when the daemon answered. */
  checkedAt: z.number().int().nonnegative(),
});
export type Remembered = z.infer<typeof RememberedSchema>;

const digest = (value: unknown): string => createHash("sha256").update(JSON.stringify(value)).digest("hex");

export const workspaceDigest = (workspaceId: string): string => digest(["workspace", workspaceId]);

/** By value, whatever order the fields came in: the record is the same. */
export const rememberedKey = (holder: string, ref: FileRef): string =>
  digest([holder, Object.entries(ref).sort(([a], [b]) => (a < b ? -1 : 1))]);

/** What to remember of an answer, or `undefined` for a file whose words are too long to keep. */
export function rememberedOf(holder: string, workspaceId: string, view: FileView, checkedAt: number) {
  return RememberedSchema.safeParse({
    holder,
    workspace: workspaceDigest(workspaceId),
    hash: view.contentHash,
    name: view.name,
    mediaType: view.mediaType,
    ...(view.redacted ? { redacted: true } : {}),
    checkedAt,
  }).data;
}
