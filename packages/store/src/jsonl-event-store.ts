/**
 * File-backed event store: one newline-delimited JSON file per run under
 * `<dir>/runs/<runId>.jsonl`. Simple, greppable, and safe to commit alongside
 * artifacts if a team wants run history in git.
 *
 * Sequencing, locking and torn-line recovery live in `JsonlLogDir`, shared
 * with the plan journal.
 */
import { join } from "node:path";
import { createHash } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import {
  newId,
  OrreryError,
  OrreryEventSchema,
  EventJournalCorrelationSchema,
  type EventJournalCorrelation,
  type Clock,
  type Logger,
  type OrreryEvent,
  type OrreryEventInput,
} from "@orrery/core";
import {
  BaseEventStore,
  USAGE_NEEDLES,
  matchesRange,
  type EventRange,
  type DurableEventAppend,
  type EventObservation,
} from "./event-store.js";
import { JsonlLogDir } from "./jsonl-log.js";

export class JsonlEventStore extends BaseEventStore {
  private readonly logs: JsonlLogDir;

  constructor(dir: string, clock?: Clock, logger?: Logger) {
    super(clock);
    this.logs = new JsonlLogDir(join(dir, "runs"), { ...(logger ? { logger } : {}) });
  }

  protected write(runId: string, build: (seq: number) => OrreryEvent): Promise<OrreryEvent> {
    return this.logs.append(runId, build);
  }

  async readObservation(runId: string, limits: { maxEvents: number; maxBytes: number }): Promise<EventObservation> {
    const bounds = { maxRecords: limits.maxEvents, maxBytes: limits.maxBytes };
    const read = () => {
      const ids = new Set<string>();
      return this.logs.readObservation(runId, bounds, {
        parse: (raw) => {
          const event = OrreryEventSchema.parse(raw);
          if (event.runId !== runId || ids.has(event.id))
            throw new OrreryError("RUN_STATE", "Event observation identity is inconsistent");
          ids.add(event.id);
          return event;
        },
      });
    };
    const digest = (events: readonly OrreryEvent[]) => {
      const hash = createHash("sha256");
      for (const event of events) hash.update(JSON.stringify(event)).update("\n");
      return hash.digest("hex");
    };
    const events = await read();
    const expected = digest(events);
    return {
      events,
      verifyUnchanged: async () => {
        if (digest(await read()) !== expected)
          throw new OrreryError("RUN_STATE", "Event observation history changed", { reason: "observation-changed" });
      },
    };
  }
  /** Caller holds the run fence; the shared journal lock supplies sequence CAS and deduplication. */
  async appendDurableUnique(input: OrreryEventInput, options: DurableEventAppend): Promise<OrreryEvent> {
    const snapshot = structuredClone(input);
    const correlation = structuredClone(options.correlation);
    const { record, fresh } = await this.logs.appendDurableUnique(snapshot.runId, {
      expectedSeq: options.expectedSeq + 1,
      stale: () =>
        new OrreryError(
          correlation.kind === "continuation" ? "CONTINUATION_STALE" : "REVISION_STALE",
          "The durable journal boundary changed",
        ),
      findExisting: async (raw) => {
        const event = OrreryEventSchema.parse(raw);
        const journal = event.journal;
        if (
          !journal ||
          journal.kind !== correlation.kind ||
          journal.id !== correlation.id ||
          journal.revision !== correlation.revision
        )
          return undefined;
        if (event.runId !== snapshot.runId || event.type !== snapshot.type || !(await options.equivalent(event)))
          throw new OrreryError("RETRY_CONFLICT", "The durable journal correlation has different material");
        return event;
      },
      build: (seq) =>
        OrreryEventSchema.parse({
          ...snapshot,
          journal: correlation,
          id: newId("evt", this.clock.now()),
          seq,
          at: this.clock.isoNow(),
        }),
    });
    if (fresh) this.publish(record);
    return record;
  }

  async synchronizeJournal(runId: string, correlation: EventJournalCorrelation): Promise<void> {
    const expected = EventJournalCorrelationSchema.parse(correlation);
    await this.logs.synchronizeExisting(runId, (raw) => {
      const event = OrreryEventSchema.parse(raw);
      if (event.runId !== runId) throw new OrreryError("RUN_STATE", "Durable journal run identity is inconsistent");
      const journal = event.journal;
      return journal?.kind === expected.kind && journal.id === expected.id && journal.revision === expected.revision;
    });
  }

