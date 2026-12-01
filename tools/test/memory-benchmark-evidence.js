/**
 * Made-up evidence of a job of the memory benchmark, for the tests of what reads it
 * (qualify.js, history.js): each file is the least its row asks for, and all of them name one
 * job. The gate file and the lock are this checkout's.
 */
import { loadGate } from "../benchmarks/memory/gate.js";
import { installRecord, readLock } from "../benchmarks/memory/install-agents.js";
import { ARTIFACT, bytesOf, qualify } from "../benchmarks/memory/qualify.js";
import { EVIDENCE_FILES, PROXY_FILES, REPORT_SCHEMA_VERSION, stamp, totalsOf } from "../benchmarks/memory/report.js";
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

const bytesFor = (written) =>
  written === undefined ? null : Buffer.from(typeof written === "string" ? written : JSON.stringify(written));
/**
 * The files of `made` (rows to content, and `proxies`: providers to the content of each one's
 * state file): a row or a provider that is undefined is a file that is not there.
 */
export const filesOf = (made) =>
  Object.fromEntries([
    ...Object.entries(EVIDENCE_FILES).map(([row, name]) => [name, bytesFor(made[row])]),
    ...Object.entries(PROXY_FILES).map(([provider, name]) => [name, bytesFor(made.proxies?.[provider])]),
  ]);

/**
 * A complete run of a report, with one agent for each provider of `calls` (`{ <provider>:
 * how many calls its backend handed to the proxy, each answered whole }`) and no request.
 */
export const runWith = (calls, seed = 0) => ({
  key: { task: "smoke", configuration: "hosted", arm: "no-memory", seed },
  status: "complete",
  failure: null,
  task: { id: "smoke", revision: "1", digest: "sha256:smoke", kind: "smoke" },
  configuration: { id: "hosted", workflow: { id: "w", version: "1" }, roles: {} },
  arm: { id: "no-memory", carries: [], agents: {} },
  seed,
  orca: { commit: "abc", dirty: false, version: "0.9.0", protocol: "2.13" },
  agents: Object.keys(calls).map((provider) => ({
    id: `agent-of-${provider}`,
    provider,
    versions: { agent: "1.0.0", adapter: "0.1.0" },
    model: { requested: `${provider}-model-1`, observed: [`${provider}-model-1`] },
  })),
  requests: [],
  calls: Object.fromEntries(
    Object.entries(calls).map(([provider, sent]) => [provider, { sent, started: sent, complete: sent }]),
  ),
  cleanupFailures: [],
  totals: totalsOf([]),
  volatile: { wallMs: 1 },
});

/**
 * The last state of the proxy of `provider`, which held its key: closed, having forwarded
 * `forwarded` calls in the job `job`.
 */
export const proxyState = (provider, forwarded, job = JOB) => ({
  provider,
  standIn: false,
  job,
  ceilingMicroUsd: 50_000_000,
  stopped: null,
  closed: true,
  waiting: 0,
  neverFits: [],
  forwarded,
  answered: forwarded,
  refused: {},
  spentMicroUsd: 12 * forwarded,
  reservedMicroUsd: 0,
  models: {},
});

/**
 * The content of a job in which every row holds, the proxies' among them: a report of two
 * runs whose agents called both providers, and each proxy's last state with the same counts.
 */
export const contentWithProxies = (job = JOB) => {
  const made = content(job);
  made.report.runs = [runWith({ anthropic: 5, openai: 3 }, 0), runWith({ anthropic: 2 }, 1)];
  made.proxies = { anthropic: proxyState("anthropic", 7, job), openai: proxyState("openai", 3, job) };
  return made;
};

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
