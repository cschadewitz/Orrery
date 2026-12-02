/**
 * The job that asks the memory benchmark's gate for its verdict over the history (#1392, step
 * 5; .github/workflows/memory-benchmark-gate.yml), and the job that tries the same program on
 * a pull request with no token (memory-benchmark-gate-checks.yml), each held to what its
 * header says of it. Two ways:
 *
 * - **By their text.** Which events start each, and that no event starts both; that the one
 *   with the token runs on this repository's `main` and nowhere else; what each is given to
 *   read; that neither names a secret or has an environment; which step has the token; which
 *   steps each has, in which order and under which conditions; and what is kept.
 * - **By running the scripts of their own steps as they are written,** with `bash`, in a
 *   directory that stands for the runner's: the control against the program itself, which
 *   asks GitHub nothing where the file it is given holds no job, and the other steps with a
 *   shell script where `node` or `pnpm` is, for each way the program can end.
 *
 * Nothing here asks GitHub anything or holds a token. It needs no `jq` and no root. The steps'
 * scripts need `bash`, so they are run on Linux, which is where the job runs and where CI
 * runs this file; on another platform the job is held to its text alone.
 */
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import { SCHEDULED_WORKFLOW } from "../benchmarks/memory/qualify.js";
import { commands, jobSteps, runner } from "./memory-benchmark-job-steps.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "../..");
const FILE = ".github/workflows/memory-benchmark-gate.yml";
const CHECKS_FILE = ".github/workflows/memory-benchmark-gate-checks.yml";
const workflow = readFileSync(join(repo, FILE), "utf8");
const checksWorkflow = readFileSync(join(repo, CHECKS_FILE), "utf8");
const scheduled = readFileSync(join(repo, SCHEDULED_WORKFLOW), "utf8");
const standIn = readFileSync(join(repo, ".github/workflows/memory-benchmark-stand-in.yml"), "utf8");
const job = jobSteps(workflow);
const checks = jobSteps(checksWorkflow);
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-gate-job-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
let places = 0;
const place = () => runner(join(scratch, `place-${places++}`), repo);

const JOB = "Write down which job this is";
const CONTROL = "Control, asked with a file that holds no job the program finds nothing out";
const ASK = "Ask GitHub for the history, and the gate for its verdict over it";
const NAMES = "The verdict names this job";
const SUMMARIZE = "Summarize";
const MADE_UP = "The history on answers that are made up";
/** What a workflow's `on:` holds, as written. */
const startedBy = (text) => text.match(/^on:\n((?: {2}.*\n)+)/m)?.[1] ?? "";
/** Every `permissions:` of a workflow, the workflow's own and a job's, as written. */
const given = (text) => [...text.matchAll(/^ *permissions:.*\n((?: +\S.*\n)*)/gm)].map((match) => match[0]);

const A_JOB = {
  repository: "someone/Some.Repo",
  workflow: `someone/Some.Repo/${FILE}@refs/heads/main`,
  runId: "46654791399",
  runAttempt: "1",
  sha: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
  ref: "refs/heads/main",
  event: "workflow_run",
};
/** A made-up token, of no token's shape. */
const TOKEN = "a-made-up-token";
const NO_JOB = 'Nothing was found out of the history: it stopped at "job" (OTHER).';

