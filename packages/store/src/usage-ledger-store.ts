/**
 * The usage ledger's journal (#345, incubating flag `usage-ledger`): append-only JSONL under
 * `<store>/usage/`, one file for each UTC month a turn started in (`2026-12.jsonl`), so reading a
 * window opens only its months. A turn's start never changes, so all revisions of it are in one file.
 *
 * `record` compares each entry with the one that stands, under the file's lock, and writes only what
 * is new or corrected (`usageRevision`). Recording a run again, from this process or another, adds
 * nothing. An old revision stays in the file, which is the trace of an adjustment.
 *
 * A last line with no newline was never acknowledged: reads leave it out and the next write removes
 * it. Any other line that is not a record means the file is damaged; it is refused (`USAGE_INVALID`)
 * rather than skipped, because a sum without it would look complete. The run logs still hold what the
 * file did: with the damaged file moved away, recording the runs again writes it anew.
 *
 * Files on every backend, in a directory an older Orrery never opens. With the flag off every call is
 * refused before any I/O, and a read never creates the directory.
 */
import { readdir, readFile } from "node:fs/promises";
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
  UsageRecordSchema,
  usageRevision,
  type Clock,
  type FeatureContext,
  type Logger,
  type UsageEntry,
  type UsageRecord,
  type UsageWindow,
} from "@orrery/core";
import type { EventStore } from "./event-store.js";
import { JsonlLogDir } from "./jsonl-log.js";

/** The directory under a store root that holds the ledger. */
export const USAGE_LEDGER_DIR = "usage";

export interface UsageLedgerOptions {
  clock?: Clock;
  logger?: Logger;
  /** Where the flag is read from; the process's environment by default. */
  features?: FeatureContext;
}

const NEWLINE = 0x0a;
const MONTH = /^\d{4}-\d{2}$/;
const monthOf = (at: string): string => new Date(at).toISOString().slice(0, 7);

export class UsageLedger {
  private readonly logs: JsonlLogDir;
  private readonly clock: Clock;
  private readonly features: FeatureContext;

  constructor(dir: string, options: UsageLedgerOptions = {}) {
    this.logs = new JsonlLogDir(join(dir, USAGE_LEDGER_DIR), options.logger ? { logger: options.logger } : {});
    this.clock = options.clock ?? systemClock;
    this.features = options.features ?? {};
  }

  /** Record what `runId`'s log says its turns used. Answers how many entries were new or corrected. */
  async recordRun(events: Pick<EventStore, "readRange">, runId: string): Promise<number> {
    this.check();
    const read = await events.readRange(runId, { types: USAGE_LEDGER_EVENT_TYPES, usageUpdatesOnly: true });
    // The last event read, not the log's last: a later one that changes no figure changes no entry.
    return this.record(runUsageEntries(read, read.at(-1)?.seq ?? 0));
  }

  /** Write the entries that are new or corrected, and answer how many, once they are on disk. */
  async record(entries: readonly UsageEntry[]): Promise<number> {
    this.check();
    const months = new Map<string, UsageEntry[]>();
    for (const given of entries) {
      const entry = UsageEntrySchema.parse(given);
      const month = monthOf(entry.at);
      months.set(month, [...(months.get(month) ?? []), entry]);
    }
    let written = 0;
    for (const [month, of] of months)
      written += await this.logs.withLockedLog(month, async (log) => {
        const { records, end } = replay(month, log.bytes);
        const current = currentUsage(records);
        const recordedAt = this.clock.isoNow();
        const lines: string[] = [];
        for (const entry of of) {
          const next = usageRevision(current.get(entry.id), entry);
          if (!next) continue;
          const record: UsageRecord = { v: 1, revision: next.revision, recordedAt, entry: next.entry };
          current.set(entry.id, record);
          lines.push(JSON.stringify(record) + "\n");
        }
        if (lines.length === 0) return 0;
        await log.stillHeld();
        if (end < log.bytes.length) await log.truncate(end);
        await log.append(lines.join(""));
        await log.sync();
        return lines.length;
      });
    return written;
  }

  /** The entries that stand for turns started in `window`, in the order the turns started. */
  async entries(window: UsageWindow = {}): Promise<UsageEntry[]> {
    const out: UsageEntry[] = [];
    for (const month of await this.months(window))
      for (const { entry } of currentUsage(await this.records(month)).values())
        if (inUsageWindow(entry, window)) out.push(entry);
    return out.sort((a, b) => Date.parse(a.at) - Date.parse(b.at) || (a.id < b.id ? -1 : 1));
  }

  /** Every revision of one entry, oldest first: how its figures came to be what they are. */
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
    try {
      return replay(month, await readFile(this.logs.file(month))).records;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
  }

  private check(): void {
    if (!featureEnabled(USAGE_LEDGER_FLAG, this.features))
      throw new OrreryError("NOT_SUPPORTED", `the usage ledger is off (incubating flag \`${USAGE_LEDGER_FLAG}\`)`);
  }
}

/** The acknowledged records of a file, and where they end. */
function replay(month: string, bytes: Buffer): { records: UsageRecord[]; end: number } {
  const end = bytes.lastIndexOf(NEWLINE) + 1;
  const lines = bytes.subarray(0, end).toString("utf8").split("\n").slice(0, -1);
  const records = lines.map((line, i) => {
    let value: unknown;
    try {
      value = JSON.parse(line);
    } catch {
      value = undefined;
    }
    const parsed = UsageRecordSchema.safeParse(value);
    if (parsed.success) return parsed.data;
    throw new OrreryError("USAGE_INVALID", `usage ledger ${month}: line ${i + 1} is not a usage record`, {
      month,
      line: i + 1,
    });
  });
  return { records, end };
}
