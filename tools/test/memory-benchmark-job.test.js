/**
 * The job a file of the memory benchmark's evidence names (#1392, step 5): what the runner
 * says of itself, written once by the job and copied into what its programs write.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import { JOB_FIELDS, jobOfRunner, jobProblems, readJob, sameJob } from "../benchmarks/memory/job.js";

const here = dirname(fileURLToPath(import.meta.url));
const memory = join(here, "../benchmarks/memory");
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-job-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const RUNNER = {
  GITHUB_REPOSITORY: "someone/Some.Repo",
  GITHUB_WORKFLOW_REF: "someone/Some.Repo/.github/workflows/memory-benchmark.yml@refs/heads/main",
  GITHUB_RUN_ID: "46654791303",
  GITHUB_RUN_ATTEMPT: "2",
  GITHUB_SHA: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
  GITHUB_REF: "refs/heads/main",
  GITHUB_EVENT_NAME: "schedule",
};
const JOB = {
  repository: "someone/Some.Repo",
  workflow: "someone/Some.Repo/.github/workflows/memory-benchmark.yml@refs/heads/main",
  runId: "46654791303",
  runAttempt: "2",
  sha: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
  ref: "refs/heads/main",
  event: "schedule",
};
const file = (name, content) => {
  const path = join(scratch, name);
  writeFileSync(path, typeof content === "string" ? content : JSON.stringify(content));
  return path;
};

describe("memory benchmark: the job a file of evidence names", () => {
  it("is what the runner's variables say, and nothing where one is missing or not of its form", () => {
    expect(jobOfRunner(RUNNER)).toEqual(JOB);
    expect(Object.keys(JOB)).toEqual(JOB_FIELDS);
    expect(jobProblems(JOB)).toEqual([]);
    // A pull request's run: the workflow is taken from the merge ref.
    const pull = {
      ...RUNNER,
      GITHUB_WORKFLOW_REF: "someone/Some.Repo/.github/workflows/memory-benchmark-agents.yml@refs/pull/1487/merge",
      GITHUB_REF: "refs/pull/1487/merge",
      GITHUB_EVENT_NAME: "pull_request",
    };
    expect(jobOfRunner(pull).event).toBe("pull_request");
    for (const variable of Object.keys(RUNNER)) {
      const { [variable]: _gone, ...rest } = RUNNER;
      expect(() => jobOfRunner(rest)).toThrow("this is not a job of GitHub Actions");
    }
    expect(() => jobOfRunner({})).toThrow("this is not a job of GitHub Actions");
  });

  it("names what is wrong with a job, field by field", () => {
    const wrong = (change) => jobProblems({ ...JOB, ...change });
    expect(wrong({ repository: "no-owner" })).toEqual(["the job's repository is not one"]);
    expect(wrong({ workflow: "someone/Some.Repo/scripts/run.sh@refs/heads/main" })).toEqual([
      "the job's workflow is not one",
    ]);
    expect(wrong({ workflow: "someone/Some.Repo/.github/workflows/memory-benchmark.yml" })).toHaveLength(1);
    expect(wrong({ runId: 46654791303 })).toEqual(["the job's runId is not one"]);
    expect(wrong({ runId: "0" })).toHaveLength(1);
    expect(wrong({ runAttempt: "1; echo" })).toEqual(["the job's runAttempt is not one"]);
    expect(wrong({ sha: "985cbf4" })).toEqual(["the job's sha is not one"]);
    expect(wrong({ sha: JOB.sha.toUpperCase() })).toHaveLength(1);
    expect(wrong({ ref: "main" })).toEqual(["the job's ref is not one"]);
    expect(wrong({ event: "Schedule\n" })).toEqual(["the job's event is not one"]);
    expect(wrong({ nonce: "1" })).toEqual(["nonce is not a field of a job"]);
    for (const none of [null, undefined, "job", [JOB]]) expect(jobProblems(none)).toEqual(["the job is not an object"]);
    expect(jobProblems({})).toHaveLength(JOB_FIELDS.length);
  });

  it("is one job only when every field is the same and both name a job", () => {
    expect(sameJob(JOB, { ...JOB })).toBe(true);
    for (const field of JOB_FIELDS) {
      const other = { ...JOB, [field]: field === "runAttempt" ? "3" : JOB[field].replace(/.$/, "0") };
      if (other[field] !== JOB[field]) expect(sameJob(JOB, other)).toBe(false);
    }
    expect(sameJob(JOB, { ...JOB, runAttempt: "3" })).toBe(false);
    expect(sameJob(null, null)).toBe(false);
    expect(sameJob({}, {})).toBe(false);
    expect(sameJob(JOB, { ...JOB, nonce: "1" })).toBe(false);
  });

  it("reads a job from a file, and refuses a file that does not hold one", () => {
    expect(readJob(file("good.json", JOB))).toEqual(JOB);
    expect(() => readJob(file("text.json", "not json"))).toThrow("could not be read as a job");
    expect(() => readJob(join(scratch, "absent.json"))).toThrow("could not be read as a job");
    expect(() => readJob(file("short.json", { ...JOB, sha: "985cbf4" }))).toThrow(
      "does not name a job: the job's sha is not one",
    );
    expect(() => readJob(file("more.json", { ...JOB, extra: true }))).toThrow("extra is not a field of a job");
  });

  it("writes the runner's job once, and nothing outside a job", () => {
    const script = join(memory, "job.js");
    const env = { PATH: process.env.PATH, ...RUNNER };
    const out = join(scratch, "written.json");
    expect(spawnSync(process.execPath, [script, "--out", out], { env }).status).toBe(0);
    expect(JSON.parse(readFileSync(out, "utf8"))).toEqual(JOB);
    // It does not write over a file that is there.
    const again = spawnSync(process.execPath, [script, "--out", out], {
      env: { ...env, GITHUB_RUN_ATTEMPT: "3" },
      encoding: "utf8",
    });
    expect(again.status).toBe(1);
    expect(JSON.parse(readFileSync(out, "utf8"))).toEqual(JOB);
    const outside = spawnSync(process.execPath, [script, "--out", join(scratch, "outside.json")], {
      env: { PATH: process.env.PATH },
      encoding: "utf8",
    });
    expect(outside.status).toBe(1);
    expect(outside.stderr).toContain("this is not a job of GitHub Actions");
    expect(() => readFileSync(join(scratch, "outside.json"))).toThrow();
    expect(spawnSync(process.execPath, [script]).status).toBe(2);
  });

  it("stops each program that is given a file that names no job, before it does anything", () => {
    const bad = file("bad.json", { ...JOB, event: "" });
    const run = (script, args) => spawnSync(process.execPath, [join(memory, script), ...args], { encoding: "utf8" });
    for (const [script, args] of [
      ["sandbox/boundary-check.js", ["--agents-account", "65534:65534", "--trusted-account", "0:0", "--work", scratch]],
      [
        "sandbox/grading-check.js",
        ["--sandbox", scratch, "--sandbox-account", "65534:65534", "--work-account", "1:1", "--scratch", scratch],
      ],
    ]) {
      const ended = run(script, [...args, "--job", bad, "--out", join(scratch, "never.json")]);
      expect([script, ended.status]).toEqual([script, 2]);
      expect(ended.stderr).toContain("does not name a job");
    }
    expect(() => readFileSync(join(scratch, "never.json"))).toThrow();
    const outside = run("sandbox/run-outside.js", [
      ...["--agents-account", "65534:65534", "--trusted-account", "0:0", "--job", bad],
      ...["--report", join(scratch, "not-made.json"), "--", "true"],
    ]);
    expect(outside.status).not.toBe(0);
    expect(JSON.parse(readFileSync(join(scratch, "not-made.json"), "utf8"))).toMatchObject({
      status: "not-made",
      command: null,
      job: null,
    });
  });
});
