/**
 * The view journal (#1966, incubating flag `agent-ui`): one append-only log per agent-designed
 * view, the source of truth for its revisions, its current revision, its pin and its comments.
 *
 * Every append is checked against the view it follows (`applyUiViewEvent`) before it is written,
 * so a journal on disk always replays cleanly. The check and the write are tied by the gap-free
 * sequence number: the event is built for the `seq` the check saw, and the write refuses any
 * other, so a concurrent writer makes this append re-check rather than land unchecked (as the
 * memory journal does, memory-store.ts).
 *
 * Files on every durable backend: `<store>/ui-views/<viewId>.jsonl`, sequenced on disk by
 * `JsonlLogDir`, also on a store whose metadata is in SQLite. A new table there would need a
 * schema migration, and a released Orrery refuses a database newer than its own schema; a new
 * directory is one an older Orrery never opens, so no store format or epoch changes. Nothing
 * constructs this journal unless the flag is on, constructing one touches nothing on disk, and
 * only an append creates the directory: reading a store that has no views leaves it as it was.
 *
 * Two changes are not appends, and both rewrite events to content-free `view.redacted` events at
 * the same `seq`, crash-safe by rename, and check that the rewritten journal replays to exactly
 * the state it had:
 * - `purge` empties a deleted view's journal of its title, specs and comments.
 * - `compact` empties a live view's journal of the revisions the quota already dropped, so the log
 *   is bounded by the revisions a view holds and not by how many were ever proposed.
 */
import { stat } from "node:fs/promises";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import {
  applyUiViewEvent,
  compactUiViewEvents,
  newId,
  OrreryError,
  purgeUiViewEvents,
  reduceUiView,
  systemClock,
  UI_VIEW_LIMITS,
  UiViewEventSchema,
  UiViewIdSchema,
  type Clock,
  type Logger,
  type UiViewEvent,
  type UiViewEventInput,
  type UiViewRewriteEventType,
  type UiViewState,
} from "@orrery/core";
import { JsonlLogDir } from "./jsonl-log.js";

/** The directory under a store root that holds view journals. */
export const UI_VIEW_JOURNAL_DIR = "ui-views";

/**
 * Copies of a view's text a purge cannot reach, named in every purge result so a caller can say
 * so: a backup of the store taken before the purge, and anything already exported or copied out
 * of it (a spec a client fetched, a file somebody saved).
 */
export const UI_VIEW_PURGE_REMAINS = Object.freeze(["backups", "exported-copies"] as const);
export type UiViewPurgeRemainder = (typeof UI_VIEW_PURGE_REMAINS)[number];

export interface UiViewPurgeResult {
  /** How many events were rewritten; `0` when the journal was already purged. */
  readonly rewritten: number;
  /** What this purge cannot remove. */
  readonly remains: readonly UiViewPurgeRemainder[];
}

/** The event types only a rewrite writes. */
const REWRITE_ONLY: ReadonlySet<string> = new Set<UiViewRewriteEventType>(["view.redacted"]);

/** How many times an append re-checks after losing its sequence number to another writer. */
const APPEND_ATTEMPTS = 8;

export interface UiViewAppendOptions {
  /**
   * Called under the journal's write lock, with the event built and nothing written yet: the last
   * point a write can still be refused (an authority that was withdrawn while the append waited in
   * line). It throws to refuse, and then nothing is written.
   */
  readonly guard?: () => void;
}

export interface UiViewJournalOptions {
  clock?: Clock;
  logger?: Logger;
}

export interface UiViewJournal {
  /**
   * Check `input` against the view's journal and append it. A change that does not apply is
   * refused with `UI_VIEW_INVALID` (`details.reason` says why, `uiViewRefusal`) and nothing is
   * written; a journal that kept moving under the append is `RETRY_CONFLICT`. A `view.created`
   * is appended to the journal of the id it names.
   */
  append(viewId: string, input: UiViewEventInput, options?: UiViewAppendOptions): Promise<UiViewEvent>;
  /** Every event of the view, in sequence order; `[]` for a view never written. */
  read(viewId: string): Promise<UiViewEvent[]>;
  /** The journal folded into the view (or its tombstone). */
  state(viewId: string): Promise<UiViewState>;
  /** The ids of the views in this store, deleted ones included, sorted. */
  list(): Promise<string[]>;
  /**
   * Remove a deleted view's text from its journal: its title, every spec, digest and change note,
   * every comment. Its id, owner, times and authors still replay. A view that is not deleted is
   * refused with `UI_VIEW_INVALID`, reason `not-deleted`.
   */
  purge(viewId: string): Promise<UiViewPurgeResult>;
  /**
   * Remove from a live view's journal the specs of the revisions the view no longer holds. Returns
   * how many events were rewritten; `0` when there was nothing to remove, and the journal is not
   * touched.
   */
  compact(viewId: string): Promise<number>;
}

/** Losing the sequence number to another writer between the check and the write. */
class SequenceMoved extends Error {}

