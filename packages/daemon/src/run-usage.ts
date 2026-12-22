/**
 * What a run's agents say they have spent (#1820), summed from the run's own log.
 *
 * A `usage_update`'s cost is the agent's running total for its session, an estimate, so a
 * session counts once, at the highest total it reported (the rule memory consolidation's cap
 * uses, #1402: Claude Code can end a crashed turn with a zeroed one). Two things keep the sum honest:
 *
 * - **A session that reported nothing is counted as that**, never as zero: `sessions` counts the
 *   sessions that took a turn, `reported` those with a cost.
 * - **A fork does not count its source twice.** Claude Code starts a forked session from the
 *   total its source's transcript saved, so the source's total is taken off the fork's. A fork
 *   whose first report is below that total did not carry it, and counts whole.
 *
 * Child runs have logs of their own and are not in the sum.
 */
import type { OrreryEvent } from "@orrery/core";
import type { RunUsageView } from "@orrery/protocol";

/** The events `runUsage` reads. */
export const USAGE_EVENT_TYPES = [
  "agent.session.opened",
  "agent.turn.started",
  "agent.update",
] as const satisfies readonly OrreryEvent["type"][];

interface SessionSpend {
  /** Took a turn, so it had something to report. */
  turned: boolean;
  /** The highest total reported, by currency. */
  totals: Map<string, number>;
  /** What the session it forked had reported by then, by currency. */
  inherited: ReadonlyMap<string, number>;
}

/** Fold a run's events, in log order, into what its own sessions reported. */
export function runUsage(events: readonly OrreryEvent[], childRuns: number): RunUsageView {
  const sessions = new Map<string, SessionSpend>();
  const session = (id: string): SessionSpend => {
    let found = sessions.get(id);
    if (!found) sessions.set(id, (found = { turned: false, totals: new Map(), inherited: new Map() }));
    return found;
  };
  for (const e of events) {
    if (e.type === "agent.session.opened") {
      const fork = e.payload.fork;
      // The source's step had ended before the fork opened: its total is final by now.
      if (fork && !fork.empty)
        session(e.payload.sessionId).inherited = new Map(sessions.get(fork.fromSessionId)?.totals ?? []);
    } else if (e.type === "agent.turn.started") {
      session(e.payload.sessionId).turned = true;
    } else if (e.type === "agent.update" && e.payload.update.cost) {
      const { amount, currency } = e.payload.update.cost;
      const spend = session(e.payload.sessionId);
      const before = spend.totals.get(currency);
      if (before === undefined && amount < (spend.inherited.get(currency) ?? 0)) spend.inherited = new Map();
      spend.totals.set(currency, Math.max(before ?? 0, amount));
    }
  }
  const costs = new Map<string, number>();
  let counted = 0;
  let reported = 0;
  for (const spend of sessions.values()) {
    if (!spend.turned && spend.totals.size === 0) continue;
    counted++;
    if (spend.totals.size > 0) reported++;
    for (const [currency, total] of spend.totals)
      costs.set(currency, (costs.get(currency) ?? 0) + total - (spend.inherited.get(currency) ?? 0));
  }
  return {
    costs: [...costs].map(([currency, amount]) => ({ currency, amount })),
    sessions: counted,
    reported,
    childRuns,
  };
}
