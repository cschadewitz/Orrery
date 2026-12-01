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
 *                  the last state of that provider's proxy (provider-proxy.js): the proxy was
 *                  closed with no call outstanding and never stopped forwarding, and it
 *                  counted exactly the calls the report's runs handed to it, every one of
 *                  which got a whole answer. This row, `counts`, is one row for all of them:
 *                  it holds where every provider a run of the report has an agent of has
 *                  such a file. A report with no run, or with an agent that was not answered
 *                  through a proxy, has no comparison of counts. The same files have a
 *                  second row, `provider`: each says that its proxy was the provider's, and
 *                  not a stand-in, which holds no key and whose calls no provider billed.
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
 *   no-provider-proxy      is named where the row of the proxies' provider does not hold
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
 *   node tools/benchmarks/memory/qualify.js --again <artifact.zip>
 *
 * **Making it again.** A qualified report is not taken at its word either. A run uploads its
 * evidence files and its qualified report as one artifact (`ARTIFACT`: the files in
 * `evidence/`, the report beside it), and `madeAgain` is given that archive: it reads the
 * files out of it (artifact.js), qualifies them here, with this checkout's gate file, lock
 * and files of `jq`, and gives the report only where what it made is, byte for byte, the
 * qualified report the archive holds. A qualified report without its files, with other files
 * than it was made from, or made under another gate or lock than this checkout's, is no
 * report. `--again` says which it is, and exits with 0 or 1.
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { closeSync, constants, fstatSync, openSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { filesOf } from "./artifact.js";
import { loadGate } from "./gate.js";
import { countProblems } from "./hosted-backend.js";
import { readLock } from "./install-agents.js";
import { JOB_FIELDS, jobProblems, sameJob } from "./job.js";
import {
  BOUNDARY_ROWS,
  DIAGNOSTIC_REASONS,
  EVIDENCE_FILES,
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

/** Every name a file of a job's evidence can have. */
const ALL_FILES = [...Object.values(EVIDENCE_FILES), ...Object.values(PROXY_FILES)];

/** The most of an evidence file that is read: a larger one is not read at all. */
export const EVIDENCE_BYTES = 64 * 1024 * 1024;

const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const digestOf = (bytes) => `sha256:${createHash("sha256").update(bytes).digest("hex")}`;

/** A verdict that could not be made: a fault of this side, and no finding about any file. */
export class VerdictError extends Error {}

/**
 * Whether the verdict of `row` holds of `value`: `jq` runs the committed file on it and says
 * yes (status 0) or anything else. Throws where `jq` did not get as far as a verdict (it is
 * not installed, the file is not a program of it, it was stopped): that is a fault of this
 * side, and no finding about the evidence.
 */
export function jqVerdict(row, value) {
  const file = VERDICTS[row];
  const ran = spawnSync("jq", ["--exit-status", "--from-file", file], {
    input: JSON.stringify(value),
    stdio: ["pipe", "ignore", "ignore"],
    timeout: 60_000,
  });
  if (ran.error) throw new VerdictError(`jq could not be run for the verdict of ${row}: ${ran.error.message}`);
  // 2 is a mistake in how jq was called and 3 a program that does not compile (jq's manual).
  if (ran.status === null || ran.status === 2 || ran.status === 3)
    throw new VerdictError(
      `jq made no verdict of ${row} (${ran.status === null ? `signal ${ran.signal}` : ran.status})`,
    );
  return ran.status === 0;
}

/** Whether `job` is one of the scheduled workflow on the main branch of its own repository. */
export const scheduled = (job) =>
  job.workflow === `${job.repository}/${SCHEDULED_WORKFLOW}@${SCHEDULED_REF}` &&
  job.ref === SCHEDULED_REF &&
  SCHEDULED_EVENTS.includes(job.event);

const isCount = (value) => Number.isInteger(value) && value >= 0;

/**
 * Whether the proxies' counts are the gateway's, for a valid `report` and the proxies' states
 * (`{ <provider>: the content of its file }`): for every provider a run has an agent of, each
 * of those runs says what it handed to that provider's proxy, and the proxy's last state, of
 * this `job`, counted exactly that many calls in all, each of which got a whole answer.
 */
function countsHold(report, states, job) {
  const providers = [...new Set(report.runs.flatMap((run) => run.agents.map((agent) => agent.provider)))];
  if (providers.length === 0) return false;
  return providers.every((provider) => {
    const state = states[provider];
    if (!isRecord(state) || !sameJob(state.job, job) || state.provider !== provider) return false;
    // Its last state, with nothing in flight, of a proxy that forwarded to the end.
    if (state.closed !== true || state.stopped !== null || state.waiting !== 0 || state.reservedMicroUsd !== 0)
      return false;
    if (!isCount(state.forwarded) || !isRecord(state.refused) || !Object.values(state.refused).every(isCount))
      return false;
    const backend = { sent: 0, started: 0, complete: 0 };
    for (const run of report.runs) {
      if (!run.agents.some((agent) => agent.provider === provider)) continue;
      // A run with an agent of the provider that was not answered through its proxy.
      if (!Object.hasOwn(run.calls, provider)) return false;
      for (const count of Object.keys(backend)) backend[count] += run.calls[provider][count];
    }
    const seen = state.forwarded + Object.values(state.refused).reduce((sum, n) => sum + n, 0);
    return countProblems({ proxy: state, backend }).length === 0 && seen === backend.sent;
  });
}

/**
 * Whether the proxies were the providers': for every provider a run of a valid `report` has
 * an agent of, the proxy's state, of this `job`, says that it was not a stand-in.
 */
function providersHold(report, states, job) {
  const providers = [...new Set(report.runs.flatMap((run) => run.agents.map((agent) => agent.provider)))];
  return (
    providers.length > 0 &&
    providers.every((provider) => {
      const state = states[provider];
      return isRecord(state) && sameJob(state.job, job) && state.provider === provider && state.standIn === false;
    })
  );
}

/**
 * The qualified report of `files`: `{ <name>: bytes or null }` for each name of
 * `EVIDENCE_FILES` and of `PROXY_FILES`, null for one that is not there. `gate` is the gate
 * in force (gate.js `loadGate`) and `lockSha256` the digest of the agents' lock
 * (install-agents.js `readLock`), both this checkout's. Throws where there is no report to
 * qualify.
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
  const proxies = Object.fromEntries(Object.entries(PROXY_FILES).map(([provider, name]) => [provider, read(name)]));
  const { report } = parsed;
  if (report === undefined) throw new Error(`${EVIDENCE_FILES.report} is not there, or is not JSON`);
  const problems = validateReport(report);
  if (problems.length > 0)
    throw new Error(`${EVIDENCE_FILES.report} is not a valid report: ${problems.slice(0, 5).join("; ")}`);
  if (report.evidence !== null) throw new Error(`${EVIDENCE_FILES.report} is a qualified report already`);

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
    // The counts are held against this report's own, so against a report of this job.
    counts: ofJob("report") && countsHold(report, proxies, job),
    provider: ofJob("report") && providersHold(report, proxies, job),
  };

  const reasons = new Set(QUALIFYING.flatMap((what) => report.diagnostic[what]));
  if (BOUNDARY_ROWS.every((row) => holds[row])) reasons.delete("no-boundary-check");
  for (const reason of QUALIFY_REASONS) if (!holds[DIAGNOSTIC_REASONS[reason].row]) reasons.add(reason);
  return {
    ...report,
    evidence: {
      job,
      files: Object.fromEntries(ALL_FILES.map((name) => [name, files[name] ? digestOf(files[name]) : null])),
      holds: Object.fromEntries(EVIDENCE_ROWS.map((row) => [row, holds[row]])),
    },
    ...stamp([...reasons]),
  };
}

/** The bytes of a qualified report: what `--out` is given, and what is compared byte for byte. */
export const bytesOf = (qualified) => `${JSON.stringify(qualified, null, 2)}\n`;

/**
 * The evidence files in `dir`: `{ <name>: bytes or null }`. A file is read only where the name
 * is an ordinary file itself (no link is followed) of at most `EVIDENCE_BYTES`; anything else
 * is a file that is not there.
 */
export function readEvidence(dir) {
  const files = {};
  for (const name of ALL_FILES) {
    files[name] = null;
    let fd;
    try {
      fd = openSync(join(dir, name), constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
      const found = fstatSync(fd);
      if (!found.isFile() || found.size > EVIDENCE_BYTES) continue;
      const bytes = readFileSync(fd);
      if (bytes.length <= EVIDENCE_BYTES) files[name] = bytes;
    } catch {
      // Not there, or not to be read: a row that does not hold.
    } finally {
      if (fd !== undefined) closeSync(fd);
    }
  }
  return files;
}

/** Where a run's artifact holds the files of its evidence, and its qualified report. */
export const ARTIFACT = { evidence: "evidence/", qualified: "qualified.json" };

/**
 * The qualified report of the artifact `zip` (an archive's bytes), made again from the
 * evidence files in it: `{ report }` where that is, byte for byte, the qualified report the
 * artifact holds, and `{ problem }`, a sentence, where it is not or none could be made.
 * `gate`, `lockSha256` and `verdict` are `qualify`'s, and this side's own.
 */
export function madeAgain({ zip, gate, lockSha256, verdict = jqVerdict }) {
  const names = ALL_FILES;
  let read;
  try {
    read = filesOf(zip, [ARTIFACT.qualified, ...names.map((name) => `${ARTIFACT.evidence}${name}`)], {
      limit: EVIDENCE_BYTES,
    });
  } catch (error) {
    return { problem: `the artifact could not be read: ${error.message}` };
  }
  const given = read[ARTIFACT.qualified];
  if (given === null) return { problem: `the artifact holds no ${ARTIFACT.qualified}` };
  let made;
  try {
    made = qualify({
      files: Object.fromEntries(names.map((name) => [name, read[`${ARTIFACT.evidence}${name}`]])),
      gate,
      lockSha256,
      verdict,
    });
  } catch (error) {
    if (error instanceof VerdictError) throw error;
    return { problem: `the artifact's files give no qualified report: ${error.message}` };
  }
  return Buffer.from(bytesOf(made), "utf8").equals(given)
    ? { report: made }
    : { problem: "the artifact's qualified report is not the one its files give" };
}

/** A qualified report's evidence and reasons as lines. Everything printed is this file's own words. */
export function render(qualified) {
  const { evidence, diagnostic, qualifies } = qualified;
  const rows = EVIDENCE_ROWS.map((row) => {
    const name = EVIDENCE_FILES[row];
    const proxies = Object.values(PROXY_FILES).filter((file) => evidence.files[file] !== null);
    const of = proxies.length > 0 ? proxies.join(", ") : "no proxy's file is there";
    const said = { counts: `the proxies' counts (${of})`, provider: `the proxies are the providers' (${of})` };
    const what = name ? (evidence.files[name] === null ? `${name} (not there)` : name) : said[row];
    return `  ${evidence.holds[row] ? "holds        " : "does not hold"}  ${what}`;
  });
  const figures = QUALIFYING.map(
    (what) => `  ${what}: ${qualifies[what] ? "qualifies" : `diagnostic (${diagnostic[what].join(", ")})`}`,
  );
  return ["The rows of the job's evidence:", ...rows, "What the report's figures are:", ...figures].join("\n");
}

/** What a message says, with nothing in it that a job's log would read as a command. */
const plain = (message) => String(message).replace(/[^A-Za-z0-9 _.,:;/"'()[\]=+-]/g, "?");

function main() {
  let values;
  try {
    ({ values } = parseArgs({
      options: { evidence: { type: "string" }, out: { type: "string" }, again: { type: "string" } },
    }));
  } catch {
    values = {};
  }
  const asked = values.again ? !values.evidence && !values.out : values.evidence && values.out;
  if (!asked) {
    process.stderr.write("usage: qualify.js --evidence <dir> --out <file> | qualify.js --again <artifact.zip>\n");
    process.exit(2);
  }
  if (values.again) {
    let again;
    try {
      again = madeAgain({ zip: readFileSync(values.again), gate: loadGate(), lockSha256: readLock().sha256 });
    } catch (error) {
      again = { problem: error.message };
    }
    if (again.report) {
      process.stdout.write(`The artifact's qualified report is the one its files give.\n${render(again.report)}\n`);
      return;
    }
    process.stderr.write(`The artifact holds no report that counts: ${plain(again.problem)}\n`);
    process.exit(1);
  }
  try {
    const qualified = qualify({
      files: readEvidence(resolve(values.evidence)),
      gate: loadGate(),
      lockSha256: readLock().sha256,
    });
    writeFileSync(values.out, bytesOf(qualified), { flag: "wx" });
    process.stdout.write(`${render(qualified)}\n`);
  } catch (error) {
    // A message may hold a value of a file, and a job's log is read for commands.
    process.stderr.write(`No qualified report was made: ${plain(error.message)}\n`);
    process.exit(1);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) main();
