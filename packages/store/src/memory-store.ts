/**
 * The memory journal (#1394, experimental flag `project-memory`; ADR 0012): the append-only log of
 * every change to project memory, one log per journal id (a workspace identity, or later the
 * daemon owner's user-memory home).
 *
 * Every append is checked against the entries it follows (`applyMemoryEvent`) before it is
 * written, so a journal on disk always replays cleanly. The check and the write are tied by the
 * gap-free sequence number: the event is built for the `seq` the check saw, and the write refuses
 * any other, so a concurrent writer makes this append re-check rather than land unchecked.
 *
 * Files on every durable backend: `<store>/memory/<journalId>.jsonl`, sequenced on disk by
 * `JsonlLogDir`, also on a store whose metadata is in SQLite. A new table there would need a
 * schema migration, and a released Orrery refuses a database newer than its own schema; a new
 * directory is one an older Orrery never opens. Nothing reads or writes this journal unless the
 * flag is on.
 *
 * Purge (#1394) is the one change that is not an append: it rewrites each event that carries a
 * forgotten entry's content to a content-free `memory.redacted` event at the same `seq`, and
 * checks that the rewritten journal replays to exactly the state it had before.
 */
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import {
  applyMemoryEvent,
  MemoryEventSchema,
  newId,
  OrreryError,
  redactMemoryEvent,
  reduceMemory,
  systemClock,
  type Clock,
  type Logger,
  type MemoryEntry,
  type MemoryEvent,
  type MemoryEventInput,
  type MemoryPurgeEventType,
  type MemoryState,
} from "@orrery/core";
import { redactExecutionValue } from "./execution-store.js";
import { JsonlLogDir } from "./jsonl-log.js";
import { FileMemoryUsage, InMemoryMemoryUsage, type MemoryUsageLog } from "./memory-usage.js";

/** The directory under a store root that holds memory journals. */
export const MEMORY_JOURNAL_DIR = "memory";
/** Under it, the read counters (#1404), one file per journal (`memory-usage.ts`). */
export const MEMORY_USAGE_DIR = "usage";

/**
 * A journal id: a workspace identity (UUID) or another opaque id; never a path. One portable
 * spelling, so a journal id names the same file on every volume: lower case only (a
 * case-insensitive volume would open `Ws` and `ws` as one file), and none of the names Windows
 * reserves for devices (`con`, `nul`, `com1`, ...), which it opens whatever the extension.
 */
const JOURNAL_ID = /^[a-z0-9][a-z0-9_-]{0,127}$/;
const WINDOWS_DEVICE = /^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])$/;

/** The event types only a purge writes. */
const PURGE_ONLY: ReadonlySet<string> = new Set<MemoryPurgeEventType>(["memory.redacted"]);

/** How many times an append re-checks after losing its sequence number to another writer. */
const APPEND_ATTEMPTS = 8;

export interface MemoryAppendOptions {
  /**
   * Secret values this write must not keep, in the same shape run redaction takes
   * (`ExecutionSensitivity.secrets`): the resolved secrets of the run or session the memory came
   * from, nested values and numbers or booleans included, redacted exactly as that run's records
   * are (`redactExecutionValue`). Each occurrence in the event's text (an entry's text, why and
   * source quotes, a stale mark's or level move's reason) becomes `[REDACTED]` before the event
   * is checked or written.
   *
   * Ids, topics, refs, owners and places are trusted metadata and are not scanned: the caller
   * (#1395) must not put a secret in one, and must enforce that before it enables writes.
   */
  readonly secrets?: readonly unknown[];
  /**
   * Called under the journal's write lock, with the event built and nothing written yet: the last
   * point a write can still be refused. It throws to refuse, and then nothing is written (#1401:
   * an agent's proposal whose call, turn or opt-in ended while the append waited in line).
   */
  readonly guard?: () => void;
}

