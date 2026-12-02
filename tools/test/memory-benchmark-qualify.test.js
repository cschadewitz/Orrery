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
import { EVIDENCE_FILES, PROXY_FILES, stamp, validateReport } from "../benchmarks/memory/report.js";
import {
  ALL_HOLD,
  JOB,
  MARKER,
  content,
  contentWithProxies,
  contentWithStandIns,
  filesOf,
  gate,
  lockSha256,
  proxyState,
  runWith,
} from "./memory-benchmark-qualify-files.js";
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
  "usage: qualify.js --evidence <dir> --out <file> | qualify.js --of-another-job <file> [--counts-compared] | qualify.js --again <artifact.zip>\n";

/** The qualified report of files that hold no proxy's state, where every other row holds. */
const BEST = { cost: ["no-count-comparison", "no-provider-proxy"], leaks: [], grades: [] };
/** What a report is told that says its counts were compared and does not show what from. */
const COUNTS_SHOWN =
  "report.evidence.holds.counts: the row holds only among files of one job, where a run has an agent, every run says what it handed to the proxy of each provider it has an agent of, and that proxy's file is there";
/** What a report is told that says its proxies were the providers' own and does not show what from. */
const PROVIDER_SHOWN =
  "report.evidence.holds.provider: the row holds only among files of one job, where a run has an agent and the file of the proxy of each provider it has an agent of is there";
