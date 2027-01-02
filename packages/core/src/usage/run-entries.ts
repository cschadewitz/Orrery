/**
 * A run's log as usage ledger entries (#345): one for each agent turn, by the same rule as the run
 * board's figure (`RunUsageFold`), so a run's entries add up to what its card says. Pure: the same
 * events always give the same entries.
 *
 * An agent reports running totals, so a turn's figure is how far they rose while it was the
 * session's turn. A turn that ended without a report may be in the next one's: once a later turn of
 * the session reports, it reads `carried`, and until then `unknown`.
 */
import type { OrreryEvent } from "../events/events.js";
import { RunUsageFold, USAGE_EVENT_TYPES, type SessionSpend } from "../events/run-usage.js";
import type { UsageCost, UsageEntry, UsageTokens } from "../model/usage-ledger.js";

/** The events `runUsageEntries` reads. */
export const USAGE_LEDGER_EVENT_TYPES = [
  "run.created",
  "step.scheduled",
  "agent.session.controlled",
  ...USAGE_EVENT_TYPES,
] as const satisfies readonly OrreryEvent["type"][];

interface Turn {
  base: Omit<UsageEntry, "tokens" | "cost" | "observedAt" | "throughSeq" | "model">;
  before: SessionSpend;
  after: SessionSpend;
  observedAt: string;
  /** Which figures were reported while it was the session's turn. */
  said: { cost: boolean; tokens: boolean };
  partial: boolean;
}

interface Session {
  agentId: string;
  hostId: string;
  model?: string | undefined;
  turns: Turn[];
}

/**
 * The entries of `events`, a prefix of one run's log. An entry's `throughSeq` is the last of them that
 * its figures could rest on: its session's last, because another session changes none of them.
 */
export function runUsageEntries(events: readonly OrreryEvent[]): UsageEntry[] {
  const fold = new RunUsageFold();
  const sessions = new Map<string, Session>();
  const nodes = new Map<string, string>();
  /** The last event of each session that the figures of its turns rest on. */
  const through = new Map<string, number>();
  const turns: { turn: Turn; session: Session }[] = [];
  let run: { workflowId: string; project: string } | undefined;
  for (const e of events) {
    fold.add(e);
    if (e.type === "run.created") {
      const { workflowId, workspace } = e.payload;
      run = { workflowId, project: workspace.repo ?? workspace.cwd };
    } else if (e.type === "step.scheduled") nodes.set(e.payload.stepRunId, e.payload.nodeId);
    else if (e.type === "agent.session.opened") {
      const { sessionId, agentId, hostId, model } = e.payload;
      through.set(sessionId, e.seq);
      sessions.set(sessionId, { agentId, hostId, model, turns: sessions.get(sessionId)?.turns ?? [] });
    } else if (e.type === "agent.session.controlled" && e.payload.control === "model") {
      // The log says it was switched in words only, so no turn after it is put down to a model.
      const session = sessions.get(e.payload.sessionId);
      if (session) sessions.set(e.payload.sessionId, { ...session, model: undefined });
    } else if (e.type === "agent.turn.started") {
      const { sessionId, stepRunId } = e.payload;
      const session = sessions.get(sessionId);
      // A log always opens a session before its first turn; one that does not has nobody to name.
      if (!run || !session) continue;
      through.set(sessionId, e.seq);
      const now = fold.session(sessionId);
      const nodeId = nodes.get(stepRunId);
      const turn: Turn = {
        base: {
          id: `${e.runId}#${e.seq}`,
          at: e.at,
          runId: e.runId,
          ...run,
          stepRunId,
          ...(nodeId === undefined ? {} : { nodeId }),
          sessionId,
          agentId: session.agentId,
          hostId: session.hostId,
        },
        before: now,
        after: now,
        observedAt: e.at,
        said: { cost: false, tokens: false },
        partial: false,
      };
      session.turns.push(turn);
      turns.push({ turn, session });
    } else if (e.type === "agent.update") {
      const { cost, tokens } = e.payload.update;
      const turn = sessions.get(e.payload.sessionId)?.turns.at(-1);
      if (!turn || (!cost && !tokens)) continue;
      through.set(e.payload.sessionId, e.seq);
      turn.after = fold.session(e.payload.sessionId);
      turn.observedAt = e.at;
      // Claude Code can end a crashed turn with zeroed totals: below what the session had already
      // used, that says nothing about the turn.
      const zeroedCost = cost?.amount === 0 && [...(turn.after.cost?.values() ?? [])].some((n) => n > 0);
      const zeroedTokens = tokens?.input === 0 && tokens.output === 0 && (turn.after.tokens?.input ?? 0) > 0;
      if (cost && !zeroedCost) turn.said.cost = true;
      if (tokens && !zeroedTokens) turn.said.tokens = true;
      if (tokens?.partial) turn.partial = true;
    }
  }
  return turns.map(({ turn, session }) => ({
    ...turn.base,
    observedAt: turn.observedAt,
    throughSeq: through.get(turn.base.sessionId) ?? 0,
    ...(session.model === undefined ? {} : { model: session.model }),
    tokens: tokensOf(turn, session),
    cost: costOf(turn, session),
  }));
}

/** What stands in for a figure `turn` does not have. */
function without(
  turn: Turn,
  session: Session,
  figure: "cost" | "tokens",
): Extract<UsageCost, { state: "unknown" | "carried" }> {
  if (turn.said[figure]) return { state: "unknown", reason: "fork-unsettled" };
  const later = session.turns.slice(session.turns.indexOf(turn) + 1).find((t) => t.said[figure]);
  if (later && later.after[figure]) return { state: "carried", to: later.base.id };
  return { state: "unknown", reason: later ? "fork-unsettled" : "not-reported" };
}

function tokensOf(turn: Turn, session: Session): UsageTokens {
  const after = turn.after.tokens;
  if (!turn.said.tokens || !after) return without(turn, session, "tokens");
  const before = turn.before.tokens;
  return {
    state: "reported",
    input: after.input - (before?.input ?? 0),
    cachedInput: after.cachedInput - (before?.cachedInput ?? 0),
    ...(after.cacheWrite === undefined ? {} : { cacheWrite: after.cacheWrite - (before?.cacheWrite ?? 0) }),
    output: after.output - (before?.output ?? 0),
    ...(turn.partial ? { partial: true as const } : {}),
  };
}

function costOf(turn: Turn, session: Session): UsageCost {
  const after = turn.after.cost;
  if (!turn.said.cost || !after) return without(turn, session, "cost");
  const costs = [...after].map(([currency, amount]) => ({
    currency,
    amount: Math.max(0, amount - (turn.before.cost?.get(currency) ?? 0)),
  }));
  return { state: "estimated", method: "agent", costs };
}
