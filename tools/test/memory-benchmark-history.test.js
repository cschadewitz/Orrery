/**
 * The history the memory benchmark's gate is computed from (#1392, step 5: "The job's
 * evidence" in docs/performance/memory-benchmark/CREDENTIALS.md): which run an artifact is of
 * is GitHub's word, and a run counts only with the report its own artifact gives again.
 *
 * GitHub is stood in for: by an object where what is tested is what is made of its answers,
 * and by two servers on the loopback, the API and the place an archive is fetched from, where
 * what is tested is what is asked of it and with which headers.
 */
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { JOB, artifactOf, content, filesOf, gate, lockSha256 } from "./memory-benchmark-evidence.js";
import { hasJq, whereVerified } from "./memory-benchmark-verdicts.js";

import { evaluateGate } from "../benchmarks/memory/gate.js";
import {
  SCHEDULED_ARTIFACT,
  artifactOfRun,
  collect,
  githubApi,
  jobOfRun,
  render,
} from "../benchmarks/memory/history.js";
import { bytesOf, qualify } from "../benchmarks/memory/qualify.js";

const here = dirname(fileURLToPath(import.meta.url));
const program = join(here, "../benchmarks/memory/history.js");
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-history-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const own = { gate, lockSha256 };
const digestOf = (bytes) => `sha256:${createHash("sha256").update(bytes).digest("hex")}`;

/** What GitHub lists of the run that is `job`. */
const runOf = (job = JOB, more = {}) => ({
  id: Number(job.runId),
  run_attempt: Number(job.runAttempt),
  head_sha: job.sha,
  head_branch: job.ref.replace("refs/heads/", ""),
  event: job.event,
  path: job.workflow.slice(job.repository.length + 1).split("@")[0],
  repository: { full_name: job.repository },
  run_started_at: "2026-12-01T07:00:00Z",
  status: "completed",
  conclusion: "success",
  ...more,
});
let nextArtifact = 15_000_000_000;
/** What GitHub lists of an artifact of `run` whose archive is `zip`. */
const listingOf = (run, zip, more = {}) => ({
  id: nextArtifact++,
  name: SCHEDULED_ARTIFACT,
  expired: false,
  created_at: "2026-12-01T07:20:00Z",
  size_in_bytes: zip.length,
  digest: digestOf(zip),
  workflow_run: { id: run.id, head_sha: run.head_sha, head_branch: run.head_branch },
  ...more,
});
/**
 * GitHub, as an object: `uploads` is `[run, [[listing, zip]...]]` for each run, newest run
 * first. It answers what `githubApi` answers, and counts the archives it handed out.
 */
function github(uploads) {
  const api = {
    downloads: 0,
    run: async (id) => uploads.find(([run]) => String(run.id) === String(id))[0],
    runs: async ({ count }) => uploads.map(([run]) => run).slice(0, count),
    artifacts: async (id, name) =>
      uploads.find(([run]) => run.id === id)[1].flatMap(([listing]) => (listing.name === name ? [listing] : [])),
    async download(id, limit) {
      api.downloads++;
      const zip = uploads.flatMap(([, listed]) => listed).find(([listing]) => listing.id === id)[1];
      return zip.length > limit ? null : zip;
    },
  };
  return api;
}
/** What is found of `run`, where it uploaded `listed` (`[listing, zip]` each). */
const found = (run, listed, options = {}) =>
  artifactOfRun(github([[run, listed]]), run, { name: SCHEDULED_ARTIFACT, ...own, ...options });

// An artifact holds the qualified report its files give, and that report is made by `jq`'s
// verdicts (qualify.js): every test here makes one, so all are skipped where there is no jq,
// and fail without it where the verdicts are verified (memory-benchmark-verdicts.js).
whereVerified();

