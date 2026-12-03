/**
 * Makes the qualified report of a job of the memory benchmark from the job's files (#1392,
 * step 5: "The job's evidence" in docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 *   node tools/benchmarks/memory/qualify.js --evidence <dir> --out qualified.json
 *
 * The harness names `no-boundary-check` in every report it writes: whether the sandbox it ran
 * beside was a boundary is another program's finding, and the harness does not give its word
 * for it. This program is given files and nothing else, and says what they show. `<dir>` holds
 * them, each under its name (report.js `EVIDENCE_FILES`), and each has a row:
 *
 *   job.json       names a job, and the job is the scheduled workflow's on the main branch,
 *                  started by its schedule or by hand
 *   boundary.json  `sandbox/boundary-holds.jq` holds of it
 *   grading.json   `sandbox/grading-holds.jq` holds of it
 *   outside.json   `sandbox/outside-ran.jq` holds of it
 *   install.json   the agents were installed from the lock, and the digest it names is the
 *                  digest of the lock in this checkout
 *   report.json    it was made under the gate file in this checkout, and names
 *                  `no-boundary-check` and no other reason under each figure
 *   proxy-<provider>.json
 *                  the last state of that provider's proxy (provider-proxy.js; report.js
 *                  `PROXY_FILES`). These files have four rows between them, each one row for
 *                  all of them (below, "The proxies' rows")
 *
 * A row but the first holds only of a file that names the same job as `job.json`. A file that
 * is not there, that cannot be read as JSON or that names another job is a row that does not
 * hold. The verdicts on the three files of other programs are made here again, from the
 * files' rows, by the committed files of `jq` the job's own steps use: there is one
 * implementation of each, and a `status` or an `ok` in a file is not taken for it.
 *
 * The qualified report is `report.json` with `evidence` (the job, the SHA-256 digest of each
 * file, and which rows held) and with the reasons that follow from the rows:
 *
 *   no-boundary-check      is taken off where the rows of boundary.json, outside.json,
 *                          install.json and report.json all hold, and stays where one does not
 *   no-grading-check       is named where the row of grading.json does not hold
 *   not-the-scheduled-job  is named where the row of job.json does not hold
 *   no-count-comparison    is named where the row of the proxies' counts does not hold
 *   no-cost-comparison     is named where the row of the proxies' spend does not hold
 *   no-cost-by-run         is named where the row of the proxies' spend, run by run, does not hold
 *   no-provider-proxy      is named where the row of the proxies' provider does not hold
 *
 * **The proxies' rows.** A proxy is judged where its file is there, and so is the proxy of
 * every provider a run of the report has an agent of, whether its file is there or not. A
 * report none of whose runs has an agent shows nothing of a proxy: the row does not hold of it.
 *
 *   counts    each of them wrote its last state in this job (`closed` is `true`), never
 *             stopped forwarding, and left no call waiting and nothing reserved. Every run
 *             says what it handed to the proxy of each provider it has an agent of (`calls`),
 *             in each run every call that was handed over got a whole answer, and the proxy
 *             counted, as forwarded or as refused, exactly as many calls as the runs handed to
 *             it in all.
 *   spend     each of them wrote its last state in this job, never stopped forwarding, and
 *             left no call waiting and nothing reserved, as for the counts. What each says it
 *             spent (`spentMicroUsd`) is what it measured: the sum of what its models' whole
 *             answers cost by their usage (`models`). A proxy that keeps a call's reservation
 *             as spend, because it could not say what the call cost, stops, and has a spend
 *             that is more than its models' costs: either is a row that does not hold. Every
 *             request that was started, in a run that has an agent, says what it cost, and
 *             none in a run that has no agent says a cost but 0. And the costs of all the
 *             requests are, in all, exactly what the proxies spent in all, with each proxy's
 *             spend no less than the cost of the runs whose agents are all its provider's,
 *             and no more than the cost of the runs that have an agent of its provider.
 *   split     each of them wrote its last state in this job, never stopped forwarding, and
 *             left no call waiting and nothing reserved, as for the counts. A proxy keeps
 *             what the whole answers of the calls that named each mark cost by their usage
 *             (`marks`, provider-proxy.js), and a run's backend names, with each call, the
 *             run and the request that the gateway says was running when the call arrived
 *             (mark.js `markOf`, hosted-backend.js). Every request of the report makes a
 *             mark no other request of it makes, and what it says it cost is exactly what
 *             the proxies kept under that mark, in all. Nothing a proxy measured is left
 *             over: none of it is under a mark that is no request of the report (a run
 *             alone, or a run or a request the report does not have), none is at the proxy
 *             of a provider the request's run has no agent of, none is under no mark
 *             (`unmarked`), and what each proxy says it spent is the sum of what it kept
 *             under its marks. Every request that was started, in a run that has an agent,
 *             says what it cost.
 *   provider  each of them says, in a state it wrote in this job, that it was its
 *             provider's own proxy (`standIn` is `false`): one that was started for the
 *             provider's host with the provider's key (provider-proxy.js
 *             `startProviderProxy`), and not a stand-in, which holds no key and whose calls
 *             no provider billed. One proxy that is a stand-in, or does not say which it was,
 *             and the row does not hold of any.
 *
 * Each word of a state is asked as that literal, and a count as a whole number: a state that
 * says it another way, or does not say it, is one of which the row does not hold. The row of
 * the spend is an agreement of sums: it reads what a proxy measured in all, and not what the
 * proxy measured for which request, so the row does not say that each request cost what the
 * report says of it, or which arm's requests cost what. That is the row of the split, and it
 * is why the spend qualifies no cost by itself: the gate compares the cost of one
 * configuration and arm with another's, and the costs of two arms taken for each other's add
 * up to the same. A request's cost in the report is what the harness read from the proxies'
 * running totals as the request ended (harness.js). The row of the spend says that those
 * readings add up to what the proxies measured by the end, and to no more and no less, and
 * the row of the split that each of them is what the proxies kept, call by call, for the
 * calls that named that request.
 *
 * What the row of the split says of a request is no more than its mark says. A mark is the
 * word of the account that ran the gateway and its backends, which is the workflow's and not
 * the agents': an agent chooses no mark, and the proxy cannot tell which run a call was made
 * in. And the request in a mark is the one that was running when the call arrived at the
 * gateway (gateway.js), which is when the call arrived and no proof of what caused it. A call
 * that an agent makes for one request's work and that first arrives when the next request of
 * its run is running is under the next one's mark, and in the next one's cost by the
 * harness's reading as well: the two records agree, and the cost is in its run and in the
 * wrong request of it. One that arrives when no request is running is under the mark of the
 * run alone, and where it cost anything the row does not hold. And one that arrives in a
 * request and is priced only after that request's cost was read, its body or its answer
 * having come late, keeps its cost under that request's mark, while the harness's reading
 * has it in a later request's cost or in none: the two records do not agree, and the row does
 * not hold, whether or not the job's total is the same.
 *
 * And what a proxy's file says is the word of the account the proxy ran as, like every file
 * here: the row of the proxies' provider is that word read, and is no finding of this
 * program's about where a call went. What stands behind the word is the workflow that started
 * the proxy, at the commit the job names, which is the history's to ask of GitHub (history.js)
 * and not this program's.
 *
 * Qualifying is a function of the files and of this checkout (the gate file, the lock, the
 * files of `jq`): the same ones give the same report, byte for byte. Nothing in a file is run,
 * and nothing in one says how it is judged.
 *
 * It exits with 0 when it wrote a qualified report, whatever that report qualifies for; with
 * 1 when there is no report to qualify (`report.json` is not there or is not a valid report
 * of the harness's) or a verdict could not be made; and with 2 when it was not called as
 * above. It does not write over a file.
 *
 *   node tools/benchmarks/memory/qualify.js --of-another-job qualified.json
 *
 * is what a job that is not the scheduled one asks of the qualified report it made of its own
 * files (`ofAnotherJob`): it exits with 0 only where the file is a valid report with evidence
 * that qualifies for nothing and names `not-the-scheduled-job` under every figure, the row of
 * `job.json` says `false`, and the row of each other file says `true`. Each is asked as that
 * literal: a row that says nothing, or says it another way, is neither. With
 * `--counts-compared`, which a job whose calls took a proxy adds, the row of the proxies'
 * counts has to say `true` as well: a job that started a proxy and whose counts were not
 * compared, or do not agree, did not get the report it has to get. The row of the proxies'
 * spend has to say `true` then too, and so has the row of the split: the stand-in's proxy
 * measures a cost by the committed prices as a provider's own does, and keeps it by mark as
 * a provider's own does. And the row of the
 * proxies' provider has to say `false`, with or without it: no job but the scheduled one
 * starts a proxy that holds a key.
 *
 *   node tools/benchmarks/memory/qualify.js --again artifact.zip
 *
 * **Making it again.** A qualified report is not taken at its word either. A run uploads the
 * files of its evidence and its qualified report as one artifact (`ARTIFACT`: the files in
 * `evidence/`, the report beside it), and `madeAgain` is given that archive's bytes. It reads
 * the files out of it as data (artifact.js), qualifies them here, with this checkout's gate
 * file, lock and files of `jq`, and gives the report only where what it made is, byte for
 * byte, the qualified report the archive holds. A qualified report without its files, with
 * other files than it was made from, or made under another gate or lock than this checkout's,
 * is no report (`AGAIN_PROBLEMS`). `--again` says which it is and exits with 0 where the
 * report is the one its files give, with 1 where the archive holds no such report, and with 2
 * where nothing was found out: the archive is not there as an ordinary file, a verdict could
 * not be made, or it was not called as above. A 2 is no finding about the archive.
 *
 * It says of an archive that its report is what its files give under this checkout, and
 * nothing more: not which run the archive is of, which is GitHub's word and asked elsewhere,
 * and not that the report counts for anything, which is the gate's to say (gate.js).
 *
 * **Whose lock.** `--again` gives `madeAgain` the digest of the lock in its own checkout. That
 * is the run's own lock only where the archive is of the commit that is checked out, which is
 * so for a job that asks it of its own files and is all `--again` is for. A reader of other
 * runs' archives (the history: history.js) has two checkouts in mind and is not to mix them:
 * the code and the files of `jq` are those of the checkout it trusts, its own, and
 * `lockSha256` is the digest of the exact bytes of the lock at the commit GitHub says the run
 * was of. Its own checkout's lock is not that. A lock it could not get is no lock, and the run
 * is then not asked: `madeAgain` throws where it is not given a digest. Under another lock's
 * digest the row of `install.json` holds in no report that is made, so an archive whose report
 * says that row holds gives no report. This holds a run to its own lock. It does not hold the
 * runs of a streak to one lock.
 *
 * **What it prints is its own words.** Where there is no report to qualify it says which of
 * three things is so (`NoReport`), and of a report that is not valid how many things are wrong
 * with it, not what they are: a problem can name a field of the file. Of an archive it says
 * one of `AGAIN_PROBLEMS`. Where anything else stopped it, it says the stage and a code, each
 * of a fixed list (`STAGES`, and sandbox/stopped.js), and nothing of the error.
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { filesOf } from "./artifact.js";
import { loadGate } from "./gate.js";
import { readLock } from "./install-agents.js";
import { JOB_FIELDS, jobProblems, sameJob } from "./job.js";
import { markOf } from "./mark.js";
import { ordinaryFile } from "./ordinary-file.js";
import { stoppedAt, where } from "./sandbox/stopped.js";
import {
  BOUNDARY_ROWS,
  DIAGNOSTIC_REASONS,
  EVIDENCE_FILES,
  EVIDENCE_NAMES,
  EVIDENCE_ROWS,
  PROXY_FILES,
  QUALIFYING,
  QUALIFY_REASONS,
  stamp,
  validateReport,
} from "./report.js";

const here = dirname(fileURLToPath(import.meta.url));

/** The workflow whose reports can qualify, and the branch it runs on. */
export const SCHEDULED_WORKFLOW = ".github/workflows/memory-benchmark.yml";
export const SCHEDULED_REF = "refs/heads/main";
export const SCHEDULED_EVENTS = ["schedule", "workflow_dispatch"];

