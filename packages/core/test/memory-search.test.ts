// Memory search (#1398, ADR 0012): lexical ranking over what the brief could draw on, active and
// shareable entries only unless private ones are allowed, bounded by a limit and a size cap.
import { describe, expect, it } from "vitest";
import {
  MEMORY_SEARCH_MAX_CHARS,
  MEMORY_SEARCH_MAX_LIMIT,
  MemoryEntrySchema,
  searchMemory,
  searchTerms,
  type MemoryEntry,
  type MemoryEntryInput,
} from "../src/index.js";

const NOW = "2026-12-02T00:00:00.000Z";
const entry = (overrides: Partial<MemoryEntryInput> & Pick<MemoryEntryInput, "id">): MemoryEntry =>
  MemoryEntrySchema.parse({
    kind: "preference",
    owner: { kind: "shared" },
    place: { kind: "everywhere" },
    text: `entry ${overrides.id}`,
    sources: [{ kind: "statement", ref: "casey" }],
    trust: "stated",
    status: "active",
    visibility: "shareable",
    validFrom: "2026-11-25T00:00:00.000Z",
    origin: { kind: "person", actor: "casey" },
    createdAt: "2026-11-25T00:00:00.000Z",
    updatedAt: "2026-11-25T00:00:00.000Z",
    ...overrides,
  });

describe("searchMemory", () => {
  it("ranks by matched terms, a topic counting double, then as the brief does", () => {
    const found = searchMemory(
      [
        entry({ id: "one", text: "Run pnpm lint before a push." }),
        entry({ id: "two", text: "Lint and test with pnpm check before a push." }),
        entry({ id: "topic", text: "Use the shared config.", topic: "lint" }),
        entry({ id: "repo", text: "Lint here.", place: { kind: "repo", repo: "r" } }),
        entry({ id: "none", text: "Unrelated." }),
      ],
      { query: "pnpm LINT push", now: NOW },
    );
    // two and one match three terms; repo and topic match one term, topic counting double.
    expect(found.entries.map((e) => e.id)).toEqual(["one", "two", "topic", "repo"]);
    expect(found.text.split("\n")[0]).toBe(
      'Project memory notes matching "pnpm LINT push", best first. Weigh an inferred or old note accordingly.',
    );
    expect(found.text).toContain("- [preference · stated · 7d old · from statement] Run pnpm lint before a push.");
    expect(found.omitted).toBe(0);
  });

  it("searches active entries only, and private ones only when allowed", () => {
    const entries = [
      entry({ id: "private", text: "deploy notes", visibility: "private" }),
      entry({ id: "stale", text: "deploy notes", status: "stale" }),
      entry({ id: "shared", text: "deploy notes" }),
    ];
    expect(searchMemory(entries, { query: "deploy", now: NOW }).entries.map((e) => e.id)).toEqual(["shared"]);
    expect(
      searchMemory(entries, { query: "deploy", now: NOW, allowPrivate: true })
        .entries.map((e) => e.id)
        .sort(),
    ).toEqual(["private", "shared"]);
  });

  it("is bounded by its limit and its size cap, and says how many it left out", () => {
    const many = Array.from({ length: 50 }, (_, i) => entry({ id: `n${i}`, text: `deploy ${"x".repeat(400)} ${i}` }));
    const limited = searchMemory(many, { query: "deploy", now: NOW, limit: 3 });
    expect(limited.entries).toHaveLength(3);
    expect(limited.omitted).toBe(47);
    expect(limited.text).toContain("(47 more matching notes left out.)");
    expect(searchMemory(many, { query: "deploy", now: NOW, limit: 500 }).entries.length).toBeLessThanOrEqual(
      MEMORY_SEARCH_MAX_LIMIT,
    );
    const capped = searchMemory(many, { query: "deploy", now: NOW, limit: 20 });
    expect(capped.entries.length).toBeLessThan(20);
    expect(capped.text.length).toBeLessThanOrEqual(MEMORY_SEARCH_MAX_CHARS);
  });

  it("keeps the whole answer, footer included, within its cap near the limit", () => {
    // Lines sized so that the lines alone just fit and the footer would not.
    for (let width = 300; width < 420; width += 3) {
      const many = Array.from({ length: 30 }, (_, i) => entry({ id: `w${i}`, text: `deploy ${"y".repeat(width)}` }));
      const found = searchMemory(many, { query: "deploy", now: NOW, limit: 20 });
      expect(found.text.length).toBeLessThanOrEqual(MEMORY_SEARCH_MAX_CHARS);
      expect(found.omitted).toBe(30 - found.entries.length);
      expect(found.text).toContain(`(${found.omitted} more matching notes left out.)`);
    }
  });

  it("answers plainly when nothing matches, and for a query with no words", () => {
    expect(searchMemory([entry({ id: "a" })], { query: "zebra", now: NOW })).toEqual({
      text: 'No project memory notes match "zebra".',
      entries: [],
      omitted: 0,
    });
    expect(searchMemory([entry({ id: "a" })], { query: "  ?! ", now: NOW }).entries).toEqual([]);
    expect(searchTerms('Lint, lint "Tests" ü-ber 9')).toEqual(["lint", "tests", "ber"]);
  });
});
