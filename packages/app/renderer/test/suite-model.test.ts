/** A suite while it is edited (#2476): what the form writes, what a reload merges, where a problem goes. */
import { describe, expect, it } from "vitest";
import {
  changesBetween,
  comparisonNote,
  formatFree,
  formatLines,
  formatMinutes,
  formatTexts,
  getAt,
  mergeDraft,
  newSuite,
  parseDeclared,
  parseFree,
  parseLines,
  parseMinutes,
  parseNumber,
  parseTexts,
  problemsOf,
  questionsOf,
  same,
  setIn,
  stillAbout,
  trialsOf,
  withCase,
  type Doc,
} from "../src/evals/suite-model.js";

describe("writing one field", () => {
  const doc: Doc = { id: "a", later: { kept: true }, cases: [{ id: "one", vars: { q: "x" } }, { id: "two" }] };

  it("changes the one place, and leaves what it does not know as it was", () => {
    expect(setIn(doc, ["cases", 1, "vars", "q"], 3)).toEqual({
      ...doc,
      cases: [
        { id: "one", vars: { q: "x" } },
        { id: "two", vars: { q: 3 } },
      ],
    });
    expect(doc["cases"]).toHaveLength(2);
  });

  it("takes out what it empties, but never an entry of a list", () => {
    expect(setIn(doc, ["cases", 0, "vars", "q"], undefined)["cases"]).toEqual([{ id: "one" }, { id: "two" }]);
    expect(setIn({ limits: { maxCostUsd: 2 } }, ["limits", "maxCostUsd"], undefined)).toEqual({});
    expect(setIn({ cases: [{ id: "one" }] }, ["cases", 0, "id"], undefined)).toEqual({ cases: [{}] });
  });

  it("treats a name like __proto__ as any other", () => {
    const made = setIn({ cases: [{ id: "one" }] }, ["cases", 0, "vars", "__proto__"], "x");
    expect(getAt(made, ["cases", 0, "vars", "__proto__"])).toBe("x");
    expect(getAt({}, ["constructor"])).toBeUndefined();
  });
});

describe("text and values", () => {
  it("reads back every value it writes as text", () => {
    for (const value of ["words", "12", "true", "", "a\nb", 12, true, null, { a: [1] }, ["x"], '"quoted"']) {
      expect(parseFree(formatFree(value)), JSON.stringify(value)).toEqual(value);
    }
    for (const value of [["words", "12", 12, null, "a\nb"], [""]]) {
      expect(parseLines(formatLines(value)), JSON.stringify(value)).toEqual(value);
    }
    for (const value of ["12", "true", '"quoted"', "a\nb", ["a", "12"]]) {
      expect(parseTexts(formatTexts(value)), JSON.stringify(value)).toEqual(value);
    }
  });

  it("keeps text that is not a value yet, for the check to speak about", () => {
    expect(parseNumber("12x")).toBe("12x");
    expect(parseNumber("  ")).toBeUndefined();
    expect(parseMinutes("0.5")).toBe(30_000);
    expect(formatMinutes(parseMinutes("0.5"))).toBe("0.5");
    expect(formatMinutes("soon")).toBe("soon");
    expect(parseDeclared({ type: "integer" }, "3")).toBe(3);
    expect(parseDeclared({ type: "integer" }, "3.5")).toBe("3.5");
    expect(parseDeclared({ type: "string" }, "3")).toBe("3");
  });
});

describe("problems", () => {
  const list = [
    { path: "cases.1.id", message: "is needed" },
    { path: "cases.1.vars.repo.branches[0]", message: "is too long" },
    { path: "cases.10.id", message: "is taken" },
    { path: "cases", message: "are too many" },
  ];

  it("gives each to the field it is about, and the rest to the part around it", () => {
    const all = problemsOf(list);
    const cases = problemsOf(all.within(["cases"]), "cases");
    const second = problemsOf(cases.within([1]), "cases.1");
    expect(second.take(["id"])).toBe("is needed");
    expect(second.take(["id"])).toBeUndefined();
    expect(second.take(["vars", "repo"], true)).toBe("branches[0]: is too long");
    expect(second.rest()).toEqual([]);
    expect(cases.within([10])).toHaveLength(1);
    expect(cases.rest()).toEqual([{ path: "cases", message: "are too many" }]);
    expect(all.rest()).toEqual([]);
  });

  it("drops one about an entry that is no longer in that place", () => {
    const checked: Doc = { cases: [{ id: "a" }, { id: "b" }] };
    const now: Doc = { cases: [{ id: "b" }] };
    const about = [
      { path: "cases.0.vars.q", message: "is needed" },
      { path: "repeats", message: "is needed" },
    ];
    expect(stillAbout(about, checked, now)).toEqual([about[1]]);
    expect(stillAbout(about, checked, { ...checked, name: "x" })).toEqual(about);
  });
});

