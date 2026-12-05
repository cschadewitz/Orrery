/**
 * Collecting the gate's history, and the gate's verdict over it (#1392, step 5):
 * tools/benchmarks/memory/collect-history.js. GitHub is stood in for twice: by an object in
 * place of github.js's, where what is tried is what is made of its answers, and by a function
 * in place of `fetch`, where the program is tried whole. Runs, artifacts, archives and locks
 * are made up (memory-benchmark-history-files.js). Nothing here opens a connection, and every
 * verdict is given as holding, so nothing here asks jq.
 */
import { mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { afterAll, describe, expect, it, vi } from "vitest";

import { RUNS, STAGES, USAGE, collect, main, render } from "../benchmarks/memory/collect-history.js";
import { evaluateGate, uncounted } from "../benchmarks/memory/gate.js";
import { ARCHIVE_MS, ASK_MS, LOCK_PATH, NotAnswered } from "../benchmarks/memory/github.js";
import { HISTORY_PROBLEMS } from "../benchmarks/memory/history.js";
import { namesJob } from "../benchmarks/memory/job.js";
import { AGAIN_PROBLEMS, ARTIFACT_BYTES } from "../benchmarks/memory/qualify.js";
import { LOCK, archiveOf, holds, listingOf, made, qualified, runOf } from "./memory-benchmark-history-files.js";
import { JOB, gate } from "./memory-benchmark-qualify-files.js";

const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-collect-history-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const repository = JOB.repository;
const MARKER = "MARKER-19d0c6aa";
/** The job of the scheduled run that GitHub counts as the workflow's `number`th. */
const jobOf = (number) => ({ ...JOB, runId: String(46654791300 + number), sha: String(number).padStart(40, "0") });
/**
 * A run of the schedule as GitHub has it: its listing, the artifacts under it, the archive of
 * each and the lock at its commit. `change` is given all four, to make of them what a test needs.
 */
function scheduled(number, change = () => {}) {
  const job = jobOf(number);
  const files = made(job);
  const zip = archiveOf(files);
  const run = runOf(job, { run_number: number });
  const has = { run, files, zip, artifacts: [listingOf(run, zip, { id: 15573254400 + number })], lock: LOCK };
  change(has);
  return has;
}
/** GitHub, as github.js's object: it answers from `runs`, newest first, and writes down what it was asked. */
function github(runs, { listed = [...runs].reverse().map((has) => has.run) } = {}) {
  const asked = [];
  const of = (id) => runs.find((has) => has.run.id === id);
  return {
    asked,
    runs: async (count) => (asked.push(["runs", count]), listed.slice(0, count)),
    artifacts: async (id) => (asked.push(["artifacts", id]), of(id).artifacts),
    async archive(id, limit) {
      asked.push(["archive", id, limit]);
      const has = runs.find((each) => each.artifacts.some((artifact) => artifact.id === id));
      return has.zip === null || has.zip.length > limit ? null : has.zip;
    },
    lock: async (sha) => (asked.push(["lock", sha]), runs.find((has) => has.run.head_sha === sha).lock),
  };
}
const collected = (api, count = RUNS) => collect(api, { repository, count, gate, verdict: holds });

describe("memory benchmark: the history that is collected", () => {
  it("is every run the schedule started, oldest first, each with its report or with why it has none", async () => {
    const runs = [
      scheduled(1),
      scheduled(2, (has) => void (has.run.conclusion = "failure")),
      scheduled(3, (has) => void (has.artifacts = [])),
      scheduled(4, (has) => void (has.lock = null)),
      scheduled(5, (has) => void (has.zip = null)),
      scheduled(6),
    ];
    // GitHub lists them in an order of its own: the order they were made in is its count of them.
    const listed = [3, 6, 1, 5, 2, 4].map((number) => runs[number - 1].run);
    const api = github(runs, { listed });
    const history = await collected(api);
    expect(history).toEqual([
      { id: runs[0].run.id, entry: qualified(runs[0].files) },
      { id: runs[1].run.id, entry: uncounted(HISTORY_PROBLEMS.ended) },
      { id: runs[2].run.id, entry: uncounted(HISTORY_PROBLEMS.none) },
      { id: runs[3].run.id, entry: uncounted(HISTORY_PROBLEMS.lock) },
      { id: runs[4].run.id, entry: uncounted(HISTORY_PROBLEMS.large) },
      { id: runs[5].run.id, entry: qualified(runs[5].files) },
    ]);
    // What was asked of GitHub: the artifacts of every run, an archive only where one is to be
    // read, within the limit, and a lock only where an archive was got, at the run's own commit.
    expect(api.asked).toEqual([
      ["runs", RUNS],
      ["artifacts", runs[0].run.id],
      ["archive", runs[0].artifacts[0].id, ARTIFACT_BYTES],
      ["lock", runs[0].run.head_sha],
      ["artifacts", runs[1].run.id],
      ["artifacts", runs[2].run.id],
      ["artifacts", runs[3].run.id],
      ["archive", runs[3].artifacts[0].id, ARTIFACT_BYTES],
      ["lock", runs[3].run.head_sha],
      ["artifacts", runs[4].run.id],
      ["archive", runs[4].artifacts[0].id, ARTIFACT_BYTES],
      ["artifacts", runs[5].run.id],
      ["archive", runs[5].artifacts[0].id, ARTIFACT_BYTES],
      ["lock", runs[5].run.head_sha],
    ]);
    // The gate over it: six runs, and no pass. These files hold no proxy's state, so no cost qualifies.
    const verdict = evaluateGate(
      gate,
      history.map(({ entry }) => entry),
    );
    expect([verdict.runs, verdict.pass]).toEqual([6, false]);
    // No more runs are asked for than were asked for.
    expect((await collected(github(runs), 2)).map(({ id }) => id)).toEqual([runs[4].run.id, runs[5].run.id]);
    expect(await collected(github([]))).toEqual([]);
  });

  it("says nothing at all where GitHub lists a run that was not asked for", async () => {
    const refused = async (...runs) => {
      const api = github(runs);
      try {
        await collected(api);
      } catch (error) {
        expect(error).toBeInstanceOf(NotAnswered);
        // Nothing was asked of any run.
        expect(api.asked).toEqual([["runs", RUNS]]);
        return error.stopped;
      }
      return "collected";
    };
    const FAILED = { stage: "runs", code: "FAILED" };
    expect(await refused(scheduled(1), scheduled(2))).toBe("collected");
    for (const [what, change] of Object.entries({
      "a run a person started": (has) => void (has.run.event = "workflow_dispatch"),
      "a run of another branch": (has) => void (has.run.head_branch = "topic"),
      "a run of another workflow": (has) => void (has.run.path = ".github/workflows/memory-benchmark-agents.yml"),
      "a run of another repository": (has) => void (has.run.repository = { full_name: "someone/Other" }),
      "a run that is not completed": (has) => void (has.run.status = "in_progress"),
      "a run GitHub gives no count": (has) => void (has.run.run_number = undefined),
      "a run with the count of another": (has) => void (has.run.run_number = 1),
      "a run with the id of another": (has) => void (has.run.id = scheduled(1).run.id),
      "something that is no run": (has) => void (has.run = MARKER),
    }))
      expect([what, await refused(scheduled(1), scheduled(2, change), scheduled(3))]).toEqual([what, FAILED]);
  });

  it("hands on what stopped it, and takes none of it for a finding about a run", async () => {
    const runs = [scheduled(1), scheduled(2)];
    for (const asked of ["artifacts", "archive", "lock"]) {
      const api = github(runs);
      api[asked] = async () => {
        throw new NotAnswered(asked, { code: "ETIMEDOUT" });
      };
      await expect(collected(api)).rejects.toMatchObject({ stopped: { stage: asked, code: "ETIMEDOUT" } });
    }
    const stopped = () => {
      throw Object.assign(new Error(`jq could not be run ${MARKER}`), { code: "ENOENT" });
    };
    await expect(collect(github(runs), { repository, count: RUNS, gate, verdict: stopped })).rejects.toThrow(
      "jq could not be run",
    );
  });
});

describe("memory benchmark: the history as lines", () => {
  it("says of each run its id and whether it has a report, in this side's own words", () => {
    const files = made();
    const history = [
      { id: 46654791301, entry: qualified(files) },
      { id: 46654791302, entry: uncounted(HISTORY_PROBLEMS.again) },
      { id: 46654791303, entry: uncounted(`${AGAIN_PROBLEMS.files}: report.json is not there, or is not JSON`) },
      // Why that is none of this side's sentences is not said, and an id that is no number is not printed.
      { id: 46654791304, entry: uncounted(`${MARKER} $(echo) ::error::`) },
      { id: `::warning::${MARKER}`, entry: uncounted(undefined) },
    ];
    const verdict = evaluateGate(
      gate,
      history.map(({ entry }) => entry),
    );
    const lines = render(history, verdict);
    expect(lines.split("\n").slice(0, 7)).toEqual([
      "The latest 5 completed runs the schedule started, oldest first:",
      "  run 46654791301: its report was made again from its artifact",
      `  run 46654791302: no report (${HISTORY_PROBLEMS.again})`,
      "  run 46654791303: no report (the artifact's files give no qualified report: report.json is not there, or is not JSON)",
      "  run 46654791304: no report",
      "  run ?: no report",
      "The gate does not pass:",
    ]);
    expect(lines.split("\n").slice(7)).toEqual(
      gate.arms.candidates.map((arm) => `  ${arm}: does not pass, 0 of ${gate.consecutiveRuns} runs in a row`),
    );
    expect(lines).not.toContain(MARKER);
    // A verdict that passes, which no history gives today: the words for it, on one that is made up.
    const passing = { pass: true, arms: { "orrery-memory": { pass: true, streak: 3, needed: 3 } } };
    expect(render([], passing)).toBe(
      "The latest 0 completed runs the schedule started, oldest first:\nThe gate passes:\n  orrery-memory: passes, 3 of 3 runs in a row",
    );
  });
});

describe("memory benchmark: collect-history.js as a program", () => {
  const TOKEN = "token-MARKER-6f20e1b7";
  const REPO = `https://api.github.com/repos/${repository}`;
  const RUNS_URL = (count) =>
    `${REPO}/actions/workflows/memory-benchmark.yml/runs?branch=main&event=schedule&status=completed&per_page=${count}`;
  /** GitHub as `fetch`: the runs, newest first, and everything that is asked of each. */
  function served(runs, count = RUNS, more = {}) {
    const routes = {
      [RUNS_URL(count)]: () =>
        Response.json({ total_count: runs.length, workflow_runs: [...runs].reverse().map((has) => has.run) }),
      ...more,
    };
    for (const has of runs) {
      routes[`${REPO}/actions/runs/${has.run.id}/artifacts?per_page=100`] ??= () =>
        Response.json({ total_count: has.artifacts.length, artifacts: has.artifacts });
      for (const artifact of has.artifacts) {
        const at = `https://blobs.example.invalid/${artifact.id}`;
        routes[`${REPO}/actions/artifacts/${artifact.id}/zip`] ??= () =>
          new Response(null, { status: 302, headers: { location: at } });
        routes[at] ??= () => new Response(has.zip);
      }
      routes[`${REPO}/contents/${LOCK_PATH}?ref=${has.run.head_sha}`] ??= () =>
        has.lock === null ? new Response(`{"message": "${MARKER}"}`, { status: 404 }) : new Response(has.lock);
    }
    const calls = [];
    const fetch = async (url, options = {}) => {
      calls.push([url, options.headers?.authorization ?? null]);
      return routes[url] ? routes[url]() : new Response(`{"message": "${MARKER}"}`, { status: 404 });
    };
    return { fetch, calls };
  }
  const ran = async (argv, { fetch, env = { GITHUB_REPOSITORY: repository, GITHUB_TOKEN: TOKEN } } = {}) => {
    const printed = { out: "", err: "" };
    const status = await main({
      argv,
      env,
      fetch,
      verdict: holds,
      out: (text) => void (printed.out += text),
      err: (text) => void (printed.err += text),
    });
    return [status, printed.out, printed.err];
  };

  it("prints the gate's verdict over what GitHub lists, and ends with 1 where the gate does not pass", async () => {
    const runs = [scheduled(1), scheduled(2, (has) => void (has.lock = null)), scheduled(3)];
    const { fetch, calls } = served(runs);
    const out = join(scratch, "verdict.json");
    const lines = [
      "The latest 3 completed runs the schedule started, oldest first:",
      `  run ${runs[0].run.id}: its report was made again from its artifact`,
      `  run ${runs[1].run.id}: no report (${HISTORY_PROBLEMS.lock})`,
      `  run ${runs[2].run.id}: its report was made again from its artifact`,
      "The gate does not pass:",
      ...gate.arms.candidates.map((arm) => `  ${arm}: does not pass, 0 of ${gate.consecutiveRuns} runs in a row`),
    ];
    expect(await ran(["--out", out], { fetch })).toEqual([1, `${lines.join("\n")}\n`, ""]);
    const written = JSON.parse(readFileSync(out, "utf8"));
    expect(written.runs).toEqual([
      { id: runs[0].run.id, report: true, why: null },
      { id: runs[1].run.id, report: false, why: HISTORY_PROBLEMS.lock },
      { id: runs[2].run.id, report: true, why: null },
    ]);
    expect([written.verdict.pass, written.verdict.runs]).toEqual([false, 3]);
    // The token went to the API, and to no address an archive was fetched from.
    expect(calls.filter(([url]) => !url.startsWith(`${REPO}/`)).map(([, token]) => token)).toEqual([null, null, null]);
    expect(calls.filter(([url]) => url.startsWith(`${REPO}/`)).every(([, token]) => token === `Bearer ${TOKEN}`)).toBe(
      true,
    );
    // It does not write over a file: nothing is found out, and nothing is printed of a history.
    expect(await ran(["--out", out], { fetch })).toEqual([
      2,
      "",
      'Nothing was found out of the history: it stopped at "writing" (EEXIST).\n',
    ]);
    // As many runs as are asked for.
    const two = served(runs.slice(1), 2);
    expect((await ran(["--runs", "2"], { fetch: two.fetch }))[1].split("\n")[0]).toBe(
      "The latest 2 completed runs the schedule started, oldest first:",
    );
  });

  it("names the job it is asked in, in the verdict it writes, and no job where it is given none", async () => {
    const runs = [scheduled(1), scheduled(2)];
    // The job that asks is none of the runs the history is of.
    const asking = { ...JOB, runId: "46700000001", event: "workflow_dispatch" };
    const jobFile = join(scratch, "asking-job.json");
    writeFileSync(jobFile, JSON.stringify(asking));
    const out = join(scratch, "verdict-of-a-job.json");
    const [status, printed, said] = await ran(["--job", jobFile, "--out", out], { fetch: served(runs).fetch });
    expect([status, said]).toEqual([1, ""]);
    const written = JSON.parse(readFileSync(out, "utf8"));
    expect(Object.keys(written)).toEqual(["job", "verdict", "runs"]);
    expect(written.job).toEqual(asking);
    expect(written.runs.map((run) => run.id)).toEqual(runs.map((has) => has.run.id));
    expect(namesJob(jobFile, out)).toBe(true);
    // The job changes nothing of what is found out or printed.
    const none = join(scratch, "verdict-of-no-job.json");
    expect(await ran(["--out", none], { fetch: served(runs).fetch })).toEqual([1, printed, ""]);
    const unnamed = JSON.parse(readFileSync(none, "utf8"));
    expect(Object.keys(unnamed)).toEqual(["verdict", "runs"]);
    expect([unnamed.verdict, unnamed.runs]).toEqual([written.verdict, written.runs]);
    expect(namesJob(jobFile, none)).toBe(false);
  });

  it("finds nothing out, and asks GitHub nothing, where the file it is given holds no job", async () => {
    const never = async () => {
      throw new Error("GitHub was asked");
    };
    const file = (name, text) => {
      const path = join(scratch, name);
      writeFileSync(path, text);
      return path;
    };
    const whole = file("a-whole-job.json", JSON.stringify(JOB));
    const link = join(scratch, "a-link-to-a-job.json");
    symlinkSync(whole, link);
    const { sha: _, ...short } = JOB;
    const files = [
      join(scratch, "no-such-file.json"),
      file("not-json.json", `{ ${MARKER}`),
      file("a-field-short.json", JSON.stringify(short)),
      file("a-field-more.json", JSON.stringify({ ...JOB, [MARKER]: "1" })),
      file("not-a-run.json", JSON.stringify({ ...JOB, runId: MARKER })),
      link,
    ];
    for (const [index, job] of files.entries()) {
      const out = join(scratch, `verdict-of-no-job-${index}.json`);
      expect([job, await ran(["--job", job, "--out", out], { fetch: never })]).toEqual([
        job,
        [2, "", 'Nothing was found out of the history: it stopped at "job" (OTHER).\n'],
      ]);
      expect(() => readFileSync(out)).toThrow();
    }
    // The job's file is read first: with no token and no repository it is still the job that
    // is said, and with a whole job it is what the program was not given.
    const bare = (job) =>
      ran(["--job", job, "--out", join(scratch, "verdict-with-no-token.json")], { fetch: never, env: {} });
    expect((await bare(files[1]))[2]).toBe('Nothing was found out of the history: it stopped at "job" (OTHER).\n');
    expect((await bare(whole))[2]).toBe('Nothing was found out of the history: it stopped at "checkout" (OTHER).\n');
  });

  it("ends with 2, and says a stage and a code, where nothing was found out", async () => {
    expect(STAGES).toEqual(["job", "checkout", "runs", "artifacts", "archive", "lock", "verdicts", "writing"]);
    const runs = [scheduled(1), scheduled(2)];
    const nothing = (stage, code) => [
      2,
      "",
      `Nothing was found out of the history: it stopped at "${stage}" (${code}).\n`,
    ];
    const answering = (url, answer) => served(runs, RUNS, { [url]: answer }).fetch;
    const refused = () => new Response(`{"message": "${MARKER} ::error::"}`, { status: 403 });
    expect(await ran([], { fetch: answering(RUNS_URL(RUNS), refused) })).toEqual(nothing("runs", "FAILED"));
    expect(
      await ran([], { fetch: answering(`${REPO}/actions/runs/${runs[1].run.id}/artifacts?per_page=100`, refused) }),
    ).toEqual(nothing("artifacts", "FAILED"));
    expect(
      await ran([], { fetch: answering(`${REPO}/actions/artifacts/${runs[0].artifacts[0].id}/zip`, refused) }),
    ).toEqual(nothing("archive", "FAILED"));
    expect(
      await ran([], { fetch: answering(`${REPO}/contents/${LOCK_PATH}?ref=${runs[0].run.head_sha}`, refused) }),
    ).toEqual(nothing("lock", "FAILED"));
    // A run GitHub lists that was not asked for.
    const dispatched = [scheduled(1), scheduled(2, (has) => void (has.run.event = "workflow_dispatch"))];
    expect(await ran([], { fetch: served(dispatched).fetch })).toEqual(nothing("runs", "FAILED"));
    // GitHub cannot be reached.
    const down = async () => {
      throw Object.assign(new TypeError(`fetch failed ${MARKER}`), { cause: { code: "ENETUNREACH" } });
    };
    expect(await ran([], { fetch: down })).toEqual(nothing("runs", "ENETUNREACH"));
    // No repository, no token, or an API that is not asked at an https address: nothing is asked.
    const never = async () => {
      throw new Error("GitHub was asked");
    };
    for (const env of [
      { GITHUB_TOKEN: TOKEN },
      { GITHUB_REPOSITORY: repository },
      { GITHUB_REPOSITORY: repository, GITHUB_TOKEN: TOKEN, GITHUB_API_URL: "http://api.github.com" },
    ])
      expect(await ran([], { fetch: never, env })).toEqual(nothing("checkout", "OTHER"));
  });

  it("ends with 2 where GitHub does not answer in time, and says nothing of any run", async () => {
    vi.useFakeTimers();
    try {
      const runs = [scheduled(1), scheduled(2)];
      const nothing = (stage) => [
        2,
        "",
        `Nothing was found out of the history: it stopped at "${stage}" (ETIMEDOUT).\n`,
      ];
      /** An answer that begins and of whose body nothing ever comes. */
      const stalled = () => new Response(new ReadableStream({ pull: () => new Promise(() => {}) }));
      const first = runs[0];
      // What stalls, and how long it is waited for: the listing of the runs, the second run's
      // artifacts, the first run's archive where it is fetched from, and the lock at its commit.
      for (const [stage, url, ms, answer] of [
        ["runs", RUNS_URL(RUNS), ASK_MS, () => new Promise(() => {})],
        ["artifacts", `${REPO}/actions/runs/${runs[1].run.id}/artifacts?per_page=100`, ASK_MS, stalled],
        ["archive", `https://blobs.example.invalid/${first.artifacts[0].id}`, ARCHIVE_MS, stalled],
        ["lock", `${REPO}/contents/${LOCK_PATH}?ref=${first.run.head_sha}`, ASK_MS, stalled],
      ]) {
        const watch = { now: "pending" };
        ran([], { fetch: served(runs, RUNS, { [url]: answer }).fetch }).then((said) => void (watch.now = said));
        await vi.advanceTimersByTimeAsync(ms - 1);
        expect([stage, watch.now]).toEqual([stage, "pending"]);
        await vi.advanceTimersByTimeAsync(1);
        // The run before it had a report, and nothing is printed of it: a history that is not
        // whole is no history.
        expect([stage, watch.now]).toEqual([stage, nothing(stage)]);
        expect(vi.getTimerCount()).toBe(0);
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("ends with 2 and its usage where it was not called as it is to be", async () => {
    expect(USAGE).toBe("usage: collect-history.js [--runs N] [--job FILE] [--out FILE]\n");
    const never = async () => {
      throw new Error("GitHub was asked");
    };
    for (const argv of [
      ["--runs", "0"],
      ["--runs", "101"],
      ["--runs", "2.5"],
      ["--runs", "-1"],
      ["--runs", MARKER],
      ["--run", "1"],
      ["extra"],
      ["--out"],
      ["--job"],
      // The job is named in what is written: its file alone is given for nothing.
      ["--job", join(scratch, "asking-job.json")],
    ])
      expect([argv, await ran(argv, { fetch: never })]).toEqual([argv, [2, "", USAGE]]);
  });
});
