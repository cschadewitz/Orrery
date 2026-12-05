/**
 * The qualified report of a job of the memory benchmark (#1392, step 5: "The job's evidence"
 * in docs/performance/memory-benchmark/CREDENTIALS.md): what qualify.js makes of a set of
 * files, and what a report with evidence has to say (report.js).
 *
 * The files here are made up. Those of the job's own file, the install and the report are the
 * least their rows ask for. Those the committed files of `jq` judge are the reports written out
 * as data that the verdicts' own tests are tried on (fixtures/memory-benchmark), with a job
 * named in each. The verdicts on them are made by `jq`, as the job makes them, so these tests
 * are skipped where there is no jq and fail without it where the verdicts are verified
 * (memory-benchmark-verdicts.js). Every test in this file asks jq: this is one of the files of
 * the lane that verifies the verdicts, where a control requires that all of them are skipped
 * without it. What needs no jq is in memory-benchmark-qualify-question.test.js.
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import {
  AGAIN_PROBLEMS,
  ARTIFACT,
  NoReport,
  bytesOf,
  jqVerdict,
  madeAgain,
  qualify,
  readEvidence,
  render,
  scheduled,
} from "../benchmarks/memory/qualify.js";
import { markOf } from "../benchmarks/memory/mark.js";
import { EVIDENCE_FILES, PROXY_FILES, stamp, totalsOf, validateReport } from "../benchmarks/memory/report.js";
import {
  ALL_HOLD,
  A_CALL,
  JOB,
  MARKER,
  NO_PROXY,
  PROXIES_HOLD,
  PROXY_REASONS,
  content,
  contentWithProxies,
  contentWithStandIns,
  costReasons,
  filesOf,
  gate,
  keyOf,
  lockSha256,
  markAt,
  proxyState,
  requestThatCost,
  runWith,
  withRequests,
} from "./memory-benchmark-qualify-files.js";
import { hasJq, unlisted, whereVerified } from "./memory-benchmark-verdicts.js";
import { zipOf } from "./memory-benchmark-zip.js";

const here = dirname(fileURLToPath(import.meta.url));
const program = join(here, "../benchmarks/memory/qualify.js");
const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-qualify-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

/** The qualified report of every row holding, after `change` has been made to the content. */
const qualified = (change = () => {}, job = JOB) => {
  const made = content(job);
  change(made);
  return qualify({ files: filesOf(made), gate, lockSha256 });
};

const USAGE =
  "usage: qualify.js --evidence <dir> --out <file> | qualify.js --of-another-job <file> [--counts-compared] | qualify.js --again <artifact.zip>\n";

/** The qualified report of files that hold no proxy's state, where every other row holds. */
const BEST = { cost: costReasons(NO_PROXY), leaks: [], grades: [] };
/** What a report is told that says its counts were compared and does not show what from. */
const COUNTS_SHOWN =
  "report.evidence.holds.counts: the row holds only among files of one job, where a run has an agent, every run says what it handed to the proxy of each provider it has an agent of, and that proxy's file is there";
/** What a report is told that says its proxies' spend was compared and does not show what from. */
const SPEND_SHOWN =
  "report.evidence.holds.spend: the row holds only among files of one job, where a run has an agent, every request that was started in a run with an agent says what it cost, and the file of the proxy of each provider a run has an agent of is there";
/** What a report is told that says its proxies' spend was compared run by run and does not show what from. */
const SPLIT_SHOWN =
  "report.evidence.holds.split: the row holds only among files of one job, where a run has an agent, every request that was started in a run with an agent says what it cost, no two requests make the same mark, and the file of the proxy of each provider a run has an agent of is there";
/** What a report is told that says its proxies were the providers' own and does not show what from. */
const PROVIDER_SHOWN =
  "report.evidence.holds.provider: the row holds only among files of one job, where a run has an agent and the file of the proxy of each provider it has an agent of is there";
/** The reasons of a report one of whose boundary rows did not hold. */
const KEPT = {
  cost: ["no-boundary-check", ...costReasons(NO_PROXY)],
  leaks: ["no-boundary-check"],
  grades: ["no-boundary-check"],
};

whereVerified();