describe("changes and a reload", () => {
  const base: Doc = { id: "s", repeats: 3, cases: [{ id: "a", vars: { q: "1" } }, { id: "b" }] };

  it("counts fields, entries and a new order, and nothing for an edit back", () => {
    expect(changesBetween(base, { ...base })).toBe(0);
    expect(changesBetween(base, { ...base, repeats: 4, name: "x" })).toBe(2);
    expect(changesBetween(base, { ...base, cases: [{ id: "b" }, { id: "a", vars: { q: "2" } }, { id: "c" }] })).toBe(3);
  });

  it("keeps what each changed, and the person's where both changed one thing", () => {
    const mine: Doc = { ...base, repeats: 5, cases: [{ id: "a", vars: { q: "mine" } }, { id: "b" }, { id: "c" }] };
    const theirs: Doc = {
      id: "s",
      repeats: 3,
      name: "Theirs",
      cases: [{ id: "a", description: "theirs", vars: { q: "theirs" } }, { id: "d" }, { id: "b" }],
    };
    const { doc, clashes } = mergeDraft(base, mine, theirs);
    expect(doc).toEqual({
      id: "s",
      repeats: 5,
      name: "Theirs",
      cases: [{ id: "a", description: "theirs", vars: { q: "mine" } }, { id: "d" }, { id: "b" }, { id: "c" }],
    });
    expect(clashes).toEqual(["cases.a.vars.q"]);
  });

  it("does not bring back what one side took out, unless the other changed it", () => {
    const less: Doc = { ...base, cases: [{ id: "b" }] };
    expect(mergeDraft(base, less, { ...base, name: "x" }).doc["cases"]).toEqual([{ id: "b" }]);
    const kept = mergeDraft(base, { ...base, cases: [{ id: "a", vars: { q: "new" } }, { id: "b" }] }, less);
    expect(kept.doc["cases"]).toContainEqual({ id: "a", vars: { q: "new" } });
    expect(kept.clashes).toEqual(["cases.a"]);
  });
});

describe("trials", () => {
  it("counts them with the defaults a file may leave out", () => {
    expect(trialsOf({ cases: [{ id: "a" }, { id: "b" }] })?.trials).toBe(6);
    expect(trialsOf({ cases: [{ id: "a" }], variants: [{ id: "x" }, { id: "y" }], repeats: 4 })?.trials).toBe(8);
    expect(trialsOf({ cases: [], repeats: "4x" })).toBeUndefined();
  });

  it("says why no version could come out better", () => {
    const doc: Doc = { cases: [{ id: "a" }], variants: [{ id: "x" }, { id: "y" }] };
    expect(comparisonNote(doc, true)).toBeUndefined();
    expect(comparisonNote(doc, false)).toMatch(/too few trials/);
    expect(comparisonNote({ ...doc, workspace: "shared" }, false)).toMatch(/share a workspace/);
    expect(comparisonNote({ cases: [{ id: "a" }] }, false)).toMatch(/one version/);
  });
});

it("puts a run's case in, in place of the empty one, and under an id of its own", () => {
  const fresh = withCase(newSuite(), { id: "refund", vars: { q: "1" } });
  expect(fresh.doc["cases"]).toEqual([{ id: "refund", vars: { q: "1" } }]);
  const again = withCase(fresh.doc, { id: "refund" });
  expect(again.at).toBe(1);
  expect(getAt(again.doc, ["cases", 1, "id"])).toBe("refund-1");
});

it("offers for a question only the options every version of it has", () => {
  const offer = (options: string[]) => ({
    id: "w",
    version: "1",
    versions: [],
    artifacts: [],
    partial: false,
    questions: [{ nodeId: "gate", options }],
  });
  expect(questionsOf([offer(["yes", "no"]), offer(["no", "later"])])).toEqual([{ nodeId: "gate", options: ["no"] }]);
  expect(same({ a: 1, b: 2 }, { b: 2, a: 1 })).toBe(true);
});
