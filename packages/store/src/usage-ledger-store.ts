/**
 * The usage ledger's journal (#345, incubating flag `usage-ledger`): append-only JSONL under
 * `<store>/usage/`, one file for each UTC month a turn started in (`2026-12.jsonl`), so reading a
 * window opens only its months. All revisions of a turn are in one file: `record` refuses an entry that
 * says anything else than the one held about what turn it is, its start included, in whichever month.
 *
 * `record` compares each entry with the one that stands, under the ledger's lock, and writes only what
 * is new, corrected or read further on (`usageRevision`). Recording a run again, from this process or
 * another, adds nothing. An old revision stays in the file, which is the trace of an adjustment.
 *
 * `recordRun` then adds a receipt to `usage/runs.jsonl`: how far the run's log was read, and a digest of
 * its records. It is written last, so a run read while it went on, or whose recording was cut short
 * between two months, has none that fits its log and records, and `receipts` and `recorded` say so.
 *
 * A run is recorded from one log. When another took its place (a store put back from a backup, say), the
 * turns held are not of it, or go past it: `recordRun` refuses, and they stay as the history of the old one.
 *
 * A last line with no newline was never acknowledged: reads leave it out and the next write removes
 * it. Any other line that is not a record means the file is damaged; it is refused (`USAGE_INVALID`)
 * rather than skipped, because a sum without it would look complete. The run logs still hold what the
 * file did: with the damaged file moved away, recording the runs again writes it anew.
 *
 * Files on every backend, in a directory an older Orrery never opens. With the flag off every call is
 * refused before any I/O, and a read never creates the directory.
 */
