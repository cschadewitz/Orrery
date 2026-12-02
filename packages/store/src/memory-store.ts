/**
 * The memory journal (#1394, incubating flag `project-memory`; ADR 0012): the append-only log of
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
 * schema migration, and a released ORCA refuses a database newer than its own schema; a new
 * directory is one an older ORCA never opens. Nothing reads or writes this journal unless the
 * flag is on.
 */
import { join } from "node:path";
import {
  applyMemoryEvent,
  MemoryEventSchema,
  newId,
  OrcaError,
  reduceMemory,
  systemClock,
  type Clock,
  type Logger,
  type MemoryEvent,
  type MemoryEventInput,
  type MemoryState,
} from "@orca/core";
import { JsonlLogDir } from "./jsonl-log.js";

/** The directory under a store root that holds memory journals. */
export const MEMORY_JOURNAL_DIR = "memory";

/**
 * A journal id: a workspace identity (UUID) or another opaque id; never a path. One portable
 * spelling, so a journal id names the same file on every volume: lower case only (a
 * case-insensitive volume would open `Ws` and `ws` as one file), and none of the names Windows
 * reserves for devices (`con`, `nul`, `com1`, ...), which it opens whatever the extension.
 */
const JOURNAL_ID = /^[a-z0-9][a-z0-9_-]{0,127}$/;
const WINDOWS_DEVICE = /^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])$/;

/** How many times an append re-checks after losing its sequence number to another writer. */
const APPEND_ATTEMPTS = 8;

export interface MemoryJournal {
  /**
   * Check `input` against the journal's current entries and append it. A change that does not
   * apply is refused with `MEMORY_INVALID` and nothing is written.
   */
  append(journalId: string, input: MemoryEventInput): Promise<MemoryEvent>;
  /** Every event of `journalId`, in sequence order; `[]` for a journal never written. */
  read(journalId: string): Promise<MemoryEvent[]>;
  /** The journal folded into its current entries. */
  state(journalId: string): Promise<MemoryState>;
  /** The ids of the journals in this store. */
  list(): Promise<string[]>;
}

/** Losing the sequence number to another writer between the check and the write. */
class SequenceMoved extends Error {}

/** Validation and retry are shared; storing `build(seq)` at exactly `seq` is the backend's. */
export abstract class BaseMemoryJournal implements MemoryJournal {
  constructor(protected readonly clock: Clock = systemClock) {}

  /** Persist `build(seq)` as the next event of `journalId`. */
  protected abstract write(journalId: string, build: (seq: number) => MemoryEvent): Promise<MemoryEvent>;
  protected abstract readEvents(journalId: string): Promise<MemoryEvent[]>;
  abstract list(): Promise<string[]>;

  async read(journalId: string): Promise<MemoryEvent[]> {
    return this.readEvents(checkJournalId(journalId));
  }

  async state(journalId: string): Promise<MemoryState> {
    return reduceMemory(await this.read(journalId));
  }

  async append(journalId: string, input: MemoryEventInput): Promise<MemoryEvent> {
    checkJournalId(journalId);
    for (let attempt = 0; attempt < APPEND_ATTEMPTS; attempt++) {
      const current = await this.state(journalId);
      const event = MemoryEventSchema.parse({
        ...input,
        id: newId("mev", this.clock.now()),
        seq: current.nextSeq,
        at: this.clock.isoNow(),
      });
      applyMemoryEvent(current, event); // throws MEMORY_INVALID: nothing is written
      try {
        return await this.write(journalId, (seq) => {
          if (seq !== event.seq) throw new SequenceMoved();
          return event;
        });
      } catch (error) {
        if (!(error instanceof SequenceMoved)) throw error;
      }
    }
    throw new OrcaError("RETRY_CONFLICT", `memory journal ${journalId} kept moving under this append; try again`, {
      journalId,
    });
  }
}

function checkJournalId(journalId: string): string {
  if (!JOURNAL_ID.test(journalId) || WINDOWS_DEVICE.test(journalId))
    throw new OrcaError(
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
  private readonly journals = new Map<string, MemoryEvent[]>();
  protected async write(journalId: string, build: (seq: number) => MemoryEvent): Promise<MemoryEvent> {
    const list = this.journals.get(journalId) ?? [];
    const event = build(list.length);
    list.push(structuredClone(event));
    this.journals.set(journalId, list);
    return structuredClone(event);
  }
  protected async readEvents(journalId: string): Promise<MemoryEvent[]> {
    return structuredClone(this.journals.get(journalId) ?? []);
  }
  async list(): Promise<string[]> {
    return [...this.journals.keys()];
  }
}

/** `<dir>/memory/<journalId>.jsonl`, one JSON event per line. */
export class JsonlMemoryJournal extends BaseMemoryJournal {
  private readonly logs: JsonlLogDir;
  constructor(dir: string, clock?: Clock, logger?: Logger) {
    super(clock);
    this.logs = new JsonlLogDir(join(dir, MEMORY_JOURNAL_DIR), { ...(logger ? { logger } : {}) });
  }
  protected write(journalId: string, build: (seq: number) => MemoryEvent): Promise<MemoryEvent> {
    return this.logs.append(journalId, build);
  }
  protected readEvents(journalId: string): Promise<MemoryEvent[]> {
    return this.logs.read(journalId, MemoryEventSchema);
  }
  list(): Promise<string[]> {
    return this.logs.keys();
  }
}