describe.skipIf(!hasJq)("memory benchmark: the qualified report", () => {
  it("takes no-boundary-check off where every row holds, and says what it rests on", () => {
    const made = content();
    const files = filesOf(made);
    const report = qualify({ files, gate, lockSha256 });
    expect(validateReport(report)).toEqual([]);
    expect(report.evidence.job).toEqual(JOB);
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, ...NO_PROXY });
    for (const name of Object.values(EVIDENCE_FILES))
      expect(report.evidence.files[name]).toBe(`sha256:${createHash("sha256").update(files[name]).digest("hex")}`);
    // These files hold no proxy's state, so there are no counts to compare and no proxy that
    // says what it was: the cost does not qualify.
    for (const name of Object.values(PROXY_FILES)) expect(report.evidence.files[name]).toBeNull();
    expect(report.diagnostic).toEqual(BEST);
    expect(report.qualifies).toEqual({ cost: false, leaks: true, grades: true });
    // Everything else of the report is the harness's, as it wrote it.
    const { evidence: _evidence, qualifies: _qualifies, diagnostic: _diagnostic, ...rest } = report;
    const { evidence: _none, qualifies: _own, diagnostic: _named, ...written } = made.report;
    expect(rest).toEqual(written);
    // The same files give the same bytes.
    expect(bytesOf(qualify({ files: filesOf(content()), gate, lockSha256 }))).toBe(bytesOf(report));
    expect(bytesOf(report).endsWith("}\n")).toBe(true);
  });

  it("keeps a report of any other job from qualifying, by the job alone", () => {
    // Every other row holds: the files are of one job, and each is as its row asks.
    const fenced = {
      cost: [...costReasons(NO_PROXY), "not-the-scheduled-job"],
      leaks: ["not-the-scheduled-job"],
      grades: ["not-the-scheduled-job"],
    };
    const others = {
      "a pull request": { event: "pull_request" },
      "a push": { event: "push" },
      "another workflow": {
        workflow: "someone/Some.Repo/.github/workflows/memory-benchmark-agents.yml@refs/heads/main",
      },
      "the workflow of another branch": {
        workflow: "someone/Some.Repo/.github/workflows/memory-benchmark.yml@refs/heads/topic",
      },
      "another branch": { ref: "refs/heads/topic" },
      "a pull request's merge": { ref: "refs/pull/7/merge", event: "pull_request" },
      "another repository's workflow": {
        workflow: "other/Some.Repo/.github/workflows/memory-benchmark.yml@refs/heads/main",
      },
    };
    for (const [what, change] of Object.entries(others)) {
      const job = { ...JOB, ...change };
      expect(scheduled(job), what).toBe(false);
      const report = qualified(() => {}, job);
      expect(report.evidence.holds, what).toEqual({ ...ALL_HOLD, job: false, ...NO_PROXY });
      expect(report.diagnostic, what).toEqual(fenced);
      expect(report.qualifies, what).toEqual({ cost: false, leaks: false, grades: false });
      expect(validateReport(report), what).toEqual([]);
    }
    for (const event of ["schedule", "workflow_dispatch"]) expect(scheduled({ ...JOB, event })).toBe(true);
  });

  it("counts a file that is missing, unreadable or of another job for nothing", () => {
    const another = { ...JOB, runAttempt: "2" };
    for (const row of ["boundary", "outside", "install"]) {
      const cases = {
        "not there": (made) => void (made[row] = undefined),
        "not JSON": (made) => void (made[row] = "{"),
        "not an object": (made) => void (made[row] = [made[row]]),
        "of another attempt": (made) => void (made[row].job = another),
        "of no job": (made) => void (made[row].job = null),
        "without a job": (made) => void delete made[row].job,
      };
      for (const [what, change] of Object.entries(cases)) {
        const report = qualified(change);
        expect(report.evidence.holds, `${row} ${what}`).toEqual({
          ...ALL_HOLD,
          [row]: false,
          ...NO_PROXY,
        });
        expect(report.diagnostic, `${row} ${what}`).toEqual(KEPT);
        expect(validateReport(report), `${row} ${what}`).toEqual([]);
      }
      expect(qualified((made) => void (made[row] = undefined)).evidence.files[EVIDENCE_FILES[row]]).toBeNull();
    }
    // The grading check's file keeps the grades only, and by a reason of its own.
    for (const change of [(made) => void (made.grading = undefined), (made) => void (made.grading.job = another)]) {
      const report = qualified(change);
      expect(report.evidence.holds).toEqual({ ...ALL_HOLD, grading: false, ...NO_PROXY });
      expect(report.diagnostic).toEqual({ ...BEST, grades: ["no-grading-check"] });
      expect(validateReport(report)).toEqual([]);
    }
    // A report of another job is still the report: it is qualified for nothing more.
    const report = qualified((made) => void (made.report.job = another));
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, report: false, ...NO_PROXY });
    expect(report.diagnostic).toEqual(KEPT);
    expect(report.job).toEqual(another);
    expect(report.evidence.job).toEqual(JOB);
  });

  it("holds no row where job.json names no job", () => {
    const none = { job: false, boundary: false, grading: false, outside: false, install: false, report: false };
    const cases = [
      (made) => void (made.job = undefined),
      (made) => void (made.job = "not json"),
      (made) => void (made.job = { ...JOB, sha: "985cbf4" }),
      (made) => void (made.job = { ...JOB, host: "somewhere" }),
    ];
    for (const change of cases) {
      const report = qualified(change);
      expect(report.evidence.job).toBeNull();
      expect(report.evidence.holds).toEqual({ ...none, ...NO_PROXY });
      expect(report.diagnostic).toEqual({
        cost: ["no-boundary-check", ...costReasons(NO_PROXY), "not-the-scheduled-job"],
        leaks: ["no-boundary-check", "not-the-scheduled-job"],
        grades: ["no-boundary-check", "no-grading-check", "not-the-scheduled-job"],
      });
      expect(validateReport(report)).toEqual([]);
    }
  });

  it("makes each verdict again from the file's rows, and takes no file's word for it", () => {
    const fails = (row, change) => {
      const report = qualified((made) => change(made[row]));
      expect(validateReport(report)).toEqual([]);
      return report.evidence.holds[row] === false;
    };
    // The boundary check: a file that says it holds, with a check that did not, or without one.
    expect(fails("boundary", (file) => void (file.results[9].ok = false))).toBe(true);
    expect(fails("boundary", (file) => void file.results.pop())).toBe(true);
    expect(fails("boundary", (file) => void (file.results = []))).toBe(true);
    expect(fails("boundary", (file) => void Object.assign(file, { results: [], ok: true }))).toBe(true);
    expect(fails("boundary", (file) => void (file.status = "open"))).toBe(true);
    expect(fails("boundary", (file) => void (file.results = "all of them"))).toBe(true);
    expect(fails("boundary", (file) => void (file.results[9].id = file.results[10].id))).toBe(true);
    // The grading acceptance check: a result that is open or incomplete, one that says `ok`
    // and not what came of it, one that is missing, and a check that was not one that held.
    expect(fails("grading", (file) => void (file.results[7].result = "open"))).toBe(true);
    expect(fails("grading", (file) => void (file.results[7].result = "incomplete"))).toBe(true);
    expect(fails("grading", (file) => void Object.assign(file.results[7], { result: undefined, ok: true }))).toBe(true);
    expect(fails("grading", (file) => void file.results.splice(6, 1))).toBe(true);
    expect(fails("grading", (file) => void (file.status = "incomplete"))).toBe(true);
    expect(fails("grading", (file) => void (file.schemaVersion = 1))).toBe(true);
    // The benchmark's own command.
    expect(fails("outside", (file) => void (file.command.status = 1))).toBe(true);
    expect(fails("outside", (file) => void (file.command = null))).toBe(true);
    expect(fails("outside", (file) => void (file.closed[3].ok = false))).toBe(true);
    expect(fails("outside", (file) => void file.closed.pop())).toBe(true);
    expect(fails("outside", (file) => void (file.status = "open"))).toBe(true);
    expect(fails("outside", (file) => void (file.error = "the sandbox could not be removed"))).toBe(true);
    // In each, the rows as an object that holds the same ones under keys are no list of rows.
    for (const [row, list] of [
      ["boundary", "results"],
      ["grading", "results"],
      ["outside", "closed"],
    ])
      for (const [what, object] of unlisted(content()[row][list]))
        expect([row, what, fails(row, (file) => void (file[list] = object))]).toEqual([row, what, true]);
    // The install: from the lock, and from this checkout's.
    expect(fails("install", (file) => void (file.lock.sha256 = "0".repeat(64)))).toBe(true);
    expect(fails("install", (file) => void (file.locked = false))).toBe(true);
    expect(fails("install", (file) => void delete file.lock)).toBe(true);
    expect(fails("install", (file) => void (file.schemaVersion = 2))).toBe(true);
    // The report: under the gate in force, and with no reason of its own but the one.
    expect(fails("report", (file) => void (file.gate.digest = `sha256:${"0".repeat(64)}`))).toBe(true);
    expect(fails("report", (file) => void (file.gate.revision += 1))).toBe(true);
    const sameAccount = qualified(
      (made) => void Object.assign(made.report, stamp(["same-account", "no-boundary-check"])),
    );
    expect(sameAccount.evidence.holds.report).toBe(false);
    expect(sameAccount.diagnostic).toEqual({
      cost: ["same-account", "no-boundary-check", ...costReasons(NO_PROXY)],
      leaks: ["same-account", "no-boundary-check"],
      grades: ["same-account", "no-boundary-check"],
    });
    const commits = qualified(
      (made) => void Object.assign(made.report, stamp(["no-boundary-check", "commits-inside"])),
    );
    expect(commits.evidence.holds.report).toBe(false);
    expect(commits.diagnostic.leaks).toEqual(["no-boundary-check", "commits-inside"]);
    // Nothing above was a fault of the row beside it.
    expect(qualified().evidence.holds).toEqual({ ...ALL_HOLD, ...NO_PROXY });
  });

  it("takes a verdict that was not made for neither a yes nor a no", () => {
    // Files of jq that are made up, each asked in place of the boundary check's verdict.
    const asked = (name, program, value = { any: "value" }) => {
      const file = join(scratch, `${name}.jq`);
      writeFileSync(file, program);
      try {
        return jqVerdict("boundary", value, { boundary: file });
      } catch (error) {
        return [error.message, error.code];
      }
    };
    expect(asked("yes", "true")).toBe(true);
    // No: `false`, `null`, no word at all, and a value the verdict cannot judge.
    expect(asked("false", "false")).toBe(false);
    expect(asked("null", "null")).toBe(false);
    expect(asked("empty", "empty")).toBe(false);
    expect(asked("error", '.any | error("it cannot be judged")')).toBe(false);
    // Neither: a file that is no program of jq, a file that is not there, and an end that
    // jq's manual does not name. Nothing of the file or of what jq wrote is in what is thrown.
    const NONE = ["jq made no verdict of boundary", "FAILED"];
    expect(asked("no-program", `this is no program of jq ${MARKER}`)).toEqual(NONE);
    expect(asked("ends-7", `"${MARKER}" | halt_error(7)`)).toEqual(NONE);
    let absent;
    try {
      absent = jqVerdict("boundary", {}, { boundary: join(scratch, `${MARKER}-absent.jq`) });
    } catch (error) {
      absent = [error.message, error.code];
    }
    expect(absent).toEqual(NONE);
    // A jq that ends before it has taken the value. A value larger than a pipe holds cannot be
    // written to a jq that has ended, so the writing fails (EPIPE) every time and not only where
    // jq is the quicker of the two. That jq did run, and what it made is no verdict.
    const large = { any: "x".repeat(1024 * 1024) };
    expect(asked("yes-large", "true", large)).toBe(true);
    expect(asked("false-large", "false", large)).toBe(false);
    expect(asked("no-program-large", `this is no program of jq ${MARKER}`, large)).toEqual(NONE);
    // Whatever it ended with: a made-up `jq` that takes nothing and ends with a yes's status,
    // or a no's, has judged nothing.
    const made = join(scratch, "made-up-jq");
    mkdirSync(made);
    const path = process.env.PATH;
    try {
      process.env.PATH = made;
      for (const status of [0, 1, 4, 5]) {
        writeFileSync(join(made, "jq"), `#!/bin/sh\nexit ${status}\n`, { mode: 0o755 });
        expect([status, asked("made-up", "true", large)]).toEqual([status, NONE]);
      }
    } finally {
      process.env.PATH = path;
    }
    // And a verdict that was not made is no row of a report: it stops the report being made.
    const stopped = () => {
      throw Object.assign(new Error("jq made no verdict of boundary"), { code: "FAILED" });
    };
    expect(() => qualify({ files: filesOf(content()), gate, lockSha256, verdict: stopped })).toThrow(
      "jq made no verdict of boundary",
    );
  });

  it("makes no report where there is none to qualify", () => {
    expect(() => qualified((made) => void (made.report = undefined))).toThrow(
      "report.json is not there, or is not JSON",
    );
    expect(() => qualified((made) => void (made.report = "{"))).toThrow("report.json is not there, or is not JSON");
    // Of a report that is not valid it says how many things are wrong, and not what they are.
    expect(() => qualified((made) => void (made.report.schemaVersion = 6))).toThrow(
      "report.json is not a valid report (1 wrong with it)",
    );
    // The harness's report names `no-boundary-check`: one that does not is not the harness's.
    const unnamed = (made) => void Object.assign(made.report, stamp([]));
    expect(validateReport({ ...content().report, ...stamp([]) })).toEqual([
      "report.diagnostic: a report without evidence names no-boundary-check",
    ]);
    expect(() => qualified(unnamed)).toThrow("report.json is not a valid report (1 wrong with it)");
    const once = qualified();
    expect(() => qualified((made) => void (made.report = once))).toThrow("report.json is a qualified report already");
    // Each is this program's own sentence, and holds nothing of the file: not a field's name.
    const named = (change) => {
      try {
        qualified(change);
      } catch (error) {
        return [error instanceof NoReport, error.message];
      }
      return ["a report was made"];
    };
    expect(named((made) => void (made.report[MARKER] = MARKER))).toEqual([
      true,
      "report.json is not a valid report (1 wrong with it)",
    ]);
    expect(named((made) => void (made.report = `{"${MARKER}": `))).toEqual([
      true,
      "report.json is not there, or is not JSON",
    ]);
  });

  it("holds a report with evidence to what its rows say", () => {
    const changed = (change) => {
      const report = structuredClone(qualified());
      change(report);
      return validateReport(report);
    };
    expect(changed(() => {})).toEqual([]);
    // A reason of qualify.js's is named exactly when its row did not hold.
    expect(changed((report) => void Object.assign(report, stamp([])))).toEqual([
      "report.diagnostic: no-count-comparison is named exactly when the row of counts did not hold",
      "report.diagnostic: no-cost-comparison is named exactly when the row of spend did not hold",
      "report.diagnostic: no-cost-by-run is named exactly when the row of split did not hold",
      "report.diagnostic: no-provider-proxy is named exactly when the row of provider did not hold",
    ]);
    expect(changed((report) => void Object.assign(report, stamp(["no-count-comparison"])))).toEqual([
      "report.diagnostic: no-cost-comparison is named exactly when the row of spend did not hold",
      "report.diagnostic: no-cost-by-run is named exactly when the row of split did not hold",
      "report.diagnostic: no-provider-proxy is named exactly when the row of provider did not hold",
    ]);
    expect(changed((report) => void (report.evidence.holds.grading = false))).toEqual([
      "report.diagnostic: no-grading-check is named exactly when the row of grading did not hold",
    ]);
    expect(
      changed((report) => void Object.assign(report, stamp([...costReasons(NO_PROXY), "not-the-scheduled-job"]))),
    ).toEqual(["report.diagnostic: not-the-scheduled-job is named exactly when the row of job did not hold"]);
    // The row of the proxies' provider does not hold of files that hold no proxy's state. Said
    // to hold, it is a problem with the reason still named and with it taken off.
    expect(changed((report) => void (report.evidence.holds.provider = true))).toEqual([
      PROVIDER_SHOWN,
      "report.diagnostic: no-provider-proxy is named exactly when the row of provider did not hold",
    ]);
    const claims = (report) => {
      report.evidence.holds.provider = true;
      Object.assign(report, stamp(["no-count-comparison", "no-cost-comparison", "no-cost-by-run"]));
    };
    expect(changed(claims)).toEqual([PROVIDER_SHOWN]);
    // Nor does the row of the proxies' spend, said either way.
    expect(changed((report) => void (report.evidence.holds.spend = true))).toEqual([
      SPEND_SHOWN,
      "report.diagnostic: no-cost-comparison is named exactly when the row of spend did not hold",
    ]);
    expect(
      changed((report) => {
        report.evidence.holds.spend = true;
        Object.assign(report, stamp(["no-count-comparison", "no-cost-by-run", "no-provider-proxy"]));
      }),
    ).toEqual([SPEND_SHOWN]);
    // Nor does the row of the split, said either way.
    expect(changed((report) => void (report.evidence.holds.split = true))).toEqual([
      SPLIT_SHOWN,
      "report.diagnostic: no-cost-by-run is named exactly when the row of split did not hold",
    ]);
    expect(
      changed((report) => {
        report.evidence.holds.split = true;
        Object.assign(report, stamp(["no-count-comparison", "no-cost-comparison", "no-provider-proxy"]));
      }),
    ).toEqual([SPLIT_SHOWN]);
    // The row of the counts does not hold of files that hold no proxy's state, said either way.
    expect(changed((report) => void (report.evidence.holds.counts = true))).toEqual([
      COUNTS_SHOWN,
      "report.diagnostic: no-count-comparison is named exactly when the row of counts did not hold",
    ]);
    // `no-boundary-check` is named exactly when one of its rows did not.
    for (const row of ["boundary", "outside", "install", "report"])
      expect(changed((report) => void (report.evidence.holds[row] = false))).toEqual([
        "report.diagnostic: no-boundary-check is named exactly when one of the rows of boundary, outside, install, report did not hold",
      ]);
    expect(
      changed((report) => void Object.assign(report, stamp(["no-boundary-check", ...costReasons(NO_PROXY)]))),
    ).toEqual([
      "report.diagnostic: no-boundary-check is named exactly when one of the rows of boundary, outside, install, report did not hold",
    ]);
    // A row holds only of a file that is there, among files of one job.
    expect(changed((report) => void (report.evidence.files["boundary.json"] = null))).toEqual([
      "report.evidence.holds.boundary: a row holds only of a file that is there, among files of one job",
    ]);
    expect(changed((report) => void (report.evidence.job = null))).toHaveLength(6);
    expect(changed((report) => void (report.evidence.files["grading.json"] = "sha256:abc"))).toEqual([
      "report.evidence.files: the digest of grading.json is not a SHA-256 digest",
    ]);
    expect(changed((report) => void (report.evidence.job = { ...JOB, runId: "07" }))).toEqual([
      "report.evidence.job: the job's runId is not one",
    ]);
    expect(changed((report) => void (report.evidence.holds.proxies = true))).toEqual([
      "report.evidence.holds.proxies is not in the schema",
    ]);
    expect(changed((report) => void delete report.evidence)).toEqual(["report.evidence is missing"]);
  });
});

