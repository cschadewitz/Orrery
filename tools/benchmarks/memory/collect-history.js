/**
 * Collects the history the memory benchmark's gate is computed from, and prints the gate's
 * verdict over it (#1392, step 5: "The job's evidence" in
 * docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 *   node tools/benchmarks/memory/collect-history.js [--runs 20] [--job job.json] [--out verdict.json]
 *
 * It asks GitHub (github.js) for the latest completed runs of the scheduled workflow on the
 * main branch that the schedule started, and of each one for the artifacts listed under it,
 * the archive of the one that is to be read, and the lock at the run's commit. What those
 * mean is history.js's to say, and this file adds nothing to it: a run is in the history with
 * its report or as a run with no report, oldest first, and the verdict is the gate's
 * (gate.js `evaluateGate`). The code, the gate file and the files of `jq` are this checkout's.
 * Each run's lock is its own.
 *
 * No run GitHub lists is left out. A run it lists that is not one the schedule started on
 * the main branch was not asked for, and then nothing is said at all: the listing is not
 * what this program takes it for.
 *
 * It ends with 0 where the gate passes, with 1 where it does not, and with 2 where nothing
 * was found out: GitHub did not answer, or not in time (github.js `ASK_MS`, `ARCHIVE_MS`), a
 * verdict could not be made (no `jq`), the file could not be written, or it was not called as
 * above. A 2 is no finding about any run, and nothing is printed of the runs that were judged
 * before it: a history that is not whole is no history. It does not write over a file.
 *
 * Given the file of the job it is asked in (`--job job.json` of job.js, with `--out`), the
 * verdict it writes names that job, as every file does that a program of a job writes of it.
 * The file is read before anything else is: one that does not hold a job is one more way that
 * nothing was found out, and then the token is not looked for and GitHub is asked nothing.
 * The job named is the one that asked. It is none of the runs the history is of.
 *
 * It needs `GITHUB_REPOSITORY` and a token that may read the repository's runs and contents
 * (`GITHUB_TOKEN`). The token is sent to GitHub's API (`GITHUB_API_URL`, an `https` address)
 * and nowhere else.
 *
 * **What it prints is its own words.** Of a run it says the run's id, which is a number, and
 * either that its report was made again or one of history.js's or qualify.js's sentences for
 * why it has none. Where it was stopped it says a stage and a code, each of a fixed list
 * (`STAGES`, sandbox/stopped.js), and nothing of an error or of what GitHub answered.
 *
 * What this rests on, and its limit, is in CREDENTIALS.md: it is GitHub's word for which run
 * made an artifact, and it is not independent of the workflow's own account, which wrote and
 * uploaded every file.
 */
import { writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { evaluateGate, loadGate, uncounted } from "./gate.js";
import { ASKED, NotAnswered, RUNS_AT_MOST, githubApi } from "./github.js";
import { HISTORY_PROBLEMS, artifactToRead, entryOf, scheduledRun } from "./history.js";
import { readJob } from "./job.js";
import { AGAIN_PROBLEMS, ARTIFACT_BYTES } from "./qualify.js";
import { stoppedAt, where } from "./sandbox/stopped.js";

/** Where the program can be stopped: one of these is said, with a code. */
export const STAGES = ["job", "checkout", ...ASKED, "verdicts", "writing"];
/** How many runs are asked for where no number is given. */
export const RUNS = 20;

const isNumber = (value) => Number.isSafeInteger(value) && value > 0;

/**
 * The gate's history of `repository`: the latest `count` runs the schedule started, oldest
 * first, each as `{ id, entry }`. `id` is the run's, and `entry` is its report or
 * `uncounted(why)` (history.js `entryOf`). `api` is github.js's. `gate` and `verdict` are
 * `madeAgain`'s. Throws `NotAnswered` where GitHub did not answer or listed a run that was
 * not asked for, and whatever a verdict that could not be made threw.
 */
export async function collect(api, { repository, count, gate, verdict }) {
  const listed = await api.runs(count);
  const refused = () => new NotAnswered("runs", { code: "FAILED" });
  for (const run of listed) if (!scheduledRun(run, repository) || !isNumber(run.run_number)) throw refused();
  if (new Set(listed.map((run) => run.run_number)).size !== listed.length) throw refused();
  if (new Set(listed.map((run) => run.id)).size !== listed.length) throw refused();
  // The order the workflow's runs were made in is GitHub's count of them, not the listing's order.
  const ordered = [...listed].sort((a, b) => a.run_number - b.run_number);
  const history = [];
  for (const run of ordered) {
    const artifacts = await api.artifacts(run.id);
    const read = artifactToRead(run, artifacts);
    let archive = null;
    let lock = null;
    let entry;
    if (read.artifact) {
      archive = await api.archive(read.artifact.id, ARTIFACT_BYTES);
      // An archive that is larger than is read was not kept, and nothing more is asked of the run.
      if (archive === null) entry = uncounted(HISTORY_PROBLEMS.large);
      else lock = await api.lock(run.head_sha);
    }
    entry ??= entryOf({ repository, run, artifacts, archive, lock, gate, verdict });
    history.push({ id: run.id, entry });
  }
  return history;
}

/** Why a run has no report, where that is one of this side's own sentences, and null otherwise. */
const ownWords = (why) =>
  typeof why === "string" &&
  (Object.values(HISTORY_PROBLEMS).includes(why) ||
    Object.values(AGAIN_PROBLEMS).some((own) => why === own || why.startsWith(`${own}: `)))
    ? why
    : null;

/** A history and the gate's verdict over it as lines. */
export function render(history, verdict) {
  const runs = history.map(({ id, entry }) => {
    const none = Object.hasOwn(entry, "uncounted");
    const why = none ? ownWords(entry.uncounted) : null;
    return `  run ${isNumber(id) ? id : "?"}: ${none ? `no report${why ? ` (${why})` : ""}` : "its report was made again from its artifact"}`;
  });
  const arms = Object.entries(verdict.arms).map(
    ([arm, said]) =>
      `  ${arm}: ${said.pass ? "passes" : "does not pass"}, ${said.streak} of ${said.needed} runs in a row`,
  );
  return [
    `The latest ${history.length} completed runs the schedule started, oldest first:`,
    ...runs,
    `The gate ${verdict.pass ? "passes" : "does not pass"}:`,
    ...arms,
  ].join("\n");
}

export const USAGE = "usage: collect-history.js [--runs N] [--job FILE] [--out FILE]\n";

/**
 * The program. `argv` is its arguments and `env` its environment; `fetch` and `verdict` are
 * the platform's and `jq`'s where none is given; `out` and `err` take what it prints.
 * Returns the status it ends with.
 */
export async function main({ argv, env, fetch, verdict, out, err }) {
  let values;
  try {
    ({ values } = parseArgs({
      args: argv,
      options: { runs: { type: "string", default: String(RUNS) }, job: { type: "string" }, out: { type: "string" } },
    }));
  } catch {
    values = null;
  }
  const count = /^[1-9][0-9]{0,2}$/.test(values?.runs ?? "") ? Number(values.runs) : 0;
  // The job is named in what is written, so its file is given only where something is.
  const named = values?.job === undefined || values.out !== undefined;
  if (values === null || !named || count < 1 || count > RUNS_AT_MOST) {
    err(USAGE);
    return 2;
  }
  let stage = "job";
  try {
    // The job's file first: where it holds no job, nothing else is read and nothing is asked.
    const job = values.job === undefined ? undefined : readJob(values.job);
    stage = "checkout";
    const gate = loadGate();
    const repository = env.GITHUB_REPOSITORY;
    const api = githubApi({ repository, token: env.GITHUB_TOKEN, url: env.GITHUB_API_URL || undefined, fetch });
    stage = "verdicts";
    const history = await collect(api, { repository, count, gate, verdict });
    const said = evaluateGate(
      gate,
      history.map(({ entry }) => entry),
    );
    stage = "writing";
    if (values.out) {
      const runs = history.map(({ id, entry }) => ({
        id,
        report: !Object.hasOwn(entry, "uncounted"),
        why: Object.hasOwn(entry, "uncounted") ? ownWords(entry.uncounted) : null,
      }));
      const found = job === undefined ? { verdict: said, runs } : { job, verdict: said, runs };
      writeFileSync(values.out, `${JSON.stringify(found, null, 2)}\n`, { flag: "wx" });
    }
    out(`${render(history, said)}\n`);
    return said.pass ? 0 : 1;
  } catch (error) {
    // A stage and a code, and nothing of the error: an answer's text can hold anything.
    const at = error instanceof NotAnswered ? error.stopped : stoppedAt(STAGES, stage, error);
    err(`Nothing was found out of the history: it stopped at ${where(at)}.\n`);
    return 2;
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href)
  process.exitCode = await main({
    argv: process.argv.slice(2),
    env: process.env,
    out: (text) => process.stdout.write(text),
    err: (text) => process.stderr.write(text),
  });
