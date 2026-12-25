/**
 * The files that "Save all" saves (#2544): every page of what the daemon lists for a run or a step,
 * and when a person is asked before going on. What is done with them is in `file-actions.ts`.
 */
import type { FileEntry, FilesListParams, FilesListResult } from "@orrery/protocol";

/** More files than this, or more bytes, are saved only after a question. */
export const ASKS_ABOVE_FILES = 500;
export const ASKS_ABOVE_BYTES = 1024 * 1024 * 1024;
/** The most files taken at once: every one is asked for on its own. */
export const MOST_FILES = 20_000;
const PAGE = 200;

export interface AllFiles {
  entries: FileEntry[];
  /** There were more than `MOST_FILES`. */
  more: boolean;
  incomplete?: string | undefined;
  withheld?: true | undefined;
}

export async function listAll(
  list: (params: FilesListParams) => Promise<FilesListResult>,
  { runId, stepRunId }: Pick<FilesListParams, "runId" | "stepRunId">,
  signal: AbortSignal,
): Promise<AllFiles> {
  const asked = { runId, ...(stepRunId === undefined ? {} : { stepRunId }), limit: PAGE };
  // The daemon lists a file once; one reached through two links may come on two pages.
  const entries = new Map<string, FileEntry>();
  const cursors = new Set<string>();
  let cursor: string | undefined;
  for (;;) {
    signal.throwIfAborted();
    const page = await list({ ...asked, ...(cursor === undefined ? {} : { cursor }) });
    for (const entry of page.entries) entries.set(JSON.stringify(entry.ref), entry);
    cursor = page.nextCursor;
    const more = entries.size > MOST_FILES || (cursor !== undefined && entries.size === MOST_FILES);
    if (cursor === undefined || more) {
      const { incomplete, withheld } = page;
      return { entries: [...entries.values()].slice(0, MOST_FILES), more, incomplete, withheld };
    }
    // A daemon that gives the same place twice would be asked for ever.
    if (cursors.has(cursor)) throw new Error("The daemon listed the same page again");
    cursors.add(cursor);
  }
}

export const isMany = (count: number, bytes: number): boolean => count > ASKS_ABOVE_FILES || bytes > ASKS_ABOVE_BYTES;
