/**
 * How often each memory entry was read (#1404, incubating flag `project-memory`; ADR 0012): put
 * into a brief or returned by a search. One of the two counters the promotion ladder moves entries
 * by; the other, how often later work confirmed an entry, is already in the journal
 * (`memoryConfirmations`) and is counted from it.
 *
 * Reads are not journal events. A brief is composed for every agent step, so recording each read
 * in the journal would grow it with every step and rewrite nothing it needs. They are kept beside
 * it instead, one small file per journal: `<store>/memory/usage/<journalId>.json`, holding for each
 * entry only its id, its read count and when it was last read. Never text. A write replaces the
 * whole file (write, flush, rename, under a lock) and keeps only the entries the caller names as
 * still live, so the file holds at most one line per entry memory holds, and a forgotten entry's
 * count goes with it.
 *
 * A missing file is no reads yet. A file that is there but cannot be read (damaged JSON, the wrong
 * shape, an I/O error) is unknown, never zero: `read` and `record` refuse it with `MEMORY_INVALID`
 * (reason `usage-unreadable`) and leave it as it is. A brief or a search then ranks without counts
 * and goes on; the promotion pass, which would move notes on them, moves nothing and says why.
 * Removing the file starts the counts again from zero.
 */
import { mkdir, open, readFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { z } from "zod";
import { OrcaError } from "@orca/core";
import { replaceFile } from "./durable-file.js";
import { withFileLock } from "./file-lock.js";

/** One entry's read counter. */
export interface MemoryUsage {
  readonly reads: number;
  /** When it was last put into a brief or a search result. */
  readonly lastRead: string;
}

export type MemoryUsageCounts = Readonly<Record<string, MemoryUsage>>;

export interface MemoryUsageLog {
  /** Each entry's reads in `journalId`; an entry never read is absent. */
  read(journalId: string): Promise<MemoryUsageCounts>;
  /**
   * Count one read of each of `entryIds` at `at` (an id named twice counts once), keeping only
   * the entries in `live`: what the journal holds now. Ids not in `live` are not counted.
   */
  record(journalId: string, entryIds: readonly string[], at: string, live: ReadonlySet<string>): Promise<void>;
  /** Drop `entryId`'s counter: it was forgotten. */
  forget(journalId: string, entryId: string): Promise<void>;
}

const UsageFileSchema = z.object({
  version: z.literal(1),
  entries: z.record(z.string(), z.object({ reads: z.number().int().nonnegative(), lastRead: z.string() })),
});

/** The same spelling rule as a journal id (`memory-store.ts`): never a path. */
const JOURNAL_ID = /^[a-z0-9][a-z0-9_-]{0,127}$/;
function checkJournalId(journalId: string): string {
  if (!JOURNAL_ID.test(journalId))
    throw new OrcaError("MEMORY_INVALID", `not a memory journal id: ${journalId}`, { journalId });
  return journalId;
}

/** The counts after one read of each of `ids` at `at`, kept to `live`. */
function counted(
  current: MemoryUsageCounts,
  ids: readonly string[],
  at: string,
  live: ReadonlySet<string>,
): Record<string, MemoryUsage> {
  const next: Record<string, MemoryUsage> = {};
  for (const [id, usage] of Object.entries(current)) if (live.has(id)) next[id] = usage;
  for (const id of new Set(ids)) {
    if (!live.has(id)) continue;
    next[id] = { reads: (next[id]?.reads ?? 0) + 1, lastRead: at };
  }
  return next;
}

export class InMemoryMemoryUsage implements MemoryUsageLog {
  private readonly journals = new Map<string, Record<string, MemoryUsage>>();
  async read(journalId: string): Promise<MemoryUsageCounts> {
    return structuredClone(this.journals.get(checkJournalId(journalId)) ?? {});
  }
  async record(journalId: string, entryIds: readonly string[], at: string, live: ReadonlySet<string>): Promise<void> {
    this.journals.set(checkJournalId(journalId), counted(this.journals.get(journalId) ?? {}, entryIds, at, live));
  }
  async forget(journalId: string, entryId: string): Promise<void> {
    const counts = this.journals.get(checkJournalId(journalId));
    if (counts) delete counts[entryId];
  }
}

/** `<dir>/<journalId>.json`, replaced whole on each write. */
export class FileMemoryUsage implements MemoryUsageLog {
  constructor(private readonly dir: string) {}

  async read(journalId: string): Promise<MemoryUsageCounts> {
    return this.load(this.file(journalId));
  }

  async record(journalId: string, entryIds: readonly string[], at: string, live: ReadonlySet<string>): Promise<void> {
    await this.update(journalId, (current) => counted(current, entryIds, at, live));
  }

  async forget(journalId: string, entryId: string): Promise<void> {
    await this.update(journalId, (current) => {
      if (!(entryId in current)) return undefined;
      const { [entryId]: _gone, ...rest } = current;
      return rest;
    });
  }

  private file(journalId: string): string {
    return join(this.dir, `${checkJournalId(journalId)}.json`);
  }

  private async load(file: string): Promise<MemoryUsageCounts> {
    let raw: string;
    try {
      raw = await readFile(file, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return {};
      throw error;
    }
    let parsed: ReturnType<typeof UsageFileSchema.safeParse> | undefined;
    try {
      parsed = UsageFileSchema.safeParse(JSON.parse(raw));
    } catch {
      parsed = undefined;
    }
    if (!parsed?.success)
      throw new OrcaError("MEMORY_INVALID", `the memory read counters in ${file} cannot be read`, {
        reason: "usage-unreadable",
        file,
      });
    return parsed.data.entries;
  }

  private async update(
    journalId: string,
    change: (current: MemoryUsageCounts) => Record<string, MemoryUsage> | undefined,
  ): Promise<void> {
    const file = this.file(journalId);
    await mkdir(dirname(file), { recursive: true });
    await withFileLock(`${file}.lock`, async () => {
      // Inside the lock, so no other write lands between this read and the rename.
      const next = change(await this.load(file));
      if (!next) return;
      const tmp = `${file}.${process.pid}.${Math.random().toString(36).slice(2)}.tmp`;
      const handle = await open(tmp, "w");
      try {
        await handle.writeFile(JSON.stringify({ version: 1, entries: next }), "utf8");
        await handle.sync();
      } finally {
        await handle.close();
      }
      await replaceFile(tmp, file);
    });
  }
}
