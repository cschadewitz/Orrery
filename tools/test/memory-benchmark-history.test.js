/**
 * Which run an artifact is of, and whether the run has a report the gate is given (#1392,
 * step 5): tools/benchmarks/memory/history.js. GitHub's listings here are objects that are
 * made up, in the shape GitHub's API gives a run and an artifact; the archives are made up
 * in memory (memory-benchmark-zip.js) of files that are made up (memory-benchmark-qualify-
 * files.js); and a lock is a few bytes. Nothing here asks GitHub, and no file is of a run.
 *
 * Every verdict is given as holding, so nothing in this file asks jq: what is tried is which
 * run a report is taken for, and not the verdicts, which have their own tests. These tests run
 * wherever `pnpm test` does.
 */
import { describe, expect, it } from "vitest";

import { compareRun, evaluateGate, evaluateRun, uncounted } from "../benchmarks/memory/gate.js";
import {
  HISTORY_EVENT,
  HISTORY_PROBLEMS,
  SCHEDULED_ARTIFACT,
  artifactToRead,
  entryOf,
  jobOfRun,
  reportOf,
  scheduledRun,
} from "../benchmarks/memory/history.js";
import { AGAIN_PROBLEMS, ARTIFACT_BYTES, bytesOf } from "../benchmarks/memory/qualify.js";
import {
  LOCK,
  LOCK_SHA256,
  OTHER_LOCK,
  archiveOf,
  digestOf,
  holds,
  listingOf,
  made,
  qualified,
  runOf,
  sha256,
} from "./memory-benchmark-history-files.js";
import {
  JOB,
  MARKER,
  content,
  contentWithProxies,
  filesOf,
  gate,
  lockSha256,
} from "./memory-benchmark-qualify-files.js";

/** Everything `reportOf` is given for a run whose files are `files`, with what is `changed`. */
const given = (files = made(), changed = {}) => {
  const run = runOf();
  const archive = archiveOf(files);
  return { run, artifacts: [listingOf(run, archive)], archive, lock: LOCK, gate, verdict: holds, ...changed };
};
const OWN = [...Object.values(HISTORY_PROBLEMS), ...Object.values(AGAIN_PROBLEMS)];

describe("memory benchmark: which run GitHub lists", () => {
  it("says a run's job as the run's own files say it", () => {
    expect(jobOfRun(runOf())).toEqual(JOB);
    const topic = { ...JOB, event: "workflow_dispatch", ref: "refs/heads/topic/one", runAttempt: "3" };
    topic.workflow = "someone/Some.Repo/.github/workflows/memory-benchmark-agents.yml@refs/heads/topic/one";
    expect(jobOfRun(runOf(topic))).toEqual(topic);
    // A listing that does not say is no job.
    for (const missing of ["id", "run_attempt", "head_sha", "head_branch", "event", "path", "repository"])
      expect([missing, jobOfRun(runOf(JOB, { [missing]: undefined }))]).toEqual([missing, null]);
    expect(jobOfRun(runOf(JOB, { id: JOB.runId }))).toBeNull();
    expect(jobOfRun(runOf(JOB, { run_attempt: 0 }))).toBeNull();
    expect(jobOfRun(null)).toBeNull();
  });

  it("takes for a run of the history only one the schedule started, on the main branch", () => {
    expect(HISTORY_EVENT).toBe("schedule");
    expect(scheduledRun(runOf(), JOB.repository)).toBe(true);
    // A run a person started, of the same workflow on the same branch, is not one.
    expect(scheduledRun(runOf(JOB, { event: "workflow_dispatch" }), JOB.repository)).toBe(false);
    for (const [what, change] of Object.entries({
      "a pull request's": { event: "pull_request" },
      "a push's": { event: "push" },
      "no event": { event: undefined },
      "another branch": { head_branch: "topic" },
      "another workflow": { path: ".github/workflows/memory-benchmark-agents.yml" },
      "a workflow named alike": { path: ".github/workflows/memory-benchmark.yml.yml" },
      "another repository": { repository: { full_name: "someone/Other" } },
      "a fork's head": { head_repository: { full_name: "other/Some.Repo" } },
      "no head repository": { head_repository: null },
      "not completed": { status: "in_progress" },
      "no status": { status: undefined },
      "no id": { id: undefined },
    }))
      expect([what, scheduledRun(runOf(JOB, change), JOB.repository)]).toEqual([what, false]);
    // And only of the repository that is asked about.
    expect(scheduledRun(runOf(), "someone/Other")).toBe(false);
    expect(scheduledRun(runOf(), undefined)).toBe(false);
    expect(scheduledRun(null, JOB.repository)).toBe(false);
    // A run that failed or was cancelled is a run of the history like any other.
    for (const conclusion of ["failure", "cancelled", "timed_out", null])
      expect(scheduledRun(runOf(JOB, { conclusion }), JOB.repository)).toBe(true);
  });
});

