/**
 * The promotion ladder's moves (#1404, experimental flag `project-memory`; ADR 0012): rules, not
 * judgment, so every move can be audited. Pure and deterministic: the service applies what
 * `planPromotion` returns after each consolidation, each move journaled with its reason and the
 * counts that triggered it.
 *
 * Two counters per entry: how often it was read (put into a brief or a search result), kept beside
 * the journal (`@orrery/store` memory-usage), and how often later work confirmed it, counted from the
 * journal itself (`memoryConfirmations`).
 *
 * The rules, in the order they are applied:
 *
 * 1. **The core keeps its budget.** For every session a reader can be in, the pinned notes (L3) it
 *    would be given must fit the core's budget (`MEMORY_CORE_BUDGET_TOKENS`, measured as the brief
 *    measures them). While one does not, its least-read pinned note goes back to L1 (fewest
 *    reads, then fewest confirmations, then least recently read or confirmed).
 * 2. **Unread guesses fade.** An active inferred L1 note that nothing has confirmed, and that no
 *    brief or search has carried for `fadeDays`, is marked stale. A person's confirmation brings
 *    it back.
 * 3. **The core by policy only for named kinds.** An active L1 note read at least `pinReads` times
 *    and confirmed at least `pinConfirmations` times is pinned by this policy only when its kind is
 *    one the owner named (`memory.promotion.pinKinds`, none by default), a person stated or
 *    confirmed it (never an inferred note), and it fits the core of every session that would see
 *    it. Otherwise it is suggested to the person, who pins it or not. Pinning never unpins another.
 *    A note a person declined to pin is neither pinned nor suggested again until later work
 *    confirms it once more.
 *
 * A note about a person is never pinned by a policy (the configuration refuses that kind).
 */
import type { MemoryEntry, MemoryKind } from "../model/memory.js";
import type { MemoryEvent } from "../model/memory-events.js";
import { briefLine, estimateTokens, MEMORY_CORE_BUDGET_TOKENS } from "./brief.js";

/** The promotion policy's name, recorded on every move it makes (`origin.policy`). */
export const MEMORY_PROMOTION_POLICY = "promotion-v1";

export interface MemoryPromotionSettings {
  readonly pinKinds: readonly Exclude<MemoryKind, "person">[];
  readonly pinConfirmations: number;
  readonly pinReads: number;
  readonly fadeDays: number;
}

/** The starting values (the design's), to be tuned against the benchmark. */
export const MEMORY_PROMOTION_DEFAULTS: MemoryPromotionSettings = Object.freeze({
  pinKinds: [],
  pinConfirmations: 2,
  pinReads: 5,
  fadeDays: 90,
});

/** One entry's two counters. */
export interface MemoryCounts {
  readonly reads: number;
  /** When a brief or a search last carried it. */
  readonly lastRead?: string | undefined;
  readonly confirmations: number;
}

export const NO_MEMORY_COUNTS: MemoryCounts = Object.freeze({ reads: 0, confirmations: 0 });

/** A move this policy makes, with why, and the counts behind it. */
export type MemoryPromotionMove =
  | {
      readonly kind: "unpin";
      readonly entryId: string;
      readonly from: "L3";
      readonly to: "L1";
      readonly reason: string;
      readonly counts: MemoryCounts;
    }
  | {
      readonly kind: "pin";
      readonly entryId: string;
      readonly from: "L1";
      readonly to: "L3";
      readonly reason: string;
      readonly counts: MemoryCounts;
    }
  | { readonly kind: "fade"; readonly entryId: string; readonly reason: string; readonly counts: MemoryCounts };

/** A note that qualifies for the core but is a person's to pin. */
export interface MemoryPinSuggestion {
  readonly entryId: string;
  readonly reason: string;
  readonly counts: MemoryCounts;
}

export interface MemoryPromotionPlan {
  readonly moves: readonly MemoryPromotionMove[];
  readonly suggestions: readonly MemoryPinSuggestion[];
}

