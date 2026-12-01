/**
 * Collects the history the memory benchmark's gate is computed from (#1392, step 5: "The
 * job's evidence" in docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 *   node tools/benchmarks/memory/history.js [--runs 20] [--out verdict.json]
 *
 * asks GitHub for the latest completed runs of the scheduled workflow on the main branch,
 * reads the artifact each one uploaded, and prints the gate's verdict over them (gate.js). A
 * run counts with the report its artifact gives, and only where three things hold:
 *
 * - **The artifact is the run's, by GitHub's word.** The artifact is listed under the run, with
 *   the run's id and commit, and was made after the run's latest attempt began. Where a run
 *   has several artifacts of the name (one for each attempt that uploaded), the newest is the
 *   one looked at. The archive that was downloaded has the digest GitHub lists for it.
 * - **The artifact gives its qualified report again** (qualify.js `madeAgain`): the report made
 *   here from the files in it, with this checkout's gate file, lock and files of `jq`, is
 *   byte for byte the one it holds.
 * - **The files name that run.** The job the evidence names (`job.json`, which every file of
 *   the evidence holds) is the run GitHub listed: the same repository, workflow file, run id,
 *   attempt, commit, branch and event, none of which a later push or a re-run changes for that
 *   attempt.
 *
 * A run where one of them does not hold is in the history as a run that passed for no arm
 * (gate.js `uncounted`), with the reason, and it ends a count of runs in a row. So does a run
 * that uploaded nothing. No run is left out: a run that failed or was cancelled is a run.
 *
 *   node tools/benchmarks/memory/history.js --run <id> --artifact <name> [--out result.json]
 *
 * looks at one run of any workflow the same way, and says what it found: whether the artifact
 * is the run's, whether it gives its report again, and which fields of the job the files name
 * differ from GitHub's listing. It exits with 0 when it could say. It is how a job checks,
 * from a later job of the same run, that what it uploaded reads back.
 *
 * It needs `GITHUB_REPOSITORY` and a token that may read the repository's runs
 * (`GITHUB_TOKEN`). The token is sent to GitHub's API (`GITHUB_API_URL`) and nowhere else: an
 * archive is fetched from the address the API redirects to, without it.
 *
 * What this rests on, and its limit, is in CREDENTIALS.md: it is GitHub's word for which run
 * made an artifact, and it is not independent of the workflow's own account, which wrote and
 * uploaded every file.
 */
