/**
 * What a job that is not the scheduled one asks of the qualified report it made (#1392):
 * `qualify.js --of-another-job`, and the function behind it. The reports here are made from
 * files that are made up (memory-benchmark-qualify-files.js) with every verdict given as
 * holding, so nothing in this file asks jq: what is tried is the question, and not the
 * verdicts. These tests run wherever `pnpm test` does, with or without jq.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import { JUDGED_ROWS, bytesOf, ofAnotherJob, qualify } from "../benchmarks/memory/qualify.js";
import { ALL_HOLD, JOB, MARKER, content, filesOf, gate, lockSha256 } from "./memory-benchmark-qualify-files.js";

const here = dirname(fileURLToPath(import.meta.url));
const program = join(here, "../benchmarks/memory/qualify.js");
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-qualify-question-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

describe("memory benchmark: the qualified report of a job that is not the scheduled one", () => {
  const PULL = { ...JOB, event: "pull_request", ref: "refs/pull/1/merge" };
  const made = (change = () => {}, job = PULL) => {
    const files = content(job);
    change(files);
    return qualify({ files: filesOf(files), gate, lockSha256, verdict: () => true });
  };
  const NOT_VALID = ["it is not a valid report with evidence"];

  it("is one that qualifies for nothing, says so by the job's row, and holds every other row", () => {
    const report = made();
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, job: false, counts: false, provider: false });
    expect(ofAnotherJob(report)).toEqual([]);
    // A row of a file the job's own steps judged that does not hold, each in turn.
    for (const row of JUDGED_ROWS.filter((judged) => judged !== "report"))
      expect([row, ofAnotherJob(made((files) => void (files[row] = undefined)))]).toEqual([
        row,
        ["a row does not hold of a file the job's own steps judged"],
      ]);
    expect(ofAnotherJob(made((files) => void (files.report.job = JOB)))).toEqual([
      "a row does not hold of a file the job's own steps judged",
    ]);
    // The scheduled job's own report is not one of another job, and some of it qualifies.
    expect(ofAnotherJob(made(() => {}, JOB))).toEqual([
      "a figure of it qualifies",
      "it does not say that it is not the scheduled job's",
    ]);
  });

  it("takes nothing that is not a valid report with evidence, and no row said another way", () => {
    for (const none of [undefined, null, "report", [], {}, [made()], content().report])
      expect(ofAnotherJob(none)).toEqual(NOT_VALID);
    // A row is `true` or `false` and nothing else: the report's schema says so, and a report
    // in which one is said another way is not a valid one.
    for (const [row, said] of [
      ["boundary", "true"],
      ["boundary", 1],
      ["job", null],
      ["job", 0],
      ["grading", undefined],
    ]) {
      const report = structuredClone(made());
      report.evidence.holds[row] = said;
      expect([row, said, ofAnotherJob(report)]).toEqual([row, said, NOT_VALID]);
    }
    // And one whose rows and reasons do not agree is not valid either: the job's row made to
    // hold with the reason still named.
    const disagrees = structuredClone(made());
    disagrees.evidence.holds.job = true;
    expect(ofAnotherJob(disagrees)).toEqual(NOT_VALID);
  });

  it("is asked by the job's step: a status and one line of the program's own", () => {
    const ask = (file) => {
      const ended = spawnSync(process.execPath, [program, "--of-another-job", file], { encoding: "utf8" });
      return [ended.status, ended.stdout, ended.stderr];
    };
    const file = (name, text) => {
      const path = join(scratch, name);
      writeFileSync(path, text);
      return path;
    };
    expect(ask(file("another.json", bytesOf(made())))).toEqual([
      0,
      "The report qualifies for nothing, and says that it is not the scheduled job's.\n",
      "",
    ]);
    const not = "The report is not what a job that is not the scheduled one has to get: ";
    expect(ask(file("scheduled.json", bytesOf(made(() => {}, JOB))))).toEqual([
      1,
      `${not}a figure of it qualifies; it does not say that it is not the scheduled job's.\n`,
      "",
    ]);
    expect(ask(file("no-install.json", bytesOf(made((files) => void (files.install = undefined)))))).toEqual([
      1,
      `${not}a row does not hold of a file the job's own steps judged.\n`,
      "",
    ]);
    // A file that is not there, is not JSON or is no report: nothing of it is printed.
    for (const path of [
      join(scratch, `${MARKER}-absent.json`),
      file(`${MARKER}-text.json`, `{"${MARKER}": `),
      file(`${MARKER}-other.json`, JSON.stringify({ [MARKER]: MARKER })),
    ])
      expect(ask(path)).toEqual([1, `${not}it is not a valid report with evidence.\n`, ""]);
  });
});
