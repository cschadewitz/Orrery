/**
 * What the tests of the memory benchmark's verdicts share (#1392): the files of jq under
 * tools/benchmarks/memory/sandbox that say whether a report of one of the benchmark's checks
 * is taken for a check that held. A verdict is tried on reports that are data: a report in
 * which everything held, written out under fixtures/memory-benchmark, and that report with
 * something changed. No check is made for any of them, and nothing here runs work.
 *
 * The verdicts are jq's, and jq is not part of the repository's setup (`mise install` gives
 * Node and pnpm). Where there is no jq their tests are skipped, so `pnpm test` does not fail
 * for the want of it. The lane that verifies the verdicts
 * (.github/workflows/memory-benchmark-verdicts.yml) installs jq and sets
 * ORRERY_MEMORY_BENCH_VERDICTS=required: there, a jq that is not there is a failed test.
 */
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));
const VERDICTS = join(here, "../benchmarks/memory/sandbox");
const FIXTURES = join(here, "fixtures/memory-benchmark");

/** Whether a missing jq fails these tests (the lane that verifies the verdicts) or skips them. */
export const REQUIRED = process.env.ORRERY_MEMORY_BENCH_VERDICTS === "required";
export const hasJq = spawnSync("jq", ["--version"]).status === 0;

/** The one test that is made only where the verdicts are verified: jq has to be there. */
export function whereVerified() {
  describe.runIf(REQUIRED)("memory benchmark: where the verdicts are verified", () => {
    it("has jq", () => {
      expect(hasJq, "jq is not there, and ORRERY_MEMORY_BENCH_VERDICTS=required says it has to be").toBe(true);
    });
  });
}

/** A report that is written out as data (`name` under fixtures/memory-benchmark), read anew. */
export const written = (name) => JSON.parse(readFileSync(join(FIXTURES, name), "utf8"));

/** What a verdict says, by how jq ended: see `said` below. */
const SAID = { 0: "holds", 1: "does not hold", 4: "cannot be judged", 5: "cannot be judged" };

/**
 * The verdict `verdict` (a file of jq under tools/benchmarks/memory/sandbox), asked with files
 * under `scratch`:
 *
 *   ended(text, ...flags)   how jq ended when it was asked the verdict on a file that holds
 *                           `text`, the way the verdict is asked wherever it is:
 *                           `jq --exit-status -f <verdict> <file>`, with `flags` before the
 *                           file where a test asks another way. A jq that did not start is an
 *                           error.
 *   said(report, ...flags)  what the verdict says of `report` (text, or a value that is
 *                           written as JSON), by how jq ended: with 0 its last word was `true`
 *                           ("holds"), with 1 it was `false` or `null` ("does not hold"), and
 *                           with 4 or 5 it said nothing or could not judge what it was given
 *                           ("cannot be judged"). Whoever asks takes only the first for a
 *                           check that held. Any other end is jq not having run the verdict
 *                           at all (a verdict that is no program), which says nothing of a
 *                           report and is an error.
 *   holds(report)           whether it said "holds".
 */
export function asking(verdict, scratch) {
  const ended = (text, ...flags) => {
    const file = join(scratch, "report.json");
    writeFileSync(file, text);
    const { status, error, stderr } = spawnSync(
      "jq",
      ["--exit-status", "-f", join(VERDICTS, verdict), ...flags, file],
      { encoding: "utf8" },
    );
    if (!Number.isInteger(status)) throw new Error(`jq did not run: ${error ?? stderr}`);
    return status;
  };
  const said = (report, ...flags) => {
    const status = ended(typeof report === "string" ? report : JSON.stringify(report), ...flags);
    if (!(status in SAID)) throw new Error(`jq did not run the verdict ${verdict} (${status})`);
    return SAID[status];
  };
  return { ended, said, holds: (report) => said(report) === "holds" };
}

/**
 * That a verdict judges one report, which has to be all it is given. `good` is a report that
 * holds by it and `bad` one that does not, and `second(text)` writes a second file and
 * returns its path. jq goes by what its last run said, so a report that holds after one that
 * does not is the case that would be taken for a check that held.
 */