export interface MemoryJournal {
  /**
   * Check `input` against the journal's current entries and append it, with `options.secrets`
   * redacted from its text. A change that does not apply is refused with `MEMORY_INVALID` and
   * nothing is written.
   */
  append(journalId: string, input: MemoryEventInput, options?: MemoryAppendOptions): Promise<MemoryEvent>;
  /**
   * Append one consolidation's `memory.consolidated` event (#1402) durably and once per
   * `input.payload.key`: on a file backend it is synced to disk before this returns. When the
   * journal already holds an event under that key (a consolidation written but never
   * acknowledged), nothing is appended: that event is synced again and returned with `fresh:
   * false`. Otherwise the event is checked and appended as `append` does, `options.guard` running
   * under the lock just before the write.
   */
  appendConsolidation(
    journalId: string,
    input: Extract<MemoryEventInput, { type: "memory.consolidated" }>,
    options?: MemoryAppendOptions,
  ): Promise<{ event: MemoryEvent; fresh: boolean }>;
  /** Every event of `journalId`, in sequence order; `[]` for a journal never written. */
  read(journalId: string): Promise<MemoryEvent[]>;
  /** The journal folded into its current entries. */
  state(journalId: string): Promise<MemoryState>;
  /** The ids of the journals in this store. */
  list(): Promise<string[]>;
  /**
   * Remove the content of `entryId`, which must already be forgotten, from the stored journal:
   * its add, and the reasons of its stale marks and level moves, become `memory.redacted`
   * events at the same `seq`, holding ids, levels, times and actors only. Returns how many
   * events were rewritten; `0` when there was nothing left to remove, and the journal is not
   * touched. An entry that is not forgotten is refused with `MEMORY_INVALID`.
   */
  purge(journalId: string, entryId: string): Promise<number>;
  /**
   * How often each entry was read (#1404): kept beside the journal, never in it, so a brief or a
   * search does not append an event (`memory-usage.ts`).
   */
  readonly usage: MemoryUsageLog;
}

/** Losing the sequence number to another writer between the check and the write. */
class SequenceMoved extends Error {}

/** Validation and retry are shared; storing `build(seq)` at exactly `seq` is the backend's. */
export abstract class BaseMemoryJournal implements MemoryJournal {
  abstract readonly usage: MemoryUsageLog;
  constructor(protected readonly clock: Clock = systemClock) {}

  /** Persist `build(seq)` as the next event of `journalId`. */
  protected abstract write(journalId: string, build: (seq: number) => MemoryEvent): Promise<MemoryEvent>;
  /**
   * Durably persist `build(expectedSeq)` as the next event of `journalId`, unless an event
   * `existing` matches is already there: then sync and return that one. A journal that moved past
   * `expectedSeq` throws `SequenceMoved`.
   */
  protected abstract writeUnique(
    journalId: string,
    expectedSeq: number,
    existing: (event: MemoryEvent) => boolean,
    build: (seq: number) => MemoryEvent,
  ): Promise<{ event: MemoryEvent; fresh: boolean }>;
  protected abstract readEvents(journalId: string): Promise<MemoryEvent[]>;
  /**
   * Replace every event of `journalId` with `transform(events)`, one for one at the same `seq`,
   * atomically against appends; `undefined` leaves the journal untouched.
   */
  protected abstract rewrite(
    journalId: string,
    transform: (events: MemoryEvent[]) => MemoryEvent[] | undefined,
  ): Promise<void>;
  abstract list(): Promise<string[]>;

  async read(journalId: string): Promise<MemoryEvent[]> {
    return this.readEvents(checkJournalId(journalId));
  }

  async state(journalId: string): Promise<MemoryState> {
    return reduceMemory(await this.read(journalId));
  }

  /**
   * Every event of `journalId`, read under the journal's lock and strictly (a line that is not
   * valid UTF-8 or JSON, or out of sequence, fails rather than being skipped), so no append
   * lands halfway through it: the consistent copy a backup takes.
   */
  async snapshot(journalId: string): Promise<MemoryEvent[]> {
    checkJournalId(journalId);
    let events: MemoryEvent[] = [];
    await this.rewrite(journalId, (current) => {
      events = current;
      return undefined;
    });
    reduceMemory(events); // throws MEMORY_INVALID for a journal that does not replay
    return events;
  }

  async appendConsolidation(
    journalId: string,
    input: Extract<MemoryEventInput, { type: "memory.consolidated" }>,
    options: MemoryAppendOptions = {},
  ): Promise<{ event: MemoryEvent; fresh: boolean }> {
    checkJournalId(journalId);
    let snapshot: MemoryEventInput;
    try {
      snapshot = structuredClone(input);
    } catch (error) {
      throw new OrreryError("MEMORY_INVALID", "a memory event is plain data", { journalId }, { cause: error });
    }
    if (snapshot.type !== "memory.consolidated")
      throw new OrreryError("MEMORY_INVALID", "only a consolidation is appended once by its key", { journalId });
    const key = snapshot.payload.key;
    if (options.secrets?.length) snapshot = redactMemoryText(snapshot, options.secrets);
    const existing = (event: MemoryEvent) =>
      (event.type === "memory.consolidated" && event.payload.key === key) ||
      (event.type === "memory.redacted" && event.payload.was === "memory.consolidated" && event.payload.key === key);
    for (let attempt = 0; attempt < APPEND_ATTEMPTS; attempt++) {
      const current = await this.state(journalId);
      const event = MemoryEventSchema.parse({
        ...snapshot,
        id: newId("mev", this.clock.now()),
        seq: current.nextSeq,
        at: this.clock.isoNow(),
      });
      // Under a key already taken the write finds that event instead; only a new one is checked.
      if (!current.consolidated[key]) applyMemoryEvent(current, event); // throws MEMORY_INVALID
      try {
        return await this.writeUnique(journalId, current.nextSeq, existing, (seq) => {
          if (seq !== event.seq) throw new SequenceMoved();
          options.guard?.();
          return event;
        });
      } catch (error) {
        if (!(error instanceof SequenceMoved)) throw error;
      }
    }
    throw new OrreryError("RETRY_CONFLICT", `memory journal ${journalId} kept moving under this append; try again`, {
      journalId,
    });
  }