  async synchronizeEvent(expected: OrreryEvent): Promise<OrreryEvent> {
    const snapshot = OrreryEventSchema.parse(structuredClone(expected));
    let verified: OrreryEvent | undefined;
    await this.logs.synchronizeExisting(snapshot.runId, (raw) => {
      const event = OrreryEventSchema.parse(raw);
      if (event.runId !== snapshot.runId)
        throw new OrreryError("RUN_STATE", "Durable event run identity is inconsistent");
      if (event.id !== snapshot.id && event.seq !== snapshot.seq) return false;
      if (!isDeepStrictEqual(event, snapshot))
        throw new OrreryError("RUN_STATE", "The durable event has different material");
      verified = event;
      return true;
    });
    if (!verified) throw new OrreryError("RUN_STATE", "The durable event is missing");
    return verified;
  }

  read(runId: string): Promise<OrreryEvent[]> {
    return this.logs.read(runId, OrreryEventSchema);
  }
  /**
   * Filters on the raw line before parsing: `agent.update` lines carry the
   * bulk of a log and zod-parsing them to throw them away dominates listings.
   * The substring test only pre-selects - every surviving line is parsed and
   * its type re-checked, so a payload that happens to contain the needle is
   * harmless.
   */
  override async readTypes(runId: string, types: readonly OrreryEvent["type"][]): Promise<OrreryEvent[]> {
    const needles = types.map((t) => `"type":"${t}"`);
    const out: OrreryEvent[] = [];
    for (const line of await this.logs.lines(runId)) {
      if (!needles.some((n) => line.includes(n))) continue;
      const event = this.logs.parseLine(runId, line, OrreryEventSchema);
      if (event && types.includes(event.type)) out.push(event);
    }
    return out;
  }
  /**
   * A page without the log: `after` scans forward from the start and `before` scans backward
   * from the end, and either stops as soon as it has `limit` matching events. The same
   * pre-parse substring test as `readTypes` throws away the `agent.update` bulk before zod
   * sees it, so the events skipped on the way to the page cost a `String.includes` each.
   *
   * The cost is the distance from whichever end the scan starts at - documented on
   * `JsonlLogDir.scanLinesBackward`, and the reason a backward page is the cheap one: the
   * timeline pages back from the live tail. Reading a torn tail is `read()`'s problem
   * exactly, because it is the same `parseLine`: the torn line is not JSON, it is skipped
   * with a warning, and it is never part of a page.
   */
  override async readRange(runId: string, range: EventRange = {}): Promise<OrreryEvent[]> {
    const { after, before, limit, since } = range;
    const needles = range.types?.length ? range.types.map((t) => `"type":"${t}"`) : undefined;
    const accept = (line: string): OrreryEvent | undefined => {
      if (needles && !needles.some((n) => line.includes(n))) return undefined;
      if (
        range.usageUpdatesOnly &&
        line.includes('"type":"agent.update"') &&
        !USAGE_NEEDLES.some((n) => line.includes(n))
      )
        return undefined;
      if (range.recordHolds !== undefined && !line.includes(range.recordHolds)) return undefined;
      const event = this.logs.parseLine(runId, line, OrreryEventSchema);
      return event && matchesRange(event, range) ? event : undefined;
    };
    const out: OrreryEvent[] = [];
    const enough = () => limit !== undefined && out.length >= limit;
    if (before !== undefined) {
      // Sequence numbers have no gaps, so the newest record says how many lines `since` is away.
      // Only once that many have passed is a line parsed to see that it is there.
      let left: number | undefined;
      const reached = (line: string): boolean => {
        if (since === undefined) return false;
        if (left !== undefined && --left > 0) return false;
        const seq = this.logs.parseLine(runId, line, OrreryEventSchema)?.seq;
        if (seq === undefined) return false;
        left = seq - since;
        return left <= 0;
      };
      await this.logs.scanLinesBackward(runId, (line) => {
        if (reached(line)) return false;
        const event = accept(line);
        if (event && event.seq < before) out.push(event);
        return !enough();
      });
      out.reverse();
    } else {
      await this.logs.scanLines(runId, (line) => {
        const event = accept(line);
        if (event && (after === undefined || event.seq > after)) out.push(event);
        return !enough();
      });
    }
    return out;
  }

  /** The last record's `seq`, from the end of the file: one chunk, whatever the log's size. */
  override async lastSeq(runId: string): Promise<number | undefined> {
    let seq: number | undefined;
    await this.logs.scanLinesBackward(runId, (line) => {
      const event = this.logs.parseLine(runId, line, OrreryEventSchema);
      if (!event) return true;
      seq = event.seq;
      return false;
    });
    return seq;
  }

  revision(runId: string): Promise<string | undefined> {
    return this.logs.revision(runId);
  }

  listRuns(): Promise<string[]> {
    return this.logs.keys();
  }
}
