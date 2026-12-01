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
 */
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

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
  const problems = Object.keys(job)
    .filter((field) => !JOB_FIELDS.includes(field))
    .map((field) => `${field} is not a field of a job`);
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

/** The job in `file`. Throws where the file does not hold one. */
export function readJob(file) {
  let job;
  try {
    job = JSON.parse(readFileSync(file, "utf8"));
  } catch (error) {
    throw new Error(`${file} could not be read as a job: ${error.message}`, { cause: error });
  }
  const problems = jobProblems(job);
  if (problems.length > 0) throw new Error(`${file} does not name a job: ${problems.join("; ")}`);
  return Object.fromEntries(JOB_FIELDS.map((field) => [field, job[field]]));
}

/** Whether two jobs are one: each names a job, and every field is the same. */
export const sameJob = (a, b) =>
  jobProblems(a).length === 0 && jobProblems(b).length === 0 && JOB_FIELDS.every((field) => a[field] === b[field]);

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  let out;
  try {
    out = parseArgs({ options: { out: { type: "string" } } }).values.out;
  } catch {
    out = undefined;
  }
  if (!out) {
    process.stderr.write("usage: job.js --out <file>\n");
    process.exit(2);
  }
  try {
    writeFileSync(out, `${JSON.stringify(jobOfRunner(), null, 2)}\n`, { flag: "wx" });
  } catch (error) {
    process.stderr.write(`${error.message}\n`);
    process.exit(1);
  }
}
