/**
 * What a run's agents say they have spent (#1820) and the tokens they say they used (#345), summed
 * from the run's own log.
 *
 * Both figures of a `usage_update` are the agent's running totals for its session, so a session
 * counts once, at the highest total it reported (the rule memory consolidation's cap uses, #1402:
 * Claude Code can end a crashed turn with a zeroed one). Two things keep the sums honest:
 *
 * - **What cannot be counted is said, never taken as zero.** `sessions` counts the sessions that
 *   took a turn; each sum has its own `counted`, because an agent can report tokens and no cost.
 * - **A fork does not count its source twice.** An agent starts a forked session from the totals
 *   saved in the history it branched, so the source's totals *at the fork point* are taken off. Where
 *   the log does not settle them, the fork is left out of `counted` rather than guessed.
 *
 * Child runs have logs of their own and are not in the sums. Pure and node-free.
 */
import type { AgentTokens, OrreryEvent } from "./events.js";

/** The events a fold reads. */
export const USAGE_EVENT_TYPES = [
  "agent.session.opened",
  "agent.turn.started",
  "agent.update",
] as const satisfies readonly OrreryEvent["type"][];

export interface RunTokens {
  /** Cached input included. */
  input: number;
  cachedInput: number;
  /** Absent when no counted session said. */
  cacheWrite?: number;
  output: number;
  /** Sessions whose tokens are in the sum. */
  counted: number;
  /** Those of them that said their own totals leave work out. */
  partial: number;
}

export interface RunSpend {
  costs: { currency: string; amount: number }[];
  /** Sessions that took a turn. */
  sessions: number;
  /** Those whose cost is in the sum. */
  counted: number;
  /** Absent when no session's tokens can be counted. */
  tokens?: RunTokens;
}

/** Running totals by unit: a currency, or a kind of token. */
type Totals = ReadonlyMap<string, number>;

/** A session's running totals at one place in the log. */
interface Mark {
  totals: Totals;
  /** Every turn before it had reported, so `totals` is all the session had spent. */
  complete: boolean;
}

interface SessionTotals {
  /** A turn has started and nothing has been reported since. */
  owing: boolean;
  /** The highest total reported, by unit. */
  totals: Map<string, number>;
  /** Where each step that used the session began and, so far, ended. */
  steps: Map<string, { start: Mark; end: Mark }>;
  /** What it may have inherited, for a fork that branched some history. */
  fork?: { at: Mark | undefined; latest: Totals };
  /** By unit, the part of the totals that is its source's; `unknown` leaves the session out. */
  inherited: Map<string, number | "unknown">;
}

/** One kind of figure over a run's sessions. The units of one report were counted together. */
class TotalsFold {
  private readonly sessions = new Map<string, SessionTotals>();

  open({ sessionId, fork }: Extract<OrreryEvent, { type: "agent.session.opened" }>["payload"]): void {
    if (!fork || fork.empty) return;
    const source = this.sessions.get(fork.fromSessionId);
    const step = source?.steps.get(fork.fromStepRunId);
    this.session(sessionId).fork = {
      at: fork.point ? step?.[fork.point] : undefined,
      latest: new Map(source?.totals),
    };
  }

  turn(sessionId: string, stepRunId: string): void {
    const session = this.session(sessionId);
    const before = mark(session);
    session.owing = true;
    const step = session.steps.get(stepRunId);
    session.steps.set(stepRunId, { start: step?.start ?? before, end: mark(session) });
  }

  report(sessionId: string, stepRunId: string, reported: Totals): void {
    const session = this.session(sessionId);
    // A zeroed report says nothing about what was inherited: the first real one does.
    if (session.fork && [...reported.values()].some((n) => n > 0)) {
      const fresh = [...reported].filter(([unit]) => !session.inherited.has(unit));
      for (const [unit, part] of inheritedOf(session.fork, new Map(fresh))) session.inherited.set(unit, part);
    }
    for (const [unit, amount] of reported) session.totals.set(unit, Math.max(session.totals.get(unit) ?? 0, amount));
    session.owing = false;
    const step = session.steps.get(stepRunId);
    if (step) step.end = mark(session);
  }

  /** What the session spent itself, or `undefined` when that is not known. */
  own(sessionId: string): Totals | undefined {
    const session = this.sessions.get(sessionId);
    if (!session || session.totals.size === 0 || [...session.inherited.values()].includes("unknown")) return undefined;
    return new Map(
      [...session.totals].map(([unit, total]) => {
        const inherited = session.inherited.get(unit);
        return [unit, total - (typeof inherited === "number" ? Math.min(inherited, total) : 0)];
      }),
    );
  }