/**
 * How many times later work confirmed each entry, from its journal: each `memory.confirmed`, and
 * each consolidation that named it confirmed (a purged consolidation keeps that list).
 */
export function memoryConfirmations(events: Iterable<MemoryEvent>): Record<string, number> {
  const counts: Record<string, number> = {};
  const add = (id: string) => (counts[id] = (counts[id] ?? 0) + 1);
  for (const event of events) {
    if (event.type === "memory.confirmed") add(event.payload.entryId);
    else if (event.type === "memory.consolidated") for (const id of new Set(event.payload.confirmed)) add(id);
    else if (event.type === "memory.redacted" && event.payload.was === "memory.consolidated")
      for (const id of new Set(event.payload.confirmed)) add(id);
  }
  return counts;
}

export interface PlanPromotionOptions {
  /** Now (ISO). */
  readonly now: string;
  readonly settings: MemoryPromotionSettings;
  /** Each entry's counters; an entry not counted has none. */
  readonly counts: (entryId: string) => MemoryCounts;
  /** The core's budget, in tokens; `MEMORY_CORE_BUDGET_TOKENS` by default. */
  readonly coreBudgetTokens?: number;
  /**
   * The entries this pass may move; every other entry is only measured (its pins count against
   * the budget, and it is never moved, faded or suggested, and its counters are never read).
   * All by default. A person's pass over their own notes holds the shared ones fixed, so their
   * private notes never decide a change to a shared one.
   */
  readonly movable?: (entry: MemoryEntry) => boolean;
  /**
   * A pin suggestion a person declined (#1404 part 2), with the entry's confirmations then. The
   * entry is neither pinned by this policy nor suggested again until later work confirms it once
   * more: a person's no holds until there is new evidence.
   */
  readonly declined?: (entryId: string) => { readonly confirmations: number } | undefined;
}

const DAY_MS = 86_400_000;
const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;
const said = (c: MemoryCounts) => `${plural(c.reads, "read")}, ${plural(c.confirmations, "confirmation")}`;

/**
 * The moves the ladder's rules make over `entries`, which are measured together as one audience's
 * briefs would hold them. The service makes two passes, so each change stays within the audience
 * of the note it changes: the shared notes alone (what every reader is told), then one person's
 * own notes over the shared ones held fixed (`movable`). Once the shared core fits, a person's own
 * pins can always be brought within the budget without touching a shared note.
 */