describe("memory benchmark: the job that asks the gate, by its text", () => {
  it("is started when a scheduled run has completed or by hand, and by no pull request", () => {
    const text = commands(workflow);
    // The workflow it follows is named as the scheduled workflow names itself.
    const followed = scheduled.match(/^name: (.+)$/m)?.[1];
    expect(followed).toBe("Memory benchmark");
    expect(startedBy(text)).toBe(
      ["  workflow_run:", `    workflows: ["${followed}"]`, "    types: [completed]", "  workflow_dispatch:", ""].join(
        "\n",
      ),
    );
    // Nothing a pull request brings is run by the workflow with the token: no event of one
    // is named anywhere in the file's commands, whatever a job's condition says.
    expect(text).not.toMatch(/pull_request|workflow_call|repository_dispatch|\bpush:|schedule:|issue|merge_group/);
  });

  it("runs its job on this repository's main and nowhere else, whichever way it was started", () => {
    const text = commands(workflow);
    // One job, on GitHub's own runner, with a limit of its own, and with this condition.
    expect(text.match(/^jobs:\n((?: {2}\S.*\n)+)/m)?.[1]).toBe("  gate:\n");
    const onMain = "github.repository == 'cschadewitz/Project_Orca' && github.ref == 'refs/heads/main'";
    expect(text.match(/^ {2}gate:\n((?: {4}.*\n)+? {4}steps:\n)/m)?.[1]).toBe(
      [
        "    name: memory benchmark, the gate over the history",
        "    if: >-",
        `      ${onMain} &&`,
        "      (github.event_name == 'workflow_dispatch' ||",
        "      (github.event_name == 'workflow_run' &&",
        "      github.event.workflow_run.head_branch == 'main' &&",
        "      github.event.workflow_run.head_repository.full_name == github.repository))",
        "    runs-on: ubuntu-24.04",
        "    timeout-minutes: 30",
        "    steps:",
        "",
      ].join("\n"),
    );
    // The first of it is the scheduled job's own condition, word for word.
    expect(commands(scheduled).match(/^ {4}if: (.+)$/m)?.[1]).toBe(onMain);
    // It is the file's only condition on where it runs: no step has one of its own but the summary's.
    expect(text.match(/^ *if: .*$/gm)).toEqual(["    if: >-", "        if: always()", "        if: always()"]);
  });

  it("names no secret, has no environment, and may read the contents and the runs and nothing else", () => {
    const text = commands(workflow);
    expect(text).not.toMatch(/secrets\.|\benvironment:|\bvars\./);
    // The workflow's own, and no job's.
    expect(given(text)).toEqual(["permissions:\n  actions: read\n  contents: read\n"]);
    // Every action is pinned to a commit, the checkout keeps no credential, and nothing is installed.
    const used = [...text.matchAll(/^\s+- uses: (\S+)/gm)].map((match) => match[1]);
    expect(used).toHaveLength(3);
    for (const uses of used) expect(uses).toMatch(/^[a-z-]+\/[a-z-]+@[0-9a-f]{40}$/);
    expect(text).toMatch(
      /^ {6}- uses: actions\/checkout@[0-9a-f]{40} # v[0-9.]+\n {8}with:\n {10}persist-credentials: false$/m,
    );
    expect(text).not.toMatch(/\b(?:pnpm|npm|npx|sudo|curl|gh)\b/);
    expect(text).not.toMatch(/set -[a-z]*x|xtrace/);
  });

  it("has the token in one step, which hands it to the program that asks GitHub", () => {
    const text = commands(workflow);
    // One line of the file names the token, and it is that step's.
    expect(text.match(/^.*(?:github\.token|GITHUB_TOKEN).*$/gm)).toEqual([
      "          GITHUB_TOKEN: ${{ github.token }}",
    ]);
    expect(job.keys(ASK)).toEqual([
      "        shell: bash",
      "        env:",
      "          GITHUB_TOKEN: ${{ github.token }}",
    ]);
    // No other step has an environment of its own, and the workflow and the job have none.
    for (const name of job.names.filter((each) => each !== ASK))
      expect([name, job.keys(name).some((line) => /^ {8}env:/.test(line))]).toEqual([name, false]);
    expect(text).not.toMatch(/^(?: {0,4})env:/m);
    // The program is asked by two steps: the control, with no token, and that one.
    for (const name of job.names) {
      const asks = /collect-history\.js/.test(commands(job.step(name)));
      expect([name, asks]).toEqual([name, [CONTROL, ASK].includes(name)]);
    }
  });

  it("has its steps in the order that makes them mean something, and keeps what it wrote", () => {
    expect(job.names).toEqual([JOB, CONTROL, ASK, NAMES, SUMMARIZE]);
    // The job's file is written as the benchmark's other jobs write it.
    expect(job.step(JOB)).toBe(jobSteps(standIn).step(JOB));
    // What runs however the job went, and nothing else has a condition.
    for (const name of job.names)
      expect([name, job.keys(name).filter((line) => /^ {8}if:/.test(line))]).toEqual([
        name,
        name === SUMMARIZE ? ["        if: always()"] : [],
      ]);
    const upload = workflow.slice(workflow.indexOf("      - uses: actions/upload-artifact@"));
    expect(commands(upload).split("\n").slice(1).join("\n")).toBe(
      [
        "        if: always()",
        "        with:",
        "          name: memory-benchmark-gate",
        "          path: |",
        "            ${{ runner.temp }}/job.json",
        "            ${{ runner.temp }}/verdict.json",
        "            ${{ runner.temp }}/verdict.txt",
        "          if-no-files-found: ignore",
        "          retention-days: 90",
        "",
      ].join("\n"),
    );
    expect(workflow.endsWith(upload)).toBe(true);
  });
});