  private session(id: string): SessionTotals {
    let found = this.sessions.get(id);
    if (!found) {
      found = { owing: false, totals: new Map(), steps: new Map(), inherited: new Map() };
      this.sessions.set(id, found);
    }
    return found;
  }
}

const mark = (session: SessionTotals): Mark => ({ totals: new Map(session.totals), complete: !session.owing });

/** How much of a fork's first report is its source's, by unit. */
function inheritedOf(fork: NonNullable<SessionTotals["fork"]>, first: Totals): Map<string, number | "unknown"> {
  const all = (part: (unit: string) => number | "unknown") =>
    new Map([...first.keys()].map((unit) => [unit, part(unit)]));
  const { at, latest } = fork;
  if (!at?.complete) return all(() => "unknown");
  const atFork = (unit: string) => at.totals.get(unit) ?? 0;
  // Below what it would have carried, in any unit: it started a count of its own.
  if ([...first].some(([unit, amount]) => amount < atFork(unit))) return all(() => 0);
  // The source spent more after the fork point, and this is past that too: which of the two
  // totals the history had saved cannot be told from the numbers.
  const later = (unit: string) => latest.get(unit) ?? 0;
  if (
    [...first.keys()].some((unit) => later(unit) > atFork(unit)) &&
    [...first].every(([unit, amount]) => amount >= later(unit))
  )
    return all(() => "unknown");
  return all(atFork);
}

const TOKEN_KINDS = ["input", "cachedInput", "cacheWrite", "output"] as const satisfies readonly (keyof AgentTokens)[];

export class RunUsageFold {
  /** Every session that took a turn or reported something, in the log's order. */
  private readonly sessions = new Set<string>();
  private readonly partial = new Set<string>();
  private readonly cost = new TotalsFold();
  private readonly tokens = new TotalsFold();

  add(e: OrreryEvent): void {
    if (e.type === "agent.session.opened") {
      this.cost.open(e.payload);
      this.tokens.open(e.payload);
    } else if (e.type === "agent.turn.started") {
      const { sessionId, stepRunId } = e.payload;
      this.sessions.add(sessionId);
      this.cost.turn(sessionId, stepRunId);
      this.tokens.turn(sessionId, stepRunId);
    } else if (e.type === "agent.update") {
      const { sessionId, stepRunId, update } = e.payload;
      const { cost, tokens } = update;
      if (cost || tokens) this.sessions.add(sessionId);
      if (cost) this.cost.report(sessionId, stepRunId, new Map([[cost.currency, cost.amount]]));
      if (tokens) {
        const kinds = TOKEN_KINDS.flatMap((kind) =>
          tokens[kind] === undefined ? [] : [[kind, tokens[kind]] as const],
        );
        this.tokens.report(sessionId, stepRunId, new Map(kinds));
        if (tokens.partial) this.partial.add(sessionId);
      }
    }
  }

  spend(): RunSpend {
    const costs = this.sum(this.cost);
    const tokens = this.sum(this.tokens);
    const kind = (name: (typeof TOKEN_KINDS)[number]) => tokens.totals.get(name);
    const cacheWrite = kind("cacheWrite");
    return {
      costs: [...costs.totals].map(([currency, amount]) => ({ currency, amount })),
      sessions: this.sessions.size,
      counted: costs.counted.length,
      ...(tokens.counted.length
        ? {
            tokens: {
              input: kind("input") ?? 0,
              cachedInput: kind("cachedInput") ?? 0,
              ...(cacheWrite === undefined ? {} : { cacheWrite }),
              output: kind("output") ?? 0,
              counted: tokens.counted.length,
              partial: tokens.counted.filter((id) => this.partial.has(id)).length,
            },
          }
        : {}),
    };
  }

  private sum(fold: TotalsFold): { totals: Map<string, number>; counted: string[] } {
    const totals = new Map<string, number>();
    const counted: string[] = [];
    for (const id of this.sessions) {
      const own = fold.own(id);
      if (!own) continue;
      counted.push(id);
      for (const [unit, amount] of own) totals.set(unit, (totals.get(unit) ?? 0) + amount);
    }
    return { totals, counted };
  }
}
