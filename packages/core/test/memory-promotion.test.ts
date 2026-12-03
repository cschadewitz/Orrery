// The promotion ladder (#1404, ADR 0012): one test per move rule, each move with its reason and
// counts; the core within its budget for every session; an inferred note never pinned by policy.
import { describe, expect, it } from "vitest";
import {
  briefLine,
  composeBrief,
  estimateTokens,
  MEMORY_CORE_BUDGET_TOKENS,
  MEMORY_PROMOTION_DEFAULTS,
  MEMORY_PROMOTION_POLICY,
  MemoryEntrySchema,
  memoryConfirmations,
  NO_MEMORY_COUNTS,
  planPromotion,
  reduceMemory,
  searchMemory,
  type MemoryCounts,
  type MemoryEntry,
  type MemoryEntryInput,
  type MemoryEvent,
  type MemoryPromotionSettings,
} from "../src/index.js";

const NOW = "2026-12-03T00:00:00.000Z";
const LONG_AGO = "2026-08-01T00:00:00.000Z"; // over 90 days before NOW
const RECENT = "2026-11-30T00:00:00.000Z";
const entry = (overrides: Partial<MemoryEntryInput> & Pick<MemoryEntryInput, "id">): MemoryEntry =>
  MemoryEntrySchema.parse({
    kind: "convention",
    owner: { kind: "shared" },
    place: { kind: "everywhere" },
    text: `note ${overrides.id}`,
    sources: [{ kind: "statement", ref: "casey" }],
    trust: "stated",
    status: "active",
    visibility: "shareable",
    validFrom: RECENT,
    origin: { kind: "person", actor: "casey" },
    createdAt: RECENT,
    updatedAt: RECENT,
    ...overrides,
  });
const plan = (
  entries: MemoryEntry[],
  counts: Record<string, Partial<MemoryCounts>> = {},
  settings: Partial<MemoryPromotionSettings> = {},
  coreBudgetTokens?: number,
) =>
  planPromotion(entries, {
    now: NOW,
    settings: { ...MEMORY_PROMOTION_DEFAULTS, ...settings },
    counts: (id) => ({ ...NO_MEMORY_COUNTS, ...counts[id] }),
    ...(coreBudgetTokens !== undefined ? { coreBudgetTokens } : {}),
  });
const cost = (e: MemoryEntry) => estimateTokens(briefLine(e, NOW)) + 1;

describe("planPromotion: the core keeps its budget", () => {
  it("unpins the least-read pinned note until the core fits, saying why with the counts", () => {
    const pinned = ["a", "b", "c"].map((id) => entry({ id, level: "L3", text: `pinned note ${id}`.padEnd(200, ".") }));
    const budget = cost(pinned[0]!) * 2;
    const { moves } = plan(pinned, { a: { reads: 9 }, b: { reads: 1, confirmations: 3 }, c: { reads: 1 } }, {}, budget);
    expect(moves).toEqual([
      {
        kind: "unpin",
        entryId: "c",
        from: "L3",
        to: "L1",
        counts: { reads: 1, confirmations: 0 },
        reason: expect.stringMatching(
          /over its budget of \d+ tokens \(\d+\); this was its least-read note \(1 read, 0 confirmations\)/,
        ),
      },
    ]);
  });

  it("measures each session's core: notes of one repo do not crowd another's", () => {
    const big = (id: string, repo?: string) =>
      entry({
        id,
        level: "L3",
        text: `pinned ${id}`.padEnd(200, "."),
        ...(repo ? { place: { kind: "repo", repo } } : {}),
      });
    const shared = big("everywhere");
    const a = big("in-a", "github.com/acme/a");
    const b = big("in-b", "github.com/acme/b");
    const budget = cost(shared) + cost(a);
    // Each session sees two of the three: within budget, nothing moves.
    expect(plan([shared, a, b], {}, {}, budget).moves).toEqual([]);
    // A second note in repo a puts that session over: only a note it sees is unpinned.
    const a2 = big("in-a-2", "github.com/acme/a");
    const moves = plan([shared, a, a2, b], { everywhere: { reads: 1 }, "in-a-2": { reads: 1 } }, {}, budget).moves;
    expect(moves.map((m) => m.entryId)).toEqual(["in-a"]);
  });

  it("leaves a core within its budget alone, at the brief's own budget by default", () => {
    const core = [entry({ id: "p", level: "L3" })];
    expect(plan(core).moves).toEqual([]);
    expect(cost(core[0]!)).toBeLessThan(MEMORY_CORE_BUDGET_TOKENS);
  });

  it("after its moves, every brief holds the whole core", () => {
    const pinned = Array.from({ length: 40 }, (_, i) =>
      entry({ id: `p${i}`, level: "L3", text: `pinned ${i}`.padEnd(80, ".") }),
    );
    const { moves } = plan(pinned);
    const unpinned = new Set(moves.map((m) => m.entryId));
    const after = pinned.map((e) => (unpinned.has(e.id) ? { ...e, level: "L1" as const } : e));
    const brief = composeBrief(after, { now: NOW, strict: true, budgetTokens: 4000 })!;
    expect(brief.omitted.core).toBe(0);
    expect(after.filter((e) => e.level === "L3").reduce((sum, e) => sum + cost(e), 0)).toBeLessThanOrEqual(
      MEMORY_CORE_BUDGET_TOKENS,
    );
  });
});

