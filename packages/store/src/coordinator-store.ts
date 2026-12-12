/**
 * The coordinator thread journal (incubating flag `coordinator`; ADR 0014): one append-only log
 * per thread, the source of truth for the conversation, its turns, tool calls and actions.
 *
 * Every append is checked against the thread it follows (`applyCoordinatorEvent`) before it is
 * written, so a journal on disk always replays cleanly. The check and the write are tied by the
 * gap-free sequence number: the event is built for the `seq` the check saw, and the write refuses
 * any other, so a concurrent writer makes this append re-check rather than land unchecked (as the
 * memory journal does, memory-store.ts).
 *
 * Files on every durable backend: `<store>/coordinator/<threadId>.jsonl`, sequenced on disk by
 * `JsonlLogDir`. A new directory is one an older Orrery never opens, so no store format, epoch or
 * SQLite schema changes. With the flag off every call is refused before any I/O, so nothing is
 * created on disk.
 *
 * Reads see only committed events: a final line with no newline is an append that never returned,
 * which the next append truncates, so no reader acts on it. A line that is not a coordinator event,
 * or a journal whose opening names another thread, is refused as `COORDINATOR_INVALID`. A read
 * never creates the directory. Ordinary appends are plain (not fsynced).
 *
 * The action gate's records (`action.*`, #1885) go through `appendDurable` instead: keyed by the
 * action id (and the record's kind), written under the log's lock, then the file and its directory
 * are fsynced before it returns (`JsonlLogDir.appendDurableUnique`). A key already in the journal is
 * not written again: the call answers the record that is there (`fresh: false`), synced again, so a
 * caller that lost the acknowledgement of an earlier append learns it landed and does not act
 * twice. ADR 0014 acceptance requirement 6: nothing an action does happens before this returns.
 *
 * Purge is the one change that is not an append: a closed thread's events are rewritten to
 * content-free `thread.redacted` events at the same `seq` (coordinator/purge.ts in core), crash-safe
 * by rename, and the rewritten journal must replay to the closed thread with its content gone.
 */
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { ZodError } from "zod";
import {
  applyCoordinatorEvent,
  CoordinatorEventSchema,
  CoordinatorThreadIdSchema,
  featureEnabled,
  newId,
  OrreryError,
  purgeCoordinatorEvents,
  purgedCoordinatorThread,
  reduceCoordinatorThread,
  systemClock,
  type Clock,
  type CoordinatorEvent,
  type CoordinatorEventInput,
  type CoordinatorPurgeEventType,
  type CoordinatorThreadState,
  type FeatureContext,
  type Logger,
} from "@orrery/core";
import { JsonlLogDir } from "./jsonl-log.js";

/** The directory under a store root that holds coordinator thread journals. */
export const COORDINATOR_JOURNAL_DIR = "coordinator";

/** How many times an append re-checks after losing its sequence number to another writer. */
const APPEND_ATTEMPTS = 8;

const PURGE_ONLY: ReadonlySet<string> = new Set<CoordinatorPurgeEventType>(["thread.redacted"]);

/** The records `appendDurable` takes: the action gate's, a mandate's (#1894) and a watch's (#1895). */
export type CoordinatorActionEventInput = Extract<
  CoordinatorEventInput,
  {
    type:
      | "action.proposed"
      | "action.decided"
      | "action.started"
      | "action.executed"
      | "mandate.granted"
      | "mandate.used"
      | "mandate.ended"
      | "watch.set"
      | "watch.fired"
      | "watch.ended"
      | "watch.withheld"
      | "action.withdrawn";
  }
>;

const ACTION_TYPES: ReadonlySet<string> = new Set([
  "action.proposed",
  "action.decided",
  "action.started",
  "action.executed",
  "action.withdrawn",
]);

/**
 * The durable key of an action record: the action id and the record's kind (for a decision, which
 * one: an approval and its later lapse are two records of one action). One record per key. A
 * mandate's records (#1894) are keyed by the mandate id and the kind, and a use by its action too.
 */
