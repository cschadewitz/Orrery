/**
 * How often each memory entry was read (#1404, incubating flag `project-memory`; ADR 0012): put
 * into a brief or returned by a search. One of the two counters the promotion ladder moves entries
 * by; the other, how often later work confirmed an entry, is already in the journal
 * (`memoryConfirmations`) and is counted from it.
 *
 * Reads are not journal events. A brief is composed for every agent step, so recording each read
 * in the journal would grow it with every step and rewrite nothing it needs. They are kept beside
 * it instead, one small file per journal: `<store>/memory/usage/<journalId>.json`, holding for each
 * entry only its id, its read count and when it was last read, and for each pin suggestion a person
 * declined (#1404 part 2) when, and the entry's confirmations then, and for each proposal a
 * `memory.admitting` gate held (#1941, incubating flag `hooks`) when, by which gate, and whether it
 * failed, by fixed code. Never text. A write replaces the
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
import { OrreryError } from "@orrery/core";
import { replaceFile } from "./durable-file.js";
import { withFileLock } from "./file-lock.js";

/**
 * A pin suggestion a person said no to (#1404 part 2), with the entry's confirmations then: it is
 * not suggested again until later work confirms the entry once more.
 */
export interface MemoryPinDecline {
  readonly at: string;
  readonly confirmations: number;
}

export type MemoryPinDeclines = Readonly<Record<string, MemoryPinDecline>>;

/**
 * A proposal a `memory.admitting` gate held (#1941, incubating flag `hooks`): it waits for a person
 * whatever the admission method says. Ids and fixed codes only, never a gate's reason.
 */
export interface MemoryAdmissionHold {
  readonly at: string;
  /** The gate that held it: a hook's id, a plugin gate's id, or `hooks` when they could not be asked. */
  readonly gate: string;
  /** Whether the gate failed, its failure counting as a hold. */
  readonly failed: boolean;
  /** The failure's fixed code, when it failed. */
  readonly failure?: string | undefined;
}

export type MemoryAdmissionHolds = Readonly<Record<string, MemoryAdmissionHold>>;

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
  /** Drop `entryId`'s counter and any decline: it was forgotten. */
  forget(journalId: string, entryId: string): Promise<void>;
  /** The pin suggestions a person declined in `journalId`, by entry (#1404 part 2). */
  declines(journalId: string): Promise<MemoryPinDeclines>;
  /**
   * Record that a person declined pinning `entryId` at `at`, when it had `confirmations`,
   * keeping only the entries in `live`. A later decline replaces an earlier one.
   */
  decline(journalId: string, entryId: string, decline: MemoryPinDecline, live: ReadonlySet<string>): Promise<void>;
  /** The proposals a `memory.admitting` gate held in `journalId`, by entry (#1941). */
  holds(journalId: string): Promise<MemoryAdmissionHolds>;
  /**
   * Record that a gate held `entryId`, keeping only the entries in `live`. A later hold replaces an
   * earlier one.
   */
  hold(journalId: string, entryId: string, hold: MemoryAdmissionHold, live: ReadonlySet<string>): Promise<void>;
}

// `declined` was added in part 2 of #1404 within version 1: a reader from before it drops the
// key, so a decline written by a newer daemon is forgotten by an older one's next write, and the
// suggestion comes back. Nothing else is lost. `held` (#1941) likewise: an older daemon's next
// write forgets a hold, and the note still waits for a person, since nothing re-admits a proposal.
const UsageFileSchema = z.object({
  version: z.literal(1),
  entries: z.record(z.string(), z.object({ reads: z.number().int().nonnegative(), lastRead: z.string() })),
  declined: z
    .record(z.string(), z.object({ at: z.string(), confirmations: z.number().int().nonnegative() }))
    .optional(),
  held: z
    .record(
      z.string(),
      z.object({
        at: z.string(),
        gate: z.string().min(1).max(64),
        failed: z.boolean(),
        failure: z.string().min(1).max(64).optional(),
      }),
    )
    .optional(),
});

interface UsageFile {
  entries: Record<string, MemoryUsage>;
  declined: Record<string, MemoryPinDecline>;
  held: Record<string, MemoryAdmissionHold>;
}

/** The same spelling rule as a journal id (`memory-store.ts`): never a path. */
const JOURNAL_ID = /^[a-z0-9][a-z0-9_-]{0,127}$/;
function checkJournalId(journalId: string): string {
  if (!JOURNAL_ID.test(journalId))
    throw new OrreryError("MEMORY_INVALID", `not a memory journal id: ${journalId}`, { journalId });
  return journalId;
}

const EMPTY = (): UsageFile => ({ entries: {}, declined: {}, held: {} });

/** `file` kept to the entries in `live`. */
function kept(file: UsageFile, live: ReadonlySet<string>): UsageFile {
  const next = EMPTY();
  for (const [id, usage] of Object.entries(file.entries)) if (live.has(id)) next.entries[id] = usage;
  for (const [id, decline] of Object.entries(file.declined)) if (live.has(id)) next.declined[id] = decline;
  for (const [id, hold] of Object.entries(file.held)) if (live.has(id)) next.held[id] = hold;
  return next;
}

/** The file after one read of each of `ids` at `at`, kept to `live`. */
function counted(current: UsageFile, ids: readonly string[], at: string, live: ReadonlySet<string>): UsageFile {
  const next = kept(current, live);
  for (const id of new Set(ids)) {
    if (!live.has(id)) continue;
    next.entries[id] = { reads: (next.entries[id]?.reads ?? 0) + 1, lastRead: at };
  }
  return next;
}