describe("planPromotion: unread guesses fade", () => {
  const guess = (id: string, overrides: Partial<MemoryEntryInput> = {}) =>
    entry({ id, trust: "inferred", updatedAt: LONG_AGO, createdAt: LONG_AGO, validFrom: LONG_AGO, ...overrides });

  it("fades an inferred note never confirmed and not read for the fade period", () => {
    const { moves } = plan([guess("old")]);
    expect(moves).toEqual([
      {
        kind: "fade",
        entryId: "old",
        counts: NO_MEMORY_COUNTS,
        reason:
          "an inferred note nothing has confirmed, and no brief or search has carried for 90 days (0 reads, 0 confirmations)",
      },
    ]);
  });

  it.each<[string, MemoryEntry, Record<string, Partial<MemoryCounts>>]>([
    ["read recently", guess("x"), { x: { reads: 3, lastRead: RECENT } }],
    ["confirmed by later work", guess("x"), { x: { confirmations: 1 } }],
    ["confirmed by a person", guess("x", { lastConfirmed: LONG_AGO }), {}],
    ["stated, not inferred", guess("x", { trust: "stated" }), {}],
    ["younger than the period", guess("x", { updatedAt: RECENT }), {}],
    ["pinned", guess("x", { level: "L3" }), {}],
    ["already stale", guess("x", { status: "stale" }), {}],
  ])("keeps a note %s", (_label, note, counts) => {
    expect(plan([note], counts).moves).toEqual([]);
  });

  it("fades on the owner's period", () => {
    const note = guess("x", { updatedAt: "2026-11-01T00:00:00.000Z" });
    expect(plan([note]).moves).toEqual([]);
    expect(plan([note], {}, { fadeDays: 30 }).moves.map((m) => m.kind)).toEqual(["fade"]);
  });
});