export function planPromotion(entries: readonly MemoryEntry[], options: PlanPromotionOptions): MemoryPromotionPlan {
  const budget = options.coreBudgetTokens ?? MEMORY_CORE_BUDGET_TOKENS;
  const { settings, now } = options;
  const counts = (entry: MemoryEntry) => options.counts(entry.id);
  const movable = options.movable ?? (() => true);
  const declinedFor = options.declined ?? (() => undefined);
  const cost = (entry: MemoryEntry) => estimateTokens(briefLine(entry, now)) + 1;
  const active = entries.filter((entry) => entry.status === "active");
  const pinned = new Set(active.filter((entry) => entry.level === "L3").map((entry) => entry.id));
  const byId = new Map(active.map((entry) => [entry.id, entry]));
  const moves: MemoryPromotionMove[] = [];
  const suggestions: MemoryPinSuggestion[] = [];

  // The sessions a reader can be in, by the repository they name: every repo an active note is
  // placed in, and none. A session sees the notes placed everywhere, in its project, and in its
  // repo; notes of every project held here are counted in each (one workspace per store).
  const repos = [...new Set(active.flatMap((entry) => (entry.place.kind === "repo" ? [entry.place.repo] : [])))];
  const sessions: (string | undefined)[] = [undefined, ...repos];
  const seenIn = (entry: MemoryEntry, repo: string | undefined) =>
    entry.place.kind !== "repo" || entry.place.repo === repo;
  const coreOf = (repo: string | undefined) =>
    [...pinned].map((id) => byId.get(id)!).filter((entry) => seenIn(entry, repo));
  const used = (repo: string | undefined) => coreOf(repo).reduce((sum, entry) => sum + cost(entry), 0);

  // 1. The core keeps its budget: least read first.
  const leastRead = (a: MemoryEntry, b: MemoryEntry) => {
    const ca = counts(a);
    const cb = counts(b);
    const last = (entry: MemoryEntry, c: MemoryCounts) =>
      [c.lastRead, entry.lastConfirmed, entry.updatedAt]
        .filter((t): t is string => !!t)
        .sort()
        .at(-1) ?? "";
    return (
      ca.reads - cb.reads ||
      ca.confirmations - cb.confirmations ||
      (last(a, ca) < last(b, cb) ? -1 : last(a, ca) > last(b, cb) ? 1 : 0) ||
      (a.id < b.id ? -1 : 1)
    );
  };
  for (const repo of sessions) {
    while (used(repo) > budget) {
      const drop = coreOf(repo).filter(movable).sort(leastRead)[0];
      if (!drop) break; // Over on fixed notes alone: theirs is the other pass.
      const over = used(repo);
      pinned.delete(drop.id);
      const c = counts(drop);
      moves.push({
        kind: "unpin",
        entryId: drop.id,
        from: "L3",
        to: "L1",
        counts: c,
        reason: `the pinned core is over its budget of ${budget} tokens (${over}); this was its least-read note (${said(c)})`,
      });
    }
  }

  // 2. Unread guesses fade.
  const fadeBefore = Date.parse(now) - settings.fadeDays * DAY_MS;
  for (const entry of active) {
    if (!movable(entry) || entry.level !== "L1" || entry.trust !== "inferred" || entry.lastConfirmed !== undefined)
      continue;
    const c = counts(entry);
    if (c.confirmations > 0) continue;
    const lastSeen = [c.lastRead, entry.updatedAt]
      .filter((t): t is string => !!t)
      .sort()
      .at(-1)!;
    if (Date.parse(lastSeen) > fadeBefore) continue;
    moves.push({
      kind: "fade",
      entryId: entry.id,
      counts: c,
      reason: `an inferred note nothing has confirmed, and no brief or search has carried for ${settings.fadeDays} days (${said(c)})`,
    });
  }

  // 3. The core by policy only for named kinds; otherwise a suggestion.
  const faded = new Set(moves.filter((move) => move.kind === "fade").map((move) => move.entryId));
  const candidates = active
    .filter((entry) => movable(entry) && entry.level === "L1" && !faded.has(entry.id))
    .filter((entry) => {
      const c = counts(entry);
      const no = declinedFor(entry.id);
      if (no && c.confirmations <= no.confirmations) return false;
      return c.reads >= settings.pinReads && c.confirmations >= settings.pinConfirmations;
    })
    .sort((a, b) => leastRead(b, a));
  for (const entry of candidates) {
    const c = counts(entry);
    const qualifies = `read ${plural(c.reads, "time")} and confirmed ${plural(c.confirmations, "time")}`;
    const named = (settings.pinKinds as readonly MemoryKind[]).includes(entry.kind);
    const fits = sessions.filter((repo) => seenIn(entry, repo)).every((repo) => used(repo) + cost(entry) <= budget);
    if (named && entry.trust !== "inferred" && fits) {
      pinned.add(entry.id);
      moves.push({
        kind: "pin",
        entryId: entry.id,
        from: "L1",
        to: "L3",
        counts: c,
        reason: `a ${entry.kind} ${qualifies}, a kind the owner lets this policy pin`,
      });
      continue;
    }
    suggestions.push({
      entryId: entry.id,
      counts: c,
      reason: !named
        ? `${qualifies}; pinning a ${entry.kind} is a person's choice`
        : entry.trust === "inferred"
          ? `${qualifies}; it is inferred, so a person pins it`
          : `${qualifies}; it does not fit the pinned core's budget without unpinning another note`,
    });
  }
  return { moves, suggestions };
}