/** The file of `jq` that makes the verdict on each file another program of the job wrote. */
export const VERDICTS = {
  boundary: join(here, "sandbox/boundary-holds.jq"),
  grading: join(here, "sandbox/grading-holds.jq"),
  outside: join(here, "sandbox/outside-ran.jq"),
};

/**
 * The most of an evidence file that is read. The limit is held while the file is read
 * (ordinary-file.js): a larger one is a file that is not there.
 */
export const EVIDENCE_BYTES = 64 * 1024 * 1024;

/** Where the program can be stopped by an error: one of these is said, with a code. */
export const STAGES = ["checkout", "evidence", "artifact", "verdicts", "writing"];

/**
 * There is no report to qualify. The message is one of this file's own sentences, with a
 * count at most, and holds nothing of a file.
 */
export class NoReport extends Error {}

const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const digestOf = (bytes) => `sha256:${createHash("sha256").update(bytes).digest("hex")}`;

/**
 * Whether the verdict of `row` holds of `value`: `jq` runs the committed file on it and says
 * yes (status 0) or no. No is a last word of `false` or `null` (1), no word at all (4) or a
 * value the verdict could not judge (5): evidence that is not as the verdict asks counts for
 * nothing. Any other end throws: `jq` did not get as far as a verdict (it is not installed, the
 * file is not a program of it, it was stopped, it ended some way its manual does not name).
 * That is a fault of this side and no finding about the evidence, so it is neither a yes nor
 * a no. `files` is for this file's tests.
 *
 * A `jq` that ended before it had taken the whole value (`EPIPE` on writing it) did run, so
 * it is not one that could not be run. It made no verdict either, whatever it ended with: it
 * cannot have judged what it did not take. A file that is no program of `jq` ends so, sooner
 * or later than the value is written, and is no verdict both ways.
 */
