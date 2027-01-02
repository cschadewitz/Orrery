/**
 * A run's usage view (#1820): what its agents say they have spent and used, by core's `RunUsageFold`.
 *
 * `RunUsageReader` keeps each run's fold and reads only what was logged since, up to the
 * snapshot's watermark, and never an update that carries no usage. Child runs have logs of
 * their own and are not in the sum.
 */
import { RunUsageFold, USAGE_EVENT_TYPES } from "@orrery/core";
import type { RunUsageView } from "@orrery/protocol";
import type { EventStore } from "@orrery/store";

/**
 * Usage events of one run that are counted, from the start of its log. A snapshot that has more
 * has no usage view, not a partial one, however many reads its fold was built over.
 */
export const USAGE_READ_LIMIT = 10_000;
/** Runs whose fold is kept, least recently read dropped first. */
const KEPT_RUNS = 256;

interface Kept {
  fold: RunUsageFold;
  /** The last sequence number folded, `-1` before any. */
  seq: number;
  /** Usage events folded, held to the limit. */
  count: number;
  /** The first event past the limit, once found: a snapshot from there on has no usage view. */
  excluded?: number;
}

export class RunUsageReader {
  private readonly kept = new Map<string, Kept>();
  /** The last read of each run still going: reads of one run take turns over its fold. */
  private readonly turns = new Map<string, Promise<unknown>>();

  constructor(
    private readonly events: Pick<EventStore, "readRange">,
    private readonly limit = USAGE_READ_LIMIT,
  ) {}

  /** What was reported up to and including `lastSeq`, or `undefined` past the limit. */
  read(runId: string, lastSeq: number, childRuns: number): Promise<RunUsageView | undefined> {
    const turn = (this.turns.get(runId) ?? Promise.resolve())
      .catch(() => undefined)
      .then(() => this.readNext(runId, lastSeq, childRuns));
    this.turns.set(runId, turn);
    const done = () => {
      if (this.turns.get(runId) === turn) this.turns.delete(runId);
    };
    turn.then(done, done);
    return turn;
  }

  private async readNext(runId: string, lastSeq: number, childRuns: number): Promise<RunUsageView | undefined> {
    let run = this.kept.get(runId);
    // A snapshot older than the fold is answered by a fold of its own, which is not kept.
    const behind = run !== undefined && lastSeq < run.seq;
    if (!run || behind) run = { fold: new RunUsageFold(), seq: -1, count: 0 };
    if (!behind) {
      this.kept.delete(runId);
      this.kept.set(runId, run);
      if (this.kept.size > KEPT_RUNS) this.kept.delete(this.kept.keys().next().value!);
    }
    if (run.excluded !== undefined && lastSeq >= run.excluded) return undefined;
    if (lastSeq > run.seq) {
      const query = { types: USAGE_EVENT_TYPES, usageUpdatesOnly: true, limit: this.limit - run.count + 1 };
      let events = await this.events.readRange(runId, { ...query, since: run.seq, before: lastSeq + 1 });
      let seq = lastSeq;
      if (events.length === query.limit) {
        // That was the newest of them. Read the oldest instead, once per kept run: the last one
        // is the first past the limit, and every snapshot before it still has its figure.
        events = await this.events.readRange(runId, { ...query, after: run.seq });
        run.excluded = events.pop()!.seq;
        seq = run.excluded - 1;
      }
      for (const event of events) run.fold.add(event);
      run.count += events.length;
      run.seq = seq;
      if (run.excluded !== undefined) return undefined;
    }
    return { ...run.fold.spend(), childRuns };
  }
}
