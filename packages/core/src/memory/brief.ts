/**
 * The brief (#1396, experimental flag `project-memory`; ADR 0012): what one agent step is told from
 * project memory. Composed from what the scope filter (`selectMemory`) let through and nothing
 * else, so the two-axis guarantee holds for every brief.
 *
 * Order: the whole pinned core (L3) first, then active notes, ranked by how closely their place
 * matches the session (repo, then project, then everywhere), then kind, then trust, then how often
 * later work confirmed them and how often they were read (#1404, when the caller has the counts),
 * then recency.
 * (Files and work items touched join the ranking once entries record them, with marks in #1401.)
 * Everything fits a token budget: the core in `MEMORY_CORE_BUDGET_TOKENS`, the whole brief in
 * the step's budget (`MEMORY_BRIEF_BUDGET_TOKENS` by default), checked on the rendered text,
 * footer included. A token is estimated as four characters, rounded up: an estimate, not a
 * guaranteed bound for every language or model's tokenizer.
 *
 * A core over its budget is a configuration error: `strict` composition (tests) throws, and at run
 * time the core keeps its most recently confirmed entries that fit and says how many were left out.
 *
 * Each line shows the entry's kind, trust, age and source, so a session can weigh an unconfirmed
 * note. Private entries are left out unless the workspace allows them (`allowPrivate`): Orrery does
 * not know whether a repository is public.
 */
import { createHash } from "node:crypto";
import type { MemoryEntry, MemoryKind, MemoryTrust } from "../model/memory.js";
import { MEMORY_PLACE_PRECEDENCE } from "../model/memory.js";
import { OrreryError } from "../errors.js";

/** The pinned core's budget: one figure for the plan's "a few hundred" and "about 2,000" (#1396). */
export const MEMORY_CORE_BUDGET_TOKENS = 500;
/** A step's whole brief, core included, unless the caller states another. */
export const MEMORY_BRIEF_BUDGET_TOKENS = 1500;

const KIND_ORDER: readonly MemoryKind[] = ["convention", "preference", "lesson", "rationale", "context", "person"];
const TRUST_ORDER: readonly MemoryTrust[] = ["stated", "confirmed", "inferred"];

export const estimateTokens = (text: string): number => Math.ceil(text.length / 4);

export interface BriefOptions {
  /** Now (ISO), for ages. */
  readonly now: string;
  /** The step's budget for the whole brief, in tokens. */
  readonly budgetTokens?: number;
  /** Whether the workspace allows private entries in a brief. Default: not. */
  readonly allowPrivate?: boolean;
  /** Throw when the core alone is over its budget, instead of trimming it. Tests set it. */
  readonly strict?: boolean;
  /** Each entry's counters (#1404), which rank notes of equal place, kind and trust. */
  readonly counts?: MemoryRankCounts;
}

/** How often an entry was confirmed and read (`memory/promotion.ts`), for ranking. */
export type MemoryRankCounts = (entryId: string) => { readonly reads: number; readonly confirmations: number };

/** What a step was given: ids and revisions, never text. */
export interface BriefRecord {
  readonly entries: readonly { readonly id: string; readonly revision: string }[];
  /** sha256 of the brief's text. */
  readonly hash: string;
}

export interface MemoryBrief extends BriefRecord {
  readonly text: string;
  readonly tokens: number;
  /** In scope but left out: over budget, or private without the allowance. */
  readonly omitted: { readonly over: number; readonly private: number; readonly core: number };
}

const HEADER =
  "## What Orrery remembers for this work\n\n" +
  "Notes from earlier work in this scope. Each says how far it is trusted and how old it is; weigh an " +
  "inferred or old note accordingly, and prefer what you see in the code when they disagree.\n";

/**
 * The brief for one step from `entries` (what `selectMemory` returned for the step's reader).
 * `undefined` when nothing is left to tell.
 */