describe("memory benchmark: which artifact of a run is read", () => {
  const run = runOf();
  const zip = archiveOf(made());
  const read = (artifacts, options, of = run) => artifactToRead(of, artifacts, options);

  it("is the one artifact of the name that GitHub lists under the run", () => {
    const listed = listingOf(run, zip);
    expect(read([listed])).toEqual({ artifact: { id: listed.id, digest: digestOf(zip), size: zip.length } });
    // Artifacts of other names beside it are not looked at.
    const beside = listingOf(run, zip, { id: 7, name: "coverage", expired: true, digest: null });
    expect(read([beside, listed, null, MARKER])).toEqual(read([listed]));
    // Another name can be asked for, and then that one is the one.
    expect(read([beside, listed], { name: "memory-benchmark-agents" })).toEqual({ problem: HISTORY_PROBLEMS.none });
  });

  it("is none where GitHub's listing does not make it this run's, whole and unexpired", () => {
    const refused = (more, options) => read([listingOf(run, zip, more)], options).problem;
    expect(read([])).toEqual({ problem: HISTORY_PROBLEMS.none });
    expect(read(undefined)).toEqual({ problem: HISTORY_PROBLEMS.none });
    expect(read([listingOf(run, zip, { name: "memory-benchmark-2" })])).toEqual({ problem: HISTORY_PROBLEMS.none });
    // Two of the name: neither is picked.
    expect(read([listingOf(run, zip), listingOf(run, zip, { id: 15573254475 })])).toEqual({
      problem: HISTORY_PROBLEMS.several,
    });
    expect(refused({ id: "15573254474" })).toBe(HISTORY_PROBLEMS.artifact);
    expect(refused({ id: 0 })).toBe(HISTORY_PROBLEMS.artifact);
    // Whether it has expired is asked as a literal: a listing that does not say is not read.
    expect(refused({ expired: undefined })).toBe(HISTORY_PROBLEMS.artifact);
    expect(refused({ expired: "false" })).toBe(HISTORY_PROBLEMS.artifact);
    expect(refused({ expired: true })).toBe(HISTORY_PROBLEMS.expired);
    // Listed under another run, or another commit of this one, or under none.
    expect(refused({ workflow_run: { id: run.id + 1, head_sha: run.head_sha } })).toBe(HISTORY_PROBLEMS.other);
    expect(refused({ workflow_run: { id: run.id, head_sha: "0".repeat(40) } })).toBe(HISTORY_PROBLEMS.other);
    expect(refused({ workflow_run: { id: String(run.id), head_sha: run.head_sha } })).toBe(HISTORY_PROBLEMS.other);
    expect(refused({ workflow_run: null })).toBe(HISTORY_PROBLEMS.other);
    // Made before the run began, or at no time that is said.
    expect(refused({ created_at: "2026-12-01T09:17:04Z" })).toBe(HISTORY_PROBLEMS.early);
    expect(refused({ created_at: undefined })).toBe(HISTORY_PROBLEMS.early);
    expect(refused({ created_at: MARKER })).toBe(HISTORY_PROBLEMS.early);
    expect(refused({ created_at: run.run_started_at })).toBeUndefined();
    // No digest of the archive, or one that is not a SHA-256 digest: nothing to hold the archive to.
    for (const digest of [undefined, null, "", sha256(zip), `sha512:${"0".repeat(128)}`, digestOf(zip).toUpperCase()])
      expect([digest, refused({ digest })]).toEqual([digest, HISTORY_PROBLEMS.undigested]);
    // Larger than is read, or of no size that is said.
    expect(refused({ size_in_bytes: ARTIFACT_BYTES + 1 })).toBe(HISTORY_PROBLEMS.large);
    expect(refused({ size_in_bytes: ARTIFACT_BYTES })).toBeUndefined();
    expect(refused({ size_in_bytes: zip.length }, { limit: zip.length - 1 })).toBe(HISTORY_PROBLEMS.large);
    expect(refused({ size_in_bytes: zip.length }, { limit: zip.length })).toBeUndefined();
    for (const size of [undefined, -1, 1.5, "10"])
      expect([size, refused({ size_in_bytes: size })]).toEqual([size, HISTORY_PROBLEMS.large]);
  });

  it("is none of a run that GitHub does not list as ended in success, whatever is listed under it", () => {
    const listed = [listingOf(run, zip)];
    expect(read(listed).artifact.id).toBe(listed[0].id);
    for (const conclusion of [
      ...["failure", "cancelled", "timed_out", "skipped", "neutral", "action_required", "stale", "startup_failure"],
      ...[null, undefined, "", "SUCCESS", "success ", true, ["success"]],
    ])
      expect([conclusion, read(listed, undefined, runOf(JOB, { conclusion }))]).toEqual([
        conclusion,
        { problem: HISTORY_PROBLEMS.ended },
      ]);
    // A run that has not ended has no conclusion to go by, and is not taken at one it gives.
    for (const status of ["in_progress", "queued", "waiting", undefined, null])
      expect([status, read(listed, undefined, runOf(JOB, { status }))]).toEqual([
        status,
        { problem: HISTORY_PROBLEMS.ended },
      ]);
  });

  it("is none of a run that was started again, or that GitHub's listing does not say enough of", () => {
    const again = runOf({ ...JOB, runAttempt: "2" });
    expect(read([listingOf(again, zip)], undefined, again)).toEqual({ problem: HISTORY_PROBLEMS.again });
    for (const change of [
      { run_started_at: undefined },
      { run_started_at: MARKER },
      { head_sha: undefined },
      { id: 0 },
    ]) {
      const vague = runOf(JOB, change);
      expect(read([listingOf(run, zip)], undefined, vague)).toEqual({ problem: HISTORY_PROBLEMS.run });
    }
    expect(read([listingOf(run, zip)], undefined, null)).toEqual({ problem: HISTORY_PROBLEMS.run });
    // What is asked for is a name and a limit, or nothing is said of the run at all.
    for (const options of [{ name: "" }, { name: 7 }, { limit: -1 }, { limit: 1.5 }, { limit: "8" }])
      expect(() => read([listingOf(run, zip)], options)).toThrow(
        "an artifact is asked for by a name and a limit in bytes",
      );
  });
});

