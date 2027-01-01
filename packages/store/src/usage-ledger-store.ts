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
 * `recordRun` then adds a receipt to `usage/runs.jsonl`: how far the run's log was read, and how many
 * records of it there are. It is written last, so a run read while it went on, or whose recording was cut
 * short between two months, has none that fits its log, and `recorded` says so.
 *
 * A last line with no newline was never acknowledged: reads leave it out and the next write removes
 * it. Any other line that is not a record means the file is damaged; it is refused (`USAGE_INVALID`)
 * rather than skipped, because a sum without it would look complete. The run logs still hold what the
 * file did: with the damaged file moved away, recording the runs again writes it anew.
 *
 * Files on every backend, in a directory an older Orrery never opens. With the flag off every call is
 * refused before any I/O, and a read never creates the directory.
 */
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

/** How far a run's log was read. */
type Read = Pick<UsageReceipt, "runId" | "seq" | "eventId">;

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

  /** Record what `runId`'s log says its turns used. Answers how many entries were new or corrected. */
  async recordRun(events: Pick<EventStore, "readRange">, runId: string): Promise<number> {
    this.check();
    const read = await events.readRange(runId, READ);
    const last = read.at(-1);
    if (!last) throw new OrreryError("RUN_NOT_FOUND", `run ${runId} has no events`);
    return this.write(runUsageEntries(read), { runId, seq: last.seq, eventId: last.id });
  }

  /**
   * Write the entries that are new, corrected or read further on, and answer how many were new or
   * corrected, once they are on disk. `USAGE_INVALID`, with nothing written, for an entry that is not
   * of the turn its id names.
   */
  async record(entries: readonly UsageEntry[]): Promise<number> {
    this.check();
    return this.write(entries);
  }

  private async write(entries: readonly UsageEntry[], read?: Read): Promise<number> {
    const months = new Map<string, UsageEntry[]>();
    const starts = new Map<string, UsageEntry>();
    for (const given of entries) {
      const entry = UsageEntrySchema.parse(given);
      if (!isIdOf(entry)) throw conflict(entry, "runId");
      sameTurn(starts.get(entry.id), entry);
      starts.set(entry.id, entry);
      const month = monthOf(entry.at);
      months.set(month, [...(months.get(month) ?? []), entry]);
    }
    if (months.size === 0 && !read) return 0;
    const next = this.recording.then(async () => {
      await mkdir(this.logs.dir, { recursive: true });
      // One lock over all months: no month's own could keep a turn out of two of them.
      return withFileLock(join(this.logs.dir, "record.lock"), async (stillHeld) => {
        let records = await this.checkTurns(starts, read?.runId);
        let changed = 0;
        for (const [month, of] of months) {
          const appended = await this.append(month, of, stillHeld);
          changed += appended.changed;
          records += appended.records;
        }
        if (read) await this.receive({ ...read, records }, stillHeld);
        return changed;
      });
    });
    this.recording = next.catch(() => undefined);
    return next;
  }

  /**
   * Refuses an entry whose turn is held as another one, looking in every month that names its run. Answers
   * how many records of `runId` there are.
   */
  private async checkTurns(entries: ReadonlyMap<string, UsageEntry>, runId?: string): Promise<number> {
    const ids = new Set([...entries.values()].map((e) => e.runId));
    if (runId !== undefined) ids.add(runId);
    const runs = [...ids].map((id) => `"runId":${JSON.stringify(id)}`);
    let records = 0;
    for (const month of await this.months({})) {
      const bytes = await readFile(this.logs.file(month));
      if (!runs.some((run) => bytes.includes(run))) continue;
      for (const { entry } of replay(month, bytes).records) {
        const next = entries.get(entry.id);
        if (next) sameTurn(entry, next);
        if (entry.runId === runId) records++;
      }
    }
    return records;
  }

  /** `ledgerHeld`: throws once the ledger's lock is another's, whose writer may have put a turn elsewhere. */
  private append(
    month: string,
    entries: readonly UsageEntry[],
    ledgerHeld: () => Promise<void>,
  ): Promise<{ changed: number; records: number }> {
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
      return { changed, records: lines.length };
    });
  }

  private receive(read: Read & { records: number }, ledgerHeld: () => Promise<void>): Promise<void> {
    return this.logs.withLockedLog(RECEIPTS, async (log) => {
      const { records: receipts, end } = replay(RECEIPTS, log.bytes, UsageReceiptSchema);
      const held = receipts.findLast((receipt) => receipt.runId === read.runId);
      if (held?.seq === read.seq && held.eventId === read.eventId && held.records === read.records) return;
      const receipt: UsageReceipt = { v: 1, ...read, recordedAt: this.clock.isoNow() };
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

  /** The last receipt of each run whose records are all still there. */
  async receipts(): Promise<Map<string, UsageReceipt>> {
    this.check();
    // Before the months: a receipt is written after the records it counts.
    const receipts = replay(RECEIPTS, await this.bytes(RECEIPTS), UsageReceiptSchema).records;
    const held = new Map<string, number>();
    for (const month of await this.months({}))
      for (const { entry } of await this.records(month)) held.set(entry.runId, (held.get(entry.runId) ?? 0) + 1);
    const latest = new Map(receipts.map((receipt) => [receipt.runId, receipt]));
    for (const { runId, records } of [...latest.values()]) if ((held.get(runId) ?? 0) < records) latest.delete(runId);
    return latest;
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

  private async bytes(log: string): Promise<Buffer> {
    try {
      return await readFile(this.logs.file(log));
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
  return { records, end };
}