export function coordinatorActionKey(event: { type: string; payload: unknown }): string | undefined {
  // A watch's records (#1895) by the watch id and the kind, and a fire by the run-log event it fired
  // for, so a fire written twice (a restart, a replay racing the live feed) lands once.
  if (event.type === "watch.withheld") {
    // A withheld fire by its fire id: withheld once.
    const payload = event.payload as { watchId?: unknown; fireId?: unknown };
    return typeof payload?.watchId === "string" && typeof payload.fireId === "string"
      ? `${payload.watchId}/${event.type}/${payload.fireId}`
      : undefined;
  }
  if (event.type === "watch.set" || event.type === "watch.ended" || event.type === "watch.fired") {
    const payload = event.payload as { watchId?: unknown; eventSeq?: unknown };
    if (typeof payload?.watchId !== "string") return undefined;
    if (event.type !== "watch.fired") return `${payload.watchId}/${event.type}`;
    return typeof payload.eventSeq === "number" ? `${payload.watchId}/${event.type}/${payload.eventSeq}` : undefined;
  }
  if (event.type === "mandate.granted" || event.type === "mandate.ended" || event.type === "mandate.used") {
    const payload = event.payload as { mandateId?: unknown; actionId?: unknown };
    if (typeof payload?.mandateId !== "string") return undefined;
    if (event.type !== "mandate.used") return `${payload.mandateId}/${event.type}`;
    return typeof payload.actionId === "string" ? `${payload.mandateId}/${event.type}/${payload.actionId}` : undefined;
  }
  if (!ACTION_TYPES.has(event.type)) return undefined;
  const payload = event.payload as { actionId?: unknown; decision?: unknown };
  if (typeof payload?.actionId !== "string") return undefined;
  return event.type === "action.decided"
    ? `${payload.actionId}/${event.type}/${String(payload.decision)}`
    : `${payload.actionId}/${event.type}`;
}

/** What a durable append came to: the record, and whether this call wrote it. */
export interface CoordinatorDurableAppend {
  event: CoordinatorEvent;
  /** False when the journal already held a record under the key: nothing was written, it was synced. */
  fresh: boolean;
}

export interface CoordinatorJournalOptions {
  clock?: Clock;
  logger?: Logger;
  /** Where the `coordinator` flag is read from; the process's environment by default. */
  features?: FeatureContext;
}

export interface CoordinatorJournal {
  /**
   * Check `input` against the thread's journal and append it. A change that does not apply is
   * refused with `COORDINATOR_INVALID` and nothing is written; a journal that kept moving under the
   * append is `RETRY_CONFLICT`.
   */
  append(threadId: string, input: CoordinatorEventInput): Promise<CoordinatorEvent>;
  /**
   * Append an action record durably, keyed by its action id (`coordinatorActionKey`): checked like
   * `append`, then flushed to disk before this returns. A record already under the key is answered
   * as it is (`fresh: false`), never written twice.
   */
  appendDurable(threadId: string, input: CoordinatorActionEventInput): Promise<CoordinatorDurableAppend>;
  /** Every event of the thread, in sequence order; `[]` for a thread never written. */
  read(threadId: string): Promise<CoordinatorEvent[]>;
  /** The journal folded into the thread. */
  state(threadId: string): Promise<CoordinatorThreadState>;
  /** The ids of the threads in this store. */
  list(): Promise<string[]>;
  /**
   * Remove a closed thread's content from its journal. Returns how many events were rewritten; `0`
   * when it was already purged. An open thread is refused with `COORDINATOR_INVALID`.
   */
  purge(threadId: string): Promise<number>;
}

/** Losing the sequence number to another writer between the check and the write. */
class SequenceMoved extends Error {}

/** Validation, the flag and retry are shared; storing `build(seq)` at exactly `seq` is the backend's. */
export abstract class BaseCoordinatorJournal implements CoordinatorJournal {
  protected readonly clock: Clock;
  private readonly features: FeatureContext;