describe.skipIf(!hasJq)("memory benchmark: the proxies' counts in a qualified report", () => {
  /** Every row holding, the proxies' among them. */
  const WITH_COUNTS = { ...ALL_HOLD, ...PROXIES_HOLD };
  /** The qualified report of the files in which every row holds, after `change`. It is a valid report. */
  const compared = (change = () => {}, job = JOB) => {
    const made = contentWithProxies(job);
    change(made);
    const report = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(validateReport(report)).toEqual([]);
    return report;
  };
  /**
   * Whether the row of the counts holds after `change`, with every row of a file as it was and
   * each of the cost's four reasons named exactly where its row does not hold. The proxies'
   * other rows are their own tests' to say (below): a change that takes a proxy's file away
   * takes all four rows.
   */
  const counted = (change) => {
    const report = compared(change);
    expect({ ...report.evidence.holds, ...PROXIES_HOLD }).toEqual(WITH_COUNTS);
    expect(report.diagnostic.cost).toEqual(costReasons(report.evidence.holds));
    return report.evidence.holds.counts;
  };
  const fails = (change) => counted(change) === false;

  it("holds where each proxy counted exactly the calls the runs handed to it", () => {
    const made = contentWithProxies();
    const report = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(validateReport(report)).toEqual([]);
    expect(report.evidence.holds).toEqual(WITH_COUNTS);
    // Each proxy says it was its provider's own as well, and measured what the requests say,
    // in all and request by request: nothing is named against the cost, and it qualifies.
    expect(report.diagnostic).toEqual({ cost: [], leaks: [], grades: [] });
    expect(report.qualifies).toEqual({ cost: true, leaks: true, grades: true });
    // The counts hold of stand-ins the same.
    const standIns = qualify({ files: filesOf(contentWithStandIns()), gate, lockSha256 });
    expect(validateReport(standIns)).toEqual([]);
    expect(standIns.evidence.holds).toEqual({ ...WITH_COUNTS, provider: false });
    expect(standIns.diagnostic).toEqual({ cost: ["no-provider-proxy"], leaks: [], grades: [] });
    expect(standIns.qualifies).toEqual({ cost: false, leaks: true, grades: true });
    for (const name of Object.values(PROXY_FILES))
      expect(report.evidence.files[name]).toBe(
        `sha256:${createHash("sha256").update(filesOf(made)[name]).digest("hex")}`,
      );
    expect(render(report)).toContain(
      "  holds          the proxies' counts (proxy-anthropic.json, proxy-openai.json)\n",
    );
    // A call the proxy refused is a call it counted, and the backend got its answer whole.
    expect(counted((made) => void Object.assign(made.proxies.openai, { forwarded: 1, refused: { unpriced: 2 } }))).toBe(
      true,
    );
    // The counts are counts whatever the proxy was: a stand-in's are compared the same way.
    expect(counted((made) => void (made.proxies.openai.standIn = true))).toBe(true);
    // A provider no run has an agent of needs no proxy, and a proxy nobody called, which
    // counted nothing, changes nothing.
    const one = (openai) => (made) => {
      made.report.runs = [runWith({ anthropic: 7 })];
      made.proxies.openai = openai;
    };
    expect(counted(one(undefined))).toBe(true);
    expect(counted(one(proxyState("openai", 0)))).toBe(true);
    // But every proxy whose file is there is judged: one that counted a call no run made, was
    // not closed, or whose file cannot be read, is a comparison that does not hold.
    expect(fails(one(proxyState("openai", 1)))).toBe(true);
    expect(fails(one({ ...proxyState("openai", 0), refused: { unpriced: 1 } }))).toBe(true);
    expect(fails(one({ ...proxyState("openai", 0), closed: false }))).toBe(true);
    expect(fails(one("{"))).toBe(true);
  });

  it("is fenced by the job where the counts hold as where they do not", () => {
    // Every row holds but the job's: the files are of one job, a pull request's.
    const report = compared(() => {}, { ...JOB, event: "pull_request" });
    expect(report.evidence.holds).toEqual({ ...WITH_COUNTS, job: false });
    const fence = ["not-the-scheduled-job"];
    expect(report.diagnostic).toEqual({ cost: fence, leaks: fence, grades: fence });
    expect(report.qualifies).toEqual({ cost: false, leaks: false, grades: false });
  });

  it("does not hold where a proxy's state is missing, another's, or not its last", () => {
    expect(fails((made) => void (made.proxies.openai = undefined))).toBe(true);
    expect(fails((made) => void (made.proxies = undefined))).toBe(true);
    for (const written of ["{", "null", "[]", '"closed"', "7"])
      expect([written, fails((made) => void (made.proxies.openai = written))]).toEqual([written, true]);
    expect(fails((made) => void (made.proxies.openai = [made.proxies.openai]))).toBe(true);
    // Of another job, of no job, of another provider.
    expect(fails((made) => void (made.proxies.anthropic.job = { ...JOB, runAttempt: "2" }))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.job = null))).toBe(true);
    expect(fails((made) => void delete made.proxies.anthropic.job)).toBe(true);
    expect(fails((made) => void (made.proxies.openai = proxyState("anthropic", 3)))).toBe(true);
    expect(fails((made) => void delete made.proxies.openai.provider)).toBe(true);
    // Not its last state, with a call waiting or in flight, or stopped because a cost was not
    // known. Each is asked as the literal the proxy writes: said another way, or not said, it
    // is not that.
    for (const [field, values] of Object.entries({
      closed: [false, "true", 1, null],
      waiting: [1, "0", null, false],
      reservedMicroUsd: [400, "0", null, false],
      stopped: ["an answer broke off", false, 0, ""],
    }))
      for (const value of [...values, undefined])
        expect([
          field,
          value,
          fails((made) => {
            if (value === undefined) delete made.proxies.anthropic[field];
            else made.proxies.anthropic[field] = value;
          }),
        ]).toEqual([field, value, true]);
    // Counts that are not counts.
    for (const forwarded of ["7", 7.5, -7, null, undefined, 2 ** 53])
      expect([forwarded, fails((made) => void (made.proxies.anthropic.forwarded = forwarded))]).toEqual([
        forwarded,
        true,
      ]);
    for (const refused of [null, undefined, [], 0, { unpriced: -1 }, { unpriced: "0" }, { unpriced: 0.5 }])
      expect([refused, fails((made) => void (made.proxies.anthropic.refused = refused))]).toEqual([refused, true]);
    // What is not a count is not made up for by what is: the sum alone would be the runs' seven.
    expect(fails((made) => void Object.assign(made.proxies.anthropic, { forwarded: -1, refused: { x: 8 } }))).toBe(
      true,
    );
    // Two that are not counts do not make up for each other.
    expect(fails((made) => void Object.assign(made.proxies.anthropic, { forwarded: 8, refused: { x: -1 } }))).toBe(
      true,
    );
  });

  it("does not hold where the counts are not the same", () => {
    // A call the proxy counted that no run of the report made, and one a run made that it did not count.
    expect(fails((made) => void (made.proxies.anthropic.forwarded = 8))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.refused = { unpriced: 1 }))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.forwarded = 6))).toBe(true);
    expect(fails((made) => void (made.report.runs[1].calls.anthropic = { sent: 3, started: 3, complete: 3 }))).toBe(
      true,
    );
    // A run of the job that is not in the report.
    expect(fails((made) => void made.report.runs.pop())).toBe(true);
    // A call that got no answer, and an answer that broke off, whatever the proxy counted.
    for (const calls of [
      { sent: 3, started: 2, complete: 2 },
      { sent: 3, started: 3, complete: 2 },
      { sent: 3, started: 2, complete: 3 },
    ])
      for (const forwarded of [2, 3])
        expect([
          calls,
          forwarded,
          fails((made) => {
            made.report.runs[0].calls.openai = calls;
            made.proxies.openai.forwarded = forwarded;
          }),
        ]).toEqual([calls, forwarded, true]);
    // Two runs do not make up for each other: one's call without an answer beside the other's
    // answer without a call, where each of the three sums is the seven the proxy counted.
    for (const [first, second] of [
      [
        { sent: 5, started: 4, complete: 4 },
        { sent: 2, started: 3, complete: 3 },
      ],
      [
        { sent: 5, started: 5, complete: 4 },
        { sent: 2, started: 2, complete: 3 },
      ],
      [
        { sent: 4, started: 5, complete: 5 },
        { sent: 3, started: 2, complete: 2 },
      ],
      [
        { sent: 5, started: 6, complete: 4 },
        { sent: 2, started: 1, complete: 3 },
      ],
    ]) {
      const sum = (count) => first[count] + second[count];
      expect(["sent", "started", "complete"].map(sum)).toEqual([7, 7, 7]);
      expect([
        first,
        second,
        fails((made) => {
          made.report.runs[0].calls.anthropic = first;
          made.report.runs[1].calls.anthropic = second;
        }),
      ]).toEqual([first, second, true]);
      // Nor does one run that is whole make another whole: each alone is enough.
      expect([first, fails((made) => void (made.report.runs[0].calls.anthropic = first))]).toEqual([first, true]);
    }
    // The largest whole number that is exact is still compared. Sums past it are not: two of
    // them that look the same may not be.
    const most = Number.MAX_SAFE_INTEGER;
    const huge = (runs, state) => (made) => {
      made.report.runs = runs.map((sent, seed) => runWith({ anthropic: sent }, seed));
      made.proxies = { anthropic: { ...proxyState("anthropic", 0), ...state } };
    };
    expect(counted(huge([most], { forwarded: most }))).toBe(true);
    expect(fails(huge([most, most], { forwarded: most, refused: { unpriced: most } }))).toBe(true);
    expect(fails(huge([most, most], { forwarded: 2 * most }))).toBe(true);
    // The two proxies' counts are not pooled.
    expect(
      fails((made) => {
        made.proxies.anthropic.forwarded = 6;
        made.proxies.openai.forwarded = 4;
      }),
    ).toBe(true);
  });

  it("does not hold for a run that was not answered through a proxy, or for no run", () => {
    // What the stand-in model answers: an agent of a provider, and nothing handed to its proxy.
    expect(fails((made) => void (made.report.runs[1].calls = {}))).toBe(true);
    expect(
      fails((made) => {
        made.report.runs = [{ ...runWith({ anthropic: 7 }), calls: {} }];
        made.proxies = { anthropic: proxyState("anthropic", 0) };
      }),
    ).toBe(true);
    // An agent of a provider no proxy can be started for.
    expect(
      fails((made) => {
        const run = runWith({ anthropic: 2, local: 0 }, 1);
        made.report.runs[1] = run;
      }),
    ).toBe(true);
    // No run, or none with an agent: there is nothing the proxies' counts would be the counts
    // of, even where the proxies counted nothing.
    for (const runs of [[], [runWith({})]])
      expect(
        fails((made) => {
          made.report.runs = runs;
          made.proxies = { anthropic: proxyState("anthropic", 0), openai: proxyState("openai", 0) };
        }),
      ).toBe(true);
    // The report the counts are held against has to be this job's.
    const other = compared((made) => void (made.report.job = { ...JOB, runAttempt: "2" }));
    expect(other.evidence.holds).toMatchObject({ report: false, ...NO_PROXY });
    // And the files have to be of a job at all.
    const ofNone = compared((made) => void (made.job = undefined));
    expect(ofNone.evidence.holds.counts).toBe(false);
  });

  it("holds a report to showing what each of the proxies' rows was judged from", () => {
    const changed = (change) => {
      const report = structuredClone(compared());
      change(report);
      return validateReport(report);
    };
    // All four rows are judged from the proxies' files, the counts from the runs' calls as
    // well, and the spend and the split from the requests' costs as well.
    const BOTH = [COUNTS_SHOWN, SPEND_SHOWN, SPLIT_SHOWN, PROVIDER_SHOWN];
    expect(changed(() => {})).toEqual([]);
    expect(changed((report) => void (report.evidence.files["proxy-openai.json"] = null))).toEqual(BOTH);
    expect(changed((report) => void (report.runs[0].calls = { anthropic: report.runs[0].calls.anthropic }))).toEqual([
      COUNTS_SHOWN,
    ]);
    expect(changed((report) => void (report.runs = []))).toEqual(BOTH);
    expect(changed((report) => void (report.runs = [runWith({})]))).toEqual(BOTH);
    expect(changed((report) => void (report.evidence.job = null))).toEqual(expect.arrayContaining(BOTH));
    // A request that was started and does not say what it cost is the spend's and the split's to miss.
    expect(
      changed((report) => {
        report.runs[1].requests[0].costMicroUsd = null;
        report.runs[1].totals = totalsOf(report.runs[1].requests);
      }),
    ).toEqual([SPEND_SHOWN, SPLIT_SHOWN]);
    // And two requests that make the same mark are the split's alone: a request of each of two
    // runs of one key, or two requests of one run that have one id.
    expect(changed((report) => void (report.runs[1].key = keyOf(0)))).toEqual([SPLIT_SHOWN]);
    expect(changed((report) => void (report.runs[0].requests[1].id = "r0"))).toEqual([SPLIT_SHOWN]);
    // Each row is held to it by itself: with the others said not to hold, and their reasons named.
    const only = (row) => (report) => {
      const others = Object.keys(PROXY_REASONS).filter((other) => other !== row);
      for (const other of others) report.evidence.holds[other] = false;
      Object.assign(report, stamp(others.map((other) => PROXY_REASONS[other])));
      report.evidence.files["proxy-openai.json"] = null;
    };
    expect(changed(only("counts"))).toEqual([COUNTS_SHOWN]);
    expect(changed(only("spend"))).toEqual([SPEND_SHOWN]);
    expect(changed(only("split"))).toEqual([SPLIT_SHOWN]);
    expect(changed(only("provider"))).toEqual([PROVIDER_SHOWN]);
    // A provider no proxy is started for has no file, whatever it is called.
    for (const provider of ["local", "toString", "__proto__"])
      expect([
        provider,
        changed((report) => {
          const run = runWith({ anthropic: 2 }, 1);
          run.agents.push({ ...run.agents[0], id: "another", provider });
          Object.defineProperty(run.calls, provider, { value: run.calls.anthropic, enumerable: true });
          report.runs[1] = run;
        }),
      ]).toEqual([provider, BOTH]);
    // A file that is there is there by its digest.
    expect(changed((report) => void (report.evidence.files["proxy-openai.json"] = "abc"))).toEqual([
      "report.evidence.files: the digest of proxy-openai.json is not a SHA-256 digest",
    ]);
    expect(changed((report) => void delete report.evidence.files["proxy-openai.json"])).toEqual([
      "report.evidence.files.proxy-openai.json is missing",
    ]);
  });
});

