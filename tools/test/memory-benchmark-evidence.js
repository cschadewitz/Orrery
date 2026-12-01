/**
 * Made-up evidence of a job of the memory benchmark, for the tests of what reads it
 * (qualify.js, history.js): each file is the least its row asks for, and all of them name one
 * job. The gate file and the lock are this checkout's.
 */
import { loadGate } from "../benchmarks/memory/gate.js";
import { installRecord, readLock } from "../benchmarks/memory/install-agents.js";
import { ARTIFACT, bytesOf, qualify } from "../benchmarks/memory/qualify.js";
import { EVIDENCE_FILES, REPORT_SCHEMA_VERSION, stamp } from "../benchmarks/memory/report.js";
import { zipOf } from "./memory-benchmark-zip.js";

export const gate = loadGate();
export const lockSha256 = readLock().sha256;

/** A job of the scheduled workflow on the main branch. */
export const JOB = {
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
export const content = (job = JOB) => ({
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
export const filesOf = (made) =>
  Object.fromEntries(
    Object.entries(EVIDENCE_FILES).map(([row, name]) => [
      name,
      made[row] === undefined
        ? null
        : Buffer.from(typeof made[row] === "string" ? made[row] : JSON.stringify(made[row])),
    ]),
  );

/**
 * The artifact of a run whose evidence is `made`: the files under `evidence/`, and beside them
 * the qualified report they give, or `report` (its bytes; null for none). `also` is put in as well.
 */
export const artifactOf = (
  made,
  { report = bytesOf(qualify({ files: filesOf(made), gate, lockSha256 })), also = [] } = {},
) =>
  zipOf([
    ...Object.entries(filesOf(made))
      .filter(([, bytes]) => bytes)
      .map(([name, bytes]) => ({ name: `${ARTIFACT.evidence}${name}`, bytes })),
    ...(report === null ? [] : [{ name: ARTIFACT.qualified, bytes: Buffer.from(report) }]),
    ...also,
  ]);