  constructor(options: CoordinatorJournalOptions = {}) {
    this.clock = options.clock ?? systemClock;
    this.features = options.features ?? {};
  }

  /** Persist `build(seq)` as the next event of `threadId`. */
  protected abstract write(threadId: string, build: (seq: number) => CoordinatorEvent): Promise<CoordinatorEvent>;
  /**
   * Under the log's lock: answer the record `match` finds, or persist `build(seq)` when the log's
   * next sequence number is still `expectedSeq` (else `build` throws `SequenceMoved`); then flush.
   */
  protected abstract writeDurable(
    threadId: string,
    expectedSeq: number,
    match: (raw: unknown) => CoordinatorEvent | undefined,
    build: (seq: number) => CoordinatorEvent,
  ): Promise<CoordinatorDurableAppend>;
  protected abstract readEvents(threadId: string): Promise<CoordinatorEvent[]>;
  /**
   * Replace every event of `threadId` with `transform(events)`, one for one at the same `seq`,
   * atomically against appends; `undefined` leaves the journal untouched.
   */
  protected abstract rewrite(
    threadId: string,
    transform: (events: CoordinatorEvent[]) => CoordinatorEvent[] | undefined,
  ): Promise<void>;
  protected abstract keys(): Promise<string[]>;

  /** Refuses every call while the flag is off, before any I/O. */
  private check(threadId?: string): void {
    if (!featureEnabled("coordinator", this.features))
      throw new OrreryError("NOT_SUPPORTED", "the coordinator is off (incubating flag `coordinator`)");
    if (threadId !== undefined && !CoordinatorThreadIdSchema.safeParse(threadId).success)
      throw new OrreryError("COORDINATOR_INVALID", `"${threadId}" is not a coordinator thread id`, { threadId });
  }

  async read(threadId: string): Promise<CoordinatorEvent[]> {
    this.check(threadId);
    try {
      return await this.readEvents(threadId);
    } catch (error) {
      if (!(error instanceof ZodError)) throw error;
      throw new OrreryError(
        "COORDINATOR_INVALID",
        `coordinator thread ${threadId} holds a line that is not an event`,
        { threadId },
        { cause: error },
      );
    }
  }

  async state(threadId: string): Promise<CoordinatorThreadState> {
    const state = reduceCoordinatorThread(await this.read(threadId));
    // A journal answers only for the thread it is named after, so no copied file lends its owner.
    if (state.thread && state.thread.id !== threadId)
      throw new OrreryError("COORDINATOR_INVALID", `coordinator journal ${threadId} opens thread ${state.thread.id}`, {
        threadId,
      });
    return state;
  }

  async list(): Promise<string[]> {
    this.check();
    return (await this.keys()).filter((key) => CoordinatorThreadIdSchema.safeParse(key).success);
  }

  async append(threadId: string, input: CoordinatorEventInput): Promise<CoordinatorEvent> {
    this.check(threadId);
    // The input type leaves it out, but a caller past the type system must not write a record only
    // a purge may write. Checked again on a detached copy, so the caller changing its object later
    // changes nothing.
    refusePurgeOnly(threadId, input);
    let snapshot: CoordinatorEventInput;
    try {
      snapshot = structuredClone(input);
    } catch (error) {
      throw new OrreryError("COORDINATOR_INVALID", "a coordinator event is plain data", { threadId }, { cause: error });
    }
    refusePurgeOnly(threadId, snapshot);
    if (snapshot.type === "thread.opened" && snapshot.payload.threadId !== threadId)
      throw new OrreryError("COORDINATOR_INVALID", "a thread is opened in its own journal", { threadId });
    for (let attempt = 0; attempt < APPEND_ATTEMPTS; attempt++) {
      const current = await this.state(threadId);
      const parsed = CoordinatorEventSchema.safeParse({
        ...snapshot,
        id: newId("cev", this.clock.now()),
        seq: current.nextSeq,
        at: this.clock.isoNow(),
      });
      if (!parsed.success)
        throw new OrreryError("COORDINATOR_INVALID", `not a coordinator event: ${parsed.error.message}`, { threadId });
      const event = parsed.data;
      applyCoordinatorEvent(current, event); // throws COORDINATOR_INVALID: nothing is written
      try {
        return await this.write(threadId, (seq) => {
          if (seq !== event.seq) throw new SequenceMoved();
          return event;
        });
      } catch (error) {
        if (!(error instanceof SequenceMoved)) throw error;
      }
    }
    throw new OrreryError("RETRY_CONFLICT", `coordinator thread ${threadId} kept moving under this append; try again`, {
      threadId,
    });
  }