/** The reasons of a report one of whose boundary rows did not hold. */
const KEPT = {
  cost: ["no-boundary-check", "no-count-comparison", "no-provider-proxy"],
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
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, counts: false, provider: false });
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
      cost: ["no-count-comparison", "no-provider-proxy", "not-the-scheduled-job"],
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
      expect(report.evidence.holds, what).toEqual({ ...ALL_HOLD, job: false, counts: false, provider: false });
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
          counts: false,
          provider: false,
        });
        expect(report.diagnostic, `${row} ${what}`).toEqual(KEPT);
        expect(validateReport(report), `${row} ${what}`).toEqual([]);
      }
      expect(qualified((made) => void (made[row] = undefined)).evidence.files[EVIDENCE_FILES[row]]).toBeNull();
    }
    // The grading check's file keeps the grades only, and by a reason of its own.
    for (const change of [(made) => void (made.grading = undefined), (made) => void (made.grading.job = another)]) {
      const report = qualified(change);
      expect(report.evidence.holds).toEqual({ ...ALL_HOLD, grading: false, counts: false, provider: false });
      expect(report.diagnostic).toEqual({ ...BEST, grades: ["no-grading-check"] });
      expect(validateReport(report)).toEqual([]);
    }
    // A report of another job is still the report: it is qualified for nothing more.
    const report = qualified((made) => void (made.report.job = another));
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, report: false, counts: false, provider: false });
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
      expect(report.evidence.holds).toEqual({ ...none, counts: false, provider: false });
      expect(report.diagnostic).toEqual({
        cost: ["no-boundary-check", "no-count-comparison", "no-provider-proxy", "not-the-scheduled-job"],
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
      cost: ["same-account", "no-boundary-check", "no-count-comparison", "no-provider-proxy"],
      leaks: ["same-account", "no-boundary-check"],
      grades: ["same-account", "no-boundary-check"],
    });
    const commits = qualified(
      (made) => void Object.assign(made.report, stamp(["no-boundary-check", "commits-inside"])),
    );
    expect(commits.evidence.holds.report).toBe(false);
    expect(commits.diagnostic.leaks).toEqual(["no-boundary-check", "commits-inside"]);
    // Nothing above was a fault of the row beside it.
    expect(qualified().evidence.holds).toEqual({ ...ALL_HOLD, counts: false, provider: false });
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
      "report.diagnostic: no-provider-proxy is named exactly when the row of provider did not hold",
    ]);
    expect(changed((report) => void Object.assign(report, stamp(["no-count-comparison"])))).toEqual([
      "report.diagnostic: no-provider-proxy is named exactly when the row of provider did not hold",
    ]);
    expect(changed((report) => void (report.evidence.holds.grading = false))).toEqual([
      "report.diagnostic: no-grading-check is named exactly when the row of grading did not hold",
    ]);
    expect(
      changed(
        (report) =>
          void Object.assign(report, stamp(["no-count-comparison", "no-provider-proxy", "not-the-scheduled-job"])),
      ),
    ).toEqual(["report.diagnostic: not-the-scheduled-job is named exactly when the row of job did not hold"]);
    // The row of the proxies' provider does not hold of files that hold no proxy's state. Said
    // to hold, it is a problem with the reason still named and with it taken off.
    expect(changed((report) => void (report.evidence.holds.provider = true))).toEqual([
      PROVIDER_SHOWN,
      "report.diagnostic: no-provider-proxy is named exactly when the row of provider did not hold",
    ]);
    const claims = (report) => {
      report.evidence.holds.provider = true;
      Object.assign(report, stamp(["no-count-comparison"]));
    };
    expect(changed(claims)).toEqual([PROVIDER_SHOWN]);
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
      changed(
        (report) =>
          void Object.assign(report, stamp(["no-boundary-check", "no-count-comparison", "no-provider-proxy"])),
      ),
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
  /** Every row holding, the proxies' two among them. */
  const WITH_COUNTS = { ...ALL_HOLD, counts: true, provider: true };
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
   * each of the cost's two reasons named exactly where its row does not hold. The row of the
   * proxies' provider is its own tests' to say (below): a change that takes a proxy's file
   * away takes both rows.
   */
  const counted = (change) => {
    const report = compared(change);
    const { counts, provider } = report.evidence.holds;
    expect({ ...report.evidence.holds, counts: true, provider: true }).toEqual(WITH_COUNTS);
    expect(report.diagnostic.cost).toEqual([
      ...(counts ? [] : ["no-count-comparison"]),
      ...(provider ? [] : ["no-provider-proxy"]),
    ]);
    return counts;
  };
  const fails = (change) => counted(change) === false;

  it("holds where each proxy counted exactly the calls the runs handed to it, and a cost qualifies only with the proxies' provider", () => {
    const made = contentWithProxies();
    const report = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(validateReport(report)).toEqual([]);
    expect(report.evidence.holds).toEqual(WITH_COUNTS);
    // Each proxy says it was its provider's own as well, so nothing is named against the cost.
    expect(report.diagnostic).toEqual({ cost: [], leaks: [], grades: [] });
    expect(report.qualifies).toEqual({ cost: true, leaks: true, grades: true });
    // The counts alone qualify no cost: of stand-ins they hold the same, and the cost is diagnostic.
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
    expect(other.evidence.holds).toMatchObject({ report: false, counts: false, provider: false });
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
    // Both rows are judged from the proxies' files, and the counts from the runs' calls as well.
    const BOTH = [COUNTS_SHOWN, PROVIDER_SHOWN];
    expect(changed(() => {})).toEqual([]);
    expect(changed((report) => void (report.evidence.files["proxy-openai.json"] = null))).toEqual(BOTH);
    expect(changed((report) => void (report.runs[0].calls = { anthropic: report.runs[0].calls.anthropic }))).toEqual([
      COUNTS_SHOWN,
    ]);
    expect(changed((report) => void (report.runs = []))).toEqual(BOTH);
    expect(changed((report) => void (report.runs = [runWith({})]))).toEqual(BOTH);
    expect(changed((report) => void (report.evidence.job = null))).toEqual(expect.arrayContaining(BOTH));
    // Each row is held to it by itself: with the other said not to hold, and its reason named.
    const only = (row, reason) => (report) => {
      report.evidence.holds[row === "counts" ? "provider" : "counts"] = false;
      Object.assign(report, stamp([reason]));
      report.evidence.files["proxy-openai.json"] = null;
    };
    expect(changed(only("counts", "no-provider-proxy"))).toEqual([COUNTS_SHOWN]);
    expect(changed(only("provider", "no-count-comparison"))).toEqual([PROVIDER_SHOWN]);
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
   * Whether the row holds after `change`, with every row of a file as it was, each of the
   * cost's two reasons named exactly where its row does not hold, and the cost qualifying
   * exactly where both do.
   */
  const own = (change) => {
    const report = judged(change);
    const { counts, provider } = report.evidence.holds;
    expect({ ...report.evidence.holds, counts: true, provider: true }).toEqual({
      ...ALL_HOLD,
      counts: true,
      provider: true,
    });
    expect(report.diagnostic).toEqual({
      cost: [...(counts ? [] : ["no-count-comparison"]), ...(provider ? [] : ["no-provider-proxy"])],
      leaks: [],
      grades: [],
    });
    expect(report.qualifies).toEqual({ cost: counts && provider, leaks: true, grades: true });
    return provider;
  };
  const fails = (change) => own(change) === false;
  /** The same, and the counts still hold: what was changed is what the proxy says it was, and nothing else. */
  const alone = (change) => {
    const report = judged(change);
    expect(report.evidence.holds.counts).toBe(true);
    return report.evidence.holds.provider === false;
  };

  it("holds where every proxy says, in this job's files, that it was its provider's own", () => {
    expect(own(() => {})).toBe(true);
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
    expect(other.evidence.holds).toMatchObject({ report: false, counts: false, provider: false });
    expect(judged((made) => void (made.job = undefined)).evidence.holds.provider).toBe(false);
  });

  it("judges every proxy whose file is there, and the proxy of every provider a run has an agent of", () => {
    // A provider no run has an agent of needs no proxy. But a proxy nobody called, whose file
    // is there, is judged like the others: a stand-in among the job's proxies is one.
    const one = (openai) => (made) => {
      made.report.runs = [runWith({ anthropic: 7 })];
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
      expect(report.diagnostic.cost).toEqual(["no-count-comparison"]);
      expect(report.qualifies.cost).toBe(false);
    }
  });

  it("is fenced by the job like every row", () => {
    const report = judged(() => {}, { ...JOB, event: "pull_request" });
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, job: false, counts: true, provider: true });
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
    expect(ran.stdout).toContain("  does not hold  the proxies are the providers' own (no proxy's file is there)\n");
    expect(ran.stdout).toContain(
      "  cost: diagnostic (no-count-comparison, no-provider-proxy)\n  leaks: qualifies\n  grades: qualifies\n",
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
    expect(counted.stdout).toContain(
      "  holds          the proxies are the providers' own (proxy-anthropic.json, proxy-openai.json)\n",
    );
    expect(counted.stdout).toContain("  cost: qualifies\n  leaks: qualifies\n  grades: qualifies\n");
    // And of stand-ins the counts hold and the other row does not, by the same program.
    const standIns = contentWithStandIns();
    const stood = run("--evidence", directory("job-with-stand-ins", standIns), "--out", join(scratch, "stood.json"));
    expect([stood.status, stood.stderr]).toEqual([0, ""]);
    expect(readFileSync(join(scratch, "stood.json"), "utf8")).toBe(
      bytesOf(qualify({ files: filesOf(standIns), gate, lockSha256 })),
    );
    expect(stood.stdout).toContain("  holds          the proxies' counts (proxy-anthropic.json, proxy-openai.json)\n");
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
    expect(report.evidence.holds).toMatchObject({ counts: true, provider: true });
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
    // The report every figure of which qualifies is a valid report, so it is not refused for
    // what it says. It is refused where the files beside it do not give it: here the proxies'
    // files are stand-ins', or say nothing of what the proxy was, and all else is the same.
    const claims = qualify({ files: filesOf(contentWithProxies()), gate, lockSha256 });
    expect(validateReport(claims)).toEqual([]);
    expect(claims.qualifies).toEqual({ cost: true, leaks: true, grades: true });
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
    expect(honest.evidence.holds).toMatchObject({ counts: true, provider: false });
    expect(honest.qualifies).toEqual({ cost: false, leaks: true, grades: true });
    // A stand-in's files beside a report made by hand, with the row said to hold and the
    // digests of those very files: it is valid, and it is not what the files give.
    const byHand = structuredClone(honest);
    byHand.evidence.holds.provider = true;
    Object.assign(byHand, stamp([]));
    expect(validateReport(byHand)).toEqual([]);
    expect(byHand.qualifies).toEqual({ cost: true, leaks: true, grades: true });
    expect(again(artifact(standIns, { report: bytesOf(byHand) }))).toEqual(DIFFERENT);
  });

  it("gives no report where the one in the artifact is not the one its files give", () => {
    const made = content();
    const honest = qualify({ files: filesOf(made), gate, lockSha256 });
    // A qualified report that says more than its files do: that the counts were compared, the
    // proxies were the providers' own and every figure qualifies. It is not a valid report
    // either, and is refused before that is asked.
    const holds = { ...ALL_HOLD, counts: true, provider: true };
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
