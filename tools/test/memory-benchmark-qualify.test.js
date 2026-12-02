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
 * (memory-benchmark-verdicts.js).
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import { loadGate } from "../benchmarks/memory/gate.js";
import { installRecord, readLock } from "../benchmarks/memory/install-agents.js";
import {
  JUDGED_ROWS,
  NoReport,
  bytesOf,
  jqVerdict,
  ofAnotherJob,
  qualify,
  readEvidence,
  render,
  scheduled,
} from "../benchmarks/memory/qualify.js";
import { EVIDENCE_FILES, REPORT_SCHEMA_VERSION, stamp, validateReport } from "../benchmarks/memory/report.js";
import { hasJq, unlisted, whereVerified, written } from "./memory-benchmark-verdicts.js";

const here = dirname(fileURLToPath(import.meta.url));
const program = join(here, "../benchmarks/memory/qualify.js");
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-qualify-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const gate = loadGate();
const lockSha256 = readLock().sha256;

/** A job of the scheduled workflow on the main branch. */
const JOB = {
  repository: "someone/Some.Repo",
  workflow: "someone/Some.Repo/.github/workflows/memory-benchmark.yml@refs/heads/main",
  runId: "46654791303",
  runAttempt: "1",
  sha: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
  ref: "refs/heads/main",
  event: "schedule",
};
/** Text that is in nothing the program prints of a file it could not take. */
const MARKER = "MARKER-5d02e8b4";

/** The content of each file of a job in which every row holds, by its row. */
const content = (job = JOB) => ({
  job,
  boundary: { ...written("boundary-report.json"), job },
  grading: { ...written("grading-report.json"), job },
  outside: { ...written("outside-report.json"), job },
  install: installRecord({
    lock: { sha256: lockSha256, lock: { packages: { "": {}, "node_modules/runtime": {} } } },
    packages: ["runtime@0.9.0"],
    job,
  }),
  report: {
    schemaVersion: REPORT_SCHEMA_VERSION,
    benchmark: "memory",
    gate: { revision: gate.revision, digest: gate.digest },
    job,
    evidence: null,
    ...stamp(["no-boundary-check"]),
    runs: [],
    volatile: {
      recordedAt: "2026-12-01T00:00:00.000Z",
      wallMs: 1,
      machine: { platform: "linux", release: "6", node: "v24.0.0", cpu: null, cpus: 4 },
    },
  },
});

/** The files of `made` (rows to content): a row that is undefined is a file that is not there. */
const filesOf = (made) =>
  Object.fromEntries(
    Object.entries(EVIDENCE_FILES).map(([row, name]) => [
      name,
      made[row] === undefined
        ? null
        : Buffer.from(typeof made[row] === "string" ? made[row] : JSON.stringify(made[row])),
    ]),
  );
/** The qualified report of every row holding, after `change` has been made to the content. */
const qualified = (change = () => {}, job = JOB) => {
  const made = content(job);
  change(made);
  return qualify({ files: filesOf(made), gate, lockSha256 });
};

const ALL_HOLD = { job: true, boundary: true, grading: true, outside: true, install: true, report: true };
/** Today's qualified report where every row that is built holds. */
const BEST = { cost: ["no-count-comparison"], leaks: [], grades: [] };
/** The reasons of a report one of whose boundary rows did not hold. */
const KEPT = {
  cost: ["no-boundary-check", "no-count-comparison"],
  leaks: ["no-boundary-check"],
  grades: ["no-boundary-check"],
};

whereVerified();

// What a job that is not the scheduled one asks of the qualified report it made. The reports
// here are made with every verdict given as holding, so nothing in this part asks jq: what is
// tried is the question, and not the verdicts.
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
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, job: false, counts: false });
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
    const asked = (name, program) => {
      const file = join(scratch, `${name}.jq`);
      writeFileSync(file, program);
      try {
        return jqVerdict("boundary", { any: "value" }, { boundary: file });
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
      expect(usage.stderr).toBe(
        "usage: qualify.js --evidence <dir> --out <file> | qualify.js --of-another-job <file>\n",
      );
    }
  });
});