  async append(journalId: string, input: MemoryEventInput, options: MemoryAppendOptions = {}): Promise<MemoryEvent> {
    checkJournalId(journalId);
    // The input type leaves them out, but a caller past the type system must not write a record
    // only a purge may write: a redacted add would put a content-free placeholder in the journal.
    // Checked before any I/O, and again on a detached copy taken before the first await, so the
    // caller changing its object later changes nothing; the event appended is built from that copy.
    refusePurgeOnly(journalId, input);
    let snapshot: MemoryEventInput;
    try {
      snapshot = structuredClone(input);
    } catch (error) {
      throw new OrreryError("MEMORY_INVALID", "a memory event is plain data", { journalId }, { cause: error });
    }
    refusePurgeOnly(journalId, snapshot);
    if (options.secrets?.length) snapshot = redactMemoryText(snapshot, options.secrets);
    for (let attempt = 0; attempt < APPEND_ATTEMPTS; attempt++) {
      const current = await this.state(journalId);
      const event = MemoryEventSchema.parse({
        ...snapshot,
        id: newId("mev", this.clock.now()),
        seq: current.nextSeq,
        at: this.clock.isoNow(),
      });
      refusePurgeOnly(journalId, event);
      applyMemoryEvent(current, event); // throws MEMORY_INVALID: nothing is written
      try {
        return await this.write(journalId, (seq) => {
          if (seq !== event.seq) throw new SequenceMoved();
          options.guard?.();
          return event;
        });
      } catch (error) {
        if (!(error instanceof SequenceMoved)) throw error;
      }
    }
    throw new OrreryError("RETRY_CONFLICT", `memory journal ${journalId} kept moving under this append; try again`, {
      journalId,
    });
  }

  async purge(journalId: string, entryId: string): Promise<number> {
    checkJournalId(journalId);
    let count = 0;
    await this.rewrite(journalId, (events) => {
      const before = reduceMemory(events);
      if (!before.forgotten[entryId])
        throw new OrreryError(
          "MEMORY_INVALID",
          `memory journal ${journalId}: entry ${entryId} is not forgotten; forget it before purging it`,
          { journalId, entryId },
        );
      const purgedAt = this.clock.isoNow();
      const purged = events.map((event) => {
        const redacted = redactMemoryEvent(event, entryId, purgedAt);
        if (redacted) count++;
        return redacted ?? event;
      });
      if (count === 0) return undefined;
      // A purge removes content and changes nothing a reader sees.
      if (!isDeepStrictEqual(reduceMemory(purged), before))
        throw new OrreryError("INTERNAL", `memory journal ${journalId}: purging ${entryId} would change its entries`, {
          journalId,
          entryId,
        });
      return purged;
    });
    return count;
  }
}

/**
 * `input` with every occurrence of a secret in its text replaced by `[REDACTED]`, by the
 * redaction run records get (`redactExecutionValue`, over the same `secrets`).
 */
export function redactMemoryText(input: MemoryEventInput, secrets: readonly unknown[]): MemoryEventInput {
  if (!secrets.length) return input;
  const text = <T extends string | undefined>(value: T): T =>
    value === undefined ? value : redactExecutionValue(value, secrets);
  const entryText = (entry: MemoryEntry): MemoryEntry => ({
    ...entry,
    text: text(entry.text),
    ...(entry.why === undefined ? {} : { why: text(entry.why) }),
    sources: entry.sources.map((source) =>
      source.quote === undefined ? source : { ...source, quote: text(source.quote) },
    ),
  });
  switch (input.type) {
    case "memory.added":
      return { ...input, payload: { ...input.payload, entry: entryText(input.payload.entry) } };
    case "memory.consolidated":
      return { ...input, payload: { ...input.payload, entries: input.payload.entries.map(entryText) } };
    case "memory.marked-stale":
    case "memory.level-moved":
      return { ...input, payload: { ...input.payload, reason: text(input.payload.reason) } } as MemoryEventInput;
    default:
      return input;
  }
}

