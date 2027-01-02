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
  /** Of the counted sessions that said, and whose own part of it is known. Absent when there is none. */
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

/** What one session has spent itself so far. A figure that is not known is absent. */
export interface SessionSpend {
  /** By currency. */
  cost?: ReadonlyMap<string, number>;
  tokens?: Pick<RunTokens, "input" | "cachedInput" | "cacheWrite" | "output">;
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
  /** For totals counted together, what the fork's first real report showed. It is settled once. */
  start?: ForkStart;
  /** By unit, the part of the totals that is its source's. */
  inherited: Map<string, Inherited>;
}

/** What a fork's count started from: nothing, or its source's totals at the fork point. */
type ForkStart = "zero" | "source" | "unknown";

/** `unknown` leaves the session out, `unknown-unit` only that unit of it. */
type Inherited = number | "unknown" | "unknown-unit";

/**
 * One kind of figure over a run's sessions. Currencies are `apart`: each is judged at its own first
 * report. Kinds of token are counted `together`: a fork carried all of its source's or none, so the
 * first report settles it for a kind that is reported only later too.
 */
class TotalsFold {
  private readonly sessions = new Map<string, SessionTotals>();

  constructor(private readonly units: "apart" | "together") {}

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
      const fresh = new Map([...reported].filter(([unit]) => !session.inherited.has(unit)));
      if (this.units === "together") {
        const start = (session.start ??= forkStart(session.fork, reported));
        for (const [unit, amount] of fresh)
          session.inherited.set(unit, inheritedTogether(session.fork, start, unit, amount));
      } else {
        const start = forkStart(session.fork, fresh);
        for (const unit of fresh.keys()) session.inherited.set(unit, inheritedPart(session.fork, start, unit));
      }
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
    const own = new Map<string, number>();
    for (const [unit, total] of session.totals) {
      const inherited = session.inherited.get(unit) ?? 0;
      if (typeof inherited === "number") own.set(unit, total - Math.min(inherited, total));
    }
    return own;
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

type Fork = NonNullable<SessionTotals["fork"]>;

/** What a fork's count started from, told from its first report of these units. */
function forkStart({ at, latest }: Fork, first: Totals): ForkStart {
  if (!at?.complete) return "unknown";
  const atFork = (unit: string) => at.totals.get(unit) ?? 0;
  // Below what it would have carried, in any unit: it started a count of its own.
  if ([...first].some(([unit, amount]) => amount < atFork(unit))) return "zero";
  // The source spent more after the fork point, and this is past that too: which of the two
  // totals the history had saved cannot be told from the numbers.
  const later = (unit: string) => latest.get(unit) ?? 0;
  if (
    [...first.keys()].some((unit) => later(unit) > atFork(unit)) &&
    [...first].every(([unit, amount]) => amount >= later(unit))
  )
    return "unknown";
  return "source";
}

/** The part of a fork's total in a unit that is its source's. */
function inheritedPart({ at }: Fork, start: ForkStart, unit: string): number | "unknown" {
  if (start === "unknown") return "unknown";
  return start === "zero" ? 0 : (at?.totals.get(unit) ?? 0);
}

/**
 * The same for units counted together, where one can be missing from a report. A fork that carried its
 * source's totals has an unknown part of a unit its source had not reported by then, or that it
 * reports below what it carried. The units already settled do not change.
 */
function inheritedTogether(fork: Fork, start: ForkStart, unit: string, amount: number): Inherited {
  const part = inheritedPart(fork, start, unit);
  if (start !== "source" || typeof part !== "number") return part;
  const unsaid = fork.at !== undefined && fork.at.totals.size > 0 && !fork.at.totals.has(unit);
  return unsaid || amount < part ? "unknown-unit" : part;
}

const TOKEN_KINDS = ["input", "cachedInput", "cacheWrite", "output"] as const satisfies readonly (keyof AgentTokens)[];

function tokenKinds(totals: Totals): NonNullable<SessionSpend["tokens"]> {
  const cacheWrite = totals.get("cacheWrite");
  return {
    input: totals.get("input") ?? 0,
    cachedInput: totals.get("cachedInput") ?? 0,
    ...(cacheWrite === undefined ? {} : { cacheWrite }),
    output: totals.get("output") ?? 0,
  };
}

export class RunUsageFold {
  /** Every session that took a turn or reported something, in the log's order. */
  private readonly sessions = new Set<string>();
  private readonly partial = new Set<string>();
  private readonly cost = new TotalsFold("apart");
  private readonly tokens = new TotalsFold("together");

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
    return {
      costs: [...costs.totals].map(([currency, amount]) => ({ currency, amount })),
      sessions: this.sessions.size,
      counted: costs.counted.length,
      ...(tokens.counted.length
        ? {
            tokens: {
              ...tokenKinds(tokens.totals),
              counted: tokens.counted.length,
              partial: tokens.counted.filter((id) => this.partial.has(id)).length,
            },
          }
        : {}),
    };
  }

  session(sessionId: string): SessionSpend {
    const cost = this.cost.own(sessionId);
    const tokens = this.tokens.own(sessionId);
    return { ...(cost ? { cost } : {}), ...(tokens ? { tokens: tokenKinds(tokens) } : {}) };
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