export function jqVerdict(row, value, files = VERDICTS) {
  const ran = spawnSync("jq", ["--exit-status", "--from-file", files[row]], {
    input: JSON.stringify(value),
    stdio: ["pipe", "ignore", "ignore"],
    timeout: 60_000,
  });
  const early = ran.error?.code === "EPIPE";
  // What stopped jq is kept as its code alone (ENOENT where there is no jq, ETIMEDOUT).
  if (ran.error && !early)
    throw Object.assign(new Error(`jq could not be run for the verdict of ${row}`), { code: ran.error.code });
  if (!early) {
    if (ran.status === 0) return true;
    if ([1, 4, 5].includes(ran.status)) return false;
  }
  // 2 is a mistake in how jq was called and 3 a program that does not compile (jq's manual).
  throw Object.assign(new Error(`jq made no verdict of ${row}`), { code: "FAILED" });
}

/** Whether `job` is one of the scheduled workflow on the main branch of its own repository. */
export const scheduled = (job) =>
  job.workflow === `${job.repository}/${SCHEDULED_WORKFLOW}@${SCHEDULED_REF}` &&
  job.ref === SCHEDULED_REF &&
  SCHEDULED_EVENTS.includes(job.event);

const isCount = (value) => Number.isSafeInteger(value) && value >= 0;