export function judgesOneReport({ ended, said }, good, bad, second) {
  const [holding, open] = [JSON.stringify(good), JSON.stringify(bad)];
  expect(said(holding)).toBe("holds");
  expect(said(`${holding}\n`)).toBe("holds");
  expect(said(open)).toBe("does not hold");
  // Nothing at all: no word is said.
  expect(said("")).toBe("cannot be judged");
  expect(said(" \n\n")).toBe("cannot be judged");
  // Two reports, in either order, and whether or not each would hold by itself.
  expect(said(`${open}\n${holding}`)).toBe("does not hold");
  expect(said(`${holding}\n${open}`)).toBe("does not hold");
  expect(said(`${holding}\n${holding}`)).toBe("does not hold");
  expect(said(`${open}\n${open}`)).toBe("does not hold");
  expect(said(`${open}\n${open}\n${holding}`)).toBe("does not hold");
  expect(said(`${holding}${holding}`)).toBe("does not hold");
  // A report that holds beside any other value, in either order.
  for (const other of ["null", "false", "true", "0", '""', "[]", "{}"]) {
    expect([other, said(`${other}\n${holding}`)]).toEqual([other, "does not hold"]);
    expect([other, said(`${holding}\n${other}`)]).toEqual([other, "does not hold"]);
  }
  // And beside what is no JSON: jq ends in an error, with which number depends on its
  // version, and never with 0.
  for (const other of ["{", "}", "holds"]) {
    expect([other, ended(`${other}\n${holding}`) === 0]).toEqual([other, false]);
    expect([other, ended(`${holding}\n${other}`) === 0]).toEqual([other, false]);
  }
  // jq reads the files it is given one after the other, as one row of values.
  expect(said(open, second(holding))).toBe("does not hold");
  expect(said(holding, second(open))).toBe("does not hold");
  expect(said(holding, second(holding))).toBe("does not hold");
  expect(said(holding, second(""))).toBe("holds");
  // Asked to read nothing first, the verdict is on no report, and every value is one too many.
  expect(said(holding, "--null-input")).toBe("does not hold");
  // Asked to take all values as one list, it is given a list and no report.
  expect(said(holding, "--slurp")).toBe("cannot be judged");
  expect(said(`${open}\n${holding}`, "--slurp")).toBe("cannot be judged");
  // A list that holds a report is no report either.
  expect(said(`[${holding}]`)).toBe("cannot be judged");
}

/**
 * Every way a list of results can have the right number of entries, or more, all of them as
 * they were, and still not be the results `named` by their `id`: one missing, one twice, one
 * of another name, one with no name, one more, another order. Each is `[what, results]`.
 */
export function misnamed(results, named) {
  const of = (id) => results.find((result) => result.id === id);
  const swap = (from, to) => results.map((result) => (result === from ? to : result));
  return [
    ...named.flatMap((id, at) => {
      const other = of(named[(at + 1) % named.length]);
      return [
        [`${id} is missing`, results.filter((result) => result.id !== id)],
        [`${id} is missing and another is there twice`, swap(of(id), other)],
        [`${id} has another name`, swap(of(id), { ...of(id), id: "another-name" })],
        [`${id} has no name`, swap(of(id), { ...of(id), id: undefined })],
        [`${id} has a name that is no text`, swap(of(id), { ...of(id), id: [id] })],
        [`${id} is there twice`, [...results, of(id)]],
      ];
    }),
    ["one more, of another name", [...results, { ...of(named[0]), id: "another-name" }]],
    ["another order", [...results].reverse()],
  ];
}

/**
 * A list of results as what is no list and reads like one: an object that holds the same
 * entries, in the same order, under keys. jq goes through the values of an object (`.[]`,
 * `all`) as it goes through the entries of a list, in the order they are written, so a
 * verdict that does not ask for a list takes each of these for the list. Each is
 * `[what, object]`. The keys are the entries' places, their names, and words that are neither.
 */
export function unlisted(results) {
  const keyed = (key) => Object.fromEntries(results.map((result, at) => [key(result, at), result]));
  return [
    ["an object keyed by place", keyed((_, at) => String(at))],
    ["an object keyed by name", keyed((result) => result.id)],
    ["an object keyed by other words", keyed((_, at) => `result-${String(at).padStart(2, "0")}`)],
  ];
}
