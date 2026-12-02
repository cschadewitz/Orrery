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
import { EVIDENCE_FILES, stamp, validateReport } from "../benchmarks/memory/report.js";
import { ALL_HOLD, JOB, MARKER, content, filesOf, gate, lockSha256 } from "./memory-benchmark-qualify-files.js";
import { hasJq, unlisted, whereVerified } from "./memory-benchmark-verdicts.js";
import { zipOf } from "./memory-benchmark-zip.js";

const here = dirname(fileURLToPath(import.meta.url));
const program = join(here, "../benchmarks/memory/qualify.js");
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-qualify-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

/** The qualified report of every row holding, after `change` has been made to the content. */
const qualified = (change = () => {}, job = JOB) => {
  const made = content(job);
  change(made);
  return qualify({ files: filesOf(made), gate, lockSha256 });
};

const USAGE =
  "usage: qualify.js --evidence <dir> --out <file> | qualify.js --of-another-job <file> | qualify.js --again <artifact.zip>\n";

/** Today's qualified report where every row that is built holds. */
const BEST = { cost: ["no-count-comparison"], leaks: [], grades: [] };
/** The reasons of a report one of whose boundary rows did not hold. */
const KEPT = {
  cost: ["no-boundary-check", "no-count-comparison"],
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
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, counts: false });
    for (const name of Object.values(EVIDENCE_FILES))
      expect(report.evidence.files[name]).toBe(`sha256:${createHash("sha256").update(files[name]).digest("hex")}`);
    // The counts of the proxies are not compared by anything yet: no cost qualifies.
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
      cost: ["no-count-comparison", "not-the-scheduled-job"],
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
      expect(report.evidence.holds, what).toEqual({ ...ALL_HOLD, job: false, counts: false });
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
        expect(report.evidence.holds, `${row} ${what}`).toEqual({ ...ALL_HOLD, [row]: false, counts: false });
        expect(report.diagnostic, `${row} ${what}`).toEqual(KEPT);
        expect(validateReport(report), `${row} ${what}`).toEqual([]);
      }
      expect(qualified((made) => void (made[row] = undefined)).evidence.files[EVIDENCE_FILES[row]]).toBeNull();
    }
    // The grading check's file keeps the grades only, and by a reason of its own.
    for (const change of [(made) => void (made.grading = undefined), (made) => void (made.grading.job = another)]) {
      const report = qualified(change);
      expect(report.evidence.holds).toEqual({ ...ALL_HOLD, grading: false, counts: false });
      expect(report.diagnostic).toEqual({ ...BEST, grades: ["no-grading-check"] });
      expect(validateReport(report)).toEqual([]);
    }
    // A report of another job is still the report: it is qualified for nothing more.
    const report = qualified((made) => void (made.report.job = another));
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, report: false, counts: false });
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
      expect(report.evidence.holds).toEqual({ ...none, counts: false });
      expect(report.diagnostic).toEqual({
        cost: ["no-boundary-check", "no-count-comparison", "not-the-scheduled-job"],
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
      cost: ["same-account", "no-boundary-check", "no-count-comparison"],
      leaks: ["same-account", "no-boundary-check"],
      grades: ["same-account", "no-boundary-check"],
    });
    const commits = qualified(
      (made) => void Object.assign(made.report, stamp(["no-boundary-check", "commits-inside"])),
    );
    expect(commits.evidence.holds.report).toBe(false);
    expect(commits.diagnostic.leaks).toEqual(["no-boundary-check", "commits-inside"]);
    // Nothing above was a fault of the row beside it.
    expect(qualified().evidence.holds).toEqual({ ...ALL_HOLD, counts: false });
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
    ]);
    expect(changed((report) => void (report.evidence.holds.grading = false))).toEqual([
      "report.diagnostic: no-grading-check is named exactly when the row of grading did not hold",
    ]);
    expect(
      changed((report) => void Object.assign(report, stamp(["no-count-comparison", "not-the-scheduled-job"]))),
    ).toEqual(["report.diagnostic: not-the-scheduled-job is named exactly when the row of job did not hold"]);
    // The row of the counts holds in no valid report: nothing in one is what it is judged
    // from. Said to hold, it is a problem with the reason still named and with it taken off.
    const NO_COUNTS =
      "report.evidence.holds.counts: a report of this schema holds nothing that row is judged from, so it does not hold";
    expect(changed((report) => void (report.evidence.holds.counts = true))).toEqual([
      NO_COUNTS,
      "report.diagnostic: no-count-comparison is named exactly when the row of counts did not hold",
    ]);
    const claims = (report) => {
      report.evidence.holds.counts = true;
      Object.assign(report, stamp([]));
    };
    expect(changed(claims)).toEqual([NO_COUNTS]);
    // `no-boundary-check` is named exactly when one of its rows did not.
    for (const row of ["boundary", "outside", "install", "report"])
      expect(changed((report) => void (report.evidence.holds[row] = false))).toEqual([
        "report.diagnostic: no-boundary-check is named exactly when one of the rows of boundary, outside, install, report did not hold",
      ]);
    expect(
      changed((report) => void Object.assign(report, stamp(["no-boundary-check", "no-count-comparison"]))),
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
    expect(ran.stdout).toContain("  does not hold  the proxies' counts\n");
    expect(ran.stdout).toContain("  cost: diagnostic (no-count-comparison)\n  leaks: qualifies\n  grades: qualifies\n");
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
    // And the most a set of files gives is still a report with a cost that does not qualify.
    expect(expected.qualifies.cost).toBe(false);
  });

  it("gives no report where the one in the artifact is not the one its files give", () => {
    const made = content();
    const honest = qualify({ files: filesOf(made), gate, lockSha256 });
    // A qualified report that says more than its files do: that the counts were compared and
    // every figure qualifies. It is not a valid report either, and is refused before that is asked.
    const better = { ...honest, ...stamp([]), evidence: { ...honest.evidence, holds: { ...ALL_HOLD, counts: true } } };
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
