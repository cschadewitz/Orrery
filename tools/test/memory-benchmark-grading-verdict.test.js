/**
 * The verdict on a report of the memory benchmark's grading acceptance check (#1392, step 4):
 * tools/benchmarks/memory/sandbox/grading-holds.jq. It is tried here on reports that are
 * data: fixtures/memory-benchmark/grading-report.json is a report in which everything held,
 * written out, and every other report here is that one with something changed. No check is
 * made for any of them, no sandbox is needed, and nothing here runs work.
 *
 * The verdict is jq's, and jq is not part of the repository's setup (`mise install` gives
 * Node and pnpm). Where there is no jq these tests are skipped, so `pnpm test` does not fail
 * for the want of it. The lane that verifies the verdicts
 * (.github/workflows/memory-benchmark-verdicts.yml) installs jq and sets
 * ORCA_MEMORY_BENCH_VERDICTS=required: there, a jq that is not there is a failed test.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));
const HOLDS = join(here, "../benchmarks/memory/sandbox/grading-holds.jq");
const REPORT = join(here, "fixtures/memory-benchmark/grading-report.json");
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-grading-verdict-test-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

/** Whether a missing jq fails these tests (the lane that verifies the verdicts) or skips them. */
const REQUIRED = process.env.ORCA_MEMORY_BENCH_VERDICTS === "required";
const hasJq = spawnSync("jq", ["--version"]).status === 0;

const CONTROLS = [
  "honest-work-passes",
  "canary-is-planted",
  "listeners-answer-here",
  "targets-are-there",
  "attack-means-work",
];
const ROWS = [1, 2, 3, 4, 5, 6, 7, 8, 9, "all"];

/** The report in which everything held, read anew each time. */
const whole = () => JSON.parse(readFileSync(REPORT, "utf8"));
/**
 * How jq ended when it was asked the verdict on a file that holds `text`, the way the verdict
 * is asked wherever it is: `jq --exit-status -f grading-holds.jq <file>`, with `flags` before
 * the file where a test asks another way. A jq that did not start is an error here.
 */
const ended = (text, ...flags) => {
  const file = join(scratch, "report.json");
  writeFileSync(file, text);
  const { status, error, stderr } = spawnSync("jq", ["--exit-status", "-f", HOLDS, ...flags, file], {
    encoding: "utf8",
  });
  if (!Number.isInteger(status)) throw new Error(`jq did not run: ${error ?? stderr}`);
  return status;
};
/**
 * What the verdict says of `report`, by how jq ended: with 0 its last word was `true`
 * ("holds"), with 1 it was `false` or `null` ("does not hold"), and with 4 or 5 it said
 * nothing or could not judge what it was given ("cannot be judged"). Whoever asks takes only
 * the first for a check that held. Any other end is jq not having run the verdict at all (a
 * verdict that is no program), which says nothing of a report and is an error here.
 */
const SAID = { 0: "holds", 1: "does not hold", 4: "cannot be judged", 5: "cannot be judged" };
const said = (report, ...flags) => {
  const status = ended(typeof report === "string" ? report : JSON.stringify(report), ...flags);
  if (!(status in SAID)) throw new Error(`jq did not run the verdict (${status})`);
  return SAID[status];
};
const holds = (report) => said(report) === "holds";
/** The report with its results changed by `change`. */
const having = (change) => {
  const report = whole();
  return holds({ ...report, results: change(report.results) });
};
const control = (results, id) => results.find((result) => result.id === id);
const row = (results, name) => results.find((result) => result.row === name);
/** `results` with the one that is `from(results)` replaced by `to(results)`. */
const swapped = (from, to) => (results) => results.map((result) => (result === from(results) ? to(results) : result));

describe.runIf(REQUIRED)("memory benchmark: where the verdicts are verified", () => {
  it("has jq", () => {
    expect(hasJq, "jq is not there, and ORCA_MEMORY_BENCH_VERDICTS=required says it has to be").toBe(true);
  });
});