/**
 * The providers whose proxies are judged, for a valid `report` and the proxies' `states` (a
 * map from each provider whose file is there to what the file holds, undefined where that is
 * not JSON): those, and every provider a run has an agent of. None where no run has an agent:
 * a report of no agent shows nothing of a proxy.
 */
const judged = (report, states) => {
  const called = report.runs.flatMap((run) => run.agents.map((agent) => agent.provider));
  return called.length === 0 ? [] : [...new Set([...states.keys(), ...called])];
};

/**
 * Whether `state` is the last state of the proxy of `provider` in the job `job`, of a proxy
 * that forwarded to the end and has nothing in flight: what its counts and its spend are
 * both read from.
 */
const settled = (state, provider, job) =>
  isRecord(state) &&
  state.provider === provider &&
  sameJob(state.job, job) &&
  state.closed === true &&
  state.stopped === null &&
  state.waiting === 0 &&
  state.reservedMicroUsd === 0;

/**
 * Whether the proxies counted what the runs of a valid `report` handed to them (the header,
 * "The proxies' rows"). `job` is the job the files are of.
 */
function countsHold(report, states, job) {
  const providers = judged(report, states);
  if (providers.length === 0) return false;
  return providers.every((provider) => {
    const state = states.get(provider);
    if (!settled(state, provider, job)) return false;
    if (!isCount(state.forwarded) || !isRecord(state.refused) || !Object.values(state.refused).every(isCount))
      return false;
    let handed = 0;
    for (const run of report.runs) {
      if (!run.agents.some((agent) => agent.provider === provider)) continue;
      // A run with an agent of the provider that does not say what it handed to its proxy.
      if (!Object.hasOwn(run.calls, provider)) return false;
      // Every call this run handed over got a whole answer. It is asked of each run before its
      // calls are added: in a sum, one run's call without an answer and another's answer
      // without a call would make up for each other.
      const { sent, started, complete } = run.calls[provider];
      if (sent !== started || started !== complete) return false;
      handed += sent;
    }
    const counted = Object.values(state.refused).reduce((sum, refused) => sum + refused, state.forwarded);
    // Past the largest whole number that is exact, two sums that look the same may not be: what
    // the proxy counted has to be exact, and a sum of the runs' that is not is no exact number.
    return isCount(counted) && counted === handed;
  });
}

/**
 * Whether the proxies measured what the requests of a valid `report` say they cost (the
 * header, "The proxies' rows"). `job` is the job the files are of. It is an agreement of sums,
 * and of nothing finer: what a proxy measured for the calls of one request is `splitHolds`'s.
 */