/** The tests the job on a pull request runs, in the order the workflow names them. */
const MADE_UP_TESTS = [
  "tools/test/memory-benchmark-github.test.js",
  "tools/test/memory-benchmark-history.test.js",
  "tools/test/memory-benchmark-collect-history.test.js",
  "tools/test/memory-benchmark-gate-job.test.js",
];

describe("memory benchmark: the job that tries the gate's program on a pull request, by its text", () => {
  it("is started by a pull request and by nothing else, and no event starts both workflows", () => {
    const text = commands(checksWorkflow);
    expect(startedBy(text)).toBe(
      [
        "  pull_request:",
        "    branches: [main]",
        "    paths:",
        "      - tools/benchmarks/memory/**",
        "      - tools/test/memory-benchmark-collect-history.test.js",
        "      - tools/test/memory-benchmark-github.test.js",
        "      - tools/test/memory-benchmark-history.test.js",
        "      - tools/test/memory-benchmark-history-files.js",
        "      - tools/test/memory-benchmark-gate-job.test.js",
        "      - tools/test/memory-benchmark-job-steps.js",
        `      - ${FILE}`,
        `      - ${CHECKS_FILE}`,
        "",
      ].join("\n"),
    );
    expect(text).not.toMatch(
      /pull_request_target|workflow_run|workflow_dispatch|workflow_call|repository_dispatch|\bpush:|schedule:/,
    );
    const events = (of) => [...startedBy(commands(of)).matchAll(/^ {2}(\S+):/gm)].map((match) => match[1]);
    expect([events(workflow), events(checksWorkflow)]).toEqual([
      ["workflow_run", "workflow_dispatch"],
      ["pull_request"],
    ]);
    // Every test it runs, and each file here that those tests are made of, starts it when it changes.
    for (const file of [
      ...MADE_UP_TESTS,
      "tools/test/memory-benchmark-history-files.js",
      "tools/test/memory-benchmark-job-steps.js",
    ])
      expect([file, startedBy(text).includes(`      - ${file}\n`), existsSync(join(repo, file))]).toEqual([
        file,
        true,
        true,
      ]);
  });

  it("may read the contents and nothing else, and names no token, secret, variable or environment", () => {
    const text = commands(checksWorkflow);
    // The workflow's own, and no job's: no read of the runs or of their artifacts.
    expect(given(text)).toEqual(["permissions:\n  contents: read\n"]);
    expect(text).not.toMatch(/\bactions: |id-token|write\b/);
    expect(text).not.toMatch(/secrets\.|\benvironment:|\bvars\.|github\.token|TOKEN|\$\{\{ *(?:secrets|vars|env)\b/);
    // What is set for a step or for all of them: the tests to run, and that no binary of
    // Electron is fetched for the install. Nothing else.
    const lines = text.split("\n");
    const set = lines.flatMap((line, index) => {
      if (!/^ *env:$/.test(line)) return [];
      const own = [];
      for (let at = index + 1; at < lines.length && lines[at].search(/\S/) > line.search(/\S/); at++)
        own.push(lines[at].trim());
      return [own];
    });
    expect(set).toEqual([["TESTS: >-", ...MADE_UP_TESTS], ['ELECTRON_SKIP_BINARY_DOWNLOAD: "1"']]);
    // One job, on GitHub's own runner, with a limit of its own and no condition.
    expect(text.match(/^jobs:\n((?: {2}\S.*\n)+)/m)?.[1]).toBe("  checks:\n");
    expect(text.match(/^ {2}checks:\n((?: {4}.*\n)+? {4}steps:\n)/m)?.[1]).toBe(
      [
        "    name: memory benchmark, the gate's program with no token",
        "    runs-on: ubuntu-24.04",
        "    timeout-minutes: 15",
        "    steps:",
        "",
      ].join("\n"),
    );
    expect(text).not.toMatch(/^ *if: /m);
    // Every action is pinned to a commit and the checkout keeps no credential.
    const used = [...text.matchAll(/^\s+- uses: (\S+)/gm)].map((match) => match[1]);
    expect(used).toHaveLength(3);
    for (const uses of used) expect(uses).toMatch(/^[a-z-]+\/[a-z-]+@[0-9a-f]{40}$/);
    expect(text).toMatch(
      /^ {6}- uses: actions\/checkout@[0-9a-f]{40} # v[0-9.]+\n {8}with:\n {10}persist-credentials: false$/m,
    );
    expect(text).not.toMatch(/\b(?:sudo|curl|gh|npx)\b/);
    expect(text).not.toMatch(/set -[a-z]*x|xtrace/);
  });

  it("asks the program with no token, as the other workflow does before it hands the token over", () => {
    expect(checks.names).toEqual([CONTROL, MADE_UP]);
    // The control is one text in both files, and it is the only step here that names the program.
    expect(checks.script(CONTROL)).toBe(job.script(CONTROL));
    expect(checks.keys(CONTROL)).toEqual(job.keys(CONTROL));
    expect(checks.keys(CONTROL)).toEqual(["        shell: bash"]);
    for (const name of checks.names) {
      const asks = /collect-history\.js/.test(commands(checks.step(name)));
      expect([name, asks]).toEqual([name, name === CONTROL]);
    }
    expect(checks.keys(MADE_UP)).toEqual(["        shell: bash"]);
  });
});

/** Where a step's script can be run as the runner runs it: with `bash`. */
const onLinux = describe.runIf(process.platform === "linux");

onLinux("memory benchmark: the job that asks the gate, by running its steps' scripts", () => {
  it("has seen the program find nothing out, and ask nothing, before it is given the token", () => {
    // The control as it is written, against the program of this checkout, with no token and
    // no repository in its environment.
    const real = place();
    const ended = real.bash(job.script(CONTROL));
    expect([ended.status, ended.stdout, ended.stderr]).toEqual([
      0,
      "control: asked with a file that holds no job, the program finds nothing out and asks nothing\n",
      "",
    ]);
    expect(readFileSync(join(real.temp, "gate-control/said.txt"), "utf8")).toBe(`${NO_JOB}\n`);
    // With a script where the program is: every other way it could end ends the step.
    const stood = (does) => place().bash(job.script(CONTROL), { inPlace: { node: does } });
    const out = (does) => {
      const { status, stdout } = stood(does);
      return [status, stdout];
    };
    expect(out(`echo '${NO_JOB}' >&2; exit 2`)[0]).toBe(0);
    for (const status of [0, 1, 3])
      expect(out(`echo '${NO_JOB}' >&2; exit ${status}`)).toEqual([
        1,
        `the control ended with ${status}: a file that holds no job was not refused\n`,
      ]);
    expect(out(`echo "a history"; echo '${NO_JOB}' >&2; exit 2`)).toEqual([1, "the control printed a history\n"]);
    // The file the program is told to write is the fifth thing it is handed.
    expect(out(`echo "{}" > "$5"; echo '${NO_JOB}' >&2; exit 2`)).toEqual([1, "the control wrote a verdict\n"]);
    for (const said of [
      'Nothing was found out of the history: it stopped at "checkout" (OTHER).',
      'Nothing was found out of the history: it stopped at "runs" (FAILED).',
      `${NO_JOB} And more.`,
      "",
    ])
      expect([said, ...out(`echo '${said}' >&2; exit 2`)]).toEqual([
        said,
        1,
        "the control found nothing out for another reason than that the file holds no job\n",
      ]);
  });

  it("ends well where the program found something out, whichever it was, and not where it found nothing out", () => {
    const asked = (does, env = { GITHUB_TOKEN: TOKEN }) => {
      const at = place();
      writeFileSync(join(at.temp, "job.json"), JSON.stringify(A_JOB));
      const ended = at.bash(job.script(ASK), { env, inPlace: { node: does } });
      return { ...at, status: ended.status, stdout: ended.stdout, stderr: ended.stderr };
    };
    const writes =
      'printf "%s\\n" "$@" > "$seen/arguments"; echo "${GITHUB_TOKEN:-}" > "$seen/token"; echo "the history"; echo "the verdict"';
    // The gate passes, and the gate does not pass: each is found out.
    const passes = asked(`${writes}; exit 0`);
    expect([passes.status, passes.stdout, passes.stderr]).toEqual([
      0,
      "the history\nthe verdict\nfound out: the gate passes\n",
      "",
    ]);
    // What the program was started with: its own file, the job's file and where to write.
    expect(readFileSync(join(passes.seen, "arguments"), "utf8").split("\n")).toEqual([
      "tools/benchmarks/memory/collect-history.js",
      "--job",
      join(passes.temp, "job.json"),
      "--out",
      join(passes.temp, "verdict.json"),
      "",
    ]);
    expect(readFileSync(join(passes.seen, "token"), "utf8")).toBe(`${TOKEN}\n`);
    expect(readFileSync(join(passes.temp, "verdict.txt"), "utf8")).toBe("the history\nthe verdict\n");
    const not = asked(`${writes}; exit 1`);
    expect([not.status, not.stdout]).toEqual([0, "the history\nthe verdict\nfound out: the gate does not pass\n"]);
    // Nothing was found out: the step says what the program said of where it stopped, and ends the job.
    const stopped = 'Nothing was found out of the history: it stopped at "runs" (ETIMEDOUT).';
    const nothing = asked(`echo '${stopped}' >&2; exit 2`);
    expect([nothing.status, nothing.stdout]).toEqual([1, `${stopped}\n`]);
    // An end that is none of the program's own is no finding either.
    for (const status of [3, 127, 137]) {
      const other = asked(`echo "the history"; exit ${status}`);
      expect([status, other.status, other.stdout]).toEqual([
        status,
        1,
        `the history\nthe program ended with ${status}, which is none of its own\n`,
      ]);
    }
    // As it is written, against the program of this checkout and with no token: nothing is
    // found out, at the checkout, and nothing is asked.
    const real = place();
    writeFileSync(join(real.temp, "job.json"), JSON.stringify(A_JOB));
    const ended = real.bash(job.script(ASK));
    expect([ended.status, ended.stdout]).toEqual([
      1,
      'Nothing was found out of the history: it stopped at "checkout" (OTHER).\n',
    ]);
    expect(existsSync(join(real.temp, "verdict.json"))).toBe(false);
  });

  it("asks the verdict whether it names this job", () => {
    const named = (verdict) => {
      const at = place();
      writeFileSync(join(at.temp, "job.json"), JSON.stringify(A_JOB));
      if (verdict !== null) writeFileSync(join(at.temp, "verdict.json"), verdict);
      const { status, stdout } = at.bash(job.script(NAMES));
      return [status, stdout];
    };
    const verdict = { verdict: { pass: false }, runs: [] };
    expect(named(JSON.stringify({ job: A_JOB, ...verdict }))).toEqual([0, "one file names this job\n"]);
    for (const other of [
      JSON.stringify(verdict),
      JSON.stringify({ job: { ...A_JOB, runAttempt: "2" }, ...verdict }),
      JSON.stringify({ job: { ...A_JOB, event: "pull_request" }, ...verdict }),
      "",
      null,
    ])
      expect([other, ...named(other)]).toEqual([other, 1, "verdict.json does not name this job\n"]);
  });

  it("runs the tests of the history on made-up answers, each by name, and ends as they do", () => {
    const tests = MADE_UP_TESTS.join(" ");
    const ran = (does) => {
      const at = place();
      const ended = at.bash(checks.script(MADE_UP), { env: { TESTS: tests }, inPlace: { pnpm: does } });
      return { ...at, status: ended.status };
    };
    const passed = ran('printf "%s\\n" "$@" > "$seen/arguments"; exit 0');
    expect(passed.status).toBe(0);
    expect(readFileSync(join(passed.seen, "arguments"), "utf8").split("\n")).toEqual([
      "exec",
      "vitest",
      "run",
      ...MADE_UP_TESTS,
      "",
    ]);
    // A test that fails ends the step.
    expect(ran("exit 1").status).toBe(1);
  });
});