import { createHash } from "node:crypto";
import { writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { evaluateGate, loadGate, uncounted } from "./gate.js";
import { readLock } from "./install-agents.js";
import { JOB_FIELDS } from "./job.js";
import { SCHEDULED_EVENTS, SCHEDULED_REF, SCHEDULED_WORKFLOW, madeAgain } from "./qualify.js";

/** The name of the artifact a scheduled run uploads its evidence and its qualified report as. */
export const SCHEDULED_ARTIFACT = "memory-benchmark";
/** The most of an artifact that is downloaded: a larger one is not read at all. */
export const ARTIFACT_BYTES = 128 * 1024 * 1024;
const BRANCH = SCHEDULED_REF.replace("refs/heads/", "");
const WORKFLOW_FILE = SCHEDULED_WORKFLOW.split("/").at(-1);

const isCount = (value) => Number.isSafeInteger(value) && value > 0;
const isText = (value) => typeof value === "string" && value.length > 0;

/**
 * GitHub's API for `repository`, as far as this needs it. `fetch` is the platform's. Each call
 * throws where GitHub did not answer with what was asked for.
 */
export function githubApi({ repository, token, url = "https://api.github.com", fetch = globalThis.fetch }) {
  // An owner and a name, as GitHub has them: neither is a step in a path.
  if (!/^[A-Za-z0-9][A-Za-z0-9-]*\/(?!\.{1,2}$)[A-Za-z0-9_.-]+$/.test(repository ?? ""))
    throw new Error("no repository was named");
  if (!isText(token)) throw new Error("no token was given");
  const headers = {
    accept: "application/vnd.github+json",
    authorization: `Bearer ${token}`,
    "x-github-api-version": "2022-11-28",
    "user-agent": "orca-memory-benchmark",
  };
  const base = `${url.replace(/\/+$/, "")}/repos/${repository}/actions`;
  const get = async (path) => {
    const answer = await fetch(`${base}${path}`, { headers, redirect: "error" });
    if (answer.status !== 200) throw new Error(`GitHub answered ${answer.status} for ${path}`);
    return answer.json();
  };
  return {
    /** The run `id`, as GitHub lists it. */
    run: (id) => get(`/runs/${id}`),
    /** The latest `count` completed runs of the workflow file `workflow` on `branch`, newest first. */
    async runs({ workflow, branch, count }) {
      const listed = await get(
        `/workflows/${encodeURIComponent(workflow)}/runs?branch=${encodeURIComponent(branch)}&status=completed&per_page=${count}`,
      );
      if (!Array.isArray(listed?.workflow_runs)) throw new Error("GitHub listed no runs");
      return listed.workflow_runs;
    },
    /** The artifacts named `name` that are listed under the run `id`. */
    async artifacts(id, name) {
      const listed = await get(`/runs/${id}/artifacts?per_page=100&name=${encodeURIComponent(name)}`);
      if (!Array.isArray(listed?.artifacts)) throw new Error("GitHub listed no artifacts");
      return listed.artifacts;
    },
    /**
     * The archive of the artifact `id`, as bytes, or null where it is larger than `limit`. The
     * API answers with another address, and the archive is fetched from there without the token.
     */
    async download(id, limit) {
      const path = `/artifacts/${id}/zip`;
      const answer = await fetch(`${base}${path}`, { headers, redirect: "manual" });
      const location = answer.headers.get("location");
      if (answer.status !== 302 || !location) throw new Error(`GitHub answered ${answer.status} for ${path}`);
      const archive = await fetch(location, { redirect: "error" });
      if (archive.status !== 200) throw new Error(`the archive's address answered ${archive.status}`);
      const chunks = [];
      let bytes = 0;
      for await (const chunk of archive.body) {
        bytes += chunk.length;
        // Leaving the loop ends the download.
        if (bytes > limit) return null;
        chunks.push(chunk);
      }
      return Buffer.concat(chunks);
    },
  };
}

/**
 * The job GitHub's listing says a run is, in the fields of a job (job.js), for a run of a
 * branch that a schedule or a person started. Null where the listing does not say.
 */
export function jobOfRun(run) {
  const repository = run?.repository?.full_name;
  if (![repository, run?.path, run?.head_branch, run?.head_sha, run?.event].every(isText)) return null;
  if (!isCount(run.id) || !isCount(run.run_attempt)) return null;
  return {
    repository,
    workflow: `${repository}/${run.path}@refs/heads/${run.head_branch}`,
    runId: String(run.id),
    runAttempt: String(run.run_attempt),
    sha: run.head_sha,
    ref: `refs/heads/${run.head_branch}`,
    event: run.event,
  };
}

/**
 * What the artifact named `name` of the run `run` (as GitHub lists it) gives:
 *
 *   { problem }                  there is no artifact that is the run's and can be read
 *   { again: { problem } }       it does not give its qualified report again
 *   { again: { report }, differs }   it does, and `differs` names the fields of the job its
 *                                files name that are not what GitHub lists for the run
 *
 * `gate`, `lockSha256` and `verdict` are `madeAgain`'s.
 */
export async function artifactOfRun(api, run, { name, gate, lockSha256, verdict, limit = ARTIFACT_BYTES }) {
  const listed = jobOfRun(run);
  if (listed === null) return { problem: "GitHub's listing of the run does not say which job it is" };
  const began = Date.parse(run.run_started_at);
  if (!Number.isFinite(began)) return { problem: "GitHub's listing of the run does not say when it began" };

  const named = (await api.artifacts(run.id, name)).filter((artifact) => artifact?.name === name);
  if (named.length === 0) return { problem: `the run uploaded no artifact named ${name}` };
  const made = (artifact) => Date.parse(artifact.created_at);
  const newest = named.reduce((latest, artifact) => (made(artifact) > made(latest) ? artifact : latest));
  if (!isCount(newest.id)) return { problem: "GitHub's listing of the artifact does not say which it is" };
  if (newest.expired === true) return { problem: "the run's artifact has expired" };
  if (newest.workflow_run?.id !== run.id || newest.workflow_run?.head_sha !== run.head_sha)
    return { problem: "the artifact is listed under another run or commit" };
  if (!(made(newest) >= began)) return { problem: "the artifact was made before the run's latest attempt began" };
  if (!Number.isInteger(newest.size_in_bytes) || newest.size_in_bytes > limit)
    return { problem: "the artifact is larger than is read" };

  const zip = await api.download(newest.id, limit);
  if (zip === null) return { problem: "the artifact is larger than is read" };
  // Where GitHub lists a digest of the archive, what was downloaded has to have it.
  if (newest.digest !== undefined && newest.digest !== null) {
    if (newest.digest !== `sha256:${createHash("sha256").update(zip).digest("hex")}`)
      return { problem: "the archive that was downloaded is not the one GitHub lists" };
  }
  const again = madeAgain({ zip, gate, lockSha256, verdict });
  if (!again.report) return { again };
  const said = again.report.evidence.job;
  const differs = JOB_FIELDS.filter((field) => said?.[field] !== listed[field]);
  return { again, differs };
}

/**
 * The gate's history: the latest `count` completed runs of the scheduled workflow on the main
 * branch, oldest first, each as `{ run, entry }`. `run` is what GitHub lists of it (`id`,
 * `attempt`, `sha`, `event`, `conclusion`), and `entry` is its report, or `uncounted(why)`.
 */
export async function collect(api, { count, gate, lockSha256, verdict, limit }) {
  const listed = await api.runs({ workflow: WORKFLOW_FILE, branch: BRANCH, count });
  const history = [];
  for (const run of listed.slice(0, count)) {
    const shown = {
      id: run?.id,
      attempt: run?.run_attempt,
      sha: run?.head_sha,
      event: run?.event,
      conclusion: run?.conclusion,
    };
    let entry;
    // The listing was asked for the workflow's file and the branch; what came back says so too.
    if (run?.path !== SCHEDULED_WORKFLOW || run?.head_branch !== BRANCH || !SCHEDULED_EVENTS.includes(run?.event))
      entry = uncounted("GitHub does not list it as a run of the scheduled workflow on the main branch");
    else {
      const found = await artifactOfRun(api, run, { name: SCHEDULED_ARTIFACT, gate, lockSha256, verdict, limit });
      if (found.problem) entry = uncounted(found.problem);
      else if (!found.again.report) entry = uncounted(found.again.problem);
      else if (found.differs.length > 0)
        entry = uncounted(`the artifact's files name another job than this run (${found.differs.join(", ")})`);
      else entry = found.again.report;
    }
    history.unshift({ run: shown, entry });
  }
  return history;
}

/** What a message says, with nothing in it that a job's log would read as a command. */
const plain = (message) => String(message).replace(/[^A-Za-z0-9 _.,:;/"'()[\]=+-]/g, "?");

/** A history and its verdict as lines. */
export function render(history, verdict) {
  const runs = history.map(({ run, entry }) => {
    const which = `run ${plain(run.id)}, attempt ${plain(run.attempt)}, ${plain(String(run.sha).slice(0, 7))}`;
    return `  ${which}: ${typeof entry.uncounted === "string" ? `no report that counts (${plain(entry.uncounted)})` : "its report was made again from its artifact"}`;
  });
  const arms = Object.entries(verdict.arms).map(
    ([arm, said]) =>
      `  ${plain(arm)}: ${said.pass ? "passes" : "does not pass"}, ${said.streak} of ${said.needed} runs in a row`,
  );
  return [
    `The latest ${history.length} completed runs of the scheduled workflow, oldest first:`,
    ...runs,
    `The gate ${verdict.pass ? "passes" : "does not pass"}:`,
    ...arms,
  ].join("\n");
}

const USAGE = "usage: history.js [--runs N] [--out FILE] | history.js --run ID --artifact NAME [--out FILE]\n";

async function main() {
  let values;
  try {
    ({ values } = parseArgs({
      options: {
        runs: { type: "string", default: "20" },
        run: { type: "string" },
        artifact: { type: "string" },
        out: { type: "string" },
      },
    }));
  } catch {
    values = null;
  }
  const count = Number(values?.runs);
  const one = values?.run !== undefined || values?.artifact !== undefined;
  const asked =
    values !== null &&
    Number.isInteger(count) &&
    count >= 1 &&
    count <= 100 &&
    (!one || (/^[1-9][0-9]{0,19}$/.test(values.run ?? "") && /^[A-Za-z0-9_.-]+$/.test(values.artifact ?? "")));
  if (!asked) {
    process.stderr.write(USAGE);
    process.exit(2);
  }
  try {
    const api = githubApi({
      repository: process.env.GITHUB_REPOSITORY,
      token: process.env.GITHUB_TOKEN,
      url: process.env.GITHUB_API_URL || undefined,
    });
    const own = { gate: loadGate(), lockSha256: readLock().sha256 };
    let result;
    if (one) {
      const found = await artifactOfRun(api, await api.run(values.run), { name: values.artifact, ...own });
      result = {
        run: values.run,
        artifact: found.problem ? { read: false, problem: found.problem } : { read: true },
        again: found.again ? Boolean(found.again.report) : null,
        problem: found.again?.problem ?? null,
        differs: found.differs ?? null,
      };
      process.stdout.write(
        `${[
          found.problem ? `No artifact of the run was read: ${plain(found.problem)}` : "The run's artifact was read.",
          ...(found.again
            ? [
                found.again.report
                  ? "It gives its qualified report again."
                  : `It does not give its report again: ${plain(found.again.problem)}`,
              ]
            : []),
          ...(found.differs
            ? [
                found.differs.length === 0
                  ? "The job its files name is the run GitHub lists."
                  : `The job its files name differs from GitHub's listing in: ${found.differs.join(", ")}`,
              ]
            : []),
        ].join("\n")}\n`,
      );
    } else {
      const history = await collect(api, { count, ...own });
      const verdict = evaluateGate(
        own.gate,
        history.map(({ entry }) => entry),
      );
      result = {
        verdict,
        runs: history.map(({ run, entry }) => ({ ...run, uncounted: entry.uncounted ?? null })),
      };
      process.stdout.write(`${render(history, verdict)}\n`);
    }
    if (values.out) writeFileSync(values.out, `${JSON.stringify(result, null, 2)}\n`, { flag: "wx" });
  } catch (error) {
    process.stderr.write(`The history could not be collected: ${plain(error.message)}\n`);
    process.exit(1);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) await main();