export function composeBrief(entries: readonly MemoryEntry[], options: BriefOptions): MemoryBrief | undefined {
  const budget = options.budgetTokens ?? MEMORY_BRIEF_BUDGET_TOKENS;
  const active = entries.filter((entry) => entry.status === "active");
  const shown = options.allowPrivate ? active : active.filter((entry) => entry.visibility === "shareable");
  const privateLeft = active.length - shown.length;
  const core = shown.filter((entry) => entry.level === "L3").sort(byRecency);
  const notes = shown.filter((entry) => entry.level !== "L3").sort(rankNotes(options.counts));

  const coreBudget = Math.min(MEMORY_CORE_BUDGET_TOKENS, budget);
  const kept: MemoryEntry[] = [];
  const keptCore: boolean[] = [];
  const lines: string[] = [];
  let used = estimateTokens(HEADER) + 2;
  let coreUsed = 0;
  let coreLeft = 0;
  for (const entry of core) {
    const line = briefLine(entry, options.now);
    const cost = estimateTokens(line) + 1;
    if (coreUsed + cost > coreBudget || used + cost > budget) {
      if (options.strict)
        throw new OrreryError(
          "MEMORY_INVALID",
          `the pinned core is over its budget of ${coreBudget} tokens; unpin an entry`,
          { reason: "core-over-budget", budget: coreBudget },
        );
      coreLeft++;
      continue;
    }
    coreUsed += cost;
    used += cost;
    kept.push(entry);
    keptCore.push(true);
    lines.push(line);
  }
  let over = 0;
  for (const entry of notes) {
    const line = briefLine(entry, options.now);
    const cost = estimateTokens(line) + 1;
    if (used + cost > budget) {
      over++;
      continue;
    }
    used += cost;
    kept.push(entry);
    keptCore.push(false);
    lines.push(line);
  }
  // The per-line counts above are an estimate; the rendered text, footer included, is what must
  // fit. Drop the last line kept (a note before a pinned one) until it does.
  const render = () => {
    const footer = coreLeft ? `\n(${coreLeft} pinned note${coreLeft === 1 ? "" : "s"} left out: over budget.)` : "";
    return `${HEADER}\n${lines.join("\n")}${footer}`;
  };
  let text = render();
  while (kept.length && estimateTokens(text) > budget) {
    const index = keptCore.lastIndexOf(false) >= 0 ? keptCore.lastIndexOf(false) : kept.length - 1;
    if (keptCore[index]) coreLeft++;
    else over++;
    kept.splice(index, 1);
    keptCore.splice(index, 1);
    lines.splice(index, 1);
    text = render();
  }
  if (kept.length === 0) return undefined;
  return {
    text,
    tokens: estimateTokens(text),
    entries: kept.map((entry) => ({ id: entry.id, revision: entry.updatedAt })),
    hash: createHash("sha256").update(text).digest("hex"),
    omitted: { over, private: privateLeft, core: coreLeft },
  };
}

/** One entry as the brief shows it: `- [kind · trust · age · source] text`. */
export function briefLine(entry: MemoryEntry, now: string): string {
  const source = entry.sources[0]!;
  const label = [
    entry.level === "L3" ? "pinned" : undefined,
    entry.kind,
    entry.trust,
    age(entry.lastConfirmed ?? entry.validFrom, now),
    `from ${source.kind}`,
  ].filter((part) => part !== undefined);
  const text = entry.text.replace(/\s+/g, " ").trim();
  return `- [${label.join(" · ")}] ${text}`;
}

function age(from: string, now: string): string {
  const days = Math.floor((Date.parse(now) - Date.parse(from)) / 86_400_000);
  if (!Number.isFinite(days) || days < 1) return "today";
  if (days < 60) return `${days}d old`;
  return `${Math.floor(days / 30)}mo old`;
}

const recency = (entry: MemoryEntry) => entry.lastConfirmed ?? entry.updatedAt;
const byRecency = (a: MemoryEntry, b: MemoryEntry) =>
  recency(a) < recency(b) ? 1 : recency(a) > recency(b) ? -1 : a.id < b.id ? -1 : 1;
/**
 * How notes are ranked, in a brief and among a search's equal scores: place (narrowest first),
 * kind, trust, then most confirmed and most read when `counts` is given, then most recent.
 */
export function rankNotes(counts?: MemoryRankCounts): (a: MemoryEntry, b: MemoryEntry) => number {
  return (a, b) =>
    MEMORY_PLACE_PRECEDENCE.indexOf(a.place.kind) - MEMORY_PLACE_PRECEDENCE.indexOf(b.place.kind) ||
    KIND_ORDER.indexOf(a.kind) - KIND_ORDER.indexOf(b.kind) ||
    TRUST_ORDER.indexOf(a.trust) - TRUST_ORDER.indexOf(b.trust) ||
    (counts ? counts(b.id).confirmations - counts(a.id).confirmations || counts(b.id).reads - counts(a.id).reads : 0) ||
    byRecency(a, b);
}
