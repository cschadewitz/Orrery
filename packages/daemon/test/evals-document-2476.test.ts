/** A suite's file changed by its document (#2476): what somebody wrote by hand stays as it was. */
import { describe, expect, it } from "vitest";
import { parse } from "yaml";
import { newSuiteText, readSuiteDocument, rewriteSuiteText } from "../src/evals/document.js";

const FILE = `# Why this suite is here.
name: Refunds # shown in the list
id: refunds

target: { workflow: support-answer }   # the live one
graders:
  # The run has to end well.
  - id: ended
    type: outcome
  - id: polite
    type: judge
    agent: { role: critic }
    rubric: |
      Is it polite?
      Is it short?
    artifacts: [answer]
cases:
  # From the March complaint.
  - id: late
    vars:
      question: 'Where is my refund?'   # their words
      days: 40
  - id: gift
    vars: { question: Can I return a gift? }
repeats: 4
`;

type Doc = Record<string, any>;
const edited = (change: (doc: Doc) => void, text = FILE, file = "refunds.yaml") => {
  const doc = readSuiteDocument(text, file) as Doc;
  change(doc);
  const next = rewriteSuiteText(text, file, doc);
  expect(readSuiteDocument(next, file)).toEqual(doc);
  return next;
};

describe("a suite's file, rewritten", () => {
  it("is the same bytes when nothing changed", () => {
    expect(edited(() => undefined)).toBe(FILE);
  });

  it("changes one value and nothing around it", () => {
    expect(edited((d) => (d.cases[0].vars.days = 41))).toBe(FILE.replace("days: 40", "days: 41"));
    expect(edited((d) => (d.repeats = 5))).toBe(FILE.replace("repeats: 4", "repeats: 5"));
  });

  it("adds and removes a case, with every comment that is not that case's own", () => {
    const added = edited((d) => d.cases.push({ id: "new", vars: { question: "a\nb" } }));
    expect(added.startsWith(FILE.slice(0, FILE.indexOf("repeats:")))).toBe(true);
    const removed = edited((d) => d.cases.splice(1, 1));
    expect(removed).toBe(FILE.replace("  - id: gift\n    vars: { question: Can I return a gift? }\n", ""));
  });

  it("moves a case with what was written about it", () => {
    const moved = edited((d) => d.cases.reverse());
    expect(moved.indexOf("- id: gift")).toBeLessThan(moved.indexOf("- id: late"));
    expect(moved).toContain("question: 'Where is my refund?'   # their words");
    // Above the first item, a comment may be about the whole list, so it stays there.
    expect(moved).toContain("cases:\n  # From the March complaint.\n");
  });

  it("keeps a case's comments when its id changes", () => {
    expect(edited((d) => (d.cases[0].id = "very-late"))).toBe(FILE.replace("id: late", 'id: "very-late"'));
  });

  it("writes text of several lines as lines", () => {
    const longer = edited((d) => (d.graders[1].rubric = "Is it polite?\nIs it true?\n\nIs it kind?\n"));
    expect(longer).toContain(
      "    rubric: |\n      Is it polite?\n      Is it true?\n\n      Is it kind?\n    artifacts: [answer]\n",
    );
    const shorter = edited((d) => (d.graders[1].rubric = "Is it polite?"));
    expect(shorter).toContain("rubric: Is it polite?\n    artifacts");
    const grown = edited((d) => (d.name = "x"), FILE);
    expect(grown).toContain('name: "x" # shown in the list');
  });

  it("keeps the comments where only the whole document can be written again", () => {
    const next = edited((d) => {
      d.target = { workflow: "other", version: "2" };
      d.cases[1].vars.question = "And\nnow?";
      delete d.graders[0].id;
      d.graders[0].id = "done";
      delete d.cases[0].vars;
    });
    for (const comment of [
      "# Why this suite is here.",
      "# shown in the list",
      "# The run has to end well.",
      "# From the March complaint.",
    ])
      expect(next).toContain(comment);
  });

  it("does many things at once and says exactly what was asked", () => {
    edited((d) => {
      d.cases = [
        { id: "z" },
        d.cases[1],
        { id: "y", vars: {} },
        { ...d.cases[0], graders: [{ id: "g", type: "outcome" }] },
      ];
      d.graders = [d.graders[1]];
      d.graders[0].artifacts = ["one", "answer", "two"];
      d.variants = [{ id: "baseline" }, { id: "b", overrides: { roles: { critic: "a" } } }];
      delete d.repeats;
      d.limits = { maxCostUsd: 2.5 };
    });
  });

  it("empties and fills lists", () => {
    const none = edited((d) => (d.cases = []));
    expect(parse(none).cases).toEqual([]);
    edited((d) => (d.cases = [{ id: "a" }, { id: "b" }]), none);
  });

  it("changes a value used in two places in neither of them", () => {
    const shared =
      "id: a\ntarget: { workflow: w }\ncases:\n  - id: x\n    vars: &v { q: 1 }\n  - id: y\n    vars: *v\n";
    const doc = readSuiteDocument(shared, "a.yaml") as Doc;
    const wanted = structuredClone(JSON.parse(JSON.stringify(doc))) as Doc;
    wanted.cases[0].vars.q = 2;
    expect(() => rewriteSuiteText(shared, "a.yaml", wanted)).toThrow(/without changing something else/);
    edited((d) => (d.repeats = 2), shared, "a.yaml");
  });

  it("keeps a JSON suite's order and indent", () => {
    const text = '{\n    "name": "N",\n    "id": "a",\n    "cases": [{ "vars": {}, "id": "x" }]\n}\n';
    const next = edited((d) => ((d.name = "M"), (d.repeats = 2)), text, "a.json");
    expect(next).toMatch(/^\{\n {4}"name": "M",\n {4}"id": "a",\n {4}"cases": \[/);
    expect(next.indexOf('"vars"')).toBeLessThan(next.indexOf('"x"'));
    expect(next.endsWith('"repeats": 2\n}\n')).toBe(true);
  });

  it("stays quick on a large suite", () => {
    const cases = Array.from({ length: 200 }, (_, i) => ({ id: `c-${i}`, vars: { text: "word ".repeat(400) } }));
    const text = `# kept\n${newSuiteText({ id: "a", cases }, "a.yaml")}`;
    const started = performance.now();
    const next = edited((d) => d.cases.forEach((c: Doc) => (c.vars.n = 1)), text, "a.yaml");
    expect(next).toContain("# kept");
    expect(performance.now() - started).toBeLessThan(10_000);
  });

  it("reads nothing as a document that is not a map", () => {
    for (const text of ["- a\n", "a: [\n", "", "text"]) expect(readSuiteDocument(text, "a.yaml")).toBeUndefined();
    expect(readSuiteDocument("{", "a.json")).toBeUndefined();
  });
});
