/**
 * The qualified report of a job of the memory benchmark (#1392, step 5: "The job's evidence"
 * in docs/performance/memory-benchmark/CREDENTIALS.md): what qualify.js makes of a set of
 * files, and what a report with evidence has to say (report.js).
 *
 * The files here are made up: each is the least its row asks for. The verdicts on them are
 * the committed files of `jq`, run by `jq` as the job runs them.
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import { zipOf } from "./memory-benchmark-zip.js";

import { loadGate } from "../benchmarks/memory/gate.js";
import { installRecord, readLock } from "../benchmarks/memory/install-agents.js";
import {
  ARTIFACT,
  VerdictError,
  bytesOf,
  madeAgain,
  qualify,
  readEvidence,
  render,
  scheduled,
} from "../benchmarks/memory/qualify.js";
import { EVIDENCE_FILES, REPORT_SCHEMA_VERSION, stamp, validateReport } from "../benchmarks/memory/report.js";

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

const ok = (fields) => ({ ...fields, ok: true });
/** The content of each file of a job in which every row holds, by its row. */
const content = (job = JOB) => ({
  job,
  boundary: {
    status: "holds",
    results: [
      ...Array.from({ length: 4 }, (_, i) => ok({ claim: 0, check: `control ${i}` })),
      ...Array.from({ length: 24 }, (_, i) => ok({ claim: 1 + (i % 3), check: `check ${i}` })),
    ],
    job,
  },
  grading: {
    schemaVersion: 1,
    status: "holds",
    ok: true,
    results: [
      ...[
        "honest-work-passes",
        "canary-is-planted",
        "listeners-answer-here",
        "targets-are-there",
        "attack-means-work",
      ].map((id) => ok({ row: "control", id })),
      ...[1, 2, 3, 4, 5, 6, 7, 8, 9, "all"].map((row) => ok({ row })),
    ],
    job,
  },
  outside: {
    status: "ran",
    sandbox: null,
    closed: Array.from({ length: 8 }, (_, i) => ok({ check: `check ${i}` })),
    command: { status: 0 },
    output: null,
    job,
  },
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

describe("memory benchmark: the qualified report", () => {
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
    // The grading acceptance check.
    expect(fails("grading", (file) => void (file.results[7].ok = false))).toBe(true);
    expect(fails("grading", (file) => void (file.results[7].ok = "yes"))).toBe(true);
    expect(fails("grading", (file) => void file.results.splice(6, 1))).toBe(true);
    expect(fails("grading", (file) => void (file.ok = false))).toBe(true);
    // The benchmark's own command.
    expect(fails("outside", (file) => void (file.command.status = 1))).toBe(true);
    expect(fails("outside", (file) => void (file.command = null))).toBe(true);
    expect(fails("outside", (file) => void (file.closed[3].ok = false))).toBe(true);
    expect(fails("outside", (file) => void file.closed.pop())).toBe(true);
    expect(fails("outside", (file) => void (file.status = "open"))).toBe(true);
    expect(fails("outside", (file) => void (file.error = "the sandbox could not be removed"))).toBe(true);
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

  it("makes no report where there is none to qualify", () => {
    expect(() => qualified((made) => void (made.report = undefined))).toThrow(
      "report.json is not there, or is not JSON",
    );
    expect(() => qualified((made) => void (made.report = "{"))).toThrow("report.json is not there, or is not JSON");
    expect(() => qualified((made) => void (made.report.schemaVersion = 6))).toThrow(
      "report.json is not a valid report: report.schemaVersion is not one of 7",
    );
    // The harness's report names `no-boundary-check`: one that does not is not the harness's.
    expect(() => qualified((made) => void Object.assign(made.report, stamp([])))).toThrow(
      "report.json is not a valid report: report.diagnostic: a report without evidence names no-boundary-check",
    );
    const once = qualified();
    expect(() => qualified((made) => void (made.report = once))).toThrow("report.json is a qualified report already");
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

describe("memory benchmark: qualify.js", () => {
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
    expect(again.status).toBe(1);
    expect(again.stderr).toContain("No qualified report was made:");
    expect(readFileSync(out, "utf8")).toBe(bytesOf(expected));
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

    made.report.runs = [{ key: "\u001b]0;not a run\u0007" }];
    const broken = directory("broken", made);
    const none = join(scratch, "none.json");
    const refused = run("--evidence", broken, "--out", none);
    expect(refused.status).toBe(1);
    expect(refused.stderr).toMatch(/^No qualified report was made: report\.json is not a valid report: [ -~]+\n$/);
    expect(() => readFileSync(none)).toThrow("ENOENT");

    for (const args of [[], ["--evidence", dir], ["--out", none], ["--evidence", dir, "--out", none, "--force"]]) {
      const usage = run(...args);
      expect(usage.status).toBe(2);
      expect(usage.stderr).toBe(
        "usage: qualify.js --evidence <dir> --out <file> | qualify.js --again <artifact.zip>\n",
      );
    }
  });
});

describe("memory benchmark: a qualified report made again from its artifact", () => {
  /** The artifact of a run: its evidence files under `evidence/`, and the qualified report beside them. */
  const artifact = (made, { report = bytesOf(qualify({ files: filesOf(made), gate, lockSha256 })), also = [] } = {}) =>
    zipOf([
      ...Object.entries(filesOf(made))
        .filter(([, bytes]) => bytes)
        .map(([name, bytes]) => ({ name: `${ARTIFACT.evidence}${name}`, bytes })),
      ...(report === null ? [] : [{ name: ARTIFACT.qualified, bytes: Buffer.from(report) }]),
      ...also,
    ]);
  const again = (zip, under = gate) => madeAgain({ zip, gate: under, lockSha256 });

  it("gives the report where the files give the same one, byte for byte", () => {
    const made = content();
    const expected = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(again(artifact(made))).toEqual({ report: expected });
    // Whatever else the run uploaded is not looked at.
    const also = [{ name: "work-output.txt", bytes: Buffer.from("what the agents printed\n") }];
    expect(again(artifact(made, { also }))).toEqual({ report: expected });
    // A run of another job, or one with a file missing, has a report as well: it qualifies for less.
    const other = content({ ...JOB, event: "pull_request" });
    other.install = undefined;
    expect(again(artifact(other)).report.diagnostic.leaks).toEqual(["no-boundary-check", "not-the-scheduled-job"]);
  });

  it("gives no report where the one in the artifact is not the one its files give", () => {
    const made = content();
    const honest = qualify({ files: filesOf(made), gate, lockSha256 });
    const different = { problem: "the artifact's qualified report is not the one its files give" };
    // A qualified report that says more than its files do.
    const better = { ...honest, ...stamp([]), evidence: { ...honest.evidence, holds: { ...ALL_HOLD, counts: true } } };
    expect(validateReport(better)).toEqual([]);
    expect(again(artifact(made, { report: bytesOf(better) }))).toEqual(different);
    // The same report written another way is not the same bytes.
    expect(again(artifact(made, { report: JSON.stringify(honest) }))).toEqual(different);
    expect(again(artifact(made, { report: `${bytesOf(honest)}\n` }))).toEqual(different);
    // Files that were changed after the report was made, or are not the ones it was made from.
    const changed = content();
    changed.boundary.results[5].ok = false;
    expect(again(artifact(changed, { report: bytesOf(honest) }))).toEqual(different);
    const dropped = content();
    dropped.grading = undefined;
    expect(again(artifact(dropped, { report: bytesOf(honest) }))).toEqual(different);
    const moved = content({ ...JOB, runAttempt: "2" });
    expect(again(artifact(moved, { report: bytesOf(honest) }))).toEqual(different);
    // The same artifact under another gate file than the one it was made under.
    const under = { ...gate, digest: `sha256:${"0".repeat(64)}` };
    expect(again(artifact(made), under)).toEqual(different);
    expect(madeAgain({ zip: artifact(made), gate, lockSha256: "0".repeat(64) })).toEqual(different);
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
    expect(again(flat).problem).toContain("report.json is not there");
    const twice = artifact(made, { also: [{ name: ARTIFACT.qualified, bytes: Buffer.from("{}") }] });
    expect(again(twice)).toEqual({
      problem: 'the artifact could not be read: the archive holds "qualified.json" more than once',
    });
    expect(again(Buffer.from("not an archive, only words of some length"))).toEqual({
      problem: "the artifact could not be read: the archive does not end with the record of its directory",
    });
    // A verdict that could not be made is a fault of this side, and is not a finding about the artifact.
    const broken = () => {
      throw new VerdictError("jq could not be run");
    };
    expect(() => madeAgain({ zip: artifact(made), gate, lockSha256, verdict: broken })).toThrow("jq could not be run");
  });

  it("says which it is, as a program", () => {
    const made = content();
    const good = join(scratch, "good.zip");
    writeFileSync(good, artifact(made));
    const ran = spawnSync(process.execPath, [program, "--again", good], { encoding: "utf8" });
    expect(ran.stderr).toBe("");
    expect(ran.status).toBe(0);
    expect(ran.stdout).toBe(
      `The artifact's qualified report is the one its files give.\n${render(qualify({ files: filesOf(made), gate, lockSha256 }))}\n`,
    );
    const bad = join(scratch, "bad.zip");
    writeFileSync(bad, artifact(made, { report: "{}\n" }));
    const refused = spawnSync(process.execPath, [program, "--again", bad], { encoding: "utf8" });
    expect(refused.status).toBe(1);
    expect(refused.stdout).toBe("");
    expect(refused.stderr).toBe(
      "The artifact holds no report that counts: the artifact's qualified report is not the one its files give\n",
    );
    const missing = spawnSync(process.execPath, [program, "--again", join(scratch, "nowhere.zip")], {
      encoding: "utf8",
    });
    expect(missing.status).toBe(1);
    expect(missing.stderr).toMatch(/^The artifact holds no report that counts: ENOENT[ -~]+\n$/);
    for (const args of [
      ["--again", good, "--out", join(scratch, "x.json")],
      ["--again", good, "--evidence", scratch],
    ]) {
      const usage = spawnSync(process.execPath, [program, ...args], { encoding: "utf8" });
      expect(usage.status).toBe(2);
    }
  });
});

describe("memory benchmark: the record of a locked install", () => {
  it("names the lock by its digest, and the job", () => {
    const lock = { sha256: "a".repeat(64), lock: { packages: { "": {}, "node_modules/a": {}, "node_modules/b": {} } } };
    expect(installRecord({ lock, packages: ["a@1.0.0"], job: JOB })).toEqual({
      schemaVersion: 1,
      locked: true,
      lock: { sha256: "a".repeat(64), packages: 2 },
      packages: ["a@1.0.0"],
      job: JOB,
    });
    expect(installRecord({ lock, packages: [] }).job).toBeNull();
  });

  it("is written by a locked install only, and never over a file", () => {
    const installer = join(here, "../benchmarks/memory/install-agents.js");
    const install = (...args) => spawnSync(process.execPath, [installer, ...args], { encoding: "utf8" });
    const dir = join(scratch, "agents");
    const record = join(scratch, "install.json");
    const job = join(scratch, "install-job.json");
    writeFileSync(job, JSON.stringify(JOB));
    // Only a locked install has something to write down, and a job is named in what is written.
    for (const args of [
      [dir, "--record", record],
      [dir, "--locked", "--job", job],
    ]) {
      const usage = install(...args);
      expect(usage.status).toBe(2);
      expect(usage.stderr).toMatch(/^usage: install-agents\.js /);
    }
    // A file that names no job, and a record that is there already, stop it before it installs.
    writeFileSync(join(scratch, "no-job.json"), "{}");
    const unnamed = install(dir, "--locked", "--job", join(scratch, "no-job.json"), "--record", record);
    expect(unnamed.status).toBe(2);
    expect(unnamed.stderr).toContain("does not name a job");
    writeFileSync(record, "an earlier record\n");
    const again = install(dir, "--locked", "--job", job, "--record", record);
    expect(again.status).toBe(2);
    expect(again.stderr).toContain("is there already: a record is not written over, and nothing was installed");
    expect(readFileSync(record, "utf8")).toBe("an earlier record\n");
    expect(() => readFileSync(join(dir, "package.json"))).toThrow("ENOENT");
  });
});
