// The brief (#1396, ADR 0012): the pinned core first, then ranked notes, inside the budget, with
// each entry's kind, trust, age and source, and private entries only with the allowance.
import { describe, expect, it } from "vitest";
import {
  composeBrief,
  estimateTokens,
  MEMORY_CORE_BUDGET_TOKENS,
  MemoryEntrySchema,
  OrreryError,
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

describe("composeBrief", () => {
  it("puts the pinned core first, then notes by place, kind, trust and recency", () => {
    const brief = composeBrief(
      [
        entry({ id: "everywhere", kind: "convention" }),
        entry({ id: "project-lesson", kind: "lesson", place: { kind: "project", workspace: "w" } }),
        entry({ id: "repo-inferred", kind: "convention", trust: "inferred", place: { kind: "repo", repo: "r" } }),
        entry({ id: "repo-stated", kind: "convention", place: { kind: "repo", repo: "r" } }),
        entry({ id: "pinned", level: "L3" }),
      ],
      { now: NOW },
    )!;
    expect(brief.entries.map((e) => e.id)).toEqual([
      "pinned",
      "repo-stated",
      "repo-inferred",
      "project-lesson",
      "everywhere",
    ]);
    expect(brief.text).toContain("- [pinned · preference · stated · 7d old · from statement] entry pinned");
    expect(brief.text).toContain("- [convention · inferred · 7d old · from statement] entry repo-inferred");
    expect(brief.hash).toMatch(/^[0-9a-f]{64}$/);
    expect(brief.entries[0]).toEqual({ id: "pinned", revision: "2026-11-25T00:00:00.000Z" });
  });

  it("never exceeds its budget, and counts what it left out", () => {
    const many = Array.from({ length: 200 }, (_, i) =>
      entry({ id: `n${String(i).padStart(3, "0")}`, text: `a note long enough to cost tokens, number ${i}` }),
    );
    for (const budget of [100, 200, 800, 1500]) {
      const brief = composeBrief(many, { now: NOW, budgetTokens: budget })!;
      expect(brief.tokens).toBeLessThanOrEqual(budget);
      expect(estimateTokens(brief.text)).toBe(brief.tokens);
      expect(brief.entries.length + brief.omitted.over).toBe(200);
    }
  });

  it("fails loudly in strict mode when the core alone is over budget, and trims it with a note otherwise", () => {
    const words = "x".repeat(400);
    const core = Array.from({ length: 10 }, (_, i) =>
      entry({ id: `p${i}`, level: "L3", text: words, updatedAt: `2026-11-2${i}T00:00:00.000Z` }),
    );
    expect(() => composeBrief(core, { now: NOW, strict: true })).toThrow(OrreryError);
    const brief = composeBrief(core, { now: NOW })!;
    expect(brief.omitted.core).toBeGreaterThan(0);
    expect(brief.text).toMatch(/\(\d+ pinned notes? left out: over budget\.\)$/);
    expect(brief.tokens).toBeLessThanOrEqual(MEMORY_CORE_BUDGET_TOKENS + 80);
    // The most recently confirmed pinned entries are the ones kept.
    expect(brief.entries[0]!.id).toBe("p9");
  });

  it("leaves out private entries unless the workspace allows them, and anything not active", () => {
    const entries = [
      entry({ id: "public" }),
      entry({ id: "secret", visibility: "private" }),
      entry({ id: "proposed", status: "proposed" }),
      entry({ id: "stale", status: "stale" }),
    ];
    expect(composeBrief(entries, { now: NOW })!.entries.map((e) => e.id)).toEqual(["public"]);
    expect(composeBrief(entries, { now: NOW })!.omitted.private).toBe(1);
    expect(
      composeBrief(entries, { now: NOW, allowPrivate: true })!
        .entries.map((e) => e.id)
        .sort(),
    ).toEqual(["public", "secret"]);
    expect(composeBrief([entries[1]!], { now: NOW })).toBeUndefined();
  });

  it("fits the rendered text, footer included, inside the budget, and stays strict about the core", () => {
    const pinned = (id: string) =>
      entry({
        id,
        kind: "convention",
        level: "L3",
        text: "x".repeat(102),
        validFrom: NOW,
        updatedAt: NOW,
      });
    for (const budget of [90, 100, 110, 130, 160]) {
      const brief = composeBrief([pinned("a"), pinned("b")], { now: NOW, budgetTokens: budget });
      if (!brief) continue;
      expect(estimateTokens(brief.text)).toBeLessThanOrEqual(budget);
      expect(brief.tokens).toBe(estimateTokens(brief.text));
      if (brief.omitted.core) expect(brief.text).toMatch(/pinned note(s)? left out: over budget/);
    }
    // The case from review: one note kept, one left out, and the footer still fits.
    const one = composeBrief([pinned("a"), pinned("b")], { now: NOW, budgetTokens: 120 });
    expect(one?.entries).toHaveLength(1);
    expect(one?.omitted.core).toBe(1);
    expect(estimateTokens(one!.text)).toBeLessThanOrEqual(120);
    expect(() => composeBrief([pinned("a"), pinned("b")], { now: NOW, budgetTokens: 120, strict: true })).toThrow(
      OrreryError,
    );
  });
});
