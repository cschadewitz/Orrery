/**
 * Which run an artifact of the memory benchmark is of, and whether the run has a report the
 * gate is given (#1392, step 5: "The job's evidence" in
 * docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 * **This file is the judging, and asks GitHub nothing.** It is given what GitHub listed of a
 * run and of the run's artifacts, the bytes of an archive and the bytes of a lock, and says
 * what follows from them. Asking GitHub for those, and fetching them within limits, is another
 * program's (github.js, collect-history.js). Nothing here opens a connection or reads a file,
 * and every function here is tried on listings and archives that are made up.
 *
 * Which run an artifact is of is GitHub's word, not the artifact's. A run is in the gate's
 * history, and has a report there, only where all of this holds:
 *
 * - **GitHub lists the run as one the schedule started** (`scheduledRun`): a completed run of
 *   the scheduled workflow's file, in this repository and from it, on the main branch, whose
 *   event is `schedule`. A run a person started (`workflow_dispatch`) is not in the history,
 *   whatever its report says: it adds nothing to a count of runs in a row and ends none.
 *   (`qualify.js` lets the report of such a run qualify. That is a statement about the report.
 *   This is about which runs the gate counts.)
 * - **GitHub lists the run as ended in success**: its status is `completed` and its
 *   conclusion is `success`, each as that literal. A run that failed, was cancelled or timed
 *   out, or whose conclusion is not said, has no report, whatever it uploaded: evidence of a
 *   run that did not end well is not evidence the gate is given. It keeps its place in the
 *   history as a run that did not pass.
 * - **It is the run's first attempt.** A run that was started again has no report: what its
 *   first attempt found is not what is listed any more, and a run is not made to pass by
 *   running it until it does.
 * - **GitHub lists one artifact of the name under the run** (`artifactToRead`), with the
 *   run's id and commit, made after the run began, not expired, of at most the size that is
 *   read, and with a SHA-256 digest of its archive.
 * - **The archive that was fetched has that digest** (`reportOf`).
 * - **The archive gives its qualified report again** (qualify.js `madeAgain`). The code and
 *   the files of `jq` that make it are this checkout's. The lock is not: the digest that is
 *   given is that of the exact bytes of the lock at the commit GitHub lists for the run. A
 *   lock that could not be got is no lock, and the run has no report.
 * - **The files name that run.** The job the evidence names is the run GitHub listed: the
 *   same repository, workflow file, run id, attempt, commit, branch and event.
 *
 * A run of the schedule where one of them does not hold is in the history as a run with no
 * report (gate.js `uncounted`), which is a run that passed for no arm and ends a count of runs
 * in a row. Why is one of this file's own sentences (`HISTORY_PROBLEMS`) or one of
 * qualify.js's (`AGAIN_PROBLEMS`); nothing GitHub or an artifact said is repeated in it.
 *
 * This holds each run to its own lock. It does not hold the runs of a streak to one lock.
 *
 * A verdict that could not be made (no `jq`) is thrown, as `madeAgain` throws it: it is a
 * fault of this side, and no finding about a run.
 */
import { createHash } from "node:crypto";

import { uncounted } from "./gate.js";
import { JOB_FIELDS } from "./job.js";
import { ARTIFACT_BYTES, SCHEDULED_REF, SCHEDULED_WORKFLOW, madeAgain } from "./qualify.js";

/** The name of the artifact a scheduled run uploads its evidence and its qualified report as. */
export const SCHEDULED_ARTIFACT = "memory-benchmark";
/** The event of a run that is in the gate's history: the schedule's, and no other. */
export const HISTORY_EVENT = "schedule";
const BRANCH = SCHEDULED_REF.replace("refs/heads/", "");

/** Why a run of the schedule has no report. Each is a sentence of this file's own. */
export const HISTORY_PROBLEMS = {
  run: "GitHub's listing of the run does not say which run it is or when it began",
  ended: "GitHub does not list the run as one that ended in success",
  again: "the run was started again, and only a run's first attempt has a report",
  none: "GitHub lists no artifact of the name under the run",
  several: "GitHub lists more than one artifact of the name under the run",
  artifact: "GitHub's listing of the artifact does not say which it is or whether it has expired",
  expired: "the run's artifact has expired",
  other: "the artifact is listed under another run or commit",
  early: "the artifact was made before the run began",
  undigested: "GitHub lists no SHA-256 digest of the artifact's archive",
  large: "the artifact is larger than is read",
  archive: "the archive that was fetched is not the one GitHub lists",
  lock: "the lock at the run's commit was not got",
  job: "the artifact's files name another job than the run GitHub lists",
};

const isId = (value) => Number.isSafeInteger(value) && value > 0;
const isText = (value) => typeof value === "string" && value.length > 0;
const SHA256 = /^sha256:[0-9a-f]{64}$/;
const digestOf = (bytes) => createHash("sha256").update(bytes).digest("hex");
/** When GitHub says something happened, in milliseconds, or NaN where it does not say. */
const when = (value) => (isText(value) ? Date.parse(value) : Number.NaN);

/**
 * The job GitHub's listing says a run is, in the fields of a job (job.js), for a run of a
 * branch. Null where the listing does not say.
 */
export function jobOfRun(run) {
  const repository = run?.repository?.full_name;
  if (![repository, run?.path, run?.head_branch, run?.head_sha, run?.event].every(isText)) return null;
  if (!isId(run.id) || !isId(run.run_attempt)) return null;
  return {
    repository,
    workflow: `${repository}/${run.path}@refs/heads/${run.head_branch}`,
    runId: String(run.id),
    runAttempt: String(run.run_attempt),
    sha: run.head_sha,
    ref: `refs/heads/${run.head_branch}`,
    event: run.event,
  };
}

