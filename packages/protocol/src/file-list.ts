/**
 * `files.list` - which files a run or one of its steps has (#2544, incubating flag `remote-files`).
 *
 * Names, never contents: what a step delivered, what its agent returned, and which files in the
 * folder it worked in are there because of the run. Each entry carries the `FileRef` that
 * `files.stat` and `files.read` take, and those decide again whether the file is sent.
 *
 * Two sources name a file in a folder, and there is no third: the run's own record of a file tool
 * that finished, and what git says is changed or untracked since the commit the run began at. It is
 * not a listing of the folder. Where a source is missing the answer says so in `incomplete`.
 */
import { z } from "zod";
import { FileRefSchema } from "./files.js";

export const FILES_LIST_METHOD = "files.list";

/** How many entries a page has when none is asked for, and at most. */
export const FILES_LIST_DEFAULT_LIMIT = 100;
export const FILES_LIST_MAX_LIMIT = 200;

/**
 * How a file came to be on the list. `artifact`: a step delivered it. `media`: an agent returned it.
 * `written`: a file tool of the run wrote it. `changed`: git says it is changed or untracked, and
 * nothing says which step did it.
 */
export const FILE_SOURCES = ["artifact", "media", "written", "changed"] as const;
export type FileSource = (typeof FILE_SOURCES)[number];

export const FileEntrySchema = z.object({
  ref: FileRefSchema,
  /** What to call it: a file name without folders. Untrusted text. */
  name: z.string(),
  /** The folder it is in, relative to the one the run or step worked in, `/` between names. Untrusted text. */
  dir: z.string().optional(),
  /** By the name, or as its producer said. `files.stat` answers the one checked against the bytes. */
  mediaType: z.string(),
  size: z.number().int().nonnegative().optional(),
  /** The step that made it, where a record says so. */
  stepRunId: z.string().optional(),
  source: z.enum(FILE_SOURCES),
  /** When it was recorded, or for a file in a folder when it last changed. */
  at: z.string().optional(),
});
export type FileEntry = z.infer<typeof FileEntrySchema>;

export const FilesListParamsSchema = z.strictObject({
  runId: z.string().min(1).max(200),
  /** Only the files of this step, and of the folder it worked in. */
  stepRunId: z.string().min(1).max(200).optional(),
  /** `nextCursor` of the page before, for the same run and step. */
  cursor: z.string().min(1).max(32_768).optional(),
  limit: z.number().int().positive().max(FILES_LIST_MAX_LIMIT).optional(),
});
export type FilesListParams = z.infer<typeof FilesListParamsSchema>;

export const FilesListResultSchema = z.object({
  /** One entry for each file. A page may hold fewer than asked for, or none, and not be the last. */
  entries: z.array(FileEntrySchema),
  /** Absent on the last page. */
  nextCursor: z.string().optional(),
  /** Why files may be missing from the list, in sentences to show. Never names a file. */
  incomplete: z.string().optional(),
  /** Files in the folder are left out, because this caller may not read them. */
  withheld: z.literal(true).optional(),
});
export type FilesListResult = z.infer<typeof FilesListResultSchema>;
