/**
 * What a job that is not the scheduled one asks of the qualified report it made (#1392):
 * `qualify.js --of-another-job`, and the function behind it. The reports here are made from
 * files that are made up (memory-benchmark-qualify-files.js) with every verdict given as
 * holding, so nothing in this file asks jq: what is tried is the question, and not the
 * verdicts. These tests run wherever `pnpm test` does, with or without jq.
 */
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import { JUDGED_ROWS, bytesOf, ofAnotherJob, qualify } from "../benchmarks/memory/qualify.js";
import {
  ALL_HOLD,
  JOB,
  MARKER,
  NO_PROXY,
  PROXIES_HOLD,
  content,
  contentWithProxies,
  contentWithStandIns,
  filesOf,
  gate,
  lockSha256,
} from "./memory-benchmark-qualify-files.js";

const here = dirname(fileURLToPath(import.meta.url));
const program = join(here, "../benchmarks/memory/qualify.js");
const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-qualify-question-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

describe("memory benchmark: the qualified report of a job that is not the scheduled one", () => {
  const PULL = { ...JOB, event: "pull_request", ref: "refs/pull/1/merge" };
  const made = (change = () => {}, job = PULL, from = content) => {
    const files = from(job);
    change(files);
    return qualify({ files: filesOf(files), gate, lockSha256, verdict: () => true });
  };
  /**
   * The same of a job whose calls took two proxies, each of which counted what the runs handed
   * to it. They are stand-ins, as the proxies of every job but the scheduled one are.
   */
  const throughProxies = (change = () => {}, job = PULL) => made(change, job, contentWithStandIns);
  const COUNTS = "the counts of its proxies do not hold";
  const SPEND = "the spend of its proxies does not hold";
  const SPLIT = "the spend of its proxies does not hold run by run";
  const PROVIDERS_OWN = "it says that its proxies were the providers' own";
  const ASKED =
    "The report qualifies for nothing, says that it is not the scheduled job's, and does not say that its proxies were the providers' own.";
  const NOT_VALID = ["it is not a valid report with evidence"];

  it("is one that qualifies for nothing, says so by the job's row, and holds every other row", () => {
    const report = made();
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, job: false, ...NO_PROXY });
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

  it("holds the proxies' counts and spend too, the spend run by run as well, where the job's calls took a proxy", () => {
    const compared = { compared: true };
    const report = throughProxies();
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, job: false, ...PROXIES_HOLD, provider: false });
    expect(ofAnotherJob(report, compared)).toEqual([]);
    // Asked without it, the same report is one of another job as well: the rows are not asked.
    expect(ofAnotherJob(report)).toEqual([]);
    expect(ofAnotherJob(report, {})).toEqual([]);
    // A job with no proxy has no comparison, and is not what a job with one has to get.
    expect(made().evidence.holds).toMatchObject(NO_PROXY);
    expect(ofAnotherJob(made(), compared)).toEqual([COUNTS, SPEND, SPLIT]);
    // A proxy that counted a call more than the runs handed to it, one that measured a
    // millionth of a dollar more than the requests say, one that kept what the calls of two
    // runs cost under each other's marks, one that was not closed, and one whose file is not
    // there.
    const swapped = (files) => {
      const { marks } = files.proxies.anthropic;
      const [first, second] = Object.keys(marks);
      [marks[first], marks[second]] = [marks[second], marks[first]];
    };
    for (const [change, said] of [
      [(files) => void (files.proxies.anthropic.forwarded += 1), [COUNTS]],
      [(files) => void (files.proxies.anthropic.spentMicroUsd += 1), [SPEND, SPLIT]],
      [swapped, [SPLIT]],
      [(files) => void (files.proxies.openai.closed = false), [COUNTS, SPEND, SPLIT]],
      [(files) => void delete files.proxies.openai, [COUNTS, SPEND, SPLIT]],
    ]) {
      const differs = throughProxies(change);
      expect([String(change), ofAnotherJob(differs, compared)]).toEqual([String(change), said]);
      expect([String(change), ofAnotherJob(differs)]).toEqual([String(change), []]);
    }
    // It is one more thing asked, and takes the place of none.
    expect(
      ofAnotherJob(
        throughProxies((files) => void (files.install = undefined)),
        compared,
      ),
    ).toEqual(["a row does not hold of a file the job's own steps judged"]);
    expect(
      ofAnotherJob(
        made((files) => void (files.install = undefined)),
        compared,
      ),
    ).toEqual(["a row does not hold of a file the job's own steps judged", COUNTS, SPEND, SPLIT]);
    expect(
      ofAnotherJob(
        throughProxies(() => {}, JOB),
        compared,
      ),
    ).toEqual(["a figure of it qualifies", "it does not say that it is not the scheduled job's"]);
    // What is no valid report is none here either, and each row is `true` as that literal.
    expect(ofAnotherJob({}, compared)).toEqual(NOT_VALID);
    for (const row of ["counts", "spend", "split"])
      for (const said of ["true", 1, null, undefined]) {
        const another = structuredClone(report);
        another.evidence.holds[row] = said;
        expect([row, said, ofAnotherJob(another, compared)]).toEqual([row, said, NOT_VALID]);
      }
  });

  it("is not one that says its proxies were the providers' own", () => {
    // No job but the scheduled one starts a proxy with a key. So a report of another job in
    // which that row holds took something else for a provider's own proxy, and is not the
    // report the job has to get, whether the counts are asked or not.
    const own = made(() => {}, PULL, contentWithProxies);
    expect(own.evidence.holds).toEqual({ ...ALL_HOLD, job: false, ...PROXIES_HOLD });
    expect(own.qualifies).toEqual({ cost: false, leaks: false, grades: false });
    expect(ofAnotherJob(own)).toEqual([PROVIDERS_OWN]);
    expect(ofAnotherJob(own, { compared: true })).toEqual([PROVIDERS_OWN]);
    // One stand-in among them, and the row does not hold: that is the report to get.
    const one = made((files) => void (files.proxies.openai.standIn = true), PULL, contentWithProxies);
    expect(one.evidence.holds.provider).toBe(false);
    expect(ofAnotherJob(one, { compared: true })).toEqual([]);
    // It is one more thing asked, and is said after the others.
    expect(
      ofAnotherJob(
        made((files) => void (files.proxies.anthropic.forwarded += 1), PULL, contentWithProxies),
        { compared: true },
      ),
    ).toEqual([COUNTS, PROVIDERS_OWN]);
    expect(ofAnotherJob(made(() => {}, JOB, contentWithProxies))).toEqual([
      "a figure of it qualifies",
      "it does not say that it is not the scheduled job's",
      PROVIDERS_OWN,
    ]);
    // The row is `false` as that literal: said another way, the report is not a valid one.
    for (const said of ["false", 0, null, undefined]) {
      const another = structuredClone(throughProxies());
      another.evidence.holds.provider = said;
      expect([said, ofAnotherJob(another)]).toEqual([said, NOT_VALID]);
    }
  });

  it("is asked by the job's step: a status and one line of the program's own", () => {
    const ask = (file, ...more) => {
      const ended = spawnSync(process.execPath, [program, "--of-another-job", file, ...more], { encoding: "utf8" });
      return [ended.status, ended.stdout, ended.stderr];
    };
    const file = (name, text) => {
      const path = join(scratch, name);
      writeFileSync(path, text);
      return path;
    };
    expect(ask(file("another.json", bytesOf(made())))).toEqual([0, `${ASKED}\n`, ""]);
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

    // A job whose calls took a proxy asks for the counts and the spend as well, the spend run by run too.
    const through = file("through.json", bytesOf(throughProxies()));
    expect(ask(through, "--counts-compared")).toEqual([
      0,
      `${ASKED} The counts and the spend of its proxies hold, and the spend run by run.\n`,
      "",
    ]);
    expect(ask(through)).toEqual([0, `${ASKED}\n`, ""]);
    // And one whose proxies are said to be the providers' own is refused, asked either way.
    const own = file("own.json", bytesOf(made(() => {}, PULL, contentWithProxies)));
    expect(ask(own, "--counts-compared")).toEqual([1, `${not}${PROVIDERS_OWN}.\n`, ""]);
    expect(ask(own)).toEqual([1, `${not}${PROVIDERS_OWN}.\n`, ""]);
    expect(ask(join(scratch, "another.json"), "--counts-compared")).toEqual([
      1,
      `${not}${COUNTS}; ${SPEND}; ${SPLIT}.\n`,
      "",
    ]);
    expect(ask(join(scratch, "no-install.json"), "--counts-compared")).toEqual([
      1,
      `${not}a row does not hold of a file the job's own steps judged; ${COUNTS}; ${SPEND}; ${SPLIT}.\n`,
      "",
    ]);
    // It is an option of this question only: with another, or with none, nothing is asked and nothing made.
    const usage =
      "usage: qualify.js --evidence <dir> --out <file> | qualify.js --of-another-job <file> [--counts-compared] | qualify.js --again <artifact.zip>\n";
    const out = join(scratch, "not-made.json");
    for (const args of [
      ["--counts-compared"],
      ["--again", through, "--counts-compared"],
      ["--evidence", scratch, "--out", out, "--counts-compared"],
      ["--of-another-job", through, "--counts-compared=yes"],
    ]) {
      const ended = spawnSync(process.execPath, [program, ...args], { encoding: "utf8" });
      expect([args, ended.status, ended.stdout, ended.stderr]).toEqual([args, 2, "", usage]);
    }
    expect(existsSync(out)).toBe(false);
  });
});