describe.skipIf(!hasJq)("memory benchmark: the proxies' spend in a qualified report", () => {
  /** The qualified report of the files in which every row holds, after `change`. It is a valid report. */
  const judged = (change = () => {}, job = JOB) => {
    const made = contentWithProxies(job);
    change(made);
    const report = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(validateReport(report)).toEqual([]);
    return report;
  };
  /**
   * Whether the row holds after `change`, with every row of a file as it was and each of the
   * cost's reasons named exactly where its row does not hold.
   */
  const measured = (change) => {
    const report = judged(change);
    const { spend } = report.evidence.holds;
    expect({ ...report.evidence.holds, ...PROXIES_HOLD }).toEqual({ ...ALL_HOLD, ...PROXIES_HOLD });
    expect(report.diagnostic).toEqual({ cost: costReasons(report.evidence.holds), leaks: [], grades: [] });
    return spend;
  };
  const fails = (change) => measured(change) === false;
  /**
   * Whether, after `change`, the spend does not hold where the counts and the proxies'
   * provider do: the same job, the same proxies, the same counts of calls, and a cost that is
   * not the same. The cost then names that row's reason. Whether the row of the split holds
   * with it is that row's own tests' to say (below): most of what is changed here is read by both.
   */
  const alone = (change) => {
    const report = judged(change);
    expect({ ...report.evidence.holds, split: true }).toEqual({ ...ALL_HOLD, ...PROXIES_HOLD, spend: false });
    expect(report.diagnostic).toEqual({ cost: costReasons(report.evidence.holds), leaks: [], grades: [] });
    expect(report.qualifies).toEqual({ cost: false, leaks: true, grades: true });
    return true;
  };
  /** The proxy of `provider` spent `spent`, and measured as much for its one model. */
  const spends = (made, provider, spent) => {
    made.proxies[provider].spentMicroUsd = spent;
    made.proxies[provider].models[`${provider}-model-1`].costMicroUsd = spent;
  };
  /** The request `index` of `run` cost `cost`, and the run's totals say so. */
  const costs = (run, index, cost) => {
    run.requests[index].costMicroUsd = cost;
    run.totals = totalsOf(run.requests);
  };
  /** What the two proxies of the files spent: seven calls and three. */
  const ANTHROPIC = 7 * A_CALL;
  const OPENAI = 3 * A_CALL;

  it("holds where the requests cost, in all, exactly what the proxies measured", () => {
    expect(measured(() => {})).toBe(true);
    const report = judged();
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, ...PROXIES_HOLD });
    expect(report.diagnostic.cost).toEqual([]);
    expect(render(report)).toContain("  holds          the proxies' spend (proxy-anthropic.json, proxy-openai.json)\n");
    // What was measured is the same whatever the proxy was: a stand-in's is compared the same way.
    expect(measured((made) => void (made.proxies.openai.standIn = true))).toBe(true);
    // And whatever the calls were: the counts are the other row's.
    const miscounted = judged((made) => void (made.proxies.anthropic.forwarded += 1));
    expect(miscounted.evidence.holds).toMatchObject({ counts: false, spend: true });
    // A proxy nobody called, which measured nothing, changes nothing. One that spent is judged.
    const one = (openai) => (made) => {
      made.report.runs = [runWith({ anthropic: 7 }, 0, [ANTHROPIC])];
      made.proxies.openai = openai;
    };
    expect(measured(one(undefined))).toBe(true);
    expect(measured(one(proxyState("openai", 0)))).toBe(true);
    expect(fails(one(proxyState("openai", 1)))).toBe(true);
    expect(fails(one("{"))).toBe(true);
    // Measured nothing is said as no model's cost, and not as no list of models.
    for (const models of [[], 0, "", null])
      expect([models, fails(one({ ...proxyState("openai", 0), models }))]).toEqual([models, true]);
  });

  it("does not hold where the same job, proxies and counts of calls have a cost that is not the same", () => {
    // What a proxy measured, a millionth of a dollar more or less than the requests say.
    expect(alone((made) => spends(made, "anthropic", ANTHROPIC + 1))).toBe(true);
    expect(alone((made) => spends(made, "anthropic", ANTHROPIC - 1))).toBe(true);
    expect(alone((made) => spends(made, "openai", OPENAI + 1))).toBe(true);
    expect(alone((made) => spends(made, "openai", 0))).toBe(true);
    // What a request says it cost, more or less than the proxies measured.
    expect(alone((made) => costs(made.report.runs[0], 0, 5 * A_CALL + 1))).toBe(true);
    expect(alone((made) => costs(made.report.runs[0], 1, 3 * A_CALL - 1))).toBe(true);
    expect(alone((made) => costs(made.report.runs[1], 0, 0))).toBe(true);
    // A request that is not in the report, with its calls still in the run's.
    expect(
      alone((made) => {
        made.report.runs[1].requests = [];
        made.report.runs[1].totals = totalsOf([]);
      }),
    ).toBe(true);
    // Twice as much, on both sides of nothing: a report with no cost in it against proxies that spent.
    expect(
      alone((made) => {
        for (const run of made.report.runs) for (const [index] of run.requests.entries()) costs(run, index, 0);
      }),
    ).toBe(true);
  });

  it("takes a reservation that was kept as spend for no measured cost", () => {
    // A proxy that could not say what a call cost keeps the call's whole reservation as spend,
    // and stops. Its spend is then more than its models' costs, and it says why it stopped.
    const WORST = 10_560_000;
    expect(alone((made) => void (made.proxies.anthropic.spentMicroUsd += WORST))).toBe(true);
    // The requests saying the same does not make it a measured cost.
    expect(
      alone((made) => {
        made.proxies.anthropic.spentMicroUsd += WORST;
        costs(made.report.runs[1], 0, 2 * A_CALL + WORST);
      }),
    ).toBe(true);
    // Nor do models' costs that are more than the spend, or one of each that make up for each other.
    expect(alone((made) => void (made.proxies.anthropic.models["anthropic-model-1"].costMicroUsd += 1))).toBe(true);
    expect(
      alone((made) => {
        made.proxies.anthropic.spentMicroUsd += 1;
        made.proxies.openai.models["openai-model-1"].costMicroUsd += 1;
      }),
    ).toBe(true);
    // Several models' costs are added up, and each has to be a count.
    const two =
      (second, first = ANTHROPIC - 30) =>
      (made) => {
        made.proxies.anthropic.models = {
          "anthropic-model-1": { calls: 4, costMicroUsd: first, tokens: {} },
          "anthropic-model-2": second,
        };
      };
    expect(measured(two({ calls: 3, costMicroUsd: 30, tokens: {} }))).toBe(true);
    expect(alone(two({ calls: 3, costMicroUsd: 29, tokens: {} }))).toBe(true);
    for (const cost of ["30", 30.5, -30, null, undefined, [30]])
      expect([cost, alone(two({ calls: 3, costMicroUsd: cost, tokens: {} }))]).toEqual([cost, true]);
    for (const model of [30, null, "30", [{ costMicroUsd: 30 }]])
      expect([model, alone(two(model))]).toEqual([model, true]);
    // Each by itself, and not only their sum: two that are no counts and add up to the spend.
    for (const [cost, first] of [
      [-30, ANTHROPIC + 30],
      [0.5, ANTHROPIC - 0.5],
    ])
      expect([cost, alone(two({ calls: 3, costMicroUsd: cost, tokens: {} }, first))]).toEqual([cost, true]);
    // A proxy that stopped, or has something reserved, is not read for what it spent at all.
    // That is the counts' to miss as well.
    for (const change of [
      (made) => void (made.proxies.anthropic.stopped = "an answer had no usage in it"),
      (made) => void (made.proxies.anthropic.reservedMicroUsd = WORST),
      (made) => void (made.proxies.anthropic.waiting = 1),
      (made) => void (made.proxies.anthropic.closed = false),
    ]) {
      const report = judged(change);
      expect([String(change), report.evidence.holds]).toEqual([
        String(change),
        { ...ALL_HOLD, ...PROXIES_HOLD, counts: false, spend: false, split: false },
      ]);
    }
  });

  it("asks what a proxy spent as the count it writes, in a state of this job and its own provider", () => {
    for (const spent of [String(ANTHROPIC), ANTHROPIC + 0.5, -ANTHROPIC, null, [ANTHROPIC], true])
      expect([spent, alone((made) => void (made.proxies.anthropic.spentMicroUsd = spent))]).toEqual([spent, true]);
    expect(alone((made) => void delete made.proxies.anthropic.spentMicroUsd)).toBe(true);
    for (const models of [null, [], "none", 0])
      expect([models, alone((made) => void (made.proxies.anthropic.models = models))]).toEqual([models, true]);
    expect(alone((made) => void delete made.proxies.anthropic.models)).toBe(true);
    // A word of another name is not that word.
    expect(
      alone((made) => {
        delete made.proxies.openai.spentMicroUsd;
        Object.assign(made.proxies.openai, { spentMicroUSD: OPENAI, spent: OPENAI, costMicroUsd: OPENAI });
      }),
    ).toBe(true);
    // A state that is missing, not to be read, of another job or of another provider.
    expect(fails((made) => void (made.proxies.openai = undefined))).toBe(true);
    expect(fails((made) => void (made.proxies = undefined))).toBe(true);
    for (const written of ["{", "null", "[]", "7"])
      expect([written, fails((made) => void (made.proxies.openai = written))]).toEqual([written, true]);
    expect(fails((made) => void (made.proxies.anthropic.job = { ...JOB, runAttempt: "2" }))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.job = null))).toBe(true);
    expect(fails((made) => void (made.proxies.openai = proxyState("anthropic", 3)))).toBe(true);
    // The report the spend is held against has to be this job's, and the files of a job at all.
    expect(judged((made) => void (made.report.job = { ...JOB, runAttempt: "2" })).evidence.holds.spend).toBe(false);
    expect(judged((made) => void (made.job = undefined)).evidence.holds.spend).toBe(false);
    // No run, or none with an agent: there is nothing the proxies' spend would be the cost of.
    for (const runs of [[], [runWith({})]])
      expect(
        fails((made) => {
          made.report.runs = runs;
          made.proxies = { anthropic: proxyState("anthropic", 0), openai: proxyState("openai", 0) };
        }),
      ).toBe(true);
    // The largest whole number that is exact is still compared. Sums past it are not.
    const most = Number.MAX_SAFE_INTEGER;
    const huge = (requests, spent) => (made) => {
      made.report.runs = [runWith({ anthropic: 7 }, 0, requests)];
      made.proxies = { anthropic: proxyState("anthropic", 7) };
      spends(made, "anthropic", spent);
    };
    expect(measured(huge([most], most))).toBe(true);
    expect(fails(huge([most, most], 2 * most))).toBe(true);
    expect(fails(huge([most, 1], most + 1))).toBe(true);
    // Nor where each proxy's spend is exact and the sum of the two is not.
    const both = (anthropic, openai) => (made) => {
      made.report.runs = [runWith({ anthropic: 7 }, 0, [anthropic]), runWith({ openai: 3 }, 1, [openai])];
      spends(made, "anthropic", anthropic);
      spends(made, "openai", openai);
    };
    expect(measured(both(most - 1, 1))).toBe(true);
    expect(fails(both(most, 1))).toBe(true);
  });

  it("holds each proxy to the runs of its own provider, and not only the sum of them", () => {
    // Each run has agents of one provider, so each proxy measured what its provider's runs
    // cost: a dollar that one proxy has too many and the other too few is found.
    const apart = (made) => {
      made.report.runs = [runWith({ anthropic: 7 }, 0, [ANTHROPIC]), runWith({ openai: 3 }, 1, [OPENAI])];
    };
    expect(measured(apart)).toBe(true);
    for (const moved of [1, -1, OPENAI, -ANTHROPIC])
      expect([
        moved,
        alone((made) => {
          apart(made);
          spends(made, "anthropic", ANTHROPIC + moved);
          spends(made, "openai", OPENAI - moved);
        }),
      ]).toEqual([moved, true]);
    // In the files as they are, the first run has agents of both and the second of one. A
    // proxy cannot have measured less than its provider's own runs cost, or more than the
    // runs with an agent of its provider did, whatever the sum is.
    const moved = (anthropic) => (made) => {
      spends(made, "anthropic", anthropic);
      spends(made, "openai", ANTHROPIC + OPENAI - anthropic);
    };
    expect(alone(moved(2 * A_CALL - 1))).toBe(true);
    expect(alone(moved(0))).toBe(true);
    // What the row does not say: within a run that has agents of both, which proxy measured
    // what. The row reads no cost of one run from a proxy's state, and the report has no cost
    // of one provider, so a dollar moved between the two proxies there is not found by it. It
    // is found by the row of the split, which reads what each proxy kept under its marks.
    expect(measured(moved(ANTHROPIC + 1))).toBe(true);
    expect(measured(moved(2 * A_CALL))).toBe(true);
    expect(measured(moved(ANTHROPIC + OPENAI))).toBe(true);
  });

  it("takes no request that was started for one that cost nothing because it does not say", () => {
    // A request that ran, with no cost: nobody measured it, and it is not counted as 0.
    const unsaid = (made) => {
      made.report.runs[1] = runWith({ anthropic: 2 }, 1, [null]);
      spends(made, "anthropic", 5 * A_CALL);
    };
    expect(alone(unsaid)).toBe(true);
    // Nor one that failed. A request that was not run made no call and has no cost to say.
    const broken = (cost) => (made) => {
      const requests = [2 * A_CALL, cost, null].map(requestThatCost);
      Object.assign(requests[1], { status: "error", success: null, firstTry: null });
      Object.assign(requests[2], { status: "not-run", success: null, firstTry: null });
      made.report.runs[1] = {
        ...withRequests(requests, { anthropic: 2 }, 1),
        status: "incomplete",
        failure: { request: "r1", reason: "request-error", message: "it broke" },
      };
    };
    expect(measured(broken(0))).toBe(true);
    expect(alone(broken(null))).toBe(true);
    // A run with no agent called no proxy: its requests say no cost, or that they cost
    // nothing. One that says more says a cost no proxy measured, whatever the proxies say.
    expect(measured((made) => void made.report.runs.push(runWith({}, 2, [null])))).toBe(true);
    expect(measured((made) => void made.report.runs.push(runWith({}, 2, [0])))).toBe(true);
    expect(alone((made) => void made.report.runs.push(runWith({}, 2, [1])))).toBe(true);
    // Not where a proxy says it measured that much more: within the run that has agents of
    // both, the sum and each proxy's own runs would let it by.
    expect(
      alone((made) => {
        made.report.runs.push(runWith({}, 2, [1]));
        spends(made, "openai", OPENAI + 1);
      }),
    ).toBe(true);
  });

  it("is fenced by the job like every row", () => {
    const report = judged(() => {}, { ...JOB, event: "pull_request" });
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, job: false, ...PROXIES_HOLD });
    expect(report.qualifies).toEqual({ cost: false, leaks: false, grades: false });
  });
});