describe("planPromotion: the core by policy only for named kinds", () => {
  const often = { reads: 5, confirmations: 2 };

  it("pins a named kind read and confirmed often enough, and journals why", () => {
    const { moves, suggestions } = plan([entry({ id: "c" })], { c: often }, { pinKinds: ["convention"] });
    expect(moves).toEqual([
      {
        kind: "pin",
        entryId: "c",
        from: "L1",
        to: "L3",
        counts: often,
        reason: "a convention read 5 times and confirmed 2 times, a kind the owner lets this policy pin",
      },
    ]);
    expect(suggestions).toEqual([]);
  });

  it("only suggests a pin by default: no kind is named", () => {
    const { moves, suggestions } = plan([entry({ id: "c" })], { c: often });
    expect(moves).toEqual([]);
    expect(suggestions).toEqual([
      {
        entryId: "c",
        counts: often,
        reason: "read 5 times and confirmed 2 times; pinning a convention is a person's choice",
      },
    ]);
  });

  it("never pins an inferred note, whatever its counts or kind: a person does", () => {
    const { moves, suggestions } = plan(
      [entry({ id: "g", trust: "inferred" })],
      { g: { reads: 500, confirmations: 50 } },
      { pinKinds: ["convention"] },
    );
    expect(moves).toEqual([]);
    expect(suggestions[0]?.reason).toMatch(/it is inferred, so a person pins it/);
  });

  it("suggests rather than pins a note that would not fit, and unpins nothing for it", () => {
    const full = entry({ id: "full", level: "L3", text: "x".repeat(300) });
    const budget = cost(full) + 2;
    const { moves, suggestions } = plan([full, entry({ id: "c" })], { c: often }, { pinKinds: ["convention"] }, budget);
    expect(moves).toEqual([]);
    expect(suggestions[0]).toMatchObject({ entryId: "c", reason: expect.stringMatching(/does not fit/) });
  });

  it.each<[string, Partial<MemoryCounts>]>([
    ["read too rarely", { reads: 4, confirmations: 2 }],
    ["confirmed too rarely", { reads: 5, confirmations: 1 }],
  ])("neither pins nor suggests a note %s", (_label, counts) => {
    expect(plan([entry({ id: "c" })], { c: counts }, { pinKinds: ["convention"] })).toEqual({
      moves: [],
      suggestions: [],
    });
  });

  it("neither pins nor suggests a note a person declined, until later work confirms it again", () => {
    const decide = (confirmations: number, declinedAt: number) =>
      planPromotion([entry({ id: "c" })], {
        now: NOW,
        settings: { ...MEMORY_PROMOTION_DEFAULTS, pinKinds: ["convention"] },
        counts: () => ({ reads: 9, confirmations }),
        declined: (id) => (id === "c" ? { confirmations: declinedAt } : undefined),
      });
    expect(decide(2, 2)).toEqual({ moves: [], suggestions: [] });
    expect(decide(3, 2).moves.map((m) => m.kind)).toEqual(["pin"]);
  });

  it("records the policy's name for its moves", () => {
    expect(MEMORY_PROMOTION_POLICY).toBe("promotion-v1");
  });
});

describe("memoryConfirmations", () => {
  it("counts each confirmation, and each consolidation that confirmed a note, purged or not", () => {
    const origin = { kind: "system" as const };
    const base = { origin, at: NOW };
    const events = [
      { ...base, id: "e0", seq: 0, type: "memory.added", payload: { entry: entry({ id: "n" }) } },
      { ...base, id: "e1", seq: 1, type: "memory.confirmed", payload: { entryId: "n" } },
      {
        ...base,
        id: "e2",
        seq: 2,
        type: "memory.consolidated",
        payload: { key: "k1", entries: [], confirmed: ["n"] },
      },
      {
        ...base,
        id: "e3",
        seq: 3,
        type: "memory.redacted",
        payload: { was: "memory.consolidated", key: "k2", entries: [], confirmed: ["n"], purgedAt: NOW },
      },
    ] as MemoryEvent[];
    reduceMemory(events); // a journal that replays
    expect(memoryConfirmations(events)).toEqual({ n: 3 });
  });
});

describe("the counters feed ranking", () => {
  it("ranks more confirmed, then more read, notes first among equals, in a brief and a search", () => {
    const notes = [entry({ id: "plain" }), entry({ id: "read" }), entry({ id: "confirmed" })];
    const counts = (id: string) =>
      ({ plain: NO_MEMORY_COUNTS, read: { reads: 9, confirmations: 0 }, confirmed: { reads: 1, confirmations: 1 } })[
        id
      ]!;
    expect(composeBrief(notes, { now: NOW, counts })!.entries.map((e) => e.id)).toEqual(["confirmed", "read", "plain"]);
    expect(searchMemory(notes, { now: NOW, query: "note", counts }).entries.map((e) => e.id)).toEqual([
      "confirmed",
      "read",
      "plain",
    ]);
    // Without counts, recency then id decides, as before.
    expect(composeBrief(notes, { now: NOW })!.entries.map((e) => e.id)).toEqual(["confirmed", "plain", "read"]);
  });
});