describe("memory benchmark: the report of a run of the history", () => {
  it("is the one the run's artifact gives again, under the lock at the run's commit", () => {
    const files = made();
    const found = reportOf(given(files));
    expect(found).toEqual({ report: qualified(files) });
    expect(found.report.evidence.job).toEqual(JOB);
    expect(found.report.evidence.holds.install).toBe(true);
    // The lock of the checkout that judges is another one, and has no part in it: nothing
    // here was given it. The run's own lock is not this checkout's.
    expect(LOCK_SHA256).not.toBe(lockSha256);
    expect(found.report.evidence.files["install.json"]).toBe(digestOf(filesOf(files)["install.json"]));
  });

  it("is none where the lock that is given is not the one at the run's commit, or none was got", () => {
    const files = made();
    // The checkout's own lock in place of the run's: the install's row does not hold in what
    // is made, so it is not the report the artifact holds.
    expect(reportOf(given(files, { lock: OTHER_LOCK }))).toEqual({ problem: AGAIN_PROBLEMS.different });
    // No lock: the run has no report, and nothing is made of the archive.
    const never = () => {
      throw new Error("a verdict was asked");
    };
    for (const lock of [null, undefined, LOCK.toString("utf8"), LOCK_SHA256, { sha256: LOCK_SHA256 }])
      expect(reportOf(given(files, { lock, verdict: never }))).toEqual({ problem: HISTORY_PROBLEMS.lock });
    // A run that was installed from this checkout's lock is given under that lock, and not under the other.
    const here = content(JOB);
    const zip = archiveOf(here, { report: bytesOf(qualified(here, lockSha256)) });
    const of = { run: runOf(), artifacts: [listingOf(runOf(), zip)], archive: zip, gate, verdict: holds };
    expect(reportOf({ ...of, lock: LOCK })).toEqual({ problem: AGAIN_PROBLEMS.different });
  });

  it("is none where the archive that was fetched is not the one GitHub lists", () => {
    const files = made();
    const { run, archive } = given(files);
    // Another archive than the listing's digest is of, though it gives its report again.
    const other = archiveOf(made({ ...JOB }), { report: `${bytesOf(qualified(files))}` });
    const padded = Buffer.concat([archive, Buffer.from([0])]);
    expect(reportOf(given(files, { archive: padded }))).toEqual({ problem: HISTORY_PROBLEMS.archive });
    expect(reportOf(given(files, { artifacts: [listingOf(run, other, { digest: digestOf(padded) })] }))).toEqual({
      problem: HISTORY_PROBLEMS.archive,
    });
    for (const none of [null, undefined, archive.toString("latin1"), new Uint8Array(archive)])
      expect(reportOf(given(files, { archive: none }))).toEqual({ problem: HISTORY_PROBLEMS.archive });
    // One that is larger than is read is not read, whatever the listing said of its size.
    expect(reportOf(given(files, { limit: archive.length - 1 }))).toEqual({ problem: HISTORY_PROBLEMS.large });
    expect(reportOf(given(files, { limit: archive.length }))).toEqual({ report: qualified(files) });
    // The listing's own word for the size is not what holds the archive to the limit.
    const small = [listingOf(run, archive, { size_in_bytes: 1 })];
    expect(reportOf(given(files, { artifacts: small, limit: archive.length - 1 }))).toEqual({
      problem: HISTORY_PROBLEMS.large,
    });
    expect(reportOf(given(files, { artifacts: small, limit: archive.length }))).toEqual({ report: qualified(files) });
  });

  it("is none where GitHub's listing does not lead to the archive, whatever the archive holds", () => {
    const files = made();
    const { run, archive } = given(files);
    const refused = (artifacts, of = run) => reportOf(given(files, { run: of, artifacts })).problem;
    expect(refused([])).toBe(HISTORY_PROBLEMS.none);
    expect(refused([listingOf(run, archive), listingOf(run, archive, { id: 2 })])).toBe(HISTORY_PROBLEMS.several);
    expect(refused([listingOf(run, archive, { expired: true })])).toBe(HISTORY_PROBLEMS.expired);
    expect(refused([listingOf(run, archive, { workflow_run: { id: 1, head_sha: run.head_sha } })])).toBe(
      HISTORY_PROBLEMS.other,
    );
    expect(refused([listingOf(run, archive, { digest: undefined })])).toBe(HISTORY_PROBLEMS.undigested);
    expect(refused([listingOf(run, archive, { created_at: "2026-11-30T00:00:00Z" })])).toBe(HISTORY_PROBLEMS.early);
    // A run that was started again: its artifact gives its report again, and it has none.
    const second = { ...JOB, runAttempt: "2" };
    const zip = archiveOf(made(second));
    expect(
      reportOf({
        run: runOf(second),
        artifacts: [listingOf(runOf(second), zip)],
        archive: zip,
        lock: LOCK,
        gate,
        verdict: holds,
      }),
    ).toEqual({ problem: HISTORY_PROBLEMS.again });
  });

  it("is none of a run that failed, was cancelled or says no conclusion, though its artifact is whole", () => {
    // The artifact is the one that gives a report where the run ended in success: nothing of
    // it differs. No verdict is asked of it, and it is not fetched for.
    const files = made();
    expect(reportOf(given(files))).toEqual({ report: qualified(files) });
    const never = () => {
      throw new Error("a verdict was asked");
    };
    for (const conclusion of ["failure", "cancelled", "timed_out", null, undefined]) {
      const run = runOf(JOB, { conclusion });
      expect([conclusion, reportOf(given(files, { run, verdict: never }))]).toEqual([
        conclusion,
        { problem: HISTORY_PROBLEMS.ended },
      ]);
      // It is a run of the schedule all the same: it keeps its place, as a run with no report.
      expect(scheduledRun(run, JOB.repository)).toBe(true);
      const entry = entryOf({ repository: JOB.repository, ...given(files, { run, verdict: never }) });
      expect([conclusion, entry]).toEqual([conclusion, uncounted(HISTORY_PROBLEMS.ended)]);
      for (const arm of gate.arms.candidates) expect(evaluateRun(gate, entry).arms[arm].pass).toBe(false);
    }
    // Between two runs with a report it ends the count: it is not dropped from the history.
    const report = entryOf({ repository: JOB.repository, ...given(files) });
    const failed = entryOf({
      repository: JOB.repository,
      ...given(files, { run: runOf(JOB, { conclusion: "failure" }) }),
    });
    expect(evaluateGate(gate, [report, failed, report]).runs).toBe(3);
  });

  it("is none where the files name another job than the run GitHub lists", () => {
    // Each archive gives its report again: what differs is which run its files say they are of.
    for (const [field, value] of Object.entries({
      runId: "46654791304",
      sha: "0".repeat(40),
      repository: "someone/Other",
    })) {
      const files = made({ ...JOB, [field]: value });
      const zip = archiveOf(files);
      const run = runOf();
      expect([
        field,
        reportOf({ run, artifacts: [listingOf(run, zip)], archive: zip, lock: LOCK, gate, verdict: holds }),
      ]).toEqual([field, { problem: HISTORY_PROBLEMS.job, differs: [field] }]);
    }
    // The files of an attempt GitHub does not list for the run.
    const second = made({ ...JOB, runAttempt: "2" });
    const zip = archiveOf(second);
    const run = runOf();
    expect(reportOf({ run, artifacts: [listingOf(run, zip)], archive: zip, lock: LOCK, gate, verdict: holds })).toEqual(
      {
        problem: HISTORY_PROBLEMS.job,
        differs: ["runAttempt"],
      },
    );
  });

  it("hands on why an artifact does not give its report again, and throws a verdict that was not made", () => {
    const files = made();
    const { run } = given(files);
    const of = (zip) =>
      reportOf({ run, artifacts: [listingOf(run, zip)], archive: zip, lock: LOCK, gate, verdict: holds });
    expect(of(archiveOf(files, { report: null }))).toEqual({ problem: AGAIN_PROBLEMS.absent });
    expect(of(archiveOf(files, { report: `{"${MARKER}": 1}\n` }))).toEqual({ problem: AGAIN_PROBLEMS.different });
    expect(of(Buffer.from(`not an archive ${MARKER}`))).toEqual({ problem: AGAIN_PROBLEMS.archive });
    const dropped = made();
    dropped.grading = undefined;
    expect(of(archiveOf(dropped, { report: bytesOf(qualified(files)) }))).toEqual({
      problem: AGAIN_PROBLEMS.different,
    });
    // A fault of this side is no finding about the run.
    const stopped = () => {
      throw Object.assign(new Error(`jq could not be run ${MARKER}`), { code: "ENOENT" });
    };
    expect(() => reportOf(given(files, { verdict: stopped }))).toThrow("jq could not be run");
  });
});