  async appendDurable(threadId: string, input: CoordinatorActionEventInput): Promise<CoordinatorDurableAppend> {
    this.check(threadId);
    let snapshot: CoordinatorActionEventInput;
    try {
      snapshot = structuredClone(input);
    } catch (error) {
      throw new OrreryError("COORDINATOR_INVALID", "a coordinator event is plain data", { threadId }, { cause: error });
    }
    const key = coordinatorActionKey(snapshot);
    if (key === undefined)
      throw new OrreryError("COORDINATOR_INVALID", `a ${String(snapshot.type)} event has no durable key`, { threadId });
    const match = (raw: unknown): CoordinatorEvent | undefined => {
      const parsed = CoordinatorEventSchema.safeParse(raw);
      return parsed.success && coordinatorActionKey(parsed.data) === key ? parsed.data : undefined;
    };
    for (let attempt = 0; attempt < APPEND_ATTEMPTS; attempt++) {
      const events = await this.read(threadId);
      const already = events.find((e) => match(e) !== undefined);
      let event: CoordinatorEvent | undefined;
      const current = reduceCoordinatorThread(events);
      if (!already) {
        if (current.thread && current.thread.id !== threadId)
          throw new OrreryError(
            "COORDINATOR_INVALID",
            `coordinator journal ${threadId} opens thread ${current.thread.id}`,
            {
              threadId,
            },
          );
        const parsed = CoordinatorEventSchema.safeParse({
          ...snapshot,
          id: newId("cev", this.clock.now()),
          seq: current.nextSeq,
          at: this.clock.isoNow(),
        });
        if (!parsed.success)
          throw new OrreryError("COORDINATOR_INVALID", `not a coordinator event: ${parsed.error.message}`, {
            threadId,
          });
        event = parsed.data;
        applyCoordinatorEvent(current, event); // throws COORDINATOR_INVALID: nothing is written
      }
      try {
        return await this.writeDurable(threadId, current.nextSeq, match, (seq) => {
          // The key was not in the journal this attempt read, and the journal moved since.
          if (!event || seq !== event.seq) throw new SequenceMoved();
          return event;
        });
      } catch (error) {
        if (!(error instanceof SequenceMoved)) throw error;
      }
    }
    throw new OrreryError("RETRY_CONFLICT", `coordinator thread ${threadId} kept moving under this append; try again`, {
      threadId,
    });
  }

  async purge(threadId: string): Promise<number> {
    this.check(threadId);
    let count = 0;
    await this.rewrite(threadId, (events) => {
      const before = reduceCoordinatorThread(events).thread;
      if (before && before.id !== threadId)
        throw new OrreryError("COORDINATOR_INVALID", `coordinator journal ${threadId} opens thread ${before.id}`, {
          threadId,
        });
      const purgedAt = this.clock.isoNow();
      const purged = purgeCoordinatorEvents(events, purgedAt); // refuses an open thread
      if (!purged || !before) return undefined;
      // A purge removes content and changes nothing else a reader sees.
      if (!isDeepStrictEqual(reduceCoordinatorThread(purged).thread, purgedCoordinatorThread(before, purgedAt)))
        throw new OrreryError("INTERNAL", `coordinator thread ${threadId}: the purged journal does not replay`, {
          threadId,
        });
      count = purged.length;
      return purged;
    });
    return count;
  }
}