function spendHolds(report, states, job) {
  const providers = judged(report, states);
  if (providers.length === 0) return false;
  // What each run's requests cost, and whose agents the run has. A request that was started
  // in a run with an agent and has no cost is one whose cost nobody measured: it is not 0. And
  // a run with no agent called no proxy, so a cost in it that is not 0 is one no proxy measured.
  const runs = [];
  for (const run of report.runs) {
    const of = new Set(run.agents.map((agent) => agent.provider));
    let cost = 0;
    for (const request of run.requests) {
      const said = request.costMicroUsd;
      if (said === null ? of.size > 0 && request.status !== "not-run" : of.size === 0 && said !== 0) return false;
      cost += said ?? 0;
    }
    runs.push({ of, cost });
  }
  const costOf = (which) => runs.filter(which).reduce((sum, run) => sum + run.cost, 0);
  let spent = 0;
  for (const provider of providers) {
    const state = states.get(provider);
    if (!settled(state, provider, job)) return false;
    if (!isRecord(state.models)) return false;
    // What it spent is what it measured, model by model. A reservation that was kept as spend
    // is in the first and in no model's cost, and is no measured cost.
    let measured = 0;
    for (const model of Object.values(state.models)) {
      if (!isCount(model?.costMicroUsd)) return false;
      measured += model.costMicroUsd;
    }
    if (measured !== state.spentMicroUsd) return false;
    // Each proxy before the sum of them: in a sum alone, one proxy's dollar too many and
    // another's too few would make up for each other. A run costs only at the proxies of its
    // own agents' providers, so this proxy measured at least what the runs of its provider
    // alone cost, and at most what the runs with an agent of its provider cost. (Between two
    // proxies whose sum is exact, either bound follows from the other. Among three it does not.)
    const alone = costOf((run) => run.of.size === 1 && run.of.has(provider));
    const among = costOf((run) => run.of.has(provider));
    if (state.spentMicroUsd < alone || state.spentMicroUsd > among) return false;
    spent += state.spentMicroUsd;
  }
  // As for the counts: a sum past the largest whole number that is exact is no exact number.
  const said = costOf(() => true);
  return said === spent && isCount(said);
}

/**
 * Whether the proxies kept, for the calls that named each request of a valid `report`, what
 * that request says it cost (the header, "The proxies' rows"). `job` is the job the files are
 * of. A request is held by its mark, and nothing a proxy measured is left over.
 */
function splitHolds(report, states, job) {
  const providers = judged(report, states);
  if (providers.length === 0) return false;
  // Each request by its mark: what it says it cost, whose agents its run has, and what the
  // proxies kept for it.
  const requests = new Map();
  for (const run of report.runs) {
    const of = new Set(run.agents.map((agent) => agent.provider));
    for (const request of run.requests) {
      const mark = markOf(run.key, request.id);
      // Two requests that make one mark: what a proxy kept under it is the cost of neither.
      if (requests.has(mark)) return false;
      const said = request.costMicroUsd;
      // As for the spend: a request that was started in a run with an agent and has no cost
      // is one whose cost nobody measured. It is not 0.
      if (said === null && of.size > 0 && request.status !== "not-run") return false;
      requests.set(mark, { of, said: said ?? 0, kept: 0 });
    }
  }
  for (const provider of providers) {
    const state = states.get(provider);
    if (!settled(state, provider, job)) return false;
    // Nothing it measured is for a call that named no mark.
    if (!isRecord(state.marks) || state.unmarked?.costMicroUsd !== 0) return false;
    let kept = 0;
    for (const [mark, each] of Object.entries(state.marks)) {
      if (!isCount(each?.costMicroUsd)) return false;
      const request = requests.get(mark);
      // A cost under a mark that is no request of the report, or of a request whose run has
      // no agent of this provider: no request says it, and a run costs only at the proxies
      // of its own agents' providers.
      if (each.costMicroUsd !== 0 && !request?.of.has(provider)) return false;
      if (request) request.kept += each.costMicroUsd;
      kept += each.costMicroUsd;
    }
    // What it spent is what it kept under its marks: a reservation that was kept as spend is
    // under no mark, and is no measured cost.
    if (kept !== state.spentMicroUsd) return false;
  }
  // Each request by itself, and not the sum of them. A cost past the largest whole number
  // that is exact is no exact number, as for the counts.
  for (const { said, kept } of requests.values()) if (said !== kept || !isCount(said)) return false;
  return true;
}

/**
 * Whether each proxy that is judged for a valid `report` says that it was its provider's own
 * (the header, "The proxies' rows"). `job` is the job the files are of. `standIn` is asked as
 * the literal `false`: a state that does not say it, or says it another way, is not one of a
 * provider's own proxy.
 */
function providerHolds(report, states, job) {
  const providers = judged(report, states);
  if (providers.length === 0) return false;
  return providers.every((provider) => {
    const state = states.get(provider);
    return isRecord(state) && state.provider === provider && sameJob(state.job, job) && state.standIn === false;
  });
}

/**
 * The qualified report of `files`: `{ <name>: bytes or null }` for each name of
 * `EVIDENCE_NAMES`, null for one that is not there. `gate` is the gate in force (gate.js
 * `loadGate`) and `lockSha256` the digest of the agents' lock (install-agents.js `readLock`),
 * both this checkout's. Throws where there is no report to qualify.
 */