describe("memory benchmark: what the gate's history holds for a run", () => {
  const repository = JOB.repository;

  it("is the run's report, a run with no report, or nothing where the run is not in the history", () => {
    const files = made();
    expect(entryOf({ repository, ...given(files) })).toEqual(qualified(files));
    // A run of the schedule with no report: it is in the history, with why.
    const without = entryOf({ repository, ...given(files, { lock: null }) });
    expect(without).toEqual(uncounted(HISTORY_PROBLEMS.lock));
    expect(entryOf({ repository, ...given(files, { artifacts: [] }) })).toEqual(uncounted(HISTORY_PROBLEMS.none));
    // A run a person started is not in the history, though its artifact gives its report again.
    const dispatched = { ...JOB, event: "workflow_dispatch" };
    const zip = archiveOf(made(dispatched));
    const run = runOf(dispatched);
    const person = { run, artifacts: [listingOf(run, zip)], archive: zip, lock: LOCK, gate, verdict: holds };
    expect(reportOf(person).report.evidence.job.event).toBe("workflow_dispatch");
    expect(entryOf({ repository, ...person })).toBeNull();
    expect(entryOf({ repository: "someone/Other", ...given(files) })).toBeNull();
  });

  it("gives the gate a report that counts only where the run's own files give that report", () => {
    /** The files of a run whose agents called both providers through proxies that say `standIn`. */
    const through = (standIn) => {
      const files = made();
      const proxied = contentWithProxies();
      files.report.runs = proxied.report.runs;
      files.proxies = proxied.proxies;
      for (const state of Object.values(files.proxies)) state.standIn = standIn;
      return files;
    };
    const diagnostic = (what) => `the report is diagnostic: its ${what} do not qualify`;
    /** What the gate says of `entry` first, before anything the arithmetic says of it. */
    const kept = (entry) => {
      for (const arm of gate.arms.candidates)
        expect(evaluateRun(gate, entry).arms[arm].reasons).toEqual([
          diagnostic("cost"),
          ...compareRun(gate, entry).arms[arm].reasons,
        ]);
    };
    // Each proxy says it was its provider's own, counted the runs' calls, measured what the
    // requests say in all and kept what each request says under its mark: every figure of the
    // report qualifies, and what the gate says of it is the arithmetic's own word, with
    // nothing kept back.
    const own = through(false);
    const counted = entryOf({ repository, ...given(own) });
    expect(counted).toEqual(qualified(own));
    expect(counted.evidence.holds).toMatchObject({ counts: true, spend: true, split: true, provider: true });
    expect(counted.qualifies).toEqual({ cost: true, leaks: true, grades: true });
    expect(evaluateRun(gate, counted)).toEqual(compareRun(gate, counted));
    for (const arm of gate.arms.candidates)
      expect(evaluateRun(gate, counted).arms[arm].reasons).not.toContain(diagnostic("cost"));
    // Stand-ins, with all else the same: the run has a report, and it does not count.
    const standIns = through(true);
    const stood = entryOf({ repository, ...given(standIns) });
    expect(stood.evidence.holds).toMatchObject({ counts: true, spend: true, split: true, provider: false });
    expect(stood.diagnostic.cost).toEqual(["no-provider-proxy"]);
    kept(stood);
    // The providers' own proxies, the same job and the same counts of calls, and a proxy that
    // measured a millionth of a dollar more than the report's requests say.
    const dearer = through(false);
    dearer.proxies.anthropic.spentMicroUsd += 1;
    dearer.proxies.anthropic.models["anthropic-model-1"].costMicroUsd += 1;
    const differs = entryOf({ repository, ...given(dearer) });
    expect(differs.evidence.holds).toMatchObject({ counts: true, spend: false, split: false, provider: true });
    expect(differs.diagnostic.cost).toEqual(["no-cost-comparison", "no-cost-by-run"]);
    kept(differs);
    // The same again, and a proxy that kept what the calls of two runs cost under each
    // other's marks: every sum is what the report says, and no run is shown to have cost
    // what the report says of it.
    const swapped = through(false);
    const { marks } = swapped.proxies.anthropic;
    const [first, second] = Object.keys(marks);
    [marks[first], marks[second]] = [marks[second], marks[first]];
    const mistaken = entryOf({ repository, ...given(swapped) });
    expect(mistaken.evidence.holds).toMatchObject({ counts: true, spend: true, split: false, provider: true });
    expect(mistaken.diagnostic.cost).toEqual(["no-cost-by-run"]);
    kept(mistaken);
    // The report of one set of files beside another set: it is a valid report that says every
    // figure qualifies, and it is not that run's report. The stand-ins' files, the dearer
    // proxy's and the mistaken one's, each with the report the first files give.
    for (const files of [standIns, dearer, swapped]) {
      const archive = archiveOf(files, { report: bytesOf(counted) });
      const claimed = given(files, { archive, artifacts: [listingOf(runOf(), archive)] });
      expect(entryOf({ repository, ...claimed })).toEqual(uncounted(AGAIN_PROBLEMS.different));
    }
  });

  it("gives the gate no pass from files that hold no proxy's state, and ends a count of runs at a run with no report", () => {
    const files = made();
    const report = entryOf({ repository, ...given(files) });
    const none = entryOf({ repository, ...given(files, { archive: null }) });
    // What such files give is a report whose cost does not qualify (gate.js).
    expect(report.qualifies.cost).toBe(false);
    const verdict = evaluateGate(gate, [report, none, report]);
    expect(verdict.pass).toBe(false);
    expect(verdict.runs).toBe(3);
    for (const arm of gate.arms.candidates) {
      expect(evaluateRun(gate, none).arms[arm]).toEqual({
        pass: false,
        reasons: ["the run has no report that counts"],
        configurations: {},
        pins: null,
      });
      expect(verdict.arms[arm].streak).toBe(0);
    }
  });

  it("says why in its own sentences, and in nothing a listing or an archive said", () => {
    const files = made();
    const run = runOf();
    const zip = archiveOf(files);
    const said = [
      reportOf(given(files, { artifacts: [listingOf(run, zip, { name: SCHEDULED_ARTIFACT, digest: MARKER })] })),
      reportOf(given(files, { artifacts: [listingOf(run, zip, { created_at: MARKER })] })),
      reportOf(given(files, { run: runOf(JOB, { run_started_at: MARKER }) })),
      reportOf(given(files, { archive: Buffer.from(MARKER) })),
      reportOf(given(files, { lock: MARKER })),
      reportOf(given(made({ ...JOB, sha: "0".repeat(40) }))),
    ];
    for (const { problem, report } of said) {
      expect(report).toBeUndefined();
      expect(OWN.some((own) => problem === own || problem.startsWith(`${own}: `))).toBe(true);
      expect(problem).not.toContain(MARKER);
    }
  });
});