const invalid = (message: string, details: Record<string, unknown>, cause?: unknown): OrreryError =>
  new OrreryError("UI_VIEW_INVALID", message, details, cause === undefined ? undefined : { cause });

/** Validation and retry are shared; storing `build(seq)` at exactly `seq` is the backend's. */
export abstract class BaseUiViewJournal implements UiViewJournal {
  protected readonly clock: Clock;

  constructor(options: UiViewJournalOptions = {}) {
    this.clock = options.clock ?? systemClock;
  }

  /** Persist `build(seq)` as the next event of `viewId`. */
  protected abstract write(viewId: string, build: (seq: number) => UiViewEvent): Promise<UiViewEvent>;
  protected abstract readEvents(viewId: string): Promise<UiViewEvent[]>;
  /**
   * Replace every event of `viewId` with `transform(events)`, one for one at the same `seq`,
   * atomically against appends; `undefined` leaves the journal untouched.
   */
  protected abstract rewrite(
    viewId: string,
    transform: (events: UiViewEvent[]) => UiViewEvent[] | undefined,
  ): Promise<void>;
  protected abstract keys(): Promise<string[]>;

  async read(viewId: string): Promise<UiViewEvent[]> {
    return this.readEvents(checkViewId(viewId));
  }

  async state(viewId: string): Promise<UiViewState> {
    return reduceUiView(await this.read(viewId));
  }

  async list(): Promise<string[]> {
    // A file that is not named by a view id is not a view's journal, whoever put it there.
    return (await this.keys()).filter((key) => UiViewIdSchema.safeParse(key).success);
  }

  /**
   * Appends from this journal queue per view, so each is checked against the one before it and
   * none of them spends its attempts losing to a sibling. The sequence check below is still what
   * holds against another process, or a second journal over the same store.
   */
  private readonly queues = new Map<string, Promise<void>>();
  private queued<T>(viewId: string, run: () => Promise<T>): Promise<T> {
    const result = (this.queues.get(viewId) ?? Promise.resolve()).then(run);
    const settled: Promise<void> = result.then(
      () => undefined,
      () => undefined,
    );
    this.queues.set(viewId, settled);
    void settled.then(() => {
      if (this.queues.get(viewId) === settled) this.queues.delete(viewId);
    });
    return result;
  }

  async append(viewId: string, input: UiViewEventInput, options: UiViewAppendOptions = {}): Promise<UiViewEvent> {
    checkViewId(viewId);
    // The input type leaves it out, but a caller past the type system must not write a record only
    // a rewrite may write. Checked before any I/O, and again on a detached copy taken before the
    // first await, so the caller changing its object later changes nothing.
    refuseRewriteOnly(viewId, input);
    let snapshot: UiViewEventInput;
    try {
      snapshot = structuredClone(input);
    } catch (error) {
      throw invalid("a view event is plain data", { reason: "event", viewId }, error);
    }
    refuseRewriteOnly(viewId, snapshot);
    if (snapshot.type === "view.created" && snapshot.payload.viewId !== viewId)
      throw invalid("a view is created in its own journal", { reason: "event", viewId });
    const checked = snapshot;
    return this.queued(viewId, () => this.appendChecked(viewId, checked, options));
  }

  private async appendChecked(
    viewId: string,
    snapshot: UiViewEventInput,
    options: UiViewAppendOptions,
  ): Promise<UiViewEvent> {
    for (let attempt = 0; attempt < APPEND_ATTEMPTS; attempt++) {
      const current = await this.state(viewId);
      const parsed = UiViewEventSchema.safeParse({
        ...snapshot,
        id: newId("vev", this.clock.now()),
        seq: current.nextSeq,
        at: this.clock.isoNow(),
      });
      if (!parsed.success)
        throw invalid(`not a view event: ${parsed.error.message}`, { reason: "event", viewId }, parsed.error);
      const event = parsed.data;
      refuseRewriteOnly(viewId, event);
      applyUiViewEvent(current, event); // throws UI_VIEW_INVALID: nothing is written
      const bytes = Buffer.byteLength(JSON.stringify(event), "utf8");
      if (bytes > UI_VIEW_LIMITS.eventBytes)
        throw invalid(`a view event of ${bytes} bytes is over the ${UI_VIEW_LIMITS.eventBytes} a journal takes`, {
          reason: "quota",
          viewId,
          bytes,
          limit: UI_VIEW_LIMITS.eventBytes,
        });
      try {
        return await this.write(viewId, (seq) => {
          if (seq !== event.seq) throw new SequenceMoved();
          options.guard?.();
          return event;
        });
      } catch (error) {
        if (!(error instanceof SequenceMoved)) throw error;
      }
    }
    throw new OrreryError("RETRY_CONFLICT", `view journal ${viewId} kept moving under this append; try again`, {
      viewId,
    });
  }