describe.skipIf(!hasJq)("memory benchmark: which run an artifact is of", () => {
  it("says a run's job as its files say it", () => {
    expect(jobOfRun(runOf())).toEqual(JOB);
    const dispatched = { ...JOB, event: "workflow_dispatch", ref: "refs/heads/topic/one", runAttempt: "3" };
    dispatched.workflow = "someone/Some.Repo/.github/workflows/memory-benchmark-agents.yml@refs/heads/topic/one";
    expect(jobOfRun(runOf(dispatched))).toEqual(dispatched);
    // A listing that does not say is no job.
    for (const missing of ["id", "run_attempt", "head_sha", "head_branch", "event", "path", "repository"])
      expect(jobOfRun(runOf(JOB, { [missing]: undefined })), missing).toBeNull();
    expect(jobOfRun(runOf(JOB, { id: "46654791303" }))).toBeNull();
    expect(jobOfRun(null)).toBeNull();
  });

  it("gives the report of an artifact that is the run's and names it", async () => {
    const made = content();
    const zip = artifactOf(made);
    const run = runOf();
    expect(await found(run, [[listingOf(run, zip), zip]])).toEqual({
      again: { report: qualify({ files: filesOf(made), ...own }) },
      differs: [],
    });
    // GitHub does not list a digest for every artifact: one without is read as it is.
    const plain = await found(run, [[listingOf(run, zip, { digest: null }), zip]]);
    expect(plain.differs).toEqual([]);
  });

  it("reads no artifact that GitHub does not list as this run's", async () => {
    const zip = artifactOf(content());
    const run = runOf();
    const problem = async (listed, options) => {
      const api = github([[run, listed]]);
      const said = await artifactOfRun(api, run, { name: SCHEDULED_ARTIFACT, ...own, ...options });
      // Nothing is downloaded that is not going to be read.
      expect(said.again).toBeUndefined();
      return [said.problem, api.downloads];
    };
    expect(await problem([])).toEqual(["the run uploaded no artifact named memory-benchmark", 0]);
    expect(await problem([[listingOf(run, zip, { name: "memory-benchmark-agents" }), zip]])).toEqual([
      "the run uploaded no artifact named memory-benchmark",
      0,
    ]);
    expect(await problem([[listingOf(run, zip, { expired: true }), zip]])).toEqual([
      "the run's artifact has expired",
      0,
    ]);
    for (const other of [
      { id: run.id + 1, head_sha: run.head_sha },
      { id: run.id, head_sha: "0".repeat(40) },
    ])
      expect(await problem([[listingOf(run, zip, { workflow_run: other }), zip]])).toEqual([
        "the artifact is listed under another run or commit",
        0,
      ]);
    // An artifact of an earlier attempt: it was there before the latest attempt began.
    for (const created_at of ["2026-12-01T06:59:59Z", "2026-11-30T07:20:00Z", "soon", undefined])
      expect(await problem([[listingOf(run, zip, { created_at }), zip]])).toEqual([
        "the artifact was made before the run's latest attempt began",
        0,
      ]);
    expect(await problem([[listingOf(run, zip, { size_in_bytes: 1024 * 1024 * 1024 }), zip]])).toEqual([
      "the artifact is larger than is read",
      0,
    ]);
    // Smaller in the listing than it is: the download stops at the limit.
    expect(await problem([[listingOf(run, zip, { size_in_bytes: 10 }), zip]], { limit: 100 })).toEqual([
      "the artifact is larger than is read",
      1,
    ]);
    expect(await problem([[listingOf(run, zip, { digest: digestOf(Buffer.from("another")) }), zip]])).toEqual([
      "the archive that was downloaded is not the one GitHub lists",
      1,
    ]);
    // A listing of the run that does not say what is needed of it.
    const silent = async (more) =>
      (await artifactOfRun(github([[run, []]]), runOf(JOB, more), { name: SCHEDULED_ARTIFACT, ...own })).problem;
    expect(await silent({ head_branch: undefined })).toBe("GitHub's listing of the run does not say which job it is");
    expect(await silent({ run_started_at: undefined })).toBe("GitHub's listing of the run does not say when it began");
  });

  it("looks at the newest artifact of the name, and at no other", async () => {
    const first = artifactOf(content());
    const second = artifactOf(content({ ...JOB, runAttempt: "2" }));
    const run = runOf({ ...JOB, runAttempt: "2" }, { run_started_at: "2026-12-01T09:00:00Z" });
    const early = listingOf(run, first, { created_at: "2026-12-01T07:20:00Z" });
    const late = listingOf(run, second, { created_at: "2026-12-01T09:20:00Z" });
    for (const listed of [
      [
        [early, first],
        [late, second],
      ],
      [
        [late, second],
        [early, first],
      ],
    ])
      expect((await found(run, listed)).differs).toEqual([]);
    // The latest attempt uploaded nothing: what the earlier one uploaded is not this run's now.
    expect((await found(run, [[early, first]])).problem).toBe(
      "the artifact was made before the run's latest attempt began",
    );
  });

  it("says which fields of the job the files name are not GitHub's", async () => {
    const zip = artifactOf(content());
    const differs = async (more, job = JOB) => {
      const run = runOf(job, more);
      // The artifact is listed under the run as GitHub has it, whatever its files say.
      const said = await found(run, [[listingOf(run, zip), zip]]);
      expect(said.again.report.evidence.job).toEqual(JOB);
      return said.differs;
    };
    expect(await differs({})).toEqual([]);
    // Files of the first attempt, uploaded again by a second one.
    expect(await differs({ run_attempt: 2 })).toEqual(["runAttempt"]);
    expect(await differs({ id: 7 })).toEqual(["runId"]);
    expect(await differs({ head_sha: "0".repeat(40) })).toEqual(["sha"]);
    expect(await differs({ event: "workflow_dispatch" })).toEqual(["event"]);
    expect(await differs({ head_branch: "topic" })).toEqual(["workflow", "ref"]);
    expect(await differs({ path: ".github/workflows/another.yml" })).toEqual(["workflow"]);
    expect(await differs({ repository: { full_name: "other/Some.Repo" } })).toEqual(["repository", "workflow"]);
    // Files that name no job differ in every field.
    const made = content();
    made.job = undefined;
    const unnamed = artifactOf(made);
    const run = runOf();
    expect((await found(run, [[listingOf(run, unnamed), unnamed]])).differs).toHaveLength(7);
  });

  it("hands on why an artifact does not give its report again", async () => {
    const run = runOf();
    const altered = artifactOf(content(), { report: "{}\n" });
    expect(await found(run, [[listingOf(run, altered), altered]])).toEqual({
      again: { problem: "the artifact's qualified report is not the one its files give" },
    });
    const words = Buffer.from("not an archive, only words of some length");
    expect((await found(run, [[listingOf(run, words), words]])).again.problem).toContain(
      "the artifact could not be read",
    );
  });
});

