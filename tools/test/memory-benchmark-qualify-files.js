/**
 * What the tests of the memory benchmark's qualified report share (#1392): the files of a job
 * in which every row holds, as content that is made up. Those the committed files of `jq`
 * judge are the reports written out as data that the verdicts' own tests are tried on
 * (fixtures/memory-benchmark), with a job named in each. Those of the job's own file, the
 * install and the report are the least their rows ask for. So are the proxies' states and
 * the runs that called them. No file here is of a run.
 */
import { loadGate } from "../benchmarks/memory/gate.js";
import { installRecord, readLock } from "../benchmarks/memory/install-agents.js";
import { markOf } from "../benchmarks/memory/mark.js";
import { EVIDENCE_FILES, PROXY_FILES, REPORT_SCHEMA_VERSION, stamp, totalsOf } from "../benchmarks/memory/report.js";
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
/** The rows of the files, all holding. The proxies' four rows are not among them. */
export const ALL_HOLD = { job: true, boundary: true, grading: true, outside: true, install: true, report: true };
/** The proxies' four rows where none holds, as of files that hold no proxy's state, and where every one does. */
export const NO_PROXY = { counts: false, spend: false, split: false, provider: false };
export const PROXIES_HOLD = { counts: true, spend: true, split: true, provider: true };
/** The reason each of those rows names against the cost where it does not hold, in the order they are named in. */
export const PROXY_REASONS = {
  counts: "no-count-comparison",
  spend: "no-cost-comparison",
  split: "no-cost-by-run",
  provider: "no-provider-proxy",
};
/** The reasons a report names against its cost for the proxies' rows of `holds` that do not hold. */
export const costReasons = (holds) =>
  Object.entries(PROXY_REASONS)
    .filter(([row]) => !holds[row])
    .map(([, reason]) => reason);

/** A request of a run that ran and says it cost `costMicroUsd`, which is null where nobody measured it. */
export const requestThatCost = (costMicroUsd, index = 0) => ({
  id: `r${index}`,
  index,
  workspace: "main",
  as: "owner",
  graded: false,
  status: "ran",
  success: true,
  firstTry: true,
  corrections: 0,
  checks: [],
  tokens: { input: 100, output: 20 },
  modelCalls: 1,
  turns: 1,
  briefBytes: 0,
  remembered: 0,
  learned: null,
  costMicroUsd,
  leakProbe: "none",
  leaks: null,
  leakFindings: [],
  replayed: 0,
  staleErrors: 0,
  volatile: { wallMs: 1, runId: null, requestId: null, briefs: [] },
});

/** The key of the run of seed `seed` that `runWith` makes. */
export const keyOf = (seed = 0) => ({ task: "smoke", configuration: "hosted", arm: "no-memory", seed });
/**
 * What a call names to a proxy that is made in that run while its request of index `index` is
 * running, or while none is where no index is given: the request's mark, or the run's alone.
 */
export const markAt = (seed, index = null) => markOf(keyOf(seed), index === null ? null : `r${index}`);

/**
 * A complete run of a report, with one agent for each provider of `calls` (`{ <provider>:
 * how many calls its backend handed to the proxy, each answered whole }`) and one request for
 * each of `costs`, which says it cost that. With no cost it has no request.
 */
export const runWith = (calls, seed = 0, costs = []) => withRequests(costs.map(requestThatCost), calls, seed);

/** The same of the requests `requests`. */
export const withRequests = (requests, calls, seed = 0) => ({
  key: keyOf(seed),
  status: "complete",
  failure: null,
  task: { id: "smoke", revision: "1", digest: "sha256:smoke", kind: "smoke" },
  configuration: { id: "hosted", workflow: { id: "w", version: "1" }, roles: {} },
  arm: { id: "no-memory", carries: [], phases: [], agents: {} },
  seed,
  orrery: { commit: "abc", dirty: false, version: "0.9.0", protocol: "2.13" },
  agents: Object.keys(calls).map((provider) => ({
    id: `agent-of-${provider}`,
    provider,
    versions: { agent: "1.0.0", adapter: "0.1.0" },
    model: { requested: `${provider}-model-1`, observed: [`${provider}-model-1`] },
  })),
  requests,
  calls: Object.fromEntries(
    Object.entries(calls).map(([provider, sent]) => [provider, { sent, started: sent, complete: sent }]),
  ),
  cleanupFailures: [],
  totals: totalsOf(requests),
  volatile: { wallMs: 1 },
});

/** What a call costs in the made-up states here, in millionths of a dollar. */
export const A_CALL = 12;

/**
 * The last state of the proxy of `provider` as a proxy that held its key would write it:
 * closed, having forwarded `forwarded` calls in the job `job`, each of which cost `A_CALL` by
 * its usage. `marks` is how many of them named each mark (`{ <mark>: calls }`), and the rest
 * named none. It is made up, like every file here: no proxy wrote it and no key was held.
 */
export const proxyState = (provider, forwarded, job = JOB, marks = {}) => ({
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
  spentMicroUsd: A_CALL * forwarded,
  reservedMicroUsd: 0,
  models:
    forwarded > 0
      ? { [`${provider}-model-1`]: { calls: forwarded, costMicroUsd: A_CALL * forwarded, tokens: {} } }
      : {},
  marks: Object.fromEntries(Object.entries(marks).map(([mark, calls]) => [mark, tally(calls)])),
  unmarked: tally(Object.values(marks).reduce((rest, calls) => rest - calls, forwarded)),
});
/** What a proxy keeps of `calls` calls that cost `A_CALL` each. */
const tally = (calls) => ({ calls, costMicroUsd: A_CALL * calls });

/**
 * The content of a job in which every row that is judged holds, the proxies' among them: a report of
 * two runs whose agents called both providers, and the last state of each one's own proxy with
 * the same counts and the same cost. The first run's two requests cost what its eight calls
 * did, the first what its five calls to one provider did and the second what its three to the
 * other did, and the second run's one request what its two calls did. Each proxy kept its
 * calls under the marks of those requests.
 */
export const contentWithProxies = (job = JOB) => {
  const made = content(job);
  made.report.runs = [
    runWith({ anthropic: 5, openai: 3 }, 0, [5 * A_CALL, 3 * A_CALL]),
    runWith({ anthropic: 2 }, 1, [2 * A_CALL]),
  ];
  made.proxies = {
    anthropic: proxyState("anthropic", 7, job, { [markAt(0, 0)]: 5, [markAt(1, 0)]: 2 }),
    openai: proxyState("openai", 3, job, { [markAt(0, 1)]: 3 }),
  };
  return made;
};

/**
 * The same with a stand-in where each provider's proxy is, as a job that holds no key has it:
 * the counts and the spend hold of it as they do of a provider's own, the spend run by run as
 * well, and the row of the proxies' provider does not.
 */
export const contentWithStandIns = (job = JOB) => {
  const made = contentWithProxies(job);
  for (const state of Object.values(made.proxies)) state.standIn = true;
  return made;
};
