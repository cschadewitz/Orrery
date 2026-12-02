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

import { JOB_FIELDS, jobOfRunner, jobProblems, namesJob, readJob, sameJob } from "../benchmarks/memory/job.js";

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
/** Text that is in nothing these programs print or write of a file they could not take. */
const MARKER = "MARKER-0f3c9a71";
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
    // A field that is none of a job's is not named: its name is whatever the file's writer chose.
    expect(wrong({ [MARKER]: "1" })).toEqual(["the job has a field that is none of a job's"]);
    expect(wrong({ [MARKER]: "1", [`${MARKER}-2`]: "2", sha: "0" })).toEqual([
      "the job has a field that is none of a job's",
      "the job's sha is not one",
    ]);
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
    const refused = (path) => {
      try {
        readJob(path);
      } catch (error) {
        return [error.message, error.cause];
      }
      return ["it was read"];
    };
    // Each refusal is this file's own words: not the file's name, not its text, not the
    // error it came from.
    expect(refused(file(`${MARKER}-text.json`, `{"repository": "${MARKER}`))).toEqual([
      "the file could not be read as a job (it is not JSON)",
      undefined,
    ]);
    expect(refused(join(scratch, `${MARKER}-absent.json`))).toEqual([
      "the file could not be read as a job (ENOENT)",
      undefined,
    ]);
    expect(refused(scratch)).toEqual(["the file could not be read as a job (EISDIR)", undefined]);
    expect(refused(file("short.json", { ...JOB, sha: MARKER }))).toEqual([
      "the file does not name a job: the job's sha is not one",
      undefined,
    ]);
    expect(refused(file("more.json", { ...JOB, [MARKER]: true }))).toEqual([
      "the file does not name a job: the job has a field that is none of a job's",
      undefined,
    ]);
  });

  it("says whether a report names a job: only a whole job that is the same, field for field", () => {
    const job = file("names-job.json", JOB);
    const report = (name, content) => file(`names-${name}.json`, content);
    expect(namesJob(job, report("same", { status: "ran", job: { ...JOB } }))).toBe(true);
    // A report that names none, another, part of one or more than one does not name it.
    expect(namesJob(job, report("none", { status: "ran", job: null }))).toBe(false);
    expect(namesJob(job, report("missing", { status: "ran" }))).toBe(false);
    expect(namesJob(job, report("attempt", { job: { ...JOB, runAttempt: "3" } }))).toBe(false);
    const { event: _event, ...part } = JOB;
    expect(namesJob(job, report("part", { job: part }))).toBe(false);
    expect(namesJob(job, report("more", { job: { ...JOB, [MARKER]: "1" } }))).toBe(false);
    expect(namesJob(job, report("list", [{ job: JOB }]))).toBe(false);
    expect(namesJob(job, report("null", "null"))).toBe(false);
    expect(namesJob(job, report("text", `{"job": "${MARKER}`))).toBe(false);
    expect(namesJob(job, join(scratch, "names-absent.json"))).toBe(false);
    // A job's file that holds none names nothing, whatever the report says: not a report
    // that names no job either, which would be the same as a file that holds none.
    for (const [name, content] of [
      ["empty", ""],
      ["null", "null"],
      ["object", "{}"],
      ["part", JSON.stringify(part)],
    ]) {
      const none = file(`names-job-${name}.json`, content);
      for (const said of [{ job: null }, { job: {} }, { job: part }, { job: JOB }, {}])
        expect([name, said, namesJob(none, report(`for-${name}`, said))]).toEqual([name, said, false]);
    }
    expect(namesJob(join(scratch, "names-no-job.json"), report("jobless", { job: JOB }))).toBe(false);

    // As the job's step asks it: a status, one line of this file's own, and nothing of a file.
    const ask = (...args) => {
      const ended = spawnSync(process.execPath, [join(memory, "job.js"), ...args], { encoding: "utf8" });
      return [ended.status, ended.stdout, ended.stderr];
    };
    expect(ask("--job", job, "--names", join(scratch, "names-same.json"))).toEqual([
      0,
      "the report names the job\n",
      "",
    ]);
    for (const name of ["none", "missing", "attempt", "part", "more", "list", "null", "text", "absent"])
      expect([name, ...ask("--job", job, "--names", join(scratch, `names-${name}.json`))]).toEqual([
        name,
        1,
        "the report does not name the job\n",
        "",
      ]);
    expect(ask("--job", join(scratch, "names-job-empty.json"), "--names", join(scratch, "names-none.json"))).toEqual([
      1,
      "the report does not name the job\n",
      "",
    ]);
    const usage = "usage: job.js --out <file> | job.js --job <file> --names <report>\n";
    expect(ask("--job", job)).toEqual([2, "", usage]);
    expect(ask("--names", job)).toEqual([2, "", usage]);
    expect(ask("--job", job, "--names", job, "--out", join(scratch, "names-out.json"))).toEqual([2, "", usage]);
    expect(ask(`--${MARKER}`)).toEqual([2, "", usage]);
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
    expect([again.status, again.stdout, again.stderr]).toEqual([
      1,
      "",
      "the job's file could not be written (EEXIST)\n",
    ]);
    expect(JSON.parse(readFileSync(out, "utf8"))).toEqual(JOB);
    // A directory that is not there: a code, and nothing of the path.
    const nowhere = spawnSync(process.execPath, [script, "--out", join(scratch, MARKER, "job.json")], {
      env,
      encoding: "utf8",
    });
    expect([nowhere.status, nowhere.stdout, nowhere.stderr]).toEqual([
      1,
      "",
      "the job's file could not be written (ENOENT)\n",
    ]);
    const outside = spawnSync(process.execPath, [script, "--out", join(scratch, "outside.json")], {
      env: { PATH: process.env.PATH },
      encoding: "utf8",
    });
    expect(outside.status).toBe(1);
    expect(outside.stderr).toContain("this is not a job of GitHub Actions");
    // A variable that is not of its form is named by the job's field, and its value is not said.
    const odd = spawnSync(process.execPath, [script, "--out", join(scratch, "odd.json")], {
      env: { ...env, GITHUB_EVENT_NAME: MARKER },
      encoding: "utf8",
    });
    expect([odd.status, odd.stdout, odd.stderr]).toEqual([
      1,
      "",
      "this is not a job of GitHub Actions: the job's event is not one\n",
    ]);
    expect(() => readFileSync(join(scratch, "outside.json"))).toThrow();
    expect(spawnSync(process.execPath, [script]).status).toBe(2);
  });

  it("stops each program that is given a file that names no job, before it does anything", () => {
    const bad = file(`${MARKER}-bad.json`, { ...JOB, event: MARKER, [MARKER]: MARKER });
    const run = (script, args) => spawnSync(process.execPath, [join(memory, script), ...args], { encoding: "utf8" });
    for (const [script, args] of [
      ["sandbox/boundary-check.js", ["--agents-account", "65534:65534", "--trusted-account", "0:0", "--work", scratch]],
      [
        "sandbox/grading-check.js",
        ["--sandbox", scratch, "--sandbox-account", "65534:65534", "--work-account", "1:1", "--scratch", scratch],
      ],
    ]) {
      const ended = run(script, [...args, "--job", bad, "--out", join(scratch, "never.json")]);
      expect([script, ended.status, ended.stdout, ended.stderr]).toEqual([
        script,
        2,
        "",
        "--job does not name a job\n",
      ]);
    }
    // The harness's command says the same line, before its usage, and nothing of the file.
    const harness = run("run.js", [
      ...["--task", "smoke", "--configuration", "stand-in", "--arm", "no-memory"],
      ...["--job", bad, "--output", join(scratch, "never.json")],
    ]);
    expect([harness.status, harness.stdout]).toEqual([2, ""]);
    expect(harness.stderr.startsWith("--job does not name a job\nusage: run.js ")).toBe(true);
    expect(harness.stderr).not.toContain("MARKER");
    expect(() => readFileSync(join(scratch, "never.json"))).toThrow();
    const outside = run("sandbox/run-outside.js", [
      ...["--agents-account", "65534:65534", "--trusted-account", "0:0", "--job", bad],
      ...["--report", join(scratch, "not-made.json"), "--", "true"],
    ]);
    expect(outside.status).not.toBe(0);
    expect(outside.stdout + outside.stderr).not.toContain("MARKER");
    expect(JSON.parse(readFileSync(join(scratch, "not-made.json"), "utf8"))).toMatchObject({
      status: "not-made",
      command: null,
      job: null,
    });
  });
});