describe.skipIf(!hasJq)("memory benchmark: the gate's history", () => {
  const jobs = ["104", "103", "102", "101"].map((runId) => ({ ...JOB, runId }));
  const upload = (job, more = {}) => {
    const run = runOf(job, more);
    const zip = artifactOf(content(job));
    return [run, [[listingOf(run, zip), zip]]];
  };

  it("is every completed run, oldest first, each with its report or with why it has none", async () => {
    const [newest, third, second, oldest] = jobs;
    const cancelled = runOf(third, { conclusion: "cancelled" });
    const altered = artifactOf(content(second), { report: "{}\n" });
    const history = await collect(
      github([
        upload(newest),
        [cancelled, []],
        [runOf(second), [[listingOf(runOf(second), altered), altered]]],
        upload(oldest),
      ]),
      { count: 20, ...own },
    );
    expect(history.map(({ run }) => run)).toEqual(
      [oldest, second, third, newest].map((job) => ({
        id: Number(job.runId),
        attempt: 1,
        sha: JOB.sha,
        event: "schedule",
        conclusion: job === third ? "cancelled" : "success",
      })),
    );
    expect(history.map(({ entry }) => entry.uncounted ?? bytesOf(entry))).toEqual([
      bytesOf(qualify({ files: filesOf(content(oldest)), ...own })),
      "the artifact's qualified report is not the one its files give",
      "the run uploaded no artifact named memory-benchmark",
      bytesOf(qualify({ files: filesOf(content(newest)), ...own })),
    ]);
    // The gate takes it as it is: a run without a report passed for no arm.
    const verdict = evaluateGate(
      gate,
      history.map(({ entry }) => entry),
    );
    expect(verdict).toMatchObject({ pass: false, runs: 4 });
    expect(render(history, verdict)).toBe(
      [
        "The latest 4 completed runs of the scheduled workflow, oldest first:",
        "  run 101, attempt 1, 985cbf4: its report was made again from its artifact",
        "  run 102, attempt 1, 985cbf4: no report that counts (the artifact's qualified report is not the one its files give)",
        "  run 103, attempt 1, 985cbf4: no report that counts (the run uploaded no artifact named memory-benchmark)",
        "  run 104, attempt 1, 985cbf4: its report was made again from its artifact",
        "The gate does not pass:",
        ...Object.keys(verdict.arms).map(
          (arm) => `  ${arm}: does not pass, 0 of ${gate.consecutiveRuns} runs in a row`,
        ),
      ].join("\n"),
    );
    // No more runs than were asked for, and the latest of them.
    const two = await collect(github(jobs.map((job) => upload(job))), { count: 2, ...own });
    expect(two.map(({ run }) => run.id)).toEqual([103, 104]);
  });

  it("counts no run whose files name another job than the run GitHub lists", async () => {
    const [newest, earlier] = jobs;
    // The artifact of the earlier run, listed under the newest one.
    const zip = artifactOf(content(earlier));
    const history = await collect(github([[runOf(newest), [[listingOf(runOf(newest), zip), zip]]], upload(earlier)]), {
      count: 20,
      ...own,
    });
    expect(history.map(({ entry }) => entry.uncounted ?? "counted")).toEqual([
      "counted",
      "the artifact's files name another job than this run (runId)",
    ]);
    // A second attempt that uploaded the first attempt's files again.
    const rerun = runOf({ ...newest, runAttempt: "2" });
    const again = await collect(github([[rerun, [[listingOf(rerun, zip), zip]]]]), { count: 20, ...own });
    expect(again[0].entry.uncounted).toBe("the artifact's files name another job than this run (runId, runAttempt)");
  });

  it("counts no run that GitHub does not list as the scheduled workflow's on the main branch", async () => {
    const [job] = jobs;
    const elsewhere = [
      { head_branch: "topic" },
      { path: ".github/workflows/memory-benchmark-agents.yml" },
      { event: "pull_request" },
      { event: "push" },
    ];
    for (const more of elsewhere) {
      const api = github([upload(job, more)]);
      const [{ entry }] = await collect(api, { count: 20, ...own });
      expect(entry.uncounted, JSON.stringify(more)).toBe(
        "GitHub does not list it as a run of the scheduled workflow on the main branch",
      );
      expect(api.downloads).toBe(0);
    }
    const [{ entry }] = await collect(github([upload({ ...job, event: "workflow_dispatch" })]), { count: 20, ...own });
    expect(entry.uncounted).toBeUndefined();
  });
});