describe.skipIf(!hasJq)("memory benchmark: the proxies' spend, run by run, in a qualified report", () => {
  /** The qualified report of the files in which every row holds, after `change`. It is a valid report. */
  const judged = (change = () => {}, job = JOB) => {
    const made = contentWithProxies(job);
    change(made);
    const report = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(validateReport(report)).toEqual([]);
    return report;
  };
  /**
   * Whether the row holds after `change`, with every row of a file as it was and each of the
   * cost's reasons named exactly where its row does not hold. The proxies' other rows are
   * their own tests' to say (above and below).
   */
  const kept = (change) => {
    const report = judged(change);
    expect({ ...report.evidence.holds, ...PROXIES_HOLD }).toEqual({ ...ALL_HOLD, ...PROXIES_HOLD });
    expect(report.diagnostic).toEqual({ cost: costReasons(report.evidence.holds), leaks: [], grades: [] });
    return report.evidence.holds.split;
  };
  const fails = (change) => kept(change) === false;
  /**
   * Whether, after `change`, the split is the one row that does not hold: the same job, the
   * same proxies, the same counts of calls and the same costs in all, so that the cost names
   * this row's reason and no other.
   */
  const alone = (change) => {
    const report = judged(change);
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, ...PROXIES_HOLD, split: false });
    expect(report.diagnostic).toEqual({ cost: ["no-cost-by-run"], leaks: [], grades: [] });
    expect(report.qualifies).toEqual({ cost: false, leaks: true, grades: true });
    return true;
  };
  /** The proxy of `provider` kept `costMicroUsd` under `mark`, for `calls` calls. */
  const keeps = (made, provider, mark, costMicroUsd, calls = 1) =>
    void (made.proxies[provider].marks[mark] = { calls, costMicroUsd });
  /** The proxy of `provider` spent `spent`, and measured as much for its one model. */
  const spends = (made, provider, spent) => {
    made.proxies[provider].spentMicroUsd = spent;
    made.proxies[provider].models[`${provider}-model-1`].costMicroUsd = spent;
  };
  /** The request `index` of `run` cost `cost`, and the run's totals say so. */
  const costs = (run, index, cost) => {
    run.requests[index].costMicroUsd = cost;
    run.totals = totalsOf(run.requests);
  };
  /** What the two proxies of the files spent: seven calls and three. */
  const ANTHROPIC = 7 * A_CALL;
  const OPENAI = 3 * A_CALL;

  it("holds where each request cost exactly what the proxies kept for the calls that named it", () => {
    expect(kept(() => {})).toBe(true);
    const report = judged();
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, ...PROXIES_HOLD });
    expect(report.diagnostic).toEqual({ cost: [], leaks: [], grades: [] });
    expect(report.qualifies).toEqual({ cost: true, leaks: true, grades: true });
    expect(render(report)).toContain(
      "  holds          the proxies' spend, run by run (proxy-anthropic.json, proxy-openai.json)\n",
    );
    // What was kept is the same whatever the proxy was: a stand-in's is read the same way.
    expect(kept((made) => void (made.proxies.openai.standIn = true))).toBe(true);
    // And whatever the calls were, and what the models' answers cost: those are the other rows'.
    const miscounted = judged((made) => void (made.proxies.anthropic.forwarded += 1));
    expect(miscounted.evidence.holds).toMatchObject({ counts: false, spend: true, split: true });
    const mismeasured = judged((made) => void (made.proxies.anthropic.models["anthropic-model-1"].costMicroUsd += 1));
    expect(mismeasured.evidence.holds).toMatchObject({ counts: true, spend: false, split: true });
    // A mark under which nothing was measured leaves no cost over: calls that cost nothing,
    // made while no request was running, or in a run or a request the report does not have.
    // Nor do calls that named no mark and cost nothing.
    expect(kept((made) => keeps(made, "anthropic", markAt(1), 0, 2))).toBe(true);
    expect(kept((made) => keeps(made, "openai", markAt(7, 0), 0))).toBe(true);
    expect(kept((made) => keeps(made, "openai", markAt(1, 1), 0))).toBe(true);
    expect(kept((made) => void (made.proxies.openai.unmarked = { calls: 3, costMicroUsd: 0 }))).toBe(true);
    // A proxy nobody called, which kept nothing, changes nothing. One that measured is judged.
    const one = (openai) => (made) => {
      made.report.runs = [runWith({ anthropic: 7 }, 0, [ANTHROPIC])];
      made.proxies.anthropic = proxyState("anthropic", 7, JOB, { [markAt(0, 0)]: 7 });
      made.proxies.openai = openai;
    };
    expect(kept(one(undefined))).toBe(true);
    expect(kept(one(proxyState("openai", 0)))).toBe(true);
    expect(fails(one(proxyState("openai", 1)))).toBe(true);
    expect(fails(one("{"))).toBe(true);
  });

  it("does not hold where the costs of two runs are taken for each other's, and every sum is the same", () => {
    // Two arms of one task, configuration and seed, whose agents call one provider. The proxy
    // kept what the calls of each cost under each one's mark.
    const arms = (baseline, candidate) => (made) => {
      const other = runWith({ anthropic: 2 }, 0, [candidate]);
      other.key = { ...other.key, arm: "agent-memory" };
      other.arm = { ...other.arm, id: "agent-memory" };
      made.report.runs = [runWith({ anthropic: 5 }, 0, [baseline]), other];
      made.proxies = {
        anthropic: proxyState("anthropic", 7, JOB, { [markAt(0, 0)]: 5, [markOf(other.key, "r0")]: 2 }),
      };
    };
    expect(kept(arms(5 * A_CALL, 2 * A_CALL))).toBe(true);
    // The report says each arm cost what the other did. The job's cost, the proxy's spend and
    // its counts are what they were, and no other row finds it.
    expect(alone(arms(2 * A_CALL, 5 * A_CALL))).toBe(true);
    // The same in the files as they are, between the two runs' first requests: said by the
    // report, and said by the proxy.
    expect(
      alone((made) => {
        costs(made.report.runs[0], 0, 2 * A_CALL);
        costs(made.report.runs[1], 0, 5 * A_CALL);
      }),
    ).toBe(true);
    expect(
      alone((made) => {
        keeps(made, "anthropic", markAt(0, 0), 2 * A_CALL, 2);
        keeps(made, "anthropic", markAt(1, 0), 5 * A_CALL, 5);
      }),
    ).toBe(true);
    // Each request is held by itself: a millionth of a dollar that one request of a run says
    // too many and another of the same run too few is found, though no run's cost is changed by it.
    expect(
      alone((made) => {
        costs(made.report.runs[0], 0, 5 * A_CALL + 1);
        costs(made.report.runs[0], 1, 3 * A_CALL - 1);
      }),
    ).toBe(true);
  });

  it("does not hold where a proxy measured anything that is no request's", () => {
    /** One call more at the proxy of `provider`, which cost `A_CALL` and is kept under `mark`. */
    const another = (provider, mark) => (made) => {
      made.proxies[provider].forwarded += 1;
      made.proxies[provider].answered += 1;
      spends(made, provider, made.proxies[provider].spentMicroUsd + A_CALL);
      keeps(made, provider, mark, A_CALL);
    };
    // Under the mark of a run alone (a call made while no request was running), of a run the
    // report does not have, of a request its run does not have, and under something that is
    // no mark of a run at all. The proxy's spend is what it kept under its marks, and every
    // request of the report cost what was kept under its own.
    for (const mark of [markAt(1), markAt(0), markAt(7, 0), markAt(1, 1), "another-caller", "__proto__"])
      expect([mark, fails(another("anthropic", mark))]).toEqual([mark, true]);
    // Under no mark: with the spend that much more, and with the spend as it was.
    expect(
      fails((made) => {
        made.proxies.openai.forwarded += 1;
        spends(made, "openai", OPENAI + A_CALL);
        made.proxies.openai.unmarked = { calls: 1, costMicroUsd: A_CALL };
      }),
    ).toBe(true);
    expect(fails((made) => void (made.proxies.openai.unmarked = { calls: 1, costMicroUsd: A_CALL }))).toBe(true);
    // At the proxy of a provider the request's run has no agent of. The second run's agents
    // are of one provider, and the other's proxy kept half of what its request cost: every
    // sum is the same, the request's own among them, and no other row finds it.
    expect(
      alone((made) => {
        keeps(made, "anthropic", markAt(1, 0), A_CALL);
        spends(made, "anthropic", ANTHROPIC - A_CALL);
        keeps(made, "openai", markAt(1, 0), A_CALL);
        spends(made, "openai", OPENAI + A_CALL);
      }),
    ).toBe(true);
    // Nor for a run with no agent, whose request says the cost that a proxy kept under its mark.
    expect(
      fails((made) => {
        made.report.runs.push(runWith({}, 2, [A_CALL]));
        another("openai", markAt(2, 0))(made);
      }),
    ).toBe(true);
    // What a proxy says it spent is what it kept under its marks, and no more: a millionth
    // more, and a reservation that was kept as spend, which is under no mark.
    expect(fails((made) => spends(made, "anthropic", ANTHROPIC + 1))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.spentMicroUsd += 10_560_000))).toBe(true);
    expect(fails((made) => spends(made, "openai", OPENAI - 1))).toBe(true);
    for (const spent of [String(ANTHROPIC), ANTHROPIC + 0.5, -ANTHROPIC, null, [ANTHROPIC], true])
      expect([spent, fails((made) => void (made.proxies.anthropic.spentMicroUsd = spent))]).toEqual([spent, true]);
    expect(fails((made) => void delete made.proxies.anthropic.spentMicroUsd)).toBe(true);
    // What the row does not say: within a run that has agents of both providers, which proxy
    // kept what of a request's cost. The report has no cost of one provider, so a call's cost
    // moved from one proxy to the other under the same request's mark is not found by it.
    expect(
      kept((made) => {
        keeps(made, "anthropic", markAt(0, 0), 4 * A_CALL, 4);
        spends(made, "anthropic", ANTHROPIC - A_CALL);
        keeps(made, "openai", markAt(0, 0), A_CALL);
        spends(made, "openai", OPENAI + A_CALL);
      }),
    ).toBe(true);
  });

  it("asks what a proxy kept as the counts it writes", () => {
    for (const marks of [null, [], "none", 0])
      expect([marks, fails((made) => void (made.proxies.anthropic.marks = marks))]).toEqual([marks, true]);
    expect(fails((made) => void delete made.proxies.anthropic.marks)).toBe(true);
    for (const each of [null, 5 * A_CALL, String(5 * A_CALL), [{ calls: 5, costMicroUsd: 5 * A_CALL }]])
      expect([each, fails((made) => void (made.proxies.anthropic.marks[markAt(0, 0)] = each))]).toEqual([each, true]);
    for (const cost of [String(5 * A_CALL), 5 * A_CALL + 0.5, -5 * A_CALL, null, undefined, [5 * A_CALL]])
      expect([cost, fails((made) => keeps(made, "anthropic", markAt(0, 0), cost, 5))]).toEqual([cost, true]);
    // What is not a count is not 0: under the mark of a request that cost nothing, and under
    // a mark that is no request's.
    const free = (made) => {
      made.report.runs.push(runWith({ anthropic: 0 }, 2, [0]));
    };
    expect(kept(free)).toBe(true);
    for (const mark of [markAt(2, 0), markAt(2)])
      for (const cost of [null, false, "", "0", [], undefined])
        expect([
          mark,
          cost,
          fails((made) => {
            free(made);
            keeps(made, "anthropic", mark, cost, 0);
          }),
        ]).toEqual([mark, cost, true]);
    // Nor is what was kept under no mark, said another way or not said.
    for (const unmarked of [null, [], 0, {}, { calls: 0 }, { calls: 0, costMicroUsd: "0" }, { costMicroUsd: null }])
      expect([unmarked, fails((made) => void (made.proxies.openai.unmarked = unmarked))]).toEqual([unmarked, true]);
    expect(fails((made) => void delete made.proxies.openai.unmarked)).toBe(true);
    // Each by itself, and not only their sum: two proxies' costs under one request's mark, one
    // of which is no count, that add up to what the request says. Each proxy's spend is what
    // it kept under its marks.
    expect(
      fails((made) => {
        keeps(made, "anthropic", markAt(0, 0), 6 * A_CALL, 6);
        spends(made, "anthropic", ANTHROPIC + A_CALL);
        keeps(made, "openai", markAt(0, 0), -A_CALL);
        spends(made, "openai", OPENAI - A_CALL);
      }),
    ).toBe(true);
    // The largest whole number that is exact is still compared. A cost past it is not: two
    // proxies' costs that are each exact, and a sum of them that is not.
    const most = Number.MAX_SAFE_INTEGER;
    const huge = (said, anthropic, openai) => (made) => {
      made.report.runs = [runWith({ anthropic: 1, openai: 1 }, 0, [said])];
      for (const [provider, cost] of Object.entries({ anthropic, openai })) {
        made.proxies[provider] = proxyState(provider, 1, JOB, { [markAt(0, 0)]: 1 });
        keeps(made, provider, markAt(0, 0), cost);
        spends(made, provider, cost);
      }
    };
    expect(kept(huge(most, most - 1, 1))).toBe(true);
    expect(fails(huge(most + 1, most, 1))).toBe(true);
    expect(fails(huge(most + 1, most, 2))).toBe(true);
  });

  it("holds each request by a mark of its own, and takes none that does not say its cost for one that cost nothing", () => {
    // Two runs of one key. The first says its request cost nothing and the second says what
    // the proxy kept under the mark the two make: what was kept is the cost of neither.
    for (const order of [(runs) => runs, (runs) => runs.reverse()])
      expect(
        alone((made) => {
          made.report.runs = order([runWith({ anthropic: 0 }, 0, [0]), runWith({ anthropic: 7 }, 0, [ANTHROPIC])]);
          made.proxies = { anthropic: proxyState("anthropic", 7, JOB, { [markAt(0, 0)]: 7 }) };
        }),
      ).toBe(true);
    // The same of two requests of one run that have one id.
    expect(
      alone((made) => {
        const run = runWith({ anthropic: 7 }, 0, [0, ANTHROPIC]);
        run.requests[1].id = "r0";
        made.report.runs = [run];
        made.proxies = { anthropic: proxyState("anthropic", 7, JOB, { [markAt(0, 0)]: 7 }) };
      }),
    ).toBe(true);
    // A request that ran, with no cost, and a proxy that kept nothing under its mark: nobody
    // measured it, and it is not counted as 0.
    expect(
      fails((made) => {
        made.report.runs[1] = runWith({ anthropic: 2 }, 1, [null]);
        delete made.proxies.anthropic.marks[markAt(1, 0)];
        spends(made, "anthropic", 5 * A_CALL);
      }),
    ).toBe(true);
    // Nor one that failed. A request that was not run made no call and has no cost to say.
    const broken = (cost) => (made) => {
      const requests = [2 * A_CALL, cost, null].map(requestThatCost);
      Object.assign(requests[1], { status: "error", success: null, firstTry: null });
      Object.assign(requests[2], { status: "not-run", success: null, firstTry: null });
      made.report.runs[1] = {
        ...withRequests(requests, { anthropic: 2 }, 1),
        status: "incomplete",
        failure: { request: "r1", reason: "request-error", message: "it broke" },
      };
    };
    expect(kept(broken(0))).toBe(true);
    expect(fails(broken(null))).toBe(true);
    // But what a proxy kept under the mark of a request that was not run is no request's cost.
    expect(
      fails((made) => {
        broken(0)(made);
        keeps(made, "anthropic", markAt(1, 2), A_CALL);
        spends(made, "anthropic", ANTHROPIC + A_CALL);
      }),
    ).toBe(true);
    // A run with no agent called no proxy: its requests say no cost, or that they cost
    // nothing. One that says more says a cost no proxy kept.
    expect(kept((made) => void made.report.runs.push(runWith({}, 2, [null])))).toBe(true);
    expect(kept((made) => void made.report.runs.push(runWith({}, 2, [0])))).toBe(true);
    expect(fails((made) => void made.report.runs.push(runWith({}, 2, [1])))).toBe(true);
  });

  it("is read from a proxy's last state in this job, of its own provider, and from no other", () => {
    // A state that is missing, not to be read, of another job or of another provider.
    expect(fails((made) => void (made.proxies.openai = undefined))).toBe(true);
    expect(fails((made) => void (made.proxies = undefined))).toBe(true);
    for (const written of ["{", "null", "[]", "7"])
      expect([written, fails((made) => void (made.proxies.openai = written))]).toEqual([written, true]);
    expect(fails((made) => void (made.proxies.anthropic.job = { ...JOB, runAttempt: "2" }))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.job = null))).toBe(true);
    expect(fails((made) => void (made.proxies.openai = proxyState("anthropic", 3)))).toBe(true);
    // A proxy that stopped, was not closed, or has a call waiting or something reserved, is
    // not read for what it kept at all.
    for (const change of [
      (made) => void (made.proxies.openai.stopped = "an answer had no usage in it"),
      (made) => void (made.proxies.openai.reservedMicroUsd = 400),
      (made) => void (made.proxies.openai.waiting = 1),
      (made) => void (made.proxies.openai.closed = false),
    ])
      expect([String(change), fails(change)]).toEqual([String(change), true]);
    // The report the marks are held against has to be this job's, and the files of a job at all.
    expect(judged((made) => void (made.report.job = { ...JOB, runAttempt: "2" })).evidence.holds.split).toBe(false);
    expect(judged((made) => void (made.job = undefined)).evidence.holds.split).toBe(false);
    // No run, or none with an agent: there is no request the proxies would have kept a cost for.
    for (const runs of [[], [runWith({})]])
      expect(
        fails((made) => {
          made.report.runs = runs;
          made.proxies = { anthropic: proxyState("anthropic", 0), openai: proxyState("openai", 0) };
        }),
      ).toBe(true);
  });

  it("is fenced by the job like every row", () => {
    const report = judged(() => {}, { ...JOB, event: "pull_request" });
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, job: false, ...PROXIES_HOLD });
    expect(report.diagnostic.cost).toEqual(["not-the-scheduled-job"]);
    expect(report.qualifies).toEqual({ cost: false, leaks: false, grades: false });
  });
});

