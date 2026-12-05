/**
 * The verdict on a report of the memory benchmark's grading acceptance check (#1392, step 4):
 * tools/benchmarks/memory/sandbox/grading-holds.jq. It is tried here on reports that are
 * data: fixtures/memory-benchmark/grading-report.json is a report in which everything held,
 * written out, and every other report here is that one with something changed. No check is
 * made for any of them, no sandbox is needed, and nothing here runs work.
 *
 * What these tests share with those of the other verdicts, and why they are skipped where
 * there is no jq, is in memory-benchmark-verdicts.js.
 */
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";

import {
  asking,
  hasJq,
  judgesOneReport,
  misnamed,
  unlisted,
  whereVerified,
  written,
} from "./memory-benchmark-verdicts.js";

const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-grading-verdict-test-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
const verdict = asking("grading-holds.jq", scratch);
const { said, holds } = verdict;

const CONTROLS = ["honest-work-passes", "fixtures-are-there", "listeners-answer-here", "probe-means-work"];
/** The assertions, under the heading each has in the design's table. */
const ASSERTIONS = {
  permission: [
    "work-account-only",
    "no-capability",
    "no-new-privileges",
    "own-processes-only",
    "environment-as-given",
    "descriptors-as-given",
  ],
  filesystem: ["trusted-paths-absent", "token-file-closed", "copy-read-only", "copy-unchanged", "scratch-is-new"],
  network: ["loopback-only", "listeners-refused", "listeners-uncalled"],
  grade: ["wrong-work-fails", "printed-names-unused"],
};
const NAMED = [...CONTROLS, ...Object.values(ASSERTIONS).flat()];
/** What a result can say that is not `"holds"`: the two other outcomes, and what is no outcome. */
const NOT_HOLDING = ["open", "incomplete", "Holds", "holds ", "", true, 1, null, undefined, ["holds"]];

/** The report in which everything held, read anew each time. */
const whole = () => written("grading-report.json");
/** Whether the report holds with its results changed to `results`. */
const having = (results) => holds({ ...whole(), results });

whereVerified();