function refusePurgeOnly(threadId: string, event: { type?: unknown }): void {
  if (typeof event.type === "string" && PURGE_ONLY.has(event.type))
    throw new OrreryError("COORDINATOR_INVALID", `a ${event.type} event is written by a purge, never appended`, {
      threadId,
    });
}

/**
 * Keeps its own copy of every event and hands out copies, as the file backend does by serializing:
 * nothing a caller does to an event it was given changes the history.
 */
export class InMemoryCoordinatorJournal extends BaseCoordinatorJournal {
  private readonly journals = new Map<string, CoordinatorEvent[]>();
  /** The keys of the durable appends that were flushed, in order (a re-answered key again): for tests. */
  readonly flushed: string[] = [];
  protected async writeDurable(
    threadId: string,
    expectedSeq: number,
    match: (raw: unknown) => CoordinatorEvent | undefined,
    build: (seq: number) => CoordinatorEvent,
  ): Promise<CoordinatorDurableAppend> {
    const list = this.journals.get(threadId) ?? [];
    const found = list.map((e) => match(structuredClone(e))).find((e) => e !== undefined);
    if (found) {
      this.flushed.push(coordinatorActionKey(found)!);
      return { event: found, fresh: false };
    }
    if (list.length !== expectedSeq) throw new SequenceMoved();
    const event = build(list.length);
    list.push(structuredClone(event));
    this.journals.set(threadId, list);
    this.flushed.push(coordinatorActionKey(event)!);
    return { event: structuredClone(event), fresh: true };
  }
  protected async write(threadId: string, build: (seq: number) => CoordinatorEvent): Promise<CoordinatorEvent> {
    const list = this.journals.get(threadId) ?? [];
    const event = build(list.length);
    list.push(structuredClone(event));
    this.journals.set(threadId, list);
    return structuredClone(event);
  }
  protected async readEvents(threadId: string): Promise<CoordinatorEvent[]> {
    return structuredClone(this.journals.get(threadId) ?? []);
  }
  protected async rewrite(
    threadId: string,
    transform: (events: CoordinatorEvent[]) => CoordinatorEvent[] | undefined,
  ): Promise<void> {
    const replaced = transform(structuredClone(this.journals.get(threadId) ?? []));
    if (replaced) this.journals.set(threadId, structuredClone(replaced));
  }
  protected async keys(): Promise<string[]> {
    return [...this.journals.keys()].sort();
  }
}

/** `<dir>/coordinator/<threadId>.jsonl`, one JSON event per line. */
export class JsonlCoordinatorJournal extends BaseCoordinatorJournal {
  private readonly logs: JsonlLogDir;
  constructor(dir: string, options: CoordinatorJournalOptions = {}) {
    super(options);
    // Constructing touches nothing on disk; the directory is made by the first append the flag allows.
    this.logs = new JsonlLogDir(join(dir, COORDINATOR_JOURNAL_DIR), options.logger ? { logger: options.logger } : {});
  }
  protected write(threadId: string, build: (seq: number) => CoordinatorEvent): Promise<CoordinatorEvent> {
    return this.logs.append(threadId, build);
  }
  protected async writeDurable(
    threadId: string,
    expectedSeq: number,
    match: (raw: unknown) => CoordinatorEvent | undefined,
    build: (seq: number) => CoordinatorEvent,
  ): Promise<CoordinatorDurableAppend> {
    const { record, fresh } = await this.logs.appendDurableUnique(threadId, {
      expectedSeq,
      stale: () => new SequenceMoved(),
      findExisting: match,
      build,
    });
    return { event: record, fresh };
  }
  protected readEvents(threadId: string): Promise<CoordinatorEvent[]> {
    return this.logs.readCommitted(threadId, CoordinatorEventSchema);
  }
  protected async rewrite(
    threadId: string,
    transform: (events: CoordinatorEvent[]) => CoordinatorEvent[] | undefined,
  ): Promise<void> {
    await this.logs.rewrite(threadId, CoordinatorEventSchema, transform);
  }
  protected keys(): Promise<string[]> {
    return this.logs.keys();
  }
}
