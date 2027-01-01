/**
 * The usage ledger's rules (#345): which reading of a turn stands, and what a window of turns adds up
 * to. Pure; the journal is `packages/store/src/usage-ledger-store.ts`.
 */
import type { UsageEntry, UsageRecord } from "../model/usage-ledger.js";

/** What a turn is and where it belongs: set when it starts, so no later reading changes any of it. */
const TURN = [
  "id",
  "at",
  "runId",
  "workflowId",
  "stepRunId",
  "nodeId",
  "sessionId",
  "agentId",
  "hostId",
  "project",
] as const satisfies readonly (keyof UsageEntry)[];

/** The first thing two readings of one turn disagree about that cannot change; `undefined` when nothing. */
export function usageTurnConflict(held: UsageEntry, next: UsageEntry): (typeof TURN)[number] | undefined {
  return TURN.find((field) => held[field] !== next[field]);
}

/**
 * What to record after `held` when a turn is read as `next`; `undefined` when `held` stands. The same
 * figures read further on keep their revision: that is no correction, but a reading that is older than
 * this one must not replace it.
 */
export function usageRevision(
  held: UsageRecord | undefined,
  next: UsageEntry,
): { revision: number; entry: UsageEntry } | undefined {
  if (!held) return { revision: 1, entry: next };
  // An older reading of the log, from a process that fell behind.
  if (next.throughSeq < held.entry.throughSeq) return undefined;
  // What the provider charged stands over any estimate read again later.
  const cost = held.entry.cost.state === "actual" && next.cost.state !== "actual" ? held.entry.cost : next.cost;
  const entry = { ...next, cost };
  const figures = ({ throughSeq: _seq, ...rest }: UsageEntry) => canonical(rest);
  if (figures(entry) !== figures(held.entry)) return { revision: held.revision + 1, entry };
  return entry.throughSeq > held.entry.throughSeq ? { revision: held.revision, entry } : undefined;
}

const canonical = (value: unknown): string =>
  JSON.stringify(value, (_key, v: unknown) =>
    v !== null && typeof v === "object" && !Array.isArray(v)
      ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => (a < b ? -1 : 1)))
      : v,
  );

/** The entries that stand after `records`, a journal in order. */
export function currentUsage(records: Iterable<UsageRecord>): Map<string, UsageRecord> {
  const current = new Map<string, UsageRecord>();
  for (const record of records) {
    const held = current.get(record.entry.id);
    if (!held || record.revision >= held.revision) current.set(record.entry.id, record);
  }
  return current;
}

export const USAGE_GROUPS = ["agent", "model", "project", "account", "workflow", "step"] as const;
export type UsageGroup = (typeof USAGE_GROUPS)[number];

export interface UsageTotals {
  /** Agent turns in the window. */
  turns: number;
  tokens: {
    input: number;
    cachedInput: number;
    /** Of the turns that said. Absent when none did. */
    cacheWrite?: number;
    output: number;
    /** Turns whose tokens are in the sums. */
    reported: number;
    /** Those of them that are a lower bound. */
    partial: number;
    /** Turns whose tokens are in a later turn's figure, which another window or group may hold. */
    carried: number;
    /** Turns whose tokens are not known. They are in no sum. */
    unknown: number;
  };
  cost: {
    /** By currency, and never added together: what providers charged, and what was only estimated. */
    actual: { currency: string; amount: number }[];
    estimated: { currency: string; amount: number }[];
    actualTurns: number;
    estimatedTurns: number;
    /** As for tokens. */
    carried: number;
    unknown: number;
  };
}

export interface UsageGroupTotals extends UsageTotals {
  /** What the group is of; absent for the turns that do not say. */
  key?: string;
}

export interface UsageWindow {
  /** Turns that started at or after this. */
  from?: string | undefined;
  /** And before this. */
  to?: string | undefined;
}

export interface UsageSummary {
  total: UsageTotals;
  groups: UsageGroupTotals[];
}

const KEYS: Record<UsageGroup, (e: UsageEntry) => string | undefined> = {
  agent: (e) => e.agentId,
  model: (e) => e.model,
  project: (e) => e.project,
  account: (e) => e.account,
  workflow: (e) => e.workflowId,
  step: (e) => (e.nodeId === undefined ? undefined : `${e.workflowId}/${e.nodeId}`),
};

/** Whether the turn is in the window: `from` is in it, `to` is not, so adjoining windows share no turn. */
export function inUsageWindow(entry: UsageEntry, { from, to }: UsageWindow): boolean {
  const at = Date.parse(entry.at);
  return (from === undefined || at >= Date.parse(from)) && (to === undefined || at < Date.parse(to));
}

/**
 * Sum the entries of a window. A turn carried into a later one is in that one's figure, so it is
 * neither summed nor unknown but counted as `carried`: if a window ends between the two, or they are of
 * two groups, the spending is in the later one's.
 */
export function summarizeUsage(entries: Iterable<UsageEntry>, window: UsageWindow, by?: UsageGroup): UsageSummary {
  const total = new Tally();
  const groups = new Map<string | undefined, Tally>();
  for (const entry of entries) {
    if (!inUsageWindow(entry, window)) continue;
    total.add(entry);
    if (!by) continue;
    const key = KEYS[by](entry);
    let group = groups.get(key);
    if (!group) groups.set(key, (group = new Tally()));
    group.add(entry);
  }
  return {
    total: total.totals(),
    groups: [...groups]
      .sort(([a], [b]) => (a === undefined ? 1 : b === undefined ? -1 : a < b ? -1 : 1))
      .map(([key, tally]) => ({ ...(key === undefined ? {} : { key }), ...tally.totals() })),
  };
}

class Tally {
  private turns = 0;
  private readonly tokens = { input: 0, cachedInput: 0, output: 0, reported: 0, partial: 0, carried: 0, unknown: 0 };
  private cacheWrite: number | undefined;
  private readonly counts = { actualTurns: 0, estimatedTurns: 0, carried: 0, unknown: 0 };
  private readonly actual = new Map<string, number>();
  private readonly estimated = new Map<string, number>();

  add({ tokens, cost }: UsageEntry): void {
    this.turns++;
    const sum = this.tokens;
    if (tokens.state === "reported") {
      sum.reported++;
      if (tokens.partial) sum.partial++;
      sum.input += tokens.input;
      sum.cachedInput += tokens.cachedInput;
      if (tokens.cacheWrite !== undefined) this.cacheWrite = (this.cacheWrite ?? 0) + tokens.cacheWrite;
      sum.output += tokens.output;
    } else sum[tokens.state]++;
    if (cost.state === "actual" || cost.state === "estimated") {
      this.counts[`${cost.state}Turns`]++;
      const by = this[cost.state];
      for (const { currency, amount } of cost.costs) by.set(currency, (by.get(currency) ?? 0) + amount);
    } else this.counts[cost.state]++;
  }

  totals(): UsageTotals {
    const costs = (by: Map<string, number>) => [...by].map(([currency, amount]) => ({ currency, amount }));
    return {
      turns: this.turns,
      tokens: { ...this.tokens, ...(this.cacheWrite === undefined ? {} : { cacheWrite: this.cacheWrite }) },
      cost: { actual: costs(this.actual), estimated: costs(this.estimated), ...this.counts },
    };
  }
}