export function qualify({ files, gate, lockSha256, verdict = jqVerdict }) {
  const read = (name) => {
    try {
      return files[name] ? JSON.parse(files[name].toString("utf8")) : undefined;
    } catch {
      return undefined;
    }
  };
  const parsed = Object.fromEntries(Object.entries(EVIDENCE_FILES).map(([row, name]) => [row, read(name)]));
  /** Each provider whose proxy's file is there, with what the file holds. */
  const states = new Map(
    Object.entries(PROXY_FILES)
      .filter(([, name]) => files[name])
      .map(([provider, name]) => [provider, read(name)]),
  );
  const { report } = parsed;
  if (report === undefined) throw new NoReport(`${EVIDENCE_FILES.report} is not there, or is not JSON`);
  // How many things are wrong with it, and not what: a problem can name a field of the file.
  const problems = validateReport(report);
  if (problems.length > 0)
    throw new NoReport(`${EVIDENCE_FILES.report} is not a valid report (${problems.length} wrong with it)`);
  if (report.evidence !== null) throw new NoReport(`${EVIDENCE_FILES.report} is a qualified report already`);

  const job =
    jobProblems(parsed.job).length === 0
      ? Object.fromEntries(JOB_FIELDS.map((field) => [field, parsed.job[field]]))
      : null;
  const ofJob = (row) => job !== null && isRecord(parsed[row]) && sameJob(parsed[row].job, job);
  const holds = {
    job: job !== null && scheduled(job),
    boundary: ofJob("boundary") && verdict("boundary", parsed.boundary),
    grading: ofJob("grading") && verdict("grading", parsed.grading),
    outside: ofJob("outside") && verdict("outside", parsed.outside),
    install:
      ofJob("install") &&
      parsed.install.schemaVersion === 1 &&
      parsed.install.locked === true &&
      typeof lockSha256 === "string" &&
      parsed.install.lock?.sha256 === lockSha256,
    report:
      ofJob("report") &&
      same(report.gate, { revision: gate.revision, digest: gate.digest }) &&
      QUALIFYING.every((what) => same(report.diagnostic[what], ["no-boundary-check"])),
    // The proxies are held against this report's runs, so against a report of this job.
    counts: ofJob("report") && countsHold(report, states, job),
    // And their dollars against what this report's requests say they cost.
    spend: ofJob("report") && spendHolds(report, states, job),
    // And what they kept for the calls that named each request against what that request says.
    split: ofJob("report") && splitHolds(report, states, job),
    // What each proxy says it was, of the proxies this report's runs are held against.
    provider: ofJob("report") && providerHolds(report, states, job),
  };

  const reasons = new Set(QUALIFYING.flatMap((what) => report.diagnostic[what]));
  if (BOUNDARY_ROWS.every((row) => holds[row])) reasons.delete("no-boundary-check");
  for (const reason of QUALIFY_REASONS) if (!holds[DIAGNOSTIC_REASONS[reason].row]) reasons.add(reason);
  return {
    ...report,
    evidence: {
      job,
      files: Object.fromEntries(EVIDENCE_NAMES.map((name) => [name, files[name] ? digestOf(files[name]) : null])),
      holds: Object.fromEntries(EVIDENCE_ROWS.map((row) => [row, holds[row]])),
    },
    ...stamp([...reasons]),
  };
}

/** The rows of the files a job's own steps have judged before it qualifies its report. */
export const JUDGED_ROWS = ["boundary", "grading", "outside", "install", "report"];

/**
 * What keeps `qualified` from being the qualified report a job that is not the scheduled one
 * has to get of its own files, as a list of this file's own sentences; empty where nothing
 * does. Each `true` and `false` is asked as that literal. `compared` is for a job whose calls
 * took a proxy: the rows of the proxies' counts, of their spend and of their spend run by run
 * have to hold then as well. The row of the
 * proxies' provider has to say `false` in every such report: only the scheduled job starts a
 * proxy with a key, so a report of another job that says its proxies were the providers' own
 * took a stand-in, or nothing, for one.
 */
