/**
 * What the tests of the memory benchmark's history share (#1392): what GitHub lists of a run
 * and of an artifact, as objects in the shape its API gives them, an artifact's archive made
 * up in memory (memory-benchmark-zip.js) of files that are made up (memory-benchmark-qualify-
 * files.js), and a lock that is a few bytes. Nothing here is of a run, and nothing asks GitHub.
 * Every verdict is given as holding, so nothing here asks jq.
 */
import { createHash } from "node:crypto";

import { SCHEDULED_ARTIFACT } from "../benchmarks/memory/history.js";
import { ARTIFACT, bytesOf, qualify } from "../benchmarks/memory/qualify.js";
import { JOB, content, filesOf, gate } from "./memory-benchmark-qualify-files.js";
import { zipOf } from "./memory-benchmark-zip.js";

export const holds = () => true;
export const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
export const digestOf = (bytes) => `sha256:${sha256(bytes)}`;

/** The lock at a run's commit: bytes that are not this checkout's lock, and their digest. */
export const LOCK = Buffer.from(`{"lockfileVersion": 3, "packages": {"": {}}, "of": "${JOB.sha}"}\n`);
export const LOCK_SHA256 = sha256(LOCK);
/** Another lock: what the checkout that judges might hold instead. */
export const OTHER_LOCK = Buffer.from('{"lockfileVersion": 3, "packages": {"": {}}, "of": "another commit"}\n');

/** The files of a run of `job`, installed from the lock at its commit. */
export const made = (job = JOB) => content(job, { lock: LOCK_SHA256 });
/** The qualified report those files give, under the run's lock. */
export const qualified = (files, lock = LOCK_SHA256) =>
  qualify({ files: filesOf(files), gate, lockSha256: lock, verdict: holds });
/** An artifact's archive: the evidence files under `evidence/`, and a qualified report beside them. */
export const archiveOf = (files, { report = bytesOf(qualified(files)) } = {}) =>
  zipOf([
    ...Object.entries(filesOf(files))
      .filter(([, bytes]) => bytes)
      .map(([name, bytes]) => ({ name: `${ARTIFACT.evidence}${name}`, bytes })),
    ...(report === null ? [] : [{ name: ARTIFACT.qualified, bytes: Buffer.from(report) }]),
  ]);

/** What GitHub lists of the run that is `job`. */
export const runOf = (job = JOB, more = {}) => ({
  id: Number(job.runId),
  run_number: 41,
  run_attempt: Number(job.runAttempt),
  head_sha: job.sha,
  head_branch: job.ref.replace("refs/heads/", ""),
  event: job.event,
  path: job.workflow.slice(job.repository.length + 1).split("@")[0],
  repository: { full_name: job.repository },
  head_repository: { full_name: job.repository },
  run_started_at: "2026-12-01T09:17:05Z",
  status: "completed",
  conclusion: "success",
  ...more,
});
/** What GitHub lists of an artifact of `run` whose archive is `zip`. */
export const listingOf = (run, zip, more = {}) => ({
  id: 15573254474,
  name: SCHEDULED_ARTIFACT,
  expired: false,
  created_at: "2026-12-01T09:31:44Z",
  size_in_bytes: zip.length,
  digest: digestOf(zip),
  workflow_run: { id: run.id, head_sha: run.head_sha, head_branch: run.head_branch },
  ...more,
});