describe.skipIf(!hasJq)("memory benchmark: what is asked of GitHub", () => {
  const run = runOf();
  // A suite that is skipped is still gone through for its tests: without jq no artifact is made.
  const zip = hasJq ? artifactOf(content()) : Buffer.alloc(0);
  const listing = listingOf(run, zip);
  /** Every request each server got: `[method and address, the authorization header]`. */
  const asked = { api: [], archive: [] };
  let api;
  let archive;
  let url;

  beforeAll(async () => {
    archive = createServer((request, response) => {
      asked.archive.push([`${request.method} ${request.url}`, request.headers.authorization]);
      if (request.url === `/blob/${listing.id}?sig=abc`) return void response.end(zip);
      response.statusCode = 404;
      response.end();
    });
    await new Promise((listening) => archive.listen(0, "127.0.0.1", listening));
    const blobs = `http://127.0.0.1:${archive.address().port}`;
    api = createServer((request, response) => {
      asked.api.push([`${request.method} ${request.url}`, request.headers.authorization]);
      const json = (body) => {
        response.setHeader("content-type", "application/json");
        response.end(JSON.stringify(body));
      };
      const path = request.url.replace("/repos/someone/Some.Repo/actions", "");
      if (path === `/runs/${run.id}`) return json(run);
      if (path.startsWith("/workflows/memory-benchmark.yml/runs?")) return json({ workflow_runs: [run] });
      if (path.startsWith(`/runs/${run.id}/artifacts?`)) return json({ artifacts: [listing] });
      if (path === `/artifacts/${listing.id}/zip`) {
        response.statusCode = 302;
        response.setHeader("location", `${blobs}/blob/${listing.id}?sig=abc`);
        return void response.end();
      }
      if (path === "/runs/301") {
        response.statusCode = 301;
        response.setHeader("location", `${blobs}/blob/${listing.id}?sig=abc`);
        return void response.end();
      }
      if (path === "/artifacts/7/zip") return json({ message: "no redirect" });
      response.statusCode = 404;
      json({ message: "Not Found" });
    });
    await new Promise((listening) => api.listen(0, "127.0.0.1", listening));
    url = `http://127.0.0.1:${api.address().port}`;
  });
  afterAll(() => {
    api?.close();
    archive?.close();
  });
  const client = () => githubApi({ repository: "someone/Some.Repo", token: "the-token", url: `${url}/` });

  it("asks the API with the token, and the archive's address without it", async () => {
    const github = client();
    expect(await github.run(run.id)).toEqual(run);
    expect(await github.runs({ workflow: "memory-benchmark.yml", branch: "main", count: 20 })).toEqual([run]);
    expect(await github.artifacts(run.id, SCHEDULED_ARTIFACT)).toEqual([listing]);
    expect(await github.download(listing.id, zip.length)).toEqual(zip);
    const repo = "/repos/someone/Some.Repo/actions";
    expect(asked.api).toEqual([
      [`GET ${repo}/runs/${run.id}`, "Bearer the-token"],
      [`GET ${repo}/workflows/memory-benchmark.yml/runs?branch=main&status=completed&per_page=20`, "Bearer the-token"],
      [`GET ${repo}/runs/${run.id}/artifacts?per_page=100&name=memory-benchmark`, "Bearer the-token"],
      [`GET ${repo}/artifacts/${listing.id}/zip`, "Bearer the-token"],
    ]);
    expect(asked.archive).toEqual([[`GET /blob/${listing.id}?sig=abc`, undefined]]);
  });

  it("stops a download at the limit, and follows the API nowhere but to an archive", async () => {
    const github = client();
    asked.archive.length = 0;
    expect(await github.download(listing.id, zip.length - 1)).toBeNull();
    await expect(github.run(404)).rejects.toThrow("GitHub answered 404 for /runs/404");
    // An answer to a question that sends it elsewhere is not followed, with the token or without.
    await expect(github.run(301)).rejects.toThrow();
    expect(asked.archive.map(([, authorization]) => authorization)).toEqual([undefined]);
    await expect(github.download(7, 100)).rejects.toThrow("GitHub answered 200 for /artifacts/7/zip");
    await expect(github.download(8, 100)).rejects.toThrow("GitHub answered 404 for /artifacts/8/zip");
    expect(() => githubApi({ repository: "someone/Some.Repo" })).toThrow("no token was given");
    for (const repository of [
      "../elsewhere",
      "someone/..",
      "someone/.",
      "someone",
      "someone/Some.Repo/more",
      undefined,
    ])
      expect(() => githubApi({ repository, token: "t" })).toThrow("no repository was named");
  });

  /** The program, with GitHub at the two servers. */
  const history = (args, env = {}) =>
    new Promise((done) => {
      const child = spawn(process.execPath, [program, ...args], {
        env: {
          PATH: process.env.PATH,
          GITHUB_REPOSITORY: "someone/Some.Repo",
          GITHUB_TOKEN: "the-token",
          GITHUB_API_URL: url,
          ...env,
        },
      });
      const said = { stdout: "", stderr: "" };
      child.stdout.on("data", (chunk) => (said.stdout += chunk));
      child.stderr.on("data", (chunk) => (said.stderr += chunk));
      child.on("close", (status) => done({ status, ...said }));
    });

  it("says what it found of one run, as a program", async () => {
    const out = join(scratch, "one.json");
    const ran = await history(["--run", String(run.id), "--artifact", SCHEDULED_ARTIFACT, "--out", out]);
    expect(ran.stderr).toBe("");
    expect(ran.status).toBe(0);
    expect(ran.stdout).toBe(
      "The run's artifact was read.\nIt gives its qualified report again.\nThe job its files name is the run GitHub lists.\n",
    );
    expect(JSON.parse(readFileSync(out, "utf8"))).toEqual({
      run: String(run.id),
      artifact: { read: true },
      again: true,
      problem: null,
      differs: [],
    });
    const none = await history(["--run", String(run.id), "--artifact", "another-name"]);
    expect(none.status).toBe(0);
    expect(none.stdout).toBe("No artifact of the run was read: the run uploaded no artifact named another-name\n");
  });

  it("prints the gate's verdict over the scheduled runs, as a program", async () => {
    const out = join(scratch, "verdict.json");
    const ran = await history(["--out", out]);
    expect(ran.stderr).toBe("");
    expect(ran.status).toBe(0);
    expect(ran.stdout).toContain(
      `  run ${run.id}, attempt 1, 985cbf4: its report was made again from its artifact\nThe gate does not pass:\n`,
    );
    const written = JSON.parse(readFileSync(out, "utf8"));
    expect(written.verdict).toMatchObject({ pass: false, runs: 1 });
    expect(written.runs).toEqual([
      { id: run.id, attempt: 1, sha: JOB.sha, event: "schedule", conclusion: "success", uncounted: null },
    ]);
  });

  it("says so where it cannot ask, or was not asked rightly", async () => {
    const silent = await history([], { GITHUB_TOKEN: "" });
    expect(silent.status).toBe(1);
    expect(silent.stderr).toBe("The history could not be collected: no token was given\n");
    const refused = await history(["--run", "404", "--artifact", SCHEDULED_ARTIFACT]);
    expect(refused.status).toBe(1);
    expect(refused.stderr).toBe("The history could not be collected: GitHub answered 404 for /runs/404\n");
    for (const args of [
      ["--runs", "0"],
      ["--runs", "101"],
      ["--runs", "many"],
      ["--run", String(run.id)],
      ["--artifact", SCHEDULED_ARTIFACT],
      ["--run", "one", "--artifact", SCHEDULED_ARTIFACT],
      ["--run", "1", "--artifact", "a name"],
      ["--force"],
    ]) {
      const usage = await history(args);
      expect(usage.status, args.join(" ")).toBe(2);
      expect(usage.stderr).toMatch(/^usage: history\.js /);
    }
  });
});
