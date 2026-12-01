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

import {
  JOB,
  artifactOf,
  content,
  contentWithProxies,
  filesOf,
  gate,
  lockSha256,
  proxyState,
  runWith,
} from "./memory-benchmark-evidence.js";
import { zipOf } from "./memory-benchmark-zip.js";

import { installRecord } from "../benchmarks/memory/install-agents.js";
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
import { EVIDENCE_FILES, stamp, validateReport } from "../benchmarks/memory/report.js";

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

const ALL_HOLD = { job: true, boundary: true, grading: true, outside: true, install: true, report: true };
/** Today's qualified report where every row that is built holds. */
const BEST = { cost: ["no-count-comparison", "no-provider-proxy"], leaks: [], grades: [] };
/** The reasons of a report one of whose boundary rows did not hold. */
const KEPT = {
  cost: ["no-boundary-check", "no-count-comparison", "no-provider-proxy"],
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
    expect(report.evidence.holds).toEqual({ ...ALL_HOLD, counts: false, provider: false });
    for (const name of Object.values(EVIDENCE_FILES))
      expect(report.evidence.files[name]).toBe(`sha256:${createHash("sha256").update(files[name]).digest("hex")}`);
    // This job started no proxy, so its counts were compared with nothing: its cost is diagnostic.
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

  it("makes no report where there is none to qualify", () => {
    expect(() => qualified((made) => void (made.report = undefined))).toThrow(
      "report.json is not there, or is not JSON",
    );
    expect(() => qualified((made) => void (made.report = "{"))).toThrow("report.json is not there, or is not JSON");
    expect(() => qualified((made) => void (made.report.schemaVersion = 7))).toThrow(
      "report.json is not a valid report: report.schemaVersion is not one of 8",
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

describe("memory benchmark: the proxies' counts in a qualified report", () => {
  const WITH_COUNTS = { ...ALL_HOLD, counts: true, provider: true };
  /** The qualified report of every row holding, the proxies' among them, after `change`. */
  const compared = (change = () => {}, job = JOB) => {
    const made = contentWithProxies(job);
    change(made);
    const report = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(validateReport(report)).toEqual([]);
    return report;
  };
  /** Which of the proxies' two rows hold after `change`, with every other row as it was. */
  const rows = (change) => {
    const report = compared(change);
    const { counts, provider } = report.evidence.holds;
    expect({ ...report.evidence.holds, counts: true, provider: true }).toEqual(WITH_COUNTS);
    expect(report.diagnostic.cost).toEqual([
      ...(counts ? [] : ["no-count-comparison"]),
      ...(provider ? [] : ["no-provider-proxy"]),
    ]);
    return { counts, provider };
  };
  /** Whether the row of the counts holds after `change`. */
  const counted = (change) => rows(change).counts;

  it("lets the cost qualify where each proxy counted exactly the calls the runs handed to it", () => {
    const made = contentWithProxies();
    const report = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(validateReport(report)).toEqual([]);
    expect(report.evidence.holds).toEqual(WITH_COUNTS);
    expect(report.diagnostic).toEqual({ cost: [], leaks: [], grades: [] });
    expect(report.qualifies).toEqual({ cost: true, leaks: true, grades: true });
    for (const name of ["proxy-anthropic.json", "proxy-openai.json"])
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
    // A provider no run has an agent of needs no proxy, and a proxy nobody called changes nothing.
    expect(
      counted((made) => {
        made.report.runs = [runWith({ anthropic: 7 })];
        made.proxies.openai = undefined;
      }),
    ).toBe(true);
    expect(
      counted((made) => {
        made.report.runs = [runWith({ anthropic: 7 })];
        made.proxies.openai = proxyState("openai", 0);
      }),
    ).toBe(true);
  });

  it("is still fenced by the job, which is the only reason left", () => {
    const report = compared(() => {}, { ...JOB, event: "pull_request" });
    expect(report.evidence.holds).toEqual({ ...WITH_COUNTS, job: false });
    const fence = ["not-the-scheduled-job"];
    expect(report.diagnostic).toEqual({ cost: fence, leaks: fence, grades: fence });
    expect(report.qualifies).toEqual({ cost: false, leaks: false, grades: false });
  });

  it("has no comparison where a proxy's state is missing, another's, or not its last", () => {
    const fails = (change) => counted(change) === false;
    expect(fails((made) => void (made.proxies.openai = undefined))).toBe(true);
    expect(fails((made) => void (made.proxies = undefined))).toBe(true);
    expect(fails((made) => void (made.proxies.openai = "{"))).toBe(true);
    expect(fails((made) => void (made.proxies.openai = [made.proxies.openai]))).toBe(true);
    // Of another job, of no job, of another provider.
    expect(fails((made) => void (made.proxies.anthropic.job = { ...JOB, runAttempt: "2" }))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.job = null))).toBe(true);
    expect(fails((made) => void (made.proxies.openai = proxyState("anthropic", 3)))).toBe(true);
    // Not closed yet, with a call still in flight, or stopped because a cost was not known.
    expect(fails((made) => void (made.proxies.anthropic.closed = false))).toBe(true);
    expect(fails((made) => void delete made.proxies.anthropic.closed)).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.waiting = 1))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.reservedMicroUsd = 400))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.stopped = "an answer broke off"))).toBe(true);
    // Counts that are not counts.
    expect(fails((made) => void (made.proxies.anthropic.forwarded = "7"))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.refused = null))).toBe(true);
    expect(fails((made) => void (made.proxies.anthropic.refused = { unpriced: -1 }))).toBe(true);
    expect(fails((made) => void Object.assign(made.proxies.anthropic, { forwarded: 8, refused: { x: -1 } }))).toBe(
      true,
    );
  });

  it("says where a proxy was a stand-in's, whatever it counted", () => {
    expect(rows(() => {})).toEqual({ counts: true, provider: true });
    // A stand-in proxy holds no key, and no provider billed what it counted.
    expect(rows((made) => void (made.proxies.openai.standIn = true))).toEqual({ counts: true, provider: false });
    const fenced = compared((made) => void (made.proxies.anthropic.standIn = true));
    expect(fenced.diagnostic).toEqual({ cost: ["no-provider-proxy"], leaks: [], grades: [] });
    expect(fenced.qualifies).toEqual({ cost: false, leaks: true, grades: true });
    expect(render(fenced)).toContain(
      "  does not hold  the proxies are the providers' (proxy-anthropic.json, proxy-openai.json)\n",
    );
    // A state that does not say is not taken for a provider's proxy's.
    expect(rows((made) => void delete made.proxies.openai.standIn)).toEqual({ counts: true, provider: false });
    expect(rows((made) => void (made.proxies.openai.standIn = "false"))).toEqual({ counts: true, provider: false });
    // Nor is one that is not there, is another job's or another provider's.
    const neither = { counts: false, provider: false };
    expect(rows((made) => void (made.proxies.openai = undefined))).toEqual(neither);
    expect(rows((made) => void (made.proxies.anthropic.job = { ...JOB, runAttempt: "2" }))).toEqual(neither);
    expect(rows((made) => void (made.proxies.openai = proxyState("anthropic", 3)))).toEqual(neither);
    expect(rows((made) => void (made.report.runs = []))).toEqual(neither);
    // A proxy that was the provider's and counted other calls than the runs made is that, and no more.
    expect(rows((made) => void (made.proxies.anthropic.forwarded = 8))).toEqual({ counts: false, provider: true });
    // A proxy of a provider no run has an agent of does not matter, stand-in or not.
    expect(
      rows((made) => {
        made.report.runs = [runWith({ anthropic: 7 })];
        made.proxies.openai = { ...proxyState("openai", 0), standIn: true };
      }),
    ).toEqual({ counts: true, provider: true });
  });

  it("has no comparison where the counts are not the same", () => {
    const fails = (change) => counted(change) === false;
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
    expect(fails((made) => void (made.report.runs[0].calls.openai = { sent: 3, started: 2, complete: 2 }))).toBe(true);
    expect(fails((made) => void (made.report.runs[0].calls.openai = { sent: 3, started: 3, complete: 2 }))).toBe(true);
    expect(
      fails((made) => {
        made.report.runs[0].calls.openai = { sent: 3, started: 2, complete: 2 };
        made.proxies.openai.forwarded = 2;
      }),
    ).toBe(true);
    // The two proxies' counts are not pooled.
    expect(
      fails((made) => {
        made.proxies.anthropic.forwarded = 6;
        made.proxies.openai.forwarded = 4;
      }),
    ).toBe(true);
  });

  it("has no comparison for a run that was not answered through a proxy, or for no run", () => {
    const fails = (change) => counted(change) === false;
    // What the stand-in model answers: an agent of a provider, and nothing handed to its proxy.
    expect(fails((made) => void (made.report.runs[1].calls = {}))).toBe(true);
    expect(
      fails((made) => {
        made.report.runs = [{ ...runWith({ anthropic: 7 }), calls: {} }];
        made.proxies.anthropic.forwarded = 0;
      }),
    ).toBe(true);
    // An agent of a provider no proxy can be started for.
    expect(
      fails((made) => {
        const run = runWith({ anthropic: 2 }, 1);
        run.agents.push({ ...run.agents[0], id: "local", provider: "local" });
        made.report.runs[1] = run;
      }),
    ).toBe(true);
    expect(fails((made) => void (made.report.runs = []))).toBe(true);
    // The report the counts are held against has to be this job's.
    const other = compared((made) => void (made.report.job = { ...JOB, runAttempt: "2" }));
    expect(other.evidence.holds).toMatchObject({ report: false, counts: false, provider: false });
  });

  it("holds a report to having a proxy's file for every provider its runs called", () => {
    const changed = (change) => {
      const report = structuredClone(compared());
      change(report);
      return validateReport(report);
    };
    const said =
      "report.evidence.holds.counts: the row holds only among files of one job, where every run says what it handed to the proxy of each provider it has an agent of, and that proxy's file is there";
    const provider =
      "report.evidence.holds.provider: the row holds only among files of one job, where the file of the proxy of each provider a run has an agent of is there";
    expect(changed(() => {})).toEqual([]);
    expect(changed((report) => void (report.evidence.files["proxy-openai.json"] = null))).toEqual([said, provider]);
    expect(changed((report) => void (report.runs[0].calls = { anthropic: report.runs[0].calls.anthropic }))).toEqual([
      said,
    ]);
    expect(changed((report) => void (report.runs = []))).toEqual([said, provider]);
    expect(changed((report) => void (report.evidence.files["proxy-openai.json"] = "abc"))).toContain(
      "report.evidence.files: the digest of proxy-openai.json is not a SHA-256 digest",
    );
    // What a run says it handed over is three counts for each provider, and nothing else.
    for (const calls of [
      { anthropic: { sent: 1, started: 1 } },
      { anthropic: { sent: 1, started: 1, complete: 1, more: 1 } },
      { anthropic: { sent: 1.5, started: 1, complete: 1 } },
      { anthropic: { started: 1, sent: 1, complete: 1 } },
      { anthropic: 3 },
      [],
    ])
      expect(changed((report) => void (report.runs[1].calls = calls))).toContain("report.runs[1].calls is not a calls");
  });

  it("is made again from an artifact that holds the proxies' files", () => {
    const made = contentWithProxies();
    const report = qualify({ files: filesOf(made), gate, lockSha256 });
    expect(madeAgain({ zip: artifactOf(made), gate, lockSha256 })).toEqual({ report });
    // The same report, from an artifact one of whose proxy files was changed afterwards.
    const changed = contentWithProxies();
    changed.proxies.anthropic.spentMicroUsd += 1;
    expect(madeAgain({ zip: artifactOf(changed, { report: bytesOf(report) }), gate, lockSha256 })).toEqual({
      problem: "the artifact's qualified report is not the one its files give",
    });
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
    expect(ran.stdout).toContain("  does not hold  the proxies' counts (no proxy's file is there)\n");
    expect(ran.stdout).toContain(
      "  cost: diagnostic (no-count-comparison, no-provider-proxy)\n  leaks: qualifies\n  grades: qualifies\n",
    );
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
  const artifact = artifactOf;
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
    // A qualified report that says more than its files do: a report that could be one, of
    // a job whose proxies' counts were compared, where the files hold no proxy's state.
    const compared = contentWithProxies();
    const better = qualify({ files: filesOf(compared), gate, lockSha256 });
    expect(validateReport(better)).toEqual([]);
    expect(better.qualifies).toEqual({ cost: true, leaks: true, grades: true });
    compared.proxies = undefined;
    expect(again(artifact(compared, { report: bytesOf(better) }))).toEqual(different);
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
        .filter(([, bytes]) => bytes)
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