function refusePurgeOnly(journalId: string, event: { type?: unknown }): void {
  const type = event.type;
  if (typeof type === "string" && PURGE_ONLY.has(type))
    throw new OrreryError("MEMORY_INVALID", `a ${type} event is written by a purge, never appended`, {
      journalId,
      type,
    });
}

function checkJournalId(journalId: string): string {
  if (!JOURNAL_ID.test(journalId) || WINDOWS_DEVICE.test(journalId))
    throw new OrreryError(
      "MEMORY_INVALID",
      `"${journalId}" is not a memory journal id (lower-case letters, digits, "_" and "-")`,
      { journalId },
    );
  return journalId;
}

/**
 * Keeps its own copy of every event and hands out copies, as the file backends do by
 * serializing: nothing a caller does to an event it was given changes the history.
 */
export class InMemoryMemoryJournal extends BaseMemoryJournal {
  readonly usage: MemoryUsageLog = new InMemoryMemoryUsage();
  private readonly journals = new Map<string, MemoryEvent[]>();
  protected async write(journalId: string, build: (seq: number) => MemoryEvent): Promise<MemoryEvent> {
    const list = this.journals.get(journalId) ?? [];
    const event = build(list.length);
    list.push(structuredClone(event));
    this.journals.set(journalId, list);
    return structuredClone(event);
  }
  protected async writeUnique(
    journalId: string,
    expectedSeq: number,
    existing: (event: MemoryEvent) => boolean,
    build: (seq: number) => MemoryEvent,
  ): Promise<{ event: MemoryEvent; fresh: boolean }> {
    const found = (this.journals.get(journalId) ?? []).find(existing);
    if (found) return { event: structuredClone(found), fresh: false };
    if ((this.journals.get(journalId)?.length ?? 0) !== expectedSeq) throw new SequenceMoved();
    return { event: await this.write(journalId, build), fresh: true };
  }
  protected async readEvents(journalId: string): Promise<MemoryEvent[]> {
    return structuredClone(this.journals.get(journalId) ?? []);
  }
  protected async rewrite(
    journalId: string,
    transform: (events: MemoryEvent[]) => MemoryEvent[] | undefined,
  ): Promise<void> {
    const replaced = transform(structuredClone(this.journals.get(journalId) ?? []));
    if (replaced) this.journals.set(journalId, structuredClone(replaced));
  }
  async list(): Promise<string[]> {
    return [...this.journals.keys()];
  }
}

/** `<dir>/memory/<journalId>.jsonl`, one JSON event per line. */
export class JsonlMemoryJournal extends BaseMemoryJournal {
  private readonly logs: JsonlLogDir;
  readonly usage: MemoryUsageLog;
  constructor(dir: string, clock?: Clock, logger?: Logger) {
    super(clock);
    this.logs = new JsonlLogDir(join(dir, MEMORY_JOURNAL_DIR), { ...(logger ? { logger } : {}) });
    this.usage = new FileMemoryUsage(join(dir, MEMORY_JOURNAL_DIR, MEMORY_USAGE_DIR));
  }
  protected write(journalId: string, build: (seq: number) => MemoryEvent): Promise<MemoryEvent> {
    return this.logs.append(journalId, build);
  }
  protected async writeUnique(
    journalId: string,
    expectedSeq: number,
    existing: (event: MemoryEvent) => boolean,
    build: (seq: number) => MemoryEvent,
  ): Promise<{ event: MemoryEvent; fresh: boolean }> {
    // The durable append reads every complete line under the journal's lock, finishes a marker a
    // lost acknowledgement left behind, and syncs the file and its directories before answering.
    const { record, fresh } = await this.logs.appendDurableUnique<MemoryEvent>(journalId, {
      expectedSeq,
      stale: () => new SequenceMoved(),
      findExisting: (raw) => {
        const parsed = MemoryEventSchema.safeParse(raw);
        if (!parsed.success)
          throw new OrreryError("MEMORY_INVALID", `memory journal ${journalId} holds a line that is not an event`, {
            journalId,
          });
        return existing(parsed.data) ? parsed.data : undefined;
      },
      build,
    });
    return { event: record, fresh };
  }
  protected readEvents(journalId: string): Promise<MemoryEvent[]> {
    return this.logs.read(journalId, MemoryEventSchema);
  }
  protected async rewrite(
    journalId: string,
    transform: (events: MemoryEvent[]) => MemoryEvent[] | undefined,
  ): Promise<void> {
    await this.logs.rewrite(journalId, MemoryEventSchema, transform);
  }
  list(): Promise<string[]> {
    return this.logs.keys();
  }
}