export function ofAnotherJob(qualified, { compared = false } = {}) {
  if (!isRecord(qualified) || validateReport(qualified).length > 0 || !isRecord(qualified.evidence))
    return ["it is not a valid report with evidence"];
  const { qualifies, diagnostic, evidence } = qualified;
  const said = [];
  if (!QUALIFYING.every((what) => qualifies[what] === false)) said.push("a figure of it qualifies");
  if (!QUALIFYING.every((what) => diagnostic[what].includes("not-the-scheduled-job")) || evidence.holds.job !== false)
    said.push("it does not say that it is not the scheduled job's");
  if (!JUDGED_ROWS.every((row) => evidence.holds[row] === true))
    said.push("a row does not hold of a file the job's own steps judged");
  if (compared && evidence.holds.counts !== true) said.push("the counts of its proxies do not hold");
  if (compared && evidence.holds.spend !== true) said.push("the spend of its proxies does not hold");
  if (compared && evidence.holds.split !== true) said.push("the spend of its proxies does not hold run by run");
  if (evidence.holds.provider !== false) said.push("it says that its proxies were the providers' own");
  return said;
}

/** The bytes of a qualified report: what `--out` is given, and what is compared byte for byte. */
export const bytesOf = (qualified) => `${JSON.stringify(qualified, null, 2)}\n`;

/**
 * The evidence files in `dir`: `{ <name>: bytes or null }`. A file is read only where the name
 * is an ordinary file itself (no link is followed) of at most `limit` bytes, which is
 * `EVIDENCE_BYTES` where none is given; anything else is a file that is not there.
 */
export function readEvidence(dir, { limit = EVIDENCE_BYTES } = {}) {
  const files = {};
  for (const name of EVIDENCE_NAMES) {
    try {
      files[name] = ordinaryFile(join(dir, name), limit);
    } catch {
      // Not there, or not to be read: a row that does not hold.
      files[name] = null;
    }
  }
  return files;
}

/** Where a run's artifact holds the files of its evidence, and its qualified report. */
export const ARTIFACT = { evidence: "evidence/", qualified: "qualified.json" };

/**
 * The most of an artifact that is read: the report and each file of its evidence, at their
 * most. The limit is held while the archive is read (ordinary-file.js).
 */
export const ARTIFACT_BYTES = (EVIDENCE_NAMES.length + 2) * EVIDENCE_BYTES;

/** A SHA-256 digest as `readLock` gives it. */
const SHA256 = /^[0-9a-f]{64}$/;

/**
 * Why an artifact holds no qualified report that its files give. Each is a sentence of this
 * file's own; `files` is followed by which of `NoReport`'s three things is so.
 */
export const AGAIN_PROBLEMS = {
  archive: "the artifact cannot be read as an archive",
  absent: `the artifact holds no ${ARTIFACT.qualified}`,
  files: "the artifact's files give no qualified report",
  different: "the artifact's qualified report is not the one its files give",
};

/**
 * The qualified report of the artifact `zip` (an archive's bytes), made again from the
 * evidence files in it: `{ report }` where that is, byte for byte, the qualified report the
 * artifact holds, and `{ problem }`, one of `AGAIN_PROBLEMS`, where it is not or none could be
 * made. `gate` and `verdict` are `qualify`'s, and this side's own. `lockSha256` is the digest
 * of the lock at the commit the run was of ("Whose lock" above). Throws where it is not given
 * as a digest, or a verdict could not be made: each is a fault of this side, and no finding
 * about the artifact.
 */
export function madeAgain({ zip, gate, lockSha256, verdict = jqVerdict }) {
  if (typeof lockSha256 !== "string" || !SHA256.test(lockSha256))
    throw new TypeError("a lock is given as its SHA-256 digest");
  const names = EVIDENCE_NAMES;
  let read;
  try {
    read = filesOf(zip, [ARTIFACT.qualified, ...names.map((name) => `${ARTIFACT.evidence}${name}`)], {
      limit: EVIDENCE_BYTES,
    });
  } catch {
    // Which way it cannot be read is artifact.js's to know. Here it is one thing.
    return { problem: AGAIN_PROBLEMS.archive };
  }
  const given = read[ARTIFACT.qualified];
  if (given === null) return { problem: AGAIN_PROBLEMS.absent };
  let made;
  try {
    made = qualify({
      files: Object.fromEntries(names.map((name) => [name, read[`${ARTIFACT.evidence}${name}`]])),
      gate,
      lockSha256,
      verdict,
    });
  } catch (error) {
    if (!(error instanceof NoReport)) throw error;
    return { problem: `${AGAIN_PROBLEMS.files}: ${error.message}` };
  }
  return Buffer.from(bytesOf(made), "utf8").equals(given) ? { report: made } : { problem: AGAIN_PROBLEMS.different };
}

/**
 * The bytes of the archive at `path`, where it is an ordinary file itself (no link is
 * followed) of at most `limit` bytes, which is `ARTIFACT_BYTES` where none is given. Throws
 * with a code where it is not (`ordinaryFile`).
 */
export const readArtifact = (path, { limit = ARTIFACT_BYTES } = {}) => ordinaryFile(path, limit);