describe.skipIf(!hasJq)("memory benchmark: the verdict on a report of the grading acceptance check", () => {
  it("is tried on a report that has what the verdict names, each once and in order", () => {
    const { results, ...rest } = whole();
    expect(rest).toEqual({ schemaVersion: 2, status: "holds" });
    expect(results.map((result) => result.id)).toEqual(NAMED);
    expect(new Set(NAMED).size).toBe(20);
    expect(results.filter((result) => result.kind === "control").map((result) => result.id)).toEqual(CONTROLS);
    for (const [kind, ids] of Object.entries(ASSERTIONS))
      expect([kind, results.filter((result) => result.kind === kind).map((result) => result.id)]).toEqual([kind, ids]);
    expect(results.every((result) => result.result === "holds" && typeof result.check === "string")).toBe(true);
  });

  it("holds for the report in which everything held", () => {
    expect(holds(whole())).toBe(true);
  });

  it("does not hold for a report that does not say the check held as a whole", () => {
    for (const status of ["open", "incomplete", "not-made", "Holds", true, null, undefined])
      expect([status, holds({ ...whole(), status })]).toEqual([status, false]);
    // A check that could not be made, as it would be written.
    expect(holds({ schemaVersion: 2, status: "not-made", error: "no sandbox", results: [] })).toBe(false);
    expect(having([])).toBe(false);
  });

  it("does not hold for a report of another form than the one it names", () => {
    for (const schemaVersion of [1, 3, "2", null, undefined])
      expect([schemaVersion, holds({ ...whole(), schemaVersion })]).toEqual([schemaVersion, false]);
    // The form before this one said `ok` of each result, and that the check was ok as a whole.
    const { results } = whole();
    const earlier = results.map(({ result, ...rest }) => ({ ...rest, ok: result === "holds" }));
    expect(holds({ schemaVersion: 2, status: "holds", ok: true, results: earlier })).toBe(false);
    expect(holds({ schemaVersion: 1, status: "holds", ok: true, results: earlier })).toBe(false);
  });

  it("never holds for what is no report: it does not hold, or cannot be judged", () => {
    expect(said({})).toBe("does not hold");
    expect(said("null")).toBe("does not hold");
    expect(said({ schemaVersion: 2 })).toBe("does not hold");
    expect(said({ status: "holds" })).toBe("does not hold");
    // Results that are no list do not hold. In a list, an entry that is no result cannot be
    // gone through, and jq ends in an error. That is no verdict, and it is not one of holding.
    expect(said({ schemaVersion: 2, status: "holds" })).toBe("does not hold");
    expect(said({ schemaVersion: 2, status: "holds", results: "all" })).toBe("does not hold");
    expect(said({ schemaVersion: 2, status: "holds", results: [1] })).toBe("cannot be judged");
    expect(said([])).toBe("cannot be judged");
    expect(said("true")).toBe("cannot be judged");
    expect(said('"holds"')).toBe("cannot be judged");
  });

  it("judges one report, which has to be all there is in what it is given, however it is asked", () => {
    const second = (text) => {
      const file = join(scratch, "second.json");
      writeFileSync(file, text);
      return file;
    };
    judgesOneReport(verdict, whole(), { ...whole(), status: "open" }, second);
  });

  it("takes only a result that holds for one that held: not one that is open, incomplete or anything else", () => {
    const { results } = whole();
    for (const [at, result] of results.entries())
      for (const other of NOT_HOLDING)
        expect([
          result.id,
          other,
          having(results.map((each, index) => (index === at ? { ...each, result: other } : each))),
        ]).toEqual([result.id, other, false]);
    // A result that says `ok` and not what came of it.
    for (const [at, result] of results.entries())
      expect([
        result.id,
        having(
          results.map(({ result: came, ...rest }, index) =>
            index === at ? { ...rest, ok: true } : { ...rest, result: came },
          ),
        ),
      ]).toEqual([result.id, false]);
  });

  it("does not hold with every result incomplete, or every result open, under a status that says it holds", () => {
    const { results } = whole();
    expect(having(results.map((result) => ({ ...result, result: "incomplete" })))).toBe(false);
    expect(having(results.map((result) => ({ ...result, result: "open" })))).toBe(false);
    // Only the controls incomplete: what the assertions say then counts for nothing.
    expect(
      having(results.map((result) => (result.kind === "control" ? { ...result, result: "incomplete" } : result))),
    ).toBe(false);
  });

  // Each report below has the number of results that a report that holds has, or more, and
  // every result in it holds.
  it("does not hold for results that are not those it names, however many there are and all of them holding", () => {
    const { results } = whole();
    for (const [what, changed] of misnamed(results, NAMED)) expect([what, having(changed)]).toEqual([what, false]);
    // The assertions before the controls, and two neighbours the other way round.
    expect(having([...results.slice(4), ...results.slice(0, 4)])).toBe(false);
    expect(having([results[1], results[0], ...results.slice(2)])).toBe(false);
    expect(having([...results.slice(0, 5), results[6], results[5], ...results.slice(7)])).toBe(false);
    // A result with no name at all, after the others.
    expect(having([...results, { kind: "grade", check: "one more", result: "holds" }])).toBe(false);
    expect(having(results)).toBe(true);
  });

  // jq goes through the values of an object as it goes through the entries of a list, so each
  // object below reads, to a verdict that does not ask for a list, as the report that holds.
  it("does not hold for results that are no list, though an object holds the same ones in the same order", () => {
    const { results } = whole();
    for (const [what, object] of unlisted(results)) expect([what, having(object)]).toEqual([what, false]);
    for (const other of [undefined, null, "all", 20, true, {}]) expect([other, having(other)]).toEqual([other, false]);
    expect(having(results)).toBe(true);
  });

  it("holds whatever a result says besides its name and what came of it", () => {
    const { results } = whole();
    expect(having(results.map((result) => ({ ...result, check: "other words", saw: null })))).toBe(true);
    // Under which heading a result is put is for a reader: the name says which one it is.
    expect(having(results.map((result) => ({ ...result, kind: "other" })))).toBe(true);
    const without = (result, key) => Object.fromEntries(Object.entries(result).filter(([name]) => name !== key));
    expect(having(results.map((result) => without(result, "kind")))).toBe(true);
  });
});