  async purge(viewId: string): Promise<UiViewPurgeResult> {
    checkViewId(viewId);
    let rewritten = 0;
    await this.rewrite(viewId, (events) => {
      const before = reduceUiView(events);
      const purged = purgeUiViewEvents(events, this.clock.isoNow()); // refuses a view that is not deleted
      if (!purged) return undefined;
      // A purge removes content and changes nothing a reader of a deleted view sees.
      if (!isDeepStrictEqual(reduceUiView(purged), before))
        throw new OrreryError("INTERNAL", `view journal ${viewId}: the purged journal does not replay`, { viewId });
      rewritten = purged.filter((event, index) => event !== events[index]).length;
      return purged;
    });
    return { rewritten, remains: UI_VIEW_PURGE_REMAINS };
  }

  async compact(viewId: string): Promise<number> {
    checkViewId(viewId);
    let rewritten = 0;
    await this.rewrite(viewId, (events) => {
      const before = reduceUiView(events);
      const compacted = compactUiViewEvents(events, this.clock.isoNow());
      if (!compacted) return undefined;
      if (!isDeepStrictEqual(reduceUiView(compacted), before))
        throw new OrreryError("INTERNAL", `view journal ${viewId}: the compacted journal does not replay`, { viewId });
      rewritten = compacted.filter((event, index) => event !== events[index]).length;
      return compacted;
    });
    return rewritten;
  }
}

function refuseRewriteOnly(viewId: string, event: { type?: unknown }): void {
  const type = event.type;
  if (typeof type === "string" && REWRITE_ONLY.has(type))
    throw invalid(`a ${type} event is written by a purge or a compaction, never appended`, {
      reason: "event",
      viewId,
      type,
    });
}

/**
 * A view id is also a file name, so it has exactly one spelling (`UiViewIdSchema`): a lower-case
 * or mixed-case spelling is not a view id, so two ids never name one file on a case-insensitive
 * volume, and no view id is a name Windows reserves for a device, or a path.
 */
function checkViewId(viewId: string): string {
  if (typeof viewId !== "string" || !UiViewIdSchema.safeParse(viewId).success)
    throw invalid(`"${String(viewId)}" is not a view id`, { reason: "event", viewId: String(viewId) });
  return viewId;
}

/**
 * Keeps its own copy of every event and hands out copies, as the file backend does by
 * serializing: nothing a caller does to an event it was given changes the history.
 */
export class InMemoryUiViewJournal extends BaseUiViewJournal {
  private readonly journals = new Map<string, UiViewEvent[]>();
  protected async write(viewId: string, build: (seq: number) => UiViewEvent): Promise<UiViewEvent> {
    const list = this.journals.get(viewId) ?? [];
    const event = build(list.length);
    list.push(structuredClone(event));
    this.journals.set(viewId, list);
    return structuredClone(event);
  }
  protected async readEvents(viewId: string): Promise<UiViewEvent[]> {
    return structuredClone(this.journals.get(viewId) ?? []);
  }
  protected async rewrite(
    viewId: string,
    transform: (events: UiViewEvent[]) => UiViewEvent[] | undefined,
  ): Promise<void> {
    const replaced = transform(structuredClone(this.journals.get(viewId) ?? []));
    if (replaced) this.journals.set(viewId, structuredClone(replaced));
  }
  protected async keys(): Promise<string[]> {
    return [...this.journals.keys()].sort();
  }
}

/** `<dir>/ui-views/<viewId>.jsonl`, one JSON event per line. */
export class JsonlUiViewJournal extends BaseUiViewJournal {
  private readonly logs: JsonlLogDir;
  constructor(dir: string, options: UiViewJournalOptions = {}) {
    super(options);
    // Constructing touches nothing on disk; only an append makes the directory.
    this.logs = new JsonlLogDir(join(dir, UI_VIEW_JOURNAL_DIR), options.logger ? { logger: options.logger } : {});
  }
  /** Whether the journal directory is there. `JsonlLogDir` makes it on any call, a read included. */
  private async present(): Promise<boolean> {
    try {
      return (await stat(this.logs.dir)).isDirectory();
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
      throw error;
    }
  }
  protected write(viewId: string, build: (seq: number) => UiViewEvent): Promise<UiViewEvent> {
    return this.logs.append(viewId, build);
  }
  protected async readEvents(viewId: string): Promise<UiViewEvent[]> {
    if (!(await this.present())) return [];
    return this.logs.read(viewId, UiViewEventSchema);
  }
  protected async rewrite(
    viewId: string,
    transform: (events: UiViewEvent[]) => UiViewEvent[] | undefined,
  ): Promise<void> {
    if (!(await this.present())) {
      // Nothing was ever written: the transform still runs, so a purge of no view is refused as one.
      transform([]);
      return;
    }
    await this.logs.rewrite(viewId, UiViewEventSchema, transform);
  }
  protected async keys(): Promise<string[]> {
    if (!(await this.present())) return [];
    return this.logs.keys();
  }
}