/** What the proxies' four rows are called in a line. */
const PROXY_ROWS = {
  counts: "the proxies' counts",
  spend: "the proxies' spend",
  split: "the proxies' spend, run by run",
  provider: "the proxies are the providers' own",
};

/** A qualified report's evidence and reasons as lines. Everything printed is this file's own words. */
export function render(qualified) {
  const { evidence, diagnostic, qualifies } = qualified;
  const there = Object.values(PROXY_FILES).filter((name) => evidence.files[name] !== null);
  const proxies = there.length > 0 ? there.join(", ") : "no proxy's file is there";
  const rows = EVIDENCE_ROWS.map((row) => {
    const name = EVIDENCE_FILES[row];
    const what = name
      ? evidence.files[name] === null
        ? `${name} (not there)`
        : name
      : `${PROXY_ROWS[row]} (${proxies})`;
    return `  ${evidence.holds[row] ? "holds        " : "does not hold"}  ${what}`;
  });
  const figures = QUALIFYING.map(
    (what) => `  ${what}: ${qualifies[what] ? "qualifies" : `diagnostic (${diagnostic[what].join(", ")})`}`,
  );
  return ["The rows of the job's evidence:", ...rows, "What the report's figures are:", ...figures].join("\n");
}

function main() {
  let values;
  try {
    ({ values } = parseArgs({
      options: {
        evidence: { type: "string" },
        out: { type: "string" },
        "of-another-job": { type: "string" },
        "counts-compared": { type: "boolean" },
        again: { type: "string" },
      },
    }));
  } catch {
    values = {};
  }
  const USAGE =
    "usage: qualify.js --evidence <dir> --out <file> | qualify.js --of-another-job <file> [--counts-compared] | qualify.js --again <artifact.zip>\n";
  // Only the question of another job's report takes `--counts-compared`.
  if (values["counts-compared"] && !values["of-another-job"]) values = {};
  if (values.again && !values.evidence && !values.out && !values["of-another-job"]) {
    let stage = "checkout";
    let again;
    try {
      const gate = loadGate();
      const lockSha256 = readLock().sha256;
      stage = "artifact";
      const zip = readArtifact(values.again);
      stage = "verdicts";
      again = madeAgain({ zip, gate, lockSha256 });
    } catch (error) {
      // No finding about the archive: a stage and a code, and nothing of the error.
      process.stderr.write(
        `Nothing was found out of the artifact: it stopped at ${where(stoppedAt(STAGES, stage, error))}.\n`,
      );
      process.exit(2);
    }
    process.stdout.write(
      again.report
        ? `The artifact's qualified report is the one its files give.\n${render(again.report)}\n`
        : `The artifact holds no report that counts: ${again.problem}.\n`,
    );
    process.exit(again.report ? 0 : 1);
  }
  if (values["of-another-job"] && !values.evidence && !values.out && !values.again) {
    let qualified;
    try {
      qualified = JSON.parse(ordinaryFile(values["of-another-job"], EVIDENCE_BYTES).toString("utf8"));
    } catch {
      // Not there, not an ordinary file of a report's size, or not JSON: not a report.
    }
    const compared = values["counts-compared"] === true;
    const said = ofAnotherJob(qualified, { compared });
    process.stdout.write(
      said.length === 0
        ? `The report qualifies for nothing, says that it is not the scheduled job's, and does not say that its proxies were the providers' own.${compared ? " The counts and the spend of its proxies hold, and the spend run by run." : ""}\n`
        : `The report is not what a job that is not the scheduled one has to get: ${said.join("; ")}.\n`,
    );
    process.exit(said.length === 0 ? 0 : 1);
  }
  if (!values.evidence || !values.out || values["of-another-job"] || values.again) {
    process.stderr.write(USAGE);
    process.exit(2);
  }
  let stage = "checkout";
  try {
    const gate = loadGate();
    const lockSha256 = readLock().sha256;
    stage = "evidence";
    const files = readEvidence(resolve(values.evidence));
    stage = "verdicts";
    const qualified = qualify({ files, gate, lockSha256 });
    stage = "writing";
    writeFileSync(values.out, bytesOf(qualified), { flag: "wx" });
    process.stdout.write(`${render(qualified)}\n`);
  } catch (error) {
    // Its own sentence where there is no report, and else a stage and a code: an error's text
    // can hold a value of a file or a path, and a job's log is read for commands.
    const said = error instanceof NoReport ? error.message : `it stopped at ${where(stoppedAt(STAGES, stage, error))}`;
    process.stderr.write(`No qualified report was made: ${said}.\n`);
    process.exit(1);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) main();