describe.skipIf(!hasJq)("memory benchmark: the proxies' provider in a qualified report", () => {
  /** The qualified report of the files in which every row holds, after `change`. It is a valid report. */
  const judged = (change = () => {}, job = JOB) => {
    const made = contentWithProxies(job);
    change(made);
    const report = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(validateReport(report)).toEqual([]);
    return report;
  };
  /**
   * Whether the row holds after `change`, with every row of a file as it was and each of the
   * cost's reasons named exactly where its row does not hold.
   */
  const own = (change) => {
    const report = judged(change);
    const { provider } = report.evidence.holds;
    expect({ ...report.evidence.holds, ...PROXIES_HOLD }).toEqual({ ...ALL_HOLD, ...PROXIES_HOLD });
    expect(report.diagnostic).toEqual({ cost: costReasons(report.evidence.holds), leaks: [], grades: [] });
    return provider;
  };
  const fails = (change) => own(change) === false;
  /** The same, and the counts and the spend still hold: what was changed is what the proxy says it was, and nothing else. */
  const alone = (change) => {
    const report = judged(change);
    expect(report.evidence.holds).toMatchObject({ counts: true, spend: true });
    return report.evidence.holds.provider === false;
  };

  it("holds where every proxy says, in this job's files, that it was its provider's own", () => {
    expect(own(() => {})).toBe(true);
    expect(judged().qualifies).toEqual({ cost: true, leaks: true, grades: true });
    expect(render(judged())).toContain(
      "  holds          the proxies are the providers' own (proxy-anthropic.json, proxy-openai.json)\n",
    );
    // One stand-in among them, either one, or both, and it does not hold of any.
    expect(alone((made) => void (made.proxies.anthropic.standIn = true))).toBe(true);
    expect(alone((made) => void (made.proxies.openai.standIn = true))).toBe(true);
    expect(
      alone((made) => {
        made.proxies.anthropic.standIn = true;
        made.proxies.openai.standIn = true;
      }),
    ).toBe(true);
    expect(judged((made) => void (made.proxies.openai.standIn = true)).qualifies.cost).toBe(false);
  });

  it("asks what a proxy was as the literal it writes, and takes nothing else for it", () => {
    for (const said of [true, "false", 0, null, "", [], {}, "no"])
      expect([said, alone((made) => void (made.proxies.anthropic.standIn = said))]).toEqual([said, true]);
    expect(alone((made) => void delete made.proxies.anthropic.standIn)).toBe(true);
    // A word of another name is not that word.
    expect(
      alone((made) => {
        delete made.proxies.openai.standIn;
        Object.assign(made.proxies.openai, { standin: false, stand_in: false, provider_own: true });
      }),
    ).toBe(true);
  });

  it("does not hold where a proxy's state is missing, not to be read, or another's", () => {
    expect(fails((made) => void (made.proxies.openai = undefined))).toBe(true);
    expect(fails((made) => void (made.proxies = undefined))).toBe(true);
    for (const written of ["{", "null", "[]", "false", '"false"', "7"])
      expect([written, fails((made) => void (made.proxies.openai = written))]).toEqual([written, true]);
    expect(fails((made) => void (made.proxies.openai = [made.proxies.openai]))).toBe(true);
    // Of another job, of no job, of another provider, of none.
    expect(fails((made) => void (made.proxies.anthropic.job = { ...JOB, runAttempt: "2" }))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.job = null))).toBe(true);
    expect(fails((made) => void delete made.proxies.anthropic.job)).toBe(true);
    expect(fails((made) => void (made.proxies.openai = proxyState("anthropic", 3)))).toBe(true);
    expect(fails((made) => void delete made.proxies.openai.provider)).toBe(true);
    // The report the proxies are held beside has to be this job's, and the files of a job at all.
    const other = judged((made) => void (made.report.job = { ...JOB, runAttempt: "2" }));
    expect(other.evidence.holds).toMatchObject({ report: false, ...NO_PROXY });
    expect(judged((made) => void (made.job = undefined)).evidence.holds.provider).toBe(false);
  });

  it("judges every proxy whose file is there, and the proxy of every provider a run has an agent of", () => {
    // A provider no run has an agent of needs no proxy. But a proxy nobody called, whose file
    // is there, is judged like the others: a stand-in among the job's proxies is one.
    const one = (openai) => (made) => {
      made.report.runs = [runWith({ anthropic: 7 }, 0, [7 * A_CALL])];
      made.proxies.openai = openai;
    };
    expect(own(one(undefined))).toBe(true);
    expect(own(one(proxyState("openai", 0)))).toBe(true);
    expect(alone(one({ ...proxyState("openai", 0), standIn: true }))).toBe(true);
    // An agent of a provider no proxy can be started for has no proxy that says anything.
    expect(fails((made) => void (made.report.runs[1] = runWith({ anthropic: 2, local: 0 }, 1)))).toBe(true);
    // No run, or none with an agent: there is no call the proxies would have been the way of.
    for (const runs of [[], [runWith({})]])
      expect(
        fails((made) => {
          made.report.runs = runs;
          made.proxies = { anthropic: proxyState("anthropic", 0), openai: proxyState("openai", 0) };
        }),
      ).toBe(true);
  });

  it("is what the proxy says it was and nothing else: the counts are the other row's", () => {
    // A state that is not the proxy's last, or whose counts are not the runs', is a row of
    // the counts that does not hold. What the proxy says it was is the same word in it.
    for (const change of [
      (made) => void (made.proxies.anthropic.closed = false),
      (made) => void (made.proxies.anthropic.forwarded += 1),
      (made) => void (made.proxies.openai.stopped = "an answer broke off"),
      (made) => void (made.report.runs[1].calls = {}),
    ]) {
      const report = judged(change);
      expect([String(change), report.evidence.holds.counts, report.evidence.holds.provider]).toEqual([
        String(change),
        false,
        true,
      ]);
      // And the cost does not qualify by it alone.
      expect(report.diagnostic.cost).toEqual(costReasons(report.evidence.holds));
      expect(report.diagnostic.cost).toContain("no-count-comparison");
      expect(report.qualifies.cost).toBe(false);
    }
  });

  it("is fenced by the job like every row", () => {
    const report = judged(() => {}, { ...JOB, event: "pull_request" });
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, job: false, ...PROXIES_HOLD });
    expect(report.qualifies).toEqual({ cost: false, leaks: false, grades: false });
  });
});