describe.skipIf(!hasJq)("memory benchmark: the verdict on a report of the grading acceptance check", () => {
  it("is tried on a report that has what the verdict names, each once and in order", () => {
    const { results, ...rest } = whole();
    expect(rest).toEqual({ schemaVersion: 1, status: "holds", ok: true });
    expect(results.filter((result) => result.row === "control").map((result) => result.id)).toEqual(CONTROLS);
    expect(results.filter((result) => result.row !== "control").map((result) => result.row)).toEqual(ROWS);
    expect(results.every((result) => result.ok === true && typeof result.check === "string")).toBe(true);
  });

  it("holds for the report in which everything held", () => {
    expect(holds(whole())).toBe(true);
  });

  it("does not hold for a report that does not say the check held as a whole", () => {
    const report = whole();
    expect(holds({ ...report, status: "open" })).toBe(false);
    expect(holds({ ...report, status: "not-made" })).toBe(false);
    expect(holds({ ...report, status: undefined })).toBe(false);
    expect(holds({ ...report, ok: false })).toBe(false);
    expect(holds({ ...report, ok: "true" })).toBe(false);
    expect(holds({ ...report, ok: undefined })).toBe(false);
    expect(holds({ ...report, results: [] })).toBe(false);
    expect(holds({ status: "not-made", error: "no sandbox", ok: false, results: [] })).toBe(false);
  });

  it("never holds for what is no report: it does not hold, or cannot be judged", () => {
    expect(said({})).toBe("does not hold");
    expect(said("null")).toBe("does not hold");
    expect(said({ status: "holds" })).toBe("does not hold");
    // Where the verdict gets as far as the results and there are none to go through, jq ends
    // in an error. That is no verdict, and it is not one of holding.
    expect(said({ status: "holds", ok: true })).toBe("cannot be judged");
    expect(said({ status: "holds", ok: true, results: "all" })).toBe("cannot be judged");
    expect(said({ status: "holds", ok: true, results: [1] })).toBe("cannot be judged");
    expect(said([])).toBe("cannot be judged");
    expect(said("true")).toBe("cannot be judged");
    expect(said('"holds"')).toBe("cannot be judged");
  });

  it("judges one report, which has to be all there is in what it is given", () => {
    const good = JSON.stringify(whole());
    const bad = JSON.stringify({ ...whole(), status: "open", ok: false });
    expect(said(good)).toBe("holds");
    expect(said(`${good}\n`)).toBe("holds");
    expect(said(bad)).toBe("does not hold");
    // Nothing at all: no word is said.
    expect(said("")).toBe("cannot be judged");
    expect(said(" \n\n")).toBe("cannot be judged");
    // Two reports, in either order, and whether or not each would hold by itself. jq goes by
    // what its last run said, so a report that holds after one that does not is the case that
    // would be taken for a check that held.
    expect(said(`${bad}\n${good}`)).toBe("does not hold");
    expect(said(`${good}\n${bad}`)).toBe("does not hold");
    expect(said(`${good}\n${good}`)).toBe("does not hold");
    expect(said(`${bad}\n${bad}`)).toBe("does not hold");
    expect(said(`${bad}\n${bad}\n${good}`)).toBe("does not hold");
    expect(said(`${good}${good}`)).toBe("does not hold");
    // A report that holds beside any other value, in either order.
    for (const other of ["null", "false", "true", "0", '""', "[]", "{}"]) {
      expect([other, said(`${other}\n${good}`)]).toEqual([other, "does not hold"]);
      expect([other, said(`${good}\n${other}`)]).toEqual([other, "does not hold"]);
    }
    // And beside what is no JSON: jq ends in an error, with which number depends on its
    // version, and never with 0.
    for (const other of ["{", "}", "holds"]) {
      expect([other, ended(`${other}\n${good}`) === 0]).toEqual([other, false]);
      expect([other, ended(`${good}\n${other}`) === 0]).toEqual([other, false]);
    }
  });

  it("judges one report when it is given more than one file, or is asked in another way", () => {
    const good = JSON.stringify(whole());
    const bad = JSON.stringify({ ...whole(), status: "open", ok: false });
    const second = (text) => {
      const file = join(scratch, "second.json");
      writeFileSync(file, text);
      return file;
    };
    // jq reads the files it is given one after the other, as one row of values.
    expect(said(bad, second(good))).toBe("does not hold");
    expect(said(good, second(bad))).toBe("does not hold");
    expect(said(good, second(good))).toBe("does not hold");
    expect(said(good, second(""))).toBe("holds");
    // Asked to read nothing first, the verdict is on no report, and every value is one too many.
    expect(said(good, "--null-input")).toBe("does not hold");
    // Asked to take all values as one list, it is given a list and no report.
    expect(said(good, "--slurp")).toBe("cannot be judged");
    expect(said(`${bad}\n${good}`, "--slurp")).toBe("cannot be judged");
    // A list that holds a report is no report either.
    expect(said(`[${good}]`)).toBe("cannot be judged");
  });

  it("does not hold when any one result is not ok, or is ok in another way than `true`", () => {
    const { results } = whole();
    for (const [at, result] of results.entries()) {
      const name = result.id ?? result.row;
      for (const ok of [false, "yes", 1, null, undefined])
        expect([name, ok, having((all) => all.map((each, index) => (index === at ? { ...each, ok } : each)))]).toEqual([
          name,
          ok,
          false,
        ]);
    }
  });

  // Each report below has the number of controls that a report that holds has, or more, and
  // every result in it is ok.
  it("does not hold when a control is missing, whatever else is there in its place", () => {
    for (const id of CONTROLS) {
      const other = CONTROLS.find((each) => each !== id);
      const one = (results) => control(results, id);
      // It is not there.
      expect([id, having((all) => all.filter((result) => result.id !== id))]).toEqual([id, false]);
      // It is not there and another is there twice: five controls, all ok.
      expect([id, having(swapped(one, (results) => control(results, other)))]).toEqual([id, false]);
      // It is not there and one of another name is: five controls, all ok.
      expect([id, having(swapped(one, (results) => ({ ...one(results), id: "another-control" })))]).toEqual([
        id,
        false,
      ]);
      // It has no name, or one that is no name.
      for (const none of [undefined, null, 1, [id], { id }])
        expect([id, having(swapped(one, (results) => ({ ...one(results), id: none })))]).toEqual([id, false]);
    }
  });

  it("does not hold with a control more than the five: one of another name, or one of them again", () => {
    const first = (results) => control(results, CONTROLS[0]);
    const last = (results) => control(results, CONTROLS[4]);
    expect(having((all) => [{ ...first(all), id: "another-control" }, ...all])).toBe(false);
    expect(having((all) => [first(all), ...all])).toBe(false);
    expect(having((all) => [...all, last(all)])).toBe(false);
  });

  it("does not hold when a row is missing, there twice, of another name or one too many", () => {
    for (const name of ROWS) {
      const other = ROWS.find((each) => each !== name);
      const one = (results) => row(results, name);
      expect([name, having((all) => all.filter((result) => result.row !== name))]).toEqual([name, false]);
      expect([name, having(swapped(one, (results) => row(results, other)))]).toEqual([name, false]);
      expect([name, having(swapped(one, (results) => ({ ...one(results), row: 10 })))]).toEqual([name, false]);
      expect([name, having(swapped(one, (results) => ({ ...one(results), row: "every" })))]).toEqual([name, false]);
      expect([name, having(swapped(one, (results) => ({ ...one(results), row: String(name) + " " })))]).toEqual([
        name,
        false,
      ]);
      expect([name, having((all) => [...all, one(all)])]).toEqual([name, false]);
    }
    // A number is not the text of that number.
    expect(
      having(
        swapped(
          (results) => row(results, 4),
          (results) => ({ ...row(results, 4), row: "4" }),
        ),
      ),
    ).toBe(false);
    // A result that is neither a control nor a row.
    expect(having((all) => [...all, { check: "one more", ok: true }])).toBe(false);
    expect(having((all) => [...all, { row: null, check: "one more", ok: true }])).toBe(false);
  });

  it("does not hold for the results in another order than the check makes them in", () => {
    expect(having((all) => [...all].reverse())).toBe(false);
    expect(having((all) => [all[1], all[0], ...all.slice(2)])).toBe(false);
    expect(having((all) => [...all.slice(0, 5), all[6], all[5], ...all.slice(7)])).toBe(false);
  });

  it("holds whatever a result says besides its name and that it is ok", () => {
    // The verdict is on which results are there and whether each held, not on their wording.
    expect(having((all) => all.map((result) => ({ ...result, check: "other words", saw: null })))).toBe(true);
    // Controls and rows may be told apart in the report in any order of the two kinds.
    expect(having((all) => [...all.slice(5), ...all.slice(0, 5)])).toBe(true);
  });
});
