/**
 * What a run's agents say they have spent (#1820), summed from the run's own log.
 *
 * A `usage_update`'s cost is the agent's running total for its session, an estimate, so a
 * session counts once, at the highest total it reported (the rule memory consolidation's cap
 * uses, #1402: Claude Code can end a crashed turn with a zeroed one). Two things keep the sum honest:
 *
 * - **What cannot be counted is said, never taken as zero.** `sessions` counts the sessions that
 *   took a turn, `counted` those whose cost is in the sum.
 * - **A fork does not count its source twice.** Claude Code starts a forked session from the total
 *   saved in the history it branched, so the source's total *at the fork point* is taken off. Where
 *   the log does not settle that total, the fork is left out of `counted` rather than guessed.
 *
 * `RunUsageReader` keeps each run's fold and reads only what was logged since, up to the
 * snapshot's watermark, and never an update that carries no cost. Child runs have logs of
 * their own and are not in the sum.
 */
import type { OrreryEvent } from "@orrery/core";
import type { RunUsageView } from "@orrery/protocol";
import type { EventStore } from "@orrery/store";

const USAGE_EVENT_TYPES = [
  "agent.session.opened",
  "agent.turn.started",
  "agent.update",
] as const satisfies readonly OrreryEvent["type"][];

/**
 * Usage events of one run that are counted, from the start of its log. A snapshot that has more
 * has no usage view, not a partial one, however many reads its fold was built over.
 */
export const USAGE_READ_LIMIT = 10_000;
/** Runs whose fold is kept, least recently read dropped first. */
const KEPT_RUNS = 256;

type Totals = ReadonlyMap<string, number>;

/** A session's running totals at one place in the log. */
interface Mark {
  totals: Totals;
  /** Every turn before it had reported, so `totals` is all the session had spent. */
  complete: boolean;
}

interface SessionSpend {
  /** Took a turn, so it had something to report. */
  turned: boolean;
  /** A turn has started and no cost has been reported since. */
  owing: boolean;
  /** The highest total reported, by currency. */
  totals: Map<string, number>;
  /** Where each step that used the session began and, so far, ended. */
  steps: Map<string, { start: Mark; end: Mark }>;
  /** What it may have inherited, for a fork that branched some history. */
  fork?: { at: Mark | undefined; latest: Totals };
  /** Per currency, the part of the totals that is its source's; `unknown` leaves the session out. */
  inherited: Map<string, number | "unknown">;
}

export class RunUsageFold {
  private readonly sessions = new Map<string, SessionSpend>();

  add(e: OrreryEvent): void {
    if (e.type === "agent.session.opened") {
      const { sessionId, fork } = e.payload;
      if (!fork || fork.empty) return;
      const source = this.sessions.get(fork.fromSessionId);
      const step = source?.steps.get(fork.fromStepRunId);
      this.session(sessionId).fork = {
        at: fork.point ? step?.[fork.point] : undefined,
        latest: new Map(source?.totals),
      };
    } else if (e.type === "agent.turn.started") {
      const spend = this.session(e.payload.sessionId);
      const before = mark(spend);
      spend.turned = true;
      spend.owing = true;
      const step = spend.steps.get(e.payload.stepRunId);
      spend.steps.set(e.payload.stepRunId, { start: step?.start ?? before, end: mark(spend) });
    } else if (e.type === "agent.update" && e.payload.update.cost) {
      const { amount, currency } = e.payload.update.cost;
      const spend = this.session(e.payload.sessionId);
      // A zeroed report says nothing about what was inherited: the first real one does.
      if (spend.fork && amount > 0 && !spend.inherited.has(currency))
        spend.inherited.set(currency, inheritedOf(spend.fork, currency, amount));
      spend.totals.set(currency, Math.max(spend.totals.get(currency) ?? 0, amount));
      spend.owing = false;
      const step = spend.steps.get(e.payload.stepRunId);
      if (step) step.end = mark(spend);
    }
  }

  view(childRuns: number): RunUsageView {
    const costs = new Map<string, number>();
    let sessions = 0;
    let counted = 0;
    for (const spend of this.sessions.values()) {
      if (!spend.turned && spend.totals.size === 0) continue;
      sessions++;
      if (spend.totals.size === 0 || [...spend.inherited.values()].includes("unknown")) continue;
      counted++;
      for (const [currency, total] of spend.totals) {
        const inherited = spend.inherited.get(currency);
        costs.set(
          currency,
          (costs.get(currency) ?? 0) + total - (typeof inherited === "number" ? Math.min(inherited, total) : 0),
        );
      }
    }
    return { costs: [...costs].map(([currency, amount]) => ({ currency, amount })), sessions, counted, childRuns };
  }

  private session(id: string): SessionSpend {
    let found = this.sessions.get(id);
    if (!found) {
      found = { turned: false, owing: false, totals: new Map(), steps: new Map(), inherited: new Map() };
      this.sessions.set(id, found);
    }
    return found;
  }
}

const mark = (spend: SessionSpend): Mark => ({ totals: new Map(spend.totals), complete: !spend.owing });

/** How much of a fork's first reported total is its source's. */
function inheritedOf(fork: NonNullable<SessionSpend["fork"]>, currency: string, first: number): number | "unknown" {
  if (!fork.at?.complete) return "unknown";
  const atFork = fork.at.totals.get(currency) ?? 0;
  // Below what it would have carried: it started a count of its own.
  if (first < atFork) return 0;
  // The source spent more after the fork point, and this is past that too: which of the two
  // totals the history had saved cannot be told from the number.
  const latest = fork.latest.get(currency) ?? 0;
  if (latest > atFork && first >= latest) return "unknown";
  return atFork;
}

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
      const query = { types: USAGE_EVENT_TYPES, costUpdatesOnly: true, limit: this.limit - run.count + 1 };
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
    return run.fold.view(childRuns);
  }
}