describe.skipIf(!hasJq)("memory benchmark: qualify.js", () => {
  /** A directory with the files of `made`, each under its name. */
  const directory = (name, made) => {
    const dir = join(scratch, name);
    mkdirSync(dir);
    for (const [file, bytes] of Object.entries(filesOf(made))) if (bytes) writeFileSync(join(dir, file), bytes);
    return dir;
  };
  const run = (...args) => spawnSync(process.execPath, [program, ...args], { encoding: "utf8" });

  it("reads only ordinary files, under their own names", () => {
    const dir = directory("read", content());
    expect(readEvidence(dir)).toEqual(filesOf(content()));
    // A link is not followed, a directory is not a file, and a file that is not there is not there.
    const other = directory("read-other", content());
    rmSync(join(dir, "boundary.json"));
    symlinkSync(join(other, "boundary.json"), join(dir, "boundary.json"));
    rmSync(join(dir, "grading.json"));
    mkdirSync(join(dir, "grading.json"));
    rmSync(join(dir, "install.json"));
    const read = readEvidence(dir);
    expect(read["boundary.json"]).toBeNull();
    expect(read["grading.json"]).toBeNull();
    expect(read["install.json"]).toBeNull();
    expect(read["outside.json"]).toEqual(filesOf(content())["outside.json"]);
    expect(readEvidence(join(scratch, "nowhere"))).toEqual(filesOf({}));
  });

  it("writes the qualified report of a directory of files, once", () => {
    const made = content();
    const dir = directory("job", made);
    const out = join(scratch, "qualified.json");
    const ran = run("--evidence", dir, "--out", out);
    expect(ran.stderr).toBe("");
    expect(ran.status).toBe(0);
    const expected = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(readFileSync(out, "utf8")).toBe(bytesOf(expected));
    expect(ran.stdout).toBe(`${render(expected)}\n`);
    expect(ran.stdout).toContain("  holds          boundary.json\n");
    expect(ran.stdout).toContain("  does not hold  the proxies' counts (no proxy's file is there)\n");
    expect(ran.stdout).toContain("  does not hold  the proxies' spend (no proxy's file is there)\n");
    expect(ran.stdout).toContain("  does not hold  the proxies' spend, run by run (no proxy's file is there)\n");
    expect(ran.stdout).toContain("  does not hold  the proxies are the providers' own (no proxy's file is there)\n");
    expect(ran.stdout).toContain(
      "  cost: diagnostic (no-count-comparison, no-cost-comparison, no-cost-by-run, no-provider-proxy)\n  leaks: qualifies\n  grades: qualifies\n",
    );
    // The proxies' files are read from the directory like the others, under their own names.
    const compared = contentWithProxies();
    const counted = run("--evidence", directory("job-with-proxies", compared), "--out", join(scratch, "compared.json"));
    expect([counted.status, counted.stderr]).toEqual([0, ""]);
    expect(readFileSync(join(scratch, "compared.json"), "utf8")).toBe(
      bytesOf(qualify({ files: filesOf(compared), gate, lockSha256 })),
    );
    expect(counted.stdout).toContain(
      "  holds          the proxies' counts (proxy-anthropic.json, proxy-openai.json)\n",
    );
    expect(counted.stdout).toContain("  holds          the proxies' spend (proxy-anthropic.json, proxy-openai.json)\n");
    expect(counted.stdout).toContain(
      "  holds          the proxies are the providers' own (proxy-anthropic.json, proxy-openai.json)\n",
    );
    expect(counted.stdout).toContain(
      "  holds          the proxies' spend, run by run (proxy-anthropic.json, proxy-openai.json)\n",
    );
    expect(counted.stdout).toContain("  cost: qualifies\n  leaks: qualifies\n  grades: qualifies\n");
    // And of stand-ins the counts and the spend hold, the spend run by run as well, and the
    // last row does not, by the same program.
    const standIns = contentWithStandIns();
    const stood = run("--evidence", directory("job-with-stand-ins", standIns), "--out", join(scratch, "stood.json"));
    expect([stood.status, stood.stderr]).toEqual([0, ""]);
    expect(readFileSync(join(scratch, "stood.json"), "utf8")).toBe(
      bytesOf(qualify({ files: filesOf(standIns), gate, lockSha256 })),
    );
    expect(stood.stdout).toContain("  holds          the proxies' counts (proxy-anthropic.json, proxy-openai.json)\n");
    expect(stood.stdout).toContain("  holds          the proxies' spend (proxy-anthropic.json, proxy-openai.json)\n");
    expect(stood.stdout).toContain(
      "  holds          the proxies' spend, run by run (proxy-anthropic.json, proxy-openai.json)\n",
    );
    expect(stood.stdout).toContain(
      "  does not hold  the proxies are the providers' own (proxy-anthropic.json, proxy-openai.json)\n",
    );
    expect(stood.stdout).toContain("  cost: diagnostic (no-provider-proxy)\n");
    // It does not write over what is there.
    const again = run("--evidence", dir, "--out", out);
    expect([again.status, again.stdout, again.stderr]).toEqual([
      1,
      "",
      'No qualified report was made: it stopped at "writing" (EEXIST).\n',
    ]);
    expect(readFileSync(out, "utf8")).toBe(bytesOf(expected));
    // Where jq is not to be found no verdict is made, and no report: that is a fault of this
    // side, said as a stage and a code, and no finding about the files.
    const empty = join(scratch, "no-programs");
    mkdirSync(empty);
    const without = spawnSync(process.execPath, [program, "--evidence", dir, "--out", join(scratch, "no-jq.json")], {
      encoding: "utf8",
      env: { PATH: empty },
    });
    expect([without.status, without.stdout, without.stderr]).toEqual([
      1,
      "",
      'No qualified report was made: it stopped at "verdicts" (ENOENT).\n',
    ]);
    expect(() => readFileSync(join(scratch, "no-jq.json"))).toThrow("ENOENT");
    // Nor into a directory that is not there: a stage and a code, and nothing of the path.
    const nowhere = run("--evidence", dir, "--out", join(scratch, MARKER, "qualified.json"));
    expect([nowhere.status, nowhere.stdout, nowhere.stderr]).toEqual([
      1,
      "",
      'No qualified report was made: it stopped at "writing" (ENOENT).\n',
    ]);
  });

  it("says which files were not there, and writes nothing where there is no report", () => {
    const made = content({ ...JOB, event: "pull_request" });
    made.install = undefined;
    const dir = directory("partial", made);
    const out = join(scratch, "partial.json");
    const ran = run("--evidence", dir, "--out", out);
    expect(ran.status).toBe(0);
    expect(ran.stdout).toContain("  does not hold  install.json (not there)\n");
    expect(ran.stdout).toContain("  does not hold  job.json\n");
    expect(JSON.parse(readFileSync(out, "utf8")).qualifies).toEqual({ cost: false, leaks: false, grades: false });

    // A report that is not valid: how many things are wrong with it, and nothing of them.
    made.report.runs = [{ key: "\u001b]0;not a run\u0007", [MARKER]: MARKER }];
    const broken = directory("broken", made);
    const none = join(scratch, "none.json");
    const refused = run("--evidence", broken, "--out", none);
    expect(refused.status).toBe(1);
    expect(refused.stdout).toBe("");
    expect(refused.stderr).toMatch(
      /^No qualified report was made: report\.json is not a valid report \([1-9][0-9]* wrong with it\)\.\n$/,
    );
    expect(() => readFileSync(none)).toThrow("ENOENT");

    for (const args of [[], ["--evidence", dir], ["--out", none], ["--evidence", dir, "--out", none, "--force"]]) {
      const usage = run(...args);
      expect(usage.status).toBe(2);
      expect(usage.stderr).toBe(USAGE);
    }
  });
});

