/**
 * What the tests of the memory benchmark's qualified report share (#1392): the files of a job
 * in which every row holds, as content that is made up. Those the committed files of `jq`
 * judge are the reports written out as data that the verdicts' own tests are tried on
 * (fixtures/memory-benchmark), with a job named in each. Those of the job's own file, the
 * install and the report are the least their rows ask for. No file here is of a run.
 */
import { loadGate } from "../benchmarks/memory/gate.js";
import { installRecord, readLock } from "../benchmarks/memory/install-agents.js";
import { EVIDENCE_FILES, REPORT_SCHEMA_VERSION, stamp } from "../benchmarks/memory/report.js";
import { written } from "./memory-benchmark-verdicts.js";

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
/** Text that is in nothing the program prints of a file it could not take. */
export const MARKER = "MARKER-5d02e8b4";

/**
 * The content of each file of a job in which every row holds, by its row. `lock` is the
 * digest of the lock the install says it was made from: this checkout's, where none is given.
 */
export const content = (job = JOB, { lock = lockSha256 } = {}) => ({
  job,
  boundary: { ...written("boundary-report.json"), job },
  grading: { ...written("grading-report.json"), job },
  outside: { ...written("outside-report.json"), job },
  install: installRecord({
    lock: { sha256: lock, lock: { packages: { "": {}, "node_modules/runtime": {} } } },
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
/** The rows of the files, all holding. The row of the counts is not among them: it never holds. */
export const ALL_HOLD = { job: true, boundary: true, grading: true, outside: true, install: true, report: true };