import { createHash, type Hash } from "node:crypto";
import { mkdir, readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import {
  currentUsage,
  featureEnabled,
  inUsageWindow,
  OrreryError,
  runUsageEntries,
  systemClock,
  USAGE_LEDGER_EVENT_TYPES,
  USAGE_LEDGER_FLAG,
  UsageEntrySchema,
  UsageReceiptSchema,
  UsageRecordSchema,
  usageRevision,
  usageTurnConflict,
  type Clock,
  type FeatureContext,
  type Logger,
  type UsageEntry,
  type UsageReceipt,
  type UsageRecord,
  type UsageWindow,
} from "@orrery/core";
import type { EventStore } from "./event-store.js";
import { withFileLock } from "./file-lock.js";
import { JsonlLogDir, type LockedJsonlLog } from "./jsonl-log.js";

/** The directory under a store root that holds the ledger. */
export const USAGE_LEDGER_DIR = "usage";

export interface UsageLedgerOptions {
  clock?: Clock;
  logger?: Logger;
  /** Where the flag is read from; the process's environment by default. */
  features?: FeatureContext;
}

const NEWLINE = 0x0a;
/** The receipts' log, beside the months. */
const RECEIPTS = "runs";
/** What entries are made from. */
const READ = { types: USAGE_LEDGER_EVENT_TYPES, usageUpdatesOnly: true } as const;
const MONTH = /^\d{4}-\d{2}$/;
/** `<runId>#<seq>`: the run is in the id, so one id cannot be of two runs. */
const isIdOf = ({ id, runId }: UsageEntry): boolean =>
  id.startsWith(`${runId}#`) && /^\d+$/.test(id.slice(runId.length + 1));
const monthOf = (at: string): string => new Date(at).toISOString().slice(0, 7);

const NO_RECORDS = createHash("sha256").digest("hex");

/** Entries by their id. Given more than once, all are of one turn. */
type Turns = ReadonlyMap<string, UsageEntry[]>;

function turnsOf(entries: readonly UsageEntry[]): Turns {
  const turns = new Map<string, UsageEntry[]>();
  for (const given of entries) {
    const entry = UsageEntrySchema.parse(given);
    if (!isIdOf(entry)) throw conflict(entry, "runId");
    const same = turns.get(entry.id) ?? [];
    sameTurn(same[0], entry);
    turns.set(entry.id, [...same, entry]);
  }
  return turns;
}

const otherLog = (runId: string) =>
  new OrreryError("USAGE_INVALID", `run ${runId}: its log is not the one its usage was recorded from`, { runId });

export class UsageLedger {
  private readonly logs: JsonlLogDir;
  private readonly clock: Clock;
  private readonly features: FeatureContext;
  /** Recordings from this process queue, so only one of them contends for the lock at a time. */
  private recording: Promise<unknown> = Promise.resolve();

  constructor(dir: string, options: UsageLedgerOptions = {}) {
    this.logs = new JsonlLogDir(join(dir, USAGE_LEDGER_DIR), options.logger ? { logger: options.logger } : {});
    this.clock = options.clock ?? systemClock;
    this.features = options.features ?? {};
  }

  /**
   * Record what `runId`'s log says its turns used. Answers how many entries were new or corrected.
   * `USAGE_INVALID`, with nothing written, when the ledger has the run from another log than this one.
   */
  async recordRun(events: Pick<EventStore, "readRange">, runId: string): Promise<number> {
    this.check();
    return this.locked(async (stillHeld) => {
      // Read under the lock, so what was recorded before can only be of less of this log, or of another.
      const read = await events.readRange(runId, READ);
      const last = read.at(-1);
      if (!last) throw new OrreryError("RUN_NOT_FOUND", `run ${runId} has no events`);
      const { records: receipts } = replay(RECEIPTS, await this.bytes(RECEIPTS), UsageReceiptSchema);
      const held = receipts.findLast((receipt) => receipt.runId === runId);
      if (held && !read.some((event) => event.seq === held.seq && event.id === held.eventId)) throw otherLog(runId);
      const changed = await this.write(turnsOf(runUsageEntries(read)), stillHeld, runId);
      await this.receive({ runId, seq: last.seq, eventId: last.id }, stillHeld);
      return changed;
    });
  }

  /**
   * Write the entries that are new, corrected or read further on, and answer how many were new or
   * corrected, once they are on disk. `USAGE_INVALID`, with nothing written, for an entry that is not
   * of the turn its id names.
   */
  async record(entries: readonly UsageEntry[]): Promise<number> {
    this.check();
    const turns = turnsOf(entries);
    return turns.size === 0 ? 0 : this.locked((stillHeld) => this.write(turns, stillHeld));
  }

  /** One lock over all months: no month's own could keep a turn out of two of them. */
  private locked<T>(work: (stillHeld: () => Promise<void>) => Promise<T>): Promise<T> {
    const next = this.recording.then(async () => {
      await mkdir(this.logs.dir, { recursive: true });
      return withFileLock(join(this.logs.dir, "record.lock"), work);
    });
    this.recording = next.catch(() => undefined);
    return next;
  }

  /** `whole`: the run whose log these are all the turns of. */
  private async write(turns: Turns, stillHeld: () => Promise<void>, whole?: string): Promise<number> {
    await this.checkTurns(turns, whole);
    const months = new Map<string, UsageEntry[]>();
    for (const entry of [...turns.values()].flat()) {
      const month = monthOf(entry.at);
      months.set(month, [...(months.get(month) ?? []), entry]);
    }
    let changed = 0;
    for (const [month, of] of months) changed += await this.append(month, of, stillHeld);
    return changed;
  }

  /**
   * Refuses an entry whose turn is held as another one, looking in every month that names its run; and a
   * turn held of the run `whole` that its log does not have as it is, or that was read further on than it goes.
   */
  private async checkTurns(turns: Turns, whole?: string): Promise<void> {
    const runs = new Set([...turns.values()].map(([entry]) => entry!.runId));
    if (whole !== undefined) runs.add(whole);
    for (const month of await this.months({}))
      for (const { entry } of replay(month, await this.bytes(month, [...runs])).records) {
        const next = turns.get(entry.id)?.[0];
        if (entry.runId !== whole) {
          if (next) sameTurn(entry, next);
        } else if (!next || next.throughSeq < entry.throughSeq || usageTurnConflict(entry, next)) throw otherLog(whole);
      }
  }

  /** `ledgerHeld`: throws once the ledger's lock is another's, whose writer may have put a turn elsewhere. */
  private append(month: string, entries: readonly UsageEntry[], ledgerHeld: () => Promise<void>): Promise<number> {
    return this.logs.withLockedLog(month, async (log) => {
      const { records, end } = replay(month, log.bytes);
      const current = currentUsage(records);
      const recordedAt = this.clock.isoNow();
      const lines: string[] = [];
      let changed = 0;
      for (const entry of entries) {
        const held = current.get(entry.id);
        const next = usageRevision(held, entry);
        if (!next) continue;
        const record: UsageRecord = { v: 1, revision: next.revision, recordedAt, entry: next.entry };
        current.set(entry.id, record);
        lines.push(JSON.stringify(record) + "\n");
        if (next.revision !== held?.revision) changed++;
      }
      await extend(log, end, lines, ledgerHeld);
      return changed;
    });
  }

  private async receive(read: Pick<UsageReceipt, "runId" | "seq" | "eventId">, ledgerHeld: () => Promise<void>) {
    const digest = (await this.digests(read.runId)).get(read.runId) ?? NO_RECORDS;
    await this.logs.withLockedLog(RECEIPTS, async (log) => {
      const { records: receipts, end } = replay(RECEIPTS, log.bytes, UsageReceiptSchema);
      const held = receipts.findLast((receipt) => receipt.runId === read.runId);
      if (held?.seq === read.seq && held.eventId === read.eventId && held.digest === digest) return;
      const receipt: UsageReceipt = { v: 1, ...read, digest, recordedAt: this.clock.isoNow() };
      await extend(log, end, [JSON.stringify(receipt) + "\n"], ledgerHeld);
    });
  }

  /** The entries that stand for turns started in `window`, in the order the turns started. */
  async entries(window: UsageWindow = {}): Promise<UsageEntry[]> {
    const out: UsageEntry[] = [];
    for (const month of await this.months(window))
      for (const { entry } of currentUsage(await this.records(month)).values())
        if (inUsageWindow(entry, window)) out.push(entry);
    return out.sort((a, b) => Date.parse(a.at) - Date.parse(b.at) || (a.id < b.id ? -1 : 1));
  }

  /** The last receipt of each run whose records are the ones it was written for. */
  async receipts(): Promise<Map<string, UsageReceipt>> {
    this.check();
    // Before the months: a receipt is written after its records.
    const receipts = replay(RECEIPTS, await this.bytes(RECEIPTS), UsageReceiptSchema).records;
    const held = await this.digests();
    const latest = new Map(receipts.map((receipt) => [receipt.runId, receipt]));
    for (const { runId, digest } of [...latest.values()])
      if ((held.get(runId) ?? NO_RECORDS) !== digest) latest.delete(runId);
    return latest;
  }

  /** The digest of the records of each run that has some, or of `only` that one. */
  private async digests(only?: string): Promise<Map<string, string>> {
    const hashes = new Map<string, Hash>();
    for (const month of await this.months({})) {
      const { records, lines } = replay(month, await this.bytes(month, only === undefined ? undefined : [only]));
      for (const [i, { entry }] of records.entries()) {
        if (only !== undefined && entry.runId !== only) continue;
        let hash = hashes.get(entry.runId);
        if (!hash) hashes.set(entry.runId, (hash = createHash("sha256")));
        hash.update(`${lines[i]}\n`);
      }
    }
    return new Map([...hashes].map(([runId, hash]) => [runId, hash.digest("hex")]));
  }

  /** Whether the run's log has the event of its `receipt`, and nothing after it that entries are made from. */
  async recorded(
    events: Pick<EventStore, "readRange">,
    { runId, seq, eventId }: Pick<UsageReceipt, "runId" | "seq" | "eventId">,
  ): Promise<boolean> {
    const since = await events.readRange(runId, { ...READ, before: Number.MAX_SAFE_INTEGER, since: seq - 1 });
    return since.length === 1 && since[0]!.id === eventId;
  }

  /**
   * Every record of one entry, oldest first: how its figures came to be what they are. One at the
   * revision before it is the same figures, read further on.
   */
  async history(entry: Pick<UsageEntry, "id" | "at">): Promise<UsageRecord[]> {
    this.check();
    return (await this.records(monthOf(entry.at))).filter((r) => r.entry.id === entry.id);
  }

  private async months({ from, to }: UsageWindow): Promise<string[]> {
    this.check();
    let names: string[];
    try {
      names = await readdir(this.logs.dir);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    return names
      .flatMap((name) => (name.endsWith(".jsonl") ? [name.slice(0, -".jsonl".length)] : []))
      .filter((m) => MONTH.test(m) && (!from || m >= monthOf(from)) && (!to || m <= monthOf(to)))
      .sort();
  }

  private async records(month: string): Promise<UsageRecord[]> {
    return replay(month, await this.bytes(month)).records;
  }

  /** Nothing for a file that is not there, or that names none of `runs`. */
  private async bytes(log: string, runs?: readonly string[]): Promise<Buffer> {
    try {
      const bytes = await readFile(this.logs.file(log));
      const named = !runs || runs.some((runId) => bytes.includes(`"runId":${JSON.stringify(runId)}`));
      return named ? bytes : Buffer.alloc(0);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return Buffer.alloc(0);
      throw error;
    }
  }

  private check(): void {
    if (!featureEnabled(USAGE_LEDGER_FLAG, this.features))
      throw new OrreryError("NOT_SUPPORTED", `the usage ledger is off (incubating flag \`${USAGE_LEDGER_FLAG}\`)`);
  }
}

const conflict = (entry: UsageEntry, field: string) =>
  new OrreryError("USAGE_INVALID", `usage entry ${entry.id}: its ${field} is not that of the turn`, {
    id: entry.id,
    field,
  });

/** Throws unless `next` is of the turn `held` is of. */
function sameTurn(held: UsageEntry | undefined, next: UsageEntry): void {
  const field = held && usageTurnConflict(held, next);
  if (field) throw conflict(next, field);
}

/** Write `lines` after the first `end` bytes, while both the log's lock and the ledger's are held. */
async function extend(log: LockedJsonlLog, end: number, lines: string[], ledgerHeld: () => Promise<void>) {
  if (lines.length === 0) return;
  const stillHeld = async () => {
    await ledgerHeld();
    await log.stillHeld();
  };
  if (end < log.bytes.length) {
    await stillHeld();
    await log.truncate(end);
  }
  await stillHeld();
  await log.append(lines.join(""));
  await log.sync();
}

interface Replayed<T> {
  records: T[];
  /** What they were read from, one for each. */
  lines: string[];
  end: number;
}

/** The acknowledged records of a file, and where they end. */
function replay(month: string, bytes: Buffer): Replayed<UsageRecord>;
function replay(name: string, bytes: Buffer, schema: typeof UsageReceiptSchema): Replayed<UsageReceipt>;
function replay(
  name: string,
  bytes: Buffer,
  schema: typeof UsageRecordSchema | typeof UsageReceiptSchema = UsageRecordSchema,
): Replayed<UsageRecord | UsageReceipt> {
  const end = bytes.lastIndexOf(NEWLINE) + 1;
  const lines = bytes.subarray(0, end).toString("utf8").split("\n").slice(0, -1);
  const records = lines.map((line, i) => {
    let value: unknown;
    try {
      value = JSON.parse(line);
    } catch {
      value = undefined;
    }
    const parsed = schema.safeParse(value);
    if (parsed.success) return parsed.data;
    throw new OrreryError("USAGE_INVALID", `usage ledger ${name}: line ${i + 1} is not a usage record`, {
      ...(name === RECEIPTS ? {} : { month: name }),
      line: i + 1,
    });
  });
  return { records, lines, end };
}
