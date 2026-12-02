/**
 * The job a file of the memory benchmark's evidence was made in (#1392, step 5: "The job's
 * evidence" in docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 *   node tools/benchmarks/memory/job.js --out job.json
 *
 * writes what the runner says of the job it is running, from the variables GitHub sets for
 * every step: the repository, the workflow file and the ref it was taken from, the run's id
 * and attempt, the commit, the ref and the event. It refuses to write over a file, and it
 * writes nothing where one of the variables is not set or not of its form: outside a job of
 * GitHub Actions there is no job to name.
 *
 * Every program of a job that writes evidence is given that file (`--job job.json`) and
 * copies it into what it writes, so that a file of another run is never taken for this
 * run's. The file is what the job's own account says: it binds the files of one job to each
 * other, and proves nothing of where they came from. Which run an artifact is of is asked of
 * GitHub.
 *
 *   node tools/benchmarks/memory/job.js --job job.json --names report.json
 *
 * ends with 0 when the report names that job, and with 1 when it does not: `job.json` has to
 * hold a job, the report's `job` has to be one, and every field has to be the same. A report
 * that names none, or a file that cannot be read, does not name it.
 *
 * A file is read only where its name is an ordinary file itself (no link is followed), and up
 * to a limit that is held while it is read (ordinary-file.js): `JOB_BYTES` of a job's file and
 * `REPORT_BYTES` of a report. A larger one is a file that cannot be read.
 *
 * Nothing of a file is printed, and nothing of an error: what is wrong with a job is said by
 * the names of a job's own fields, a field that is none of them is not named, and a file that
 * could not be read or written gets a code of a fixed list (sandbox/stopped.js).
 */
import { writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { ordinaryFile } from "./ordinary-file.js";
import { code } from "./sandbox/stopped.js";

/** The most of a job's file that is read, and the most of a report that is asked whether it names one. */
export const JOB_BYTES = 64 * 1024;
export const REPORT_BYTES = 64 * 1024 * 1024;

const NAME = "[A-Za-z0-9_.-]+";
/** Each field of a job, the runner's variable it is read from, and the form it has. */
const FIELDS = {
  repository: ["GITHUB_REPOSITORY", new RegExp(`^${NAME}/${NAME}$`)],
  workflow: [
    "GITHUB_WORKFLOW_REF",
    new RegExp(`^${NAME}/${NAME}/\\.github/workflows/${NAME}\\.ya?ml@refs/[A-Za-z0-9_./-]+$`),
  ],
  runId: ["GITHUB_RUN_ID", /^[1-9][0-9]{0,19}$/],
  runAttempt: ["GITHUB_RUN_ATTEMPT", /^[1-9][0-9]{0,9}$/],
  sha: ["GITHUB_SHA", /^[0-9a-f]{40}$/],
  ref: ["GITHUB_REF", /^refs\/[A-Za-z0-9_./-]+$/],
  event: ["GITHUB_EVENT_NAME", /^[a-z_]{1,64}$/],
};
export const JOB_FIELDS = Object.keys(FIELDS);
/** The shape of a job, for a schema (report.js). */
export const JOB_SHAPE = Object.fromEntries(JOB_FIELDS.map((field) => [field, "string"]));

/** What is wrong with a job, as a list of sentences; empty when it names one. */
export function jobProblems(job) {
  if (job === null || typeof job !== "object" || Array.isArray(job)) return ["the job is not an object"];
  // A field that is none of a job's is not named: its name is text of whoever wrote the job.
  const problems = Object.keys(job).every((field) => JOB_FIELDS.includes(field))
    ? []
    : ["the job has a field that is none of a job's"];
  for (const [field, [, form]] of Object.entries(FIELDS))
    if (typeof job[field] !== "string" || !form.test(job[field])) problems.push(`the job's ${field} is not one`);
  return problems;
}

/** The job the runner says it is running, from its variables. Throws where it names none. */
export function jobOfRunner(env = process.env) {
  const job = Object.fromEntries(Object.entries(FIELDS).map(([field, [variable]]) => [field, env[variable]]));
  const problems = jobProblems(job);
  if (problems.length > 0) throw new Error(`this is not a job of GitHub Actions: ${problems.join("; ")}`);
  return job;
}

/**
 * The job in `file`, of which at most `limit` bytes are read (`JOB_BYTES` where none is given).
 * Throws where the file does not hold one, in this file's own words: the error names neither
 * the file nor anything in it, and keeps no error it was made from.
 */
export function readJob(file, { limit = JOB_BYTES } = {}) {
  let text;
  let stopped;
  try {
    text = ordinaryFile(file, limit).toString("utf8");
  } catch (error) {
    // Only its code is kept, and only where it is one of a fixed list.
    stopped = code(error?.code);
  }
  if (stopped !== undefined) throw new Error(`the file could not be read as a job (${stopped})`);
  let job;
  try {
    job = JSON.parse(text);
  } catch {
    throw new Error("the file could not be read as a job (it is not JSON)");
  }
  const problems = jobProblems(job);
  if (problems.length > 0) throw new Error(`the file does not name a job: ${problems.join("; ")}`);
  return Object.fromEntries(JOB_FIELDS.map((field) => [field, job[field]]));
}

/** Whether two jobs are one: each names a job, and every field is the same. */
export const sameJob = (a, b) =>
  jobProblems(a).length === 0 && jobProblems(b).length === 0 && JOB_FIELDS.every((field) => a[field] === b[field]);

/**
 * Whether the report in `reportFile` names the job in `jobFile`. A file that cannot be read,
 * is not JSON or holds no job names none, and so does a report whose `job` is not a whole one.
 * At most `limit` bytes of the report are read (`REPORT_BYTES` where none is given): a larger
 * one cannot be read.
 */
export function namesJob(jobFile, reportFile, { limit = REPORT_BYTES } = {}) {
  try {
    const report = JSON.parse(ordinaryFile(reportFile, limit).toString("utf8"));
    if (report === null || typeof report !== "object" || Array.isArray(report)) return false;
    return sameJob(readJob(jobFile), report.job);
  } catch {
    return false;
  }
}

/** The program: see the top of this file. Returns the status it ends with. */
function main() {
  let values = {};
  try {
    values = parseArgs({
      options: { out: { type: "string" }, job: { type: "string" }, names: { type: "string" } },
    }).values;
  } catch {
    // An option that is none: the usage below.
  }
  if (values.job && values.names && !values.out) {
    const names = namesJob(values.job, values.names);
    process.stdout.write(names ? "the report names the job\n" : "the report does not name the job\n");
    return names ? 0 : 1;
  }
  if (!values.out || values.job || values.names) {
    process.stderr.write("usage: job.js --out <file> | job.js --job <file> --names <report>\n");
    return 2;
  }
  let job;
  try {
    job = jobOfRunner();
  } catch (error) {
    // This file's own words, and the names of a job's fields.
    process.stderr.write(`${error.message}\n`);
    return 1;
  }
  try {
    writeFileSync(values.out, `${JSON.stringify(job, null, 2)}\n`, { flag: "wx" });
  } catch (error) {
    process.stderr.write(`the job's file could not be written (${code(error?.code)})\n`);
    return 1;
  }
  return 0;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  let status = 1;
  try {
    status = main();
  } catch {
    process.stderr.write("job.js ended on an error, which it does not print.\n");
  }
  process.exit(status);
}