function declined(current: UsageFile, id: string, decline: MemoryPinDecline, live: ReadonlySet<string>): UsageFile {
  const next = kept(current, live);
  if (live.has(id)) next.declined[id] = { at: decline.at, confirmations: decline.confirmations };
  return next;
}

function held(current: UsageFile, id: string, hold: MemoryAdmissionHold, live: ReadonlySet<string>): UsageFile {
  const next = kept(current, live);
  if (live.has(id))
    next.held[id] = {
      at: hold.at,
      gate: hold.gate,
      failed: hold.failed,
      ...(hold.failure === undefined ? {} : { failure: hold.failure }),
    };
  return next;
}

/** The file without `id`, or `undefined` when it holds nothing of `id`'s. */
function without(current: UsageFile, id: string): UsageFile | undefined {
  if (!(id in current.entries) && !(id in current.declined) && !(id in current.held)) return undefined;
  const { [id]: _read, ...entries } = current.entries;
  const { [id]: _declined, ...rest } = current.declined;
  const { [id]: _held, ...holds } = current.held;
  return { entries, declined: rest, held: holds };
}

export class InMemoryMemoryUsage implements MemoryUsageLog {
  private readonly journals = new Map<string, UsageFile>();
  private file(journalId: string): UsageFile {
    return this.journals.get(checkJournalId(journalId)) ?? EMPTY();
  }
  async read(journalId: string): Promise<MemoryUsageCounts> {
    return structuredClone(this.file(journalId).entries);
  }
  async record(journalId: string, entryIds: readonly string[], at: string, live: ReadonlySet<string>): Promise<void> {
    this.journals.set(journalId, counted(this.file(journalId), entryIds, at, live));
  }
  async forget(journalId: string, entryId: string): Promise<void> {
    const next = without(this.file(journalId), entryId);
    if (next) this.journals.set(journalId, next);
  }
  async declines(journalId: string): Promise<MemoryPinDeclines> {
    return structuredClone(this.file(journalId).declined);
  }
  async decline(journalId: string, entryId: string, decline: MemoryPinDecline, live: ReadonlySet<string>) {
    this.journals.set(journalId, declined(this.file(journalId), entryId, decline, live));
  }
  async holds(journalId: string): Promise<MemoryAdmissionHolds> {
    return structuredClone(this.file(journalId).held);
  }
  async hold(journalId: string, entryId: string, hold: MemoryAdmissionHold, live: ReadonlySet<string>) {
    this.journals.set(journalId, held(this.file(journalId), entryId, hold, live));
  }
}

/** `<dir>/<journalId>.json`, replaced whole on each write. */
export class FileMemoryUsage implements MemoryUsageLog {
  constructor(private readonly dir: string) {}

  async read(journalId: string): Promise<MemoryUsageCounts> {
    return (await this.load(this.file(journalId))).entries;
  }

  async record(journalId: string, entryIds: readonly string[], at: string, live: ReadonlySet<string>): Promise<void> {
    await this.update(journalId, (current) => counted(current, entryIds, at, live));
  }

  async forget(journalId: string, entryId: string): Promise<void> {
    await this.update(journalId, (current) => without(current, entryId));
  }

  async declines(journalId: string): Promise<MemoryPinDeclines> {
    return (await this.load(this.file(journalId))).declined;
  }

  async decline(journalId: string, entryId: string, decline: MemoryPinDecline, live: ReadonlySet<string>) {
    await this.update(journalId, (current) => declined(current, entryId, decline, live));
  }

  async holds(journalId: string): Promise<MemoryAdmissionHolds> {
    return (await this.load(this.file(journalId))).held;
  }

  async hold(journalId: string, entryId: string, hold: MemoryAdmissionHold, live: ReadonlySet<string>) {
    await this.update(journalId, (current) => held(current, entryId, hold, live));
  }

  private file(journalId: string): string {
    return join(this.dir, `${checkJournalId(journalId)}.json`);
  }

  private async load(file: string): Promise<UsageFile> {
    let raw: string;
    try {
      raw = await readFile(file, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return EMPTY();
      throw error;
    }
    let parsed: ReturnType<typeof UsageFileSchema.safeParse> | undefined;
    try {
      parsed = UsageFileSchema.safeParse(JSON.parse(raw));
    } catch {
      parsed = undefined;
    }
    if (!parsed?.success)
      throw new OrreryError("MEMORY_INVALID", `the memory read counters in ${file} cannot be read`, {
        reason: "usage-unreadable",
        file,
      });
    return { entries: parsed.data.entries, declined: parsed.data.declined ?? {}, held: parsed.data.held ?? {} };
  }

  private async update(journalId: string, change: (current: UsageFile) => UsageFile | undefined): Promise<void> {
    const file = this.file(journalId);
    await mkdir(dirname(file), { recursive: true });
    await withFileLock(`${file}.lock`, async () => {
      // Inside the lock, so no other write lands between this read and the rename.
      const next = change(await this.load(file));
      if (!next) return;
      const tmp = `${file}.${process.pid}.${Math.random().toString(36).slice(2)}.tmp`;
      const handle = await open(tmp, "w");
      try {
        const body = {
          version: 1,
          entries: next.entries,
          ...(Object.keys(next.declined).length ? { declined: next.declined } : {}),
          ...(Object.keys(next.held).length ? { held: next.held } : {}),
        };
        await handle.writeFile(JSON.stringify(body), "utf8");
        await handle.sync();
      } finally {
        await handle.close();
      }
      await replaceFile(tmp, file);
    });
  }
}