/**
 * Whether GitHub lists `run` as a run in the gate's history: a completed run of the scheduled
 * workflow's file in `repository`, taken from that repository and not a fork of it, on the
 * main branch, that the schedule started. Each is asked as that literal: a listing that does
 * not say is not such a run.
 */
export const scheduledRun = (run, repository) =>
  isText(repository) &&
  jobOfRun(run) !== null &&
  run.repository.full_name === repository &&
  run.head_repository?.full_name === repository &&
  run.path === SCHEDULED_WORKFLOW &&
  run.head_branch === BRANCH &&
  run.event === HISTORY_EVENT &&
  run.status === "completed";

/**
 * Which artifact of `run` is to be fetched, of the `artifacts` GitHub lists under it:
 * `{ artifact: { id, digest, size } }`, or `{ problem }`, one of `HISTORY_PROBLEMS`, where
 * there is none to fetch. `name` is the artifact's name and `limit` the most of one that is
 * read. A run that did not end in success, or that was started again, has none to fetch,
 * whatever is listed under it. Nothing is fetched here.
 */
export function artifactToRead(run, artifacts, { name = SCHEDULED_ARTIFACT, limit = ARTIFACT_BYTES } = {}) {
  if (!isText(name) || !Number.isSafeInteger(limit) || limit < 0)
    throw new TypeError("an artifact is asked for by a name and a limit in bytes");
  const began = when(run?.run_started_at);
  if (jobOfRun(run) === null || !Number.isFinite(began)) return { problem: HISTORY_PROBLEMS.run };
  if (run.status !== "completed" || run.conclusion !== "success") return { problem: HISTORY_PROBLEMS.ended };
  if (run.run_attempt !== 1) return { problem: HISTORY_PROBLEMS.again };
  if (!Array.isArray(artifacts)) return { problem: HISTORY_PROBLEMS.none };
  const named = artifacts.filter((artifact) => artifact?.name === name);
  if (named.length === 0) return { problem: HISTORY_PROBLEMS.none };
  if (named.length > 1) return { problem: HISTORY_PROBLEMS.several };
  const [listed] = named;
  if (!isId(listed.id) || typeof listed.expired !== "boolean") return { problem: HISTORY_PROBLEMS.artifact };
  if (listed.expired) return { problem: HISTORY_PROBLEMS.expired };
  if (listed.workflow_run?.id !== run.id || listed.workflow_run?.head_sha !== run.head_sha)
    return { problem: HISTORY_PROBLEMS.other };
  if (!(when(listed.created_at) >= began)) return { problem: HISTORY_PROBLEMS.early };
  if (typeof listed.digest !== "string" || !SHA256.test(listed.digest)) return { problem: HISTORY_PROBLEMS.undigested };
  if (!Number.isSafeInteger(listed.size_in_bytes) || listed.size_in_bytes < 0 || listed.size_in_bytes > limit)
    return { problem: HISTORY_PROBLEMS.large };
  return { artifact: { id: listed.id, digest: listed.digest, size: listed.size_in_bytes } };
}

/**
 * The report of `run` (as GitHub lists it, with the `artifacts` it lists under the run), from
 * the `archive` that was fetched for the artifact `artifactToRead` names and the `lock` at
 * the run's commit, each as bytes: `{ report }`, or `{ problem }` where the run has none. A
 * problem is `artifactToRead`'s, one of `HISTORY_PROBLEMS`, or what `madeAgain` said; with
 * `HISTORY_PROBLEMS.job`, `differs` names the fields of the job that differ. `archive` and
 * `lock` are null where they were not got. `gate` and `verdict` are `madeAgain`'s, and this
 * checkout's. `name` and `limit` are `artifactToRead`'s.
 *
 * The listing is asked here again, and not taken from the caller as what to trust: there is
 * no way to be given a report of an archive GitHub's listing does not lead to.
 */
export function reportOf({ run, artifacts, archive, lock, gate, verdict, name, limit = ARTIFACT_BYTES }) {
  const read = artifactToRead(run, artifacts, { name, limit });
  if (read.problem) return read;
  const listed = jobOfRun(run);
  if (!Buffer.isBuffer(archive)) return { problem: HISTORY_PROBLEMS.archive };
  if (archive.length > limit) return { problem: HISTORY_PROBLEMS.large };
  if (read.artifact.digest !== `sha256:${digestOf(archive)}`) return { problem: HISTORY_PROBLEMS.archive };
  if (!Buffer.isBuffer(lock)) return { problem: HISTORY_PROBLEMS.lock };
  const again = madeAgain({ zip: archive, gate, lockSha256: digestOf(lock), ...(verdict ? { verdict } : {}) });
  if (!again.report) return { problem: again.problem };
  const said = again.report.evidence.job;
  const differs = JOB_FIELDS.filter((field) => said?.[field] !== listed[field]);
  if (differs.length > 0) return { problem: HISTORY_PROBLEMS.job, differs };
  return { report: again.report };
}

/**
 * What the gate's history holds for `run`: null where GitHub does not list it as a run the
 * schedule started in `repository` (`scheduledRun`), which is a run that is not in the
 * history; its report where it has one (`reportOf`, whose other arguments these are); and a
 * run with no report where it has none (gate.js `uncounted`, with why).
 */
export function entryOf({ repository, run, ...given }) {
  if (!scheduledRun(run, repository)) return null;
  const found = reportOf({ run, ...given });
  return found.report ? found.report : uncounted(found.problem);
}