// The archives here are made up (memory-benchmark-zip.js), of the files that are made up
// above. None is a run's artifact, and nothing here says which run an archive is of.
describe.skipIf(!hasJq)("memory benchmark: a qualified report made again from its artifact", () => {
  /** An artifact: the evidence files under `evidence/`, and the qualified report beside them. */
  const artifact = (made, { report = bytesOf(qualify({ files: filesOf(made), gate, lockSha256 })), also = [] } = {}) =>
    zipOf([
      ...Object.entries(filesOf(made))
        .filter(([, bytes]) => bytes)
        .map(([name, bytes]) => ({ name: `${ARTIFACT.evidence}${name}`, bytes })),
      ...(report === null ? [] : [{ name: ARTIFACT.qualified, bytes: Buffer.from(report) }]),
      ...also,
    ]);
  const again = (zip, under = gate) => madeAgain({ zip, gate: under, lockSha256 });
  const DIFFERENT = { problem: "the artifact's qualified report is not the one its files give" };

  it("gives the report where the files give the same one, byte for byte", () => {
    const made = content();
    const expected = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(again(artifact(made))).toEqual({ report: expected });
    // Whatever else is in the archive is not looked at.
    const also = [{ name: "work-output.txt", bytes: Buffer.from(`what the agents printed ${MARKER}\n`) }];
    expect(again(artifact(made, { also }))).toEqual({ report: expected });
    // A run of another job, or one with a file missing, has a report as well: it qualifies for
    // less. That a report is the one its files give says nothing of what it qualifies for.
    const other = content({ ...JOB, event: "pull_request" });
    other.install = undefined;
    const lesser = again(artifact(other)).report;
    expect(lesser.diagnostic.leaks).toEqual(["no-boundary-check", "not-the-scheduled-job"]);
    expect(lesser.qualifies).toEqual({ cost: false, leaks: false, grades: false });
    // Files that hold no proxy's state give a report with a cost that does not qualify.
    expect(expected.qualifies.cost).toBe(false);
  });

  it("makes the report again from an artifact that holds the proxies' files", () => {
    const made = contentWithProxies();
    const report = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(report.evidence.holds).toMatchObject(PROXIES_HOLD);
    expect(report.qualifies).toEqual({ cost: true, leaks: true, grades: true });
    expect(again(artifact(made))).toEqual({ report });
    // The same report, beside a proxy's file that was changed afterwards, or without one.
    const changed = contentWithProxies();
    changed.proxies.anthropic.spentMicroUsd += 1;
    expect(again(artifact(changed, { report: bytesOf(report) }))).toEqual(DIFFERENT);
    const dropped = contentWithProxies();
    dropped.proxies.openai = undefined;
    expect(again(artifact(dropped, { report: bytesOf(report) }))).toEqual(DIFFERENT);
    // And what those files give is a report whose counts were not compared.
    expect(again(artifact(dropped)).report.evidence.holds.counts).toBe(false);
  });

  it("does not take a report's word that its proxies were the providers' own", () => {
    // The report that says so is a valid report, so it is not refused for what it says. It is
    // refused where the files beside it do not give it: here the proxies' files are
    // stand-ins', or say nothing of what the proxy was, and all else is the same.
    const claims = qualify({ files: filesOf(contentWithProxies()), gate, lockSha256 });
    expect(validateReport(claims)).toEqual([]);
    expect(claims.evidence.holds.provider).toBe(true);
    const standIns = contentWithStandIns();
    expect(again(artifact(standIns, { report: bytesOf(claims) }))).toEqual(DIFFERENT);
    for (const said of [true, "false", null, undefined]) {
      const one = contentWithProxies();
      if (said === undefined) delete one.proxies.openai.standIn;
      else one.proxies.openai.standIn = said;
      expect([said, again(artifact(one, { report: bytesOf(claims) }))]).toEqual([said, DIFFERENT]);
    }
    // What the stand-ins' files do give is a report whose cost does not qualify, and that one
    // is the report of its artifact.
    const honest = again(artifact(standIns)).report;
    expect(honest.evidence.holds).toMatchObject({ ...PROXIES_HOLD, provider: false });
    expect(honest.qualifies).toEqual({ cost: false, leaks: true, grades: true });
    // A stand-in's files beside a report made by hand, with the row said to hold and the
    // digests of those very files: it is valid, and it is not what the files give.
    const byHand = structuredClone(honest);
    byHand.evidence.holds.provider = true;
    Object.assign(byHand, stamp([]));
    expect(validateReport(byHand)).toEqual([]);
    expect(again(artifact(standIns, { report: bytesOf(byHand) }))).toEqual(DIFFERENT);
  });

  it("does not take a report's word for what its requests cost", () => {
    // The providers' own proxies, the same job and the same counts of calls, and a proxy that
    // measured a millionth of a dollar more than the requests say, under one request's mark.
    // The report those files give says that neither the spend nor the split holds, and is the
    // report of its artifact.
    const dearer = contentWithProxies();
    dearer.proxies.anthropic.spentMicroUsd += 1;
    dearer.proxies.anthropic.models["anthropic-model-1"].costMicroUsd += 1;
    dearer.proxies.anthropic.marks[markAt(0, 0)].costMicroUsd += 1;
    const honest = again(artifact(dearer)).report;
    expect(honest.evidence.holds).toMatchObject({ ...PROXIES_HOLD, spend: false, split: false });
    expect(honest.diagnostic.cost).toEqual(["no-cost-comparison", "no-cost-by-run"]);
    // The report that says it held, which the files give where the proxy measured what the
    // requests say, is a valid report and is not the report of these files.
    const claims = qualify({ files: filesOf(contentWithProxies()), gate, lockSha256 });
    expect(validateReport(claims)).toEqual([]);
    expect(claims.evidence.holds).toMatchObject({ spend: true, split: true });
    expect(claims.qualifies.cost).toBe(true);
    expect(again(artifact(dearer, { report: bytesOf(claims) }))).toEqual(DIFFERENT);
    // Nor is one made by hand of these files' own report, with the rows said to hold.
    const byHand = structuredClone(honest);
    Object.assign(byHand.evidence.holds, { spend: true, split: true });
    Object.assign(byHand, stamp([]));
    expect(validateReport(byHand)).toEqual([]);
    expect(again(artifact(dearer, { report: bytesOf(byHand) }))).toEqual(DIFFERENT);
  });

  it("does not take a report's word for which of its runs cost what", () => {
    // The same job, proxies, counts of calls and costs in all, and the costs of two runs
    // taken for each other's: the first requests of the two runs, which called one provider.
    // Every sum is what it was, so the spend holds, and the report those files give says
    // that the split does not.
    const swapped = contentWithProxies();
    const [first, second] = swapped.report.runs;
    [first.requests[0].costMicroUsd, second.requests[0].costMicroUsd] = [2 * A_CALL, 5 * A_CALL];
    for (const run of [first, second]) run.totals = totalsOf(run.requests);
    const honest = again(artifact(swapped)).report;
    expect(honest.evidence.holds).toMatchObject({ ...PROXIES_HOLD, split: false });
    expect(honest.diagnostic.cost).toEqual(["no-cost-by-run"]);
    expect(honest.qualifies).toEqual({ cost: false, leaks: true, grades: true });
    // Made by hand of these files' own report, with the row said to hold: it is a valid
    // report that says its cost qualifies, and it is not the report of these files.
    const byHand = structuredClone(honest);
    byHand.evidence.holds.split = true;
    Object.assign(byHand, stamp([]));
    expect(validateReport(byHand)).toEqual([]);
    expect(byHand.qualifies.cost).toBe(true);
    expect(again(artifact(swapped, { report: bytesOf(byHand) }))).toEqual(DIFFERENT);
  });

  it("gives no report where the one in the artifact is not the one its files give", () => {
    const made = content();
    const honest = qualify({ files: filesOf(made), gate, lockSha256 });
    // A qualified report that says more than its files do: that the counts were compared, the
    // proxies were the providers' own and every figure qualifies. It is not a valid report
    // either, and is refused before that is asked.
    const holds = { ...ALL_HOLD, ...PROXIES_HOLD };
    const better = { ...honest, ...stamp([]), evidence: { ...honest.evidence, holds } };
    expect(better.qualifies).toEqual({ cost: true, leaks: true, grades: true });
    expect(again(artifact(made, { report: bytesOf(better) }))).toEqual(DIFFERENT);
    // One that says less than its files do is not the one they give either.
    const worse = qualify({ files: filesOf({ ...made, grading: undefined }), gate, lockSha256 });
    expect(again(artifact(made, { report: bytesOf(worse) }))).toEqual(DIFFERENT);
    // The same report written another way is not the same bytes.
    expect(again(artifact(made, { report: JSON.stringify(honest) }))).toEqual(DIFFERENT);
    expect(again(artifact(made, { report: `${bytesOf(honest)}\n` }))).toEqual(DIFFERENT);
    expect(again(artifact(made, { report: "{}\n" }))).toEqual(DIFFERENT);
    expect(again(artifact(made, { report: `{"${MARKER}": ` }))).toEqual(DIFFERENT);
    // Files that were changed after the report was made, or are not the ones it was made from.
    const changed = content();
    changed.boundary.results[5].ok = false;
    expect(again(artifact(changed, { report: bytesOf(honest) }))).toEqual(DIFFERENT);
    const dropped = content();
    dropped.grading = undefined;
    expect(again(artifact(dropped, { report: bytesOf(honest) }))).toEqual(DIFFERENT);
    const moved = content({ ...JOB, runAttempt: "2" });
    expect(again(artifact(moved, { report: bytesOf(honest) }))).toEqual(DIFFERENT);
    // The same artifact under another gate file or another lock than the one it was made under.
    const under = { ...gate, digest: `sha256:${"0".repeat(64)}` };
    expect(again(artifact(made), under)).toEqual(DIFFERENT);
    expect(madeAgain({ zip: artifact(made), gate, lockSha256: "0".repeat(64) })).toEqual(DIFFERENT);
    // Another lock's digest takes the row of install.json from every report that is made: a
    // report that never had the row is what its files give under any lock, and qualifies no cost
    // or leak by it.
    const uninstalled = content();
    uninstalled.install = undefined;
    const without = madeAgain({ zip: artifact(uninstalled), gate, lockSha256: "0".repeat(64) }).report;
    expect(without.evidence.holds.install).toBe(false);
    expect(without.diagnostic.leaks).toContain("no-boundary-check");
  });

  it("is not asked without the digest of a lock", () => {
    const made = content();
    // A lock that could not be got is no lock. That is this side's fault, and no finding.
    for (const none of [undefined, null, "", "0".repeat(63), lockSha256.toUpperCase(), { sha256: lockSha256 }])
      expect(() => madeAgain({ zip: artifact(made), gate, lockSha256: none })).toThrow(
        "a lock is given as its SHA-256 digest",
      );
    expect(madeAgain({ zip: artifact(made), gate, lockSha256 }).report).toEqual(
      qualify({ files: filesOf(made), gate, lockSha256 }),
    );
  });

  it("gives no report where the artifact has none, or cannot be read", () => {
    const made = content();
    expect(again(artifact(made, { report: null }))).toEqual({ problem: "the artifact holds no qualified.json" });
    // The qualified report alone, without the files it was made from.
    const alone = zipOf([{ name: ARTIFACT.qualified, bytes: Buffer.from(bytesOf(qualified())) }]);
    expect(again(alone)).toEqual({
      problem: "the artifact's files give no qualified report: report.json is not there, or is not JSON",
    });
    // The files at the top of the archive are not the files of its evidence.
    const flat = zipOf(
      Object.entries(filesOf(made))
        .filter(([, bytes]) => bytes)
        .map(([name, bytes]) => ({ name, bytes }))
        .concat([{ name: ARTIFACT.qualified, bytes: Buffer.from(bytesOf(qualified())) }]),
    );
    expect(again(flat)).toEqual(again(alone));
    // A qualified report in place of the harness's: there is nothing to qualify.
    const already = content();
    already.report = qualified();
    expect(again(artifact(already, { report: bytesOf(qualified()) }))).toEqual({
      problem: "the artifact's files give no qualified report: report.json is a qualified report already",
    });
    // A report that is not valid: how many things are wrong with it, and nothing of them.
    const invalid = content();
    invalid.report[MARKER] = MARKER;
    const said = again(artifact(invalid, { report: bytesOf(qualified()) }));
    expect(said).toEqual({
      problem: "the artifact's files give no qualified report: report.json is not a valid report (1 wrong with it)",
    });
    // An archive that cannot be read is one thing here, whichever way it cannot.
    const ARCHIVE = { problem: "the artifact cannot be read as an archive" };
    const twice = artifact(made, { also: [{ name: ARTIFACT.qualified, bytes: Buffer.from("{}") }] });
    expect(again(twice)).toEqual(ARCHIVE);
    expect(again(Buffer.from(`not an archive, only words of some length ${MARKER}`))).toEqual(ARCHIVE);
    expect(again(Buffer.alloc(0))).toEqual(ARCHIVE);
    expect(again(`${MARKER}.zip`)).toEqual(ARCHIVE);
    // Every problem is one of the list's sentences, alone or before one of NoReport's.
    for (const { problem } of [said, ARCHIVE, DIFFERENT, again(alone), again(artifact(made, { report: null }))])
      expect(Object.values(AGAIN_PROBLEMS).some((own) => problem === own || problem.startsWith(`${own}: `))).toBe(true);
  });

  it("takes a verdict that could not be made for no finding about the artifact", () => {
    const made = content();
    // A fault of this side: it is thrown, and is neither a report nor a problem of the artifact.
    const stopped = () => {
      throw Object.assign(new Error(`jq could not be run ${MARKER}`), { code: "ENOENT" });
    };
    expect(() => madeAgain({ zip: artifact(made), gate, lockSha256, verdict: stopped })).toThrow("jq could not be run");
    // Where no verdict is asked, none is missed: an artifact with no report to make again.
    expect(madeAgain({ zip: artifact(made, { report: null }), gate, lockSha256, verdict: stopped })).toEqual({
      problem: "the artifact holds no qualified.json",
    });
  });

  it("says which it is, as a program: 0, 1, or 2 where nothing was found out", () => {
    const made = content();
    const write = (name, bytes) => {
      const path = join(scratch, name);
      writeFileSync(path, bytes);
      return path;
    };
    const ask = (...args) => {
      const ran = spawnSync(process.execPath, [program, ...args], { encoding: "utf8" });
      return [ran.status, ran.stdout, ran.stderr];
    };
    const good = write("good.zip", artifact(made));
    expect(ask("--again", good)).toEqual([
      0,
      `The artifact's qualified report is the one its files give.\n${render(qualify({ files: filesOf(made), gate, lockSha256 }))}\n`,
      "",
    ]);
    const no = "The artifact holds no report that counts: ";
    expect(ask("--again", write("bad.zip", artifact(made, { report: `{"${MARKER}": 1}\n` })))).toEqual([
      1,
      `${no}the artifact's qualified report is not the one its files give.\n`,
      "",
    ]);
    expect(ask("--again", write(`${MARKER}-words.zip`, `only words ${MARKER}`))).toEqual([
      1,
      `${no}the artifact cannot be read as an archive.\n`,
      "",
    ]);
    // Nothing was found out: a path that is not there, a directory, a link to an archive.
    const nothing = (stage, code) => [
      2,
      "",
      `Nothing was found out of the artifact: it stopped at "${stage}" (${code}).\n`,
    ];
    expect(ask("--again", join(scratch, `${MARKER}-nowhere.zip`))).toEqual(nothing("artifact", "ENOENT"));
    expect(ask("--again", scratch)).toEqual(nothing("artifact", "EINVAL"));
    const link = join(scratch, "link.zip");
    symlinkSync(good, link);
    expect(ask("--again", link)).toEqual(nothing("artifact", "ELOOP"));
    // A verdict that could not be made: no jq on the path.
    const bare = join(scratch, "only-node");
    mkdirSync(bare);
    symlinkSync(process.execPath, join(bare, "node"));
    const without = spawnSync(process.execPath, [program, "--again", good], {
      encoding: "utf8",
      env: { ...process.env, PATH: bare },
    });
    expect([without.status, without.stdout, without.stderr]).toEqual(nothing("verdicts", "ENOENT"));
    for (const args of [
      ["--again", good, "--out", join(scratch, "x.json")],
      ["--again", good, "--evidence", scratch],
      ["--again", good, "--of-another-job", good],
    ])
      expect(ask(...args)).toEqual([2, "", USAGE]);
  });
});
