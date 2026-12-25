/**
 * The memory benchmark's scheduled job (#1392, step 5; .github/workflows/memory-benchmark.yml),
 * held to what its header says of it. Two ways:
 *
 * - **By its text.** Which events start it, on which branch and in which environment; which
 *   step names a secret; which steps it has, in which order and under which conditions; and
 *   that the steps it shares with the job that takes its way with no key
 *   (memory-benchmark-stand-in.yml) are that job's, line for line. That job runs on a hosted
 *   runner on every pull request that touches the benchmark. This one runs on `main` only, so
 *   no pull request shows a run of it.
 * - **By running the scripts of its own steps as they are written,** with `bash`, in a
 *   directory that stands for the runner's, with made-up keys and with shell scripts where
 *   the step asks for a program. What a proxy would be started with is written down by the
 *   script that stands where `node` is: its arguments, and its environment as it was handed
 *   over.
 *
 * Nothing here starts an agent, a sandbox or a proxy, asks a network anything or holds a key.
 * It needs no `jq` and no root. The steps' scripts need `bash` and Linux's `/proc`, so they are
 * run on Linux, which is where the job runs and where CI runs this file; on another platform
 * the job is held to its text alone.
 */
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import { loadDefinitions } from "../benchmarks/memory/definitions.js";
import { SCHEDULED_ARTIFACT } from "../benchmarks/memory/history.js";
import { BASELINES_TASKS } from "../benchmarks/memory/plan.js";
import { PROVIDERS, STAND_IN_CANARY_ENV, worstCaseMicroUsd } from "../benchmarks/memory/provider-proxy.js";
import { ARTIFACT, SCHEDULED_EVENTS, SCHEDULED_REF, SCHEDULED_WORKFLOW } from "../benchmarks/memory/qualify.js";
import { EVIDENCE_FILES, PROXY_FILES } from "../benchmarks/memory/report.js";
import { commands, jobSteps, runner } from "./memory-benchmark-job-steps.js";
import { hasEnded } from "./memory-benchmark-processes.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "../..");
const workflow = readFileSync(join(repo, SCHEDULED_WORKFLOW), "utf8");
const standIn = readFileSync(join(repo, ".github/workflows/memory-benchmark-stand-in.yml"), "utf8");
const runCommand = readFileSync(join(repo, "tools/benchmarks/memory/run.js"), "utf8");
const job = jobSteps(workflow);
const other = jobSteps(standIn);
const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-scheduled-job-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
let places = 0;
const place = () => runner(join(scratch, `place-${places++}`), repo);

const HOSTED = "This is a GitHub-hosted runner";
const JOB = "Write down which job this is";
const AUDIT = "Ask the registry what is known against the agents' locked packages";
const INSTALL = "Install the pinned agents outside the workspace, from the committed lock";
const ACCOUNTS = "Create the agents' account and the work's account";
const PLANT = "Plant a device file every account may write, outside /dev";
const BOUNDARY = "The boundary check";
const BUILD = "Build the Orrery CLI";
const GRADING = "The grading acceptance check";
const COULD = "Which providers a proxy could be started for";
const START = "Start a proxy for each provider whose key is set";
const PLAN = "Which configurations run, and which are NOT RUN";
const PLAN_CONTROL = "Control, a plan asked as the plan of no job hands over no list";
const PLANNED = "Whether the plan runs anything";
const RUN = "Run the benchmark with the real agents answered through the proxies";
const STOP = "Stop the proxies";
const QUALIFY = "Qualify the report from the job's files";
const AGAIN = "Make the qualified report again from an archive of the job's files";
const NAMES = "Every report of this job names it";
const SUMMARIZE = "Summarize";

const PROVIDER_NAMES = Object.keys(PROVIDERS);
const KEY = Object.fromEntries(PROVIDER_NAMES.map((name) => [name, PROVIDERS[name].keyEnv]));
/** The Actions secret each key is stored as: secrets keep their names across the Orrery rename. */
const STORED = (key) => key.replace(/^ORRERY_/, "ORCA_"); // rename-keep: Actions secret names are not renamed
/** Made-up keys, of no provider's shape. */
const SECRET = { anthropic: "a-made-up-key-of-the-first", openai: "a-made-up-key-of-the-second" };
const KEYS = { [KEY.anthropic]: SECRET.anthropic, [KEY.openai]: SECRET.openai };
const A_JOB = {
  repository: "someone/Some.Repo",
  workflow: `someone/Some.Repo/${SCHEDULED_WORKFLOW}@${SCHEDULED_REF}`,
  runId: "46654791303",
  runAttempt: "1",
  sha: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
  ref: SCHEDULED_REF,
  event: "schedule",
};
/** Every file under `dir`, with what it holds, but for the sockets. */
const filesUnder = (dir) =>
  readdirSync(dir, { recursive: true, encoding: "utf8" })
    .map((name) => join(dir, name))
    .filter((file) => statSync(file).isFile())
    .map((file) => [file, readFileSync(file, "utf8")]);
const lines = (text) => (text === "" ? [] : text.replace(/\n$/, "").split("\n"));

describe("memory benchmark: the scheduled job, by its text", () => {
  it("is started by its schedule or by hand, on main, in the environment the keys are in", () => {
    const text = commands(workflow);
    const on = text.match(/^on:\n((?: {2}.*\n)+)/m)?.[1] ?? "";
    expect([...on.matchAll(/^ {2}([a-z_]+):/gm)].map((match) => match[1])).toEqual(SCHEDULED_EVENTS);
    // One time on one day of every month, a day that every month has: no day of the week, which
    // beside a day of the month would add days and not narrow them.
    // By hand it takes two inputs, whether to run the smoke plan (#1400) and whether to run the
    // baseline comparison (#1389). Each is off unless asked for.
    const cron = on.match(
      /^ {2}schedule:\n {4}- cron: "([^"\n]*)"\n {2}workflow_dispatch:\n {4}inputs:\n {6}smoke:\n {8}description: "[^"\n]+"\n {8}type: boolean\n {8}default: false\n {6}baselines:\n {8}description: "[^"\n]+"\n {8}type: boolean\n {8}default: false\n$/,
    )?.[1];
    expect(cron).toMatch(/^([0-9]|[1-5][0-9]) ([0-9]|1[0-9]|2[0-3]) ([1-9]|1[0-9]|2[0-8]) \* \*$/);
    // The gate reads three runs in a row from their artifacts. From the first of three monthly
    // runs to the third is 62 days at most (two months of 31), and all three have to be there.
    expect(Number(text.match(/^ {10}retention-days: ([0-9]+)$/m)?.[1])).toBeGreaterThan(62);
    expect(text).not.toMatch(/pull_request|workflow_run|workflow_call|repository_dispatch|\bpush:/);
    // One job, which is the file qualify.js takes for the scheduled workflow's, on the branch it names.
    expect(SCHEDULED_WORKFLOW).toBe(".github/workflows/memory-benchmark.yml");
    expect(text.match(/^jobs:\n((?: {2}\S.*\n)+)/m)?.[1]).toBe("  linux:\n");
    expect([...text.matchAll(/^ {2}([a-z_-]+):$/gm)].map((match) => match[1])).toEqual([
      "schedule",
      "workflow_dispatch",
      "linux",
    ]);
    // The job that is eligible, on `main` and in this repository, is the one that waits its
    // turn and the one that is in the environment. Its queue keeps every run that waits.
    expect(text.match(/^ {2}linux:\n((?: {4}.*\n)+? {4}steps:\n)/m)?.[1]).toBe(
      [
        "    name: memory benchmark (linux)",
        `    if: github.repository == 'cschadewitz/Orrery' && github.ref == '${SCHEDULED_REF}'`,
        "    concurrency:",
        "      group: memory-benchmark",
        "      cancel-in-progress: false",
        "      queue: max",
        "    environment: memory-benchmark",
        "    runs-on: ubuntu-24.04",
        "    timeout-minutes: 345",
        "    steps:",
        "",
      ].join("\n"),
    );
    // It reads the repository and is given nothing else of GitHub's.
    expect([...text.matchAll(/^permissions:\n((?: {2}.*\n)+)/gm)].map((match) => match[1])).toEqual([
      "  contents: read\n",
    ]);
    expect(text).not.toMatch(/^ {4}permissions:/m);
    expect(text).not.toMatch(/github\.token|GITHUB_TOKEN/);
    // That group is the only one: the workflow has none of its own, which a run whose job is
    // not eligible would be in as well.
    expect(text.match(/^\s*concurrency:/gm)).toEqual(["    concurrency:"]);
    expect(text.match(/^\s*(?:group|cancel-in-progress|queue):.*$/gm)).toHaveLength(3);
    // Every action is pinned to a commit, and the checkout keeps no credential.
    const used = [...text.matchAll(/^\s+- uses: (\S+)/gm)].map((match) => match[1]);
    expect(used).toHaveLength(4);
    for (const uses of used) expect(uses).toMatch(/^[a-z-]+\/[a-z-]+@[0-9a-f]{40}$/);
    expect(text).toMatch(/^ {10}persist-credentials: false$/m);
  });

  it("names a secret in one step's environment, and nowhere else", () => {
    const text = commands(workflow);
    expect(job.keys(START)).toEqual([
      "        shell: bash",
      "        env:",
      ...PROVIDER_NAMES.map((name) => `          ${KEY[name]}: \${{ secrets.${STORED(KEY[name])} }}`),
      "          CEILING_MICRO_USD: ${{ vars.ORRERY_MEMORY_BENCH_CEILING_MICRO_USD }}",
      "          SMOKE: ${{ inputs.smoke == true }}",
      "          BASELINES: ${{ inputs.baselines == true }}",
    ]);
    // Those two lines are every place a secret is named, and the third every variable.
    expect(text.split("\n").filter((line) => /secrets/i.test(line))).toEqual(
      PROVIDER_NAMES.map((name) => `          ${KEY[name]}: \${{ secrets.${STORED(KEY[name])} }}`),
    );
    expect(text.split("\n").filter((line) => /\bvars\b/.test(line))).toHaveLength(1);
    // No environment of the workflow's or the job's, and no other step is handed a value of the run's.
    expect(text).not.toMatch(/^env:|^ {4}env:/m);
    const withEnv = job.names.filter((name) => job.keys(name).includes("        env:"));
    expect(withEnv).toEqual([START, PLAN, NAMES]);
    // Which kind of run by hand it is (#1400, #1389) is handed to the two steps that need it, and only as `true` or `false`.
    expect(job.keys(PLAN)).toEqual([
      "        shell: bash",
      "        env:",
      "          SMOKE: ${{ inputs.smoke == true }}",
      "          BASELINES: ${{ inputs.baselines == true }}",
    ]);
    expect(text.split("\n").filter((line) => /inputs\./.test(line))).toEqual([
      "          SMOKE: ${{ inputs.smoke == true }}",
      "          BASELINES: ${{ inputs.baselines == true }}",
      "          SMOKE: ${{ inputs.smoke == true }}",
      "          BASELINES: ${{ inputs.baselines == true }}",
    ]);
    expect(job.keys(NAMES)).toEqual([
      "        shell: bash",
      "        env:",
      "          RUNS: ${{ steps.planned.outputs.runs }}",
    ]);
    // A key variable's name is in the step with the keys and in no other step's commands.
    for (const name of job.names)
      expect([name, /_API_KEY/.test(commands(job.step(name)))]).toEqual([name, name === START]);
    // Nothing is traced, and nothing of an environment is printed.
    expect(text).not.toMatch(/set -x|\bprintenv\b|ACTIONS_STEP_DEBUG/);
    // What is handed from step to step by GitHub: where the agents are, and whether anything runs.
    expect(text.split("\n").filter((line) => /GITHUB_ENV|GITHUB_OUTPUT|GITHUB_STATE/.test(line))).toEqual([
      '          echo "ORRERY_MEMORY_BENCH_AGENTS=$d" >> "$GITHUB_ENV"',
      '            echo "runs=yes" >> "$GITHUB_OUTPUT"',
      '            echo "runs=no" >> "$GITHUB_OUTPUT"',
    ]);
  });

  it("has its steps in the order that makes each mean something, each under its condition", () => {
    expect(job.names).toEqual([
      HOSTED,
      JOB,
      AUDIT,
      INSTALL,
      ACCOUNTS,
      PLANT,
      BOUNDARY,
      BUILD,
      GRADING,
      COULD,
      START,
      PLAN,
      PLAN_CONTROL,
      PLANNED,
      RUN,
      STOP,
      QUALIFY,
      AGAIN,
      NAMES,
      SUMMARIZE,
    ]);
    // The first step of all is the one that ends the job on another runner than GitHub's.
    expect(workflow.indexOf(`      - name: ${HOSTED}\n`)).toBeLessThan(workflow.indexOf("      - uses: "));
    const conditions = Object.fromEntries(
      job.names.map((name) => [name, job.keys(name).find((line) => line.startsWith("        if: ")) ?? null]),
    );
    expect(Object.fromEntries(Object.entries(conditions).filter(([, condition]) => condition !== null))).toEqual({
      [RUN]: "        if: steps.planned.outputs.runs == 'yes'",
      [STOP]: "        if: always()",
      [QUALIFY]: "        if: always() && steps.planned.outputs.runs == 'yes'",
      [AGAIN]: "        if: steps.planned.outputs.runs == 'yes'",
      [SUMMARIZE]: "        if: always()",
    });
    expect(job.keys(PLANNED)).toEqual(["        id: planned", "        shell: bash"]);
    expect(commands(workflow)).not.toMatch(/continue-on-error/);
    // The run has a limit of its own under the job's.
    expect(job.keys(RUN)).toContain("        timeout-minutes: 300");
    // The harness stops starting runs long before that limit, and that time is no time by
    // which the report is written: the run that was started last can take the whole time of
    // each of its requests, then its cleanup, and the report comes after it. So what is left
    // between the two is the most requests a task has, each at the time the step gives a
    // request, and a quarter of an hour more. A task with a request more, or a request with
    // more time, has to move the time runs are started in.
    const given = (text) =>
      [...text.matchAll(/^ +--stop-after-minutes ([0-9]+) --request-timeout-ms ([0-9]+) \\$/gm)].map((match) => [
        Number(match[1]),
        Number(match[2]),
      ]);
    const [[startedWithin, requestMs], ...more] = given(job.script(RUN));
    expect(more).toEqual([]);
    const mostRequests = Math.max(...[...loadDefinitions().tasks.values()].map((task) => task.requests.length));
    expect([mostRequests, requestMs]).toEqual([4, 10 * 60_000]);
    expect(startedWithin).toBe(300 - mostRequests * (requestMs / 60_000) - 15);
    // The job that runs on pull requests gives the command the same, so that the command is
    // asked with the options on the hosted runner before a run with a key asks it.
    expect(given(standIn)).toEqual(given(workflow));
    expect(commands(workflow).match(/--(?:stop-after-minutes|request-timeout-ms)/g)).toHaveLength(2);
    expect(job.names.filter((name) => job.keys(name).some((line) => line.includes("timeout-minutes")))).toEqual([RUN]);
  });

  it("shares the steps before a proxy is started, and two after, with the job that runs on pull requests", () => {
    // From the checkout to the grading acceptance check: one text in both files.
    const region = (text) => {
      const from = text.indexOf("      - uses: actions/checkout@");
      const to = text.indexOf(`      - name: ${COULD}\n`);
      expect(from).toBeGreaterThan(0);
      expect(to).toBeGreaterThan(from);
      const till = text.slice(from, to);
      // Without the comment above the step that follows, which is that step's.
      return till.slice(0, till.lastIndexOf("\n\n") + 2);
    };
    expect(region(workflow)).toBe(region(standIn));
    for (const name of [JOB, AUDIT, INSTALL, ACCOUNTS, PLANT, BOUNDARY, BUILD, GRADING])
      expect(region(workflow)).toContain(`      - name: ${name}\n`);
    expect(job.block(PLAN_CONTROL)).toBe(other.block(PLAN_CONTROL));
    // Made again where there is a report to make again, and otherwise the same step.
    expect(job.block(AGAIN).replace("        if: steps.planned.outputs.runs == 'yes'\n", "")).toBe(other.block(AGAIN));
  });

  it("keeps the files the history reads under the names it reads them by, and no output of a proxy", () => {
    const upload = workflow.slice(workflow.indexOf("      - uses: actions/upload-artifact@"));
    expect(upload).toMatch(/^ {8}if: always\(\)\n {8}with:\n {10}name: (\S+)\n/m);
    expect(upload.match(/^ {10}name: (\S+)$/m)?.[1]).toBe(SCHEDULED_ARTIFACT);
    const kept = [...upload.matchAll(/^ {12}\$\{\{ runner\.temp \}\}\/(\S+)$/gm)].map((match) => match[1]);
    expect(kept).toEqual([
      "job.json",
      "install.json",
      "boundary.json",
      "grading-outside.json",
      "grading.json",
      "grading-output.txt",
      "plan.json",
      "plan.txt",
      "run.json",
      "run-report.json",
      "run-output.txt",
      ...PROVIDER_NAMES.map((name) => PROXY_FILES[name]),
      ARTIFACT.evidence.replace(/\/$/, ""),
      ARTIFACT.qualified,
      "qualified.txt",
    ]);
    // Nothing of the directory the sockets are in, where nothing else is either.
    expect(workflow).not.toMatch(/runner\.temp \}\}\/proxies/);
    expect(upload).toMatch(/^ {10}if-no-files-found: ignore\n {10}retention-days: 90$/m);
  });
});

/** Where a step's script can be run as the runner runs it: with `bash`, and with `/proc`. */
const onLinux = describe.runIf(process.platform === "linux");

onLinux("memory benchmark: the scheduled job, by running its steps' scripts", () => {
  it("does not start on a runner that is not GitHub's own", () => {
    const { bash } = place();
    const on = (env) => bash(job.script(HOSTED), { env });
    expect([
      on({ RUNNER_ENVIRONMENT: "github-hosted" }).status,
      on({ RUNNER_ENVIRONMENT: "github-hosted" }).stdout,
    ]).toEqual([0, ""]);
    for (const env of [{}, { RUNNER_ENVIRONMENT: "self-hosted" }, { RUNNER_ENVIRONMENT: "" }])
      expect([env, on(env).status, on(env).stdout]).toEqual([
        env,
        1,
        "this job runs on a GitHub-hosted runner and nowhere else\n",
      ]);
  });

  it("asks which providers a proxy could be started for before any key is there", () => {
    const { temp, bash } = place();
    const asked = bash(job.script(COULD));
    expect([asked.status, asked.stdout]).toEqual([0, "a proxy could be started for: anthropic\n"]);
    expect(readFileSync(join(temp, "could.txt"), "utf8")).toBe("anthropic\n");
    expect(commands(job.script(COULD))).toContain(
      'node tools/benchmarks/memory/plan.js --every-provider > "$RUNNER_TEMP/could.txt"\n',
    );
    // Where the program gives no answer, the step ends and says nothing of a provider.
    const none = place();
    const unanswered = none.bash(job.script(COULD), { inPlace: { node: "exit 1" } });
    expect([unanswered.status, unanswered.stdout]).toEqual([1, ""]);
    const nothing = place().bash(job.script(COULD), { inPlace: { node: "echo" } });
    expect([nothing.status, nothing.stdout]).toEqual([0, "a proxy could be started for: no provider\n"]);
  });

  /**
   * Where the step asks for `node`: a script that writes down the arguments it was started
   * with and its environment as it was handed over, under the provider's name, and then
   * listens on the socket file it was told, as a proxy would. Told to end, it writes its state
   * file and ends, as a proxy writes its last state.
   */
  const LISTENS =
    'provider=; socket=; state=; for each in "$@"; do\n' +
    '  [ "$before" = "--provider" ] && provider="$each"; [ "$before" = "--socket" ] && socket="$each"\n' +
    '  [ "$before" = "--state-file" ] && state="$each"; before="$each"\n' +
    "done\n" +
    'for each in "$@"; do echo "$each"; done > "$seen/$provider.args"\n' +
    "tr '\\0' '\\n' < /proc/$$/environ | sort > \"$seen/$provider.env\"\n" +
    'exec "$real" -e \'process.on("SIGTERM", () => { require("node:fs").writeFileSync(process.argv[2], "the last state"); process.exit(0); }); ' +
    'require("node:net").createServer().listen(process.argv[1]); setTimeout(() => {}, 60000)\' "$socket" "$state"';
  /** Writes down the environment a command was started with, and is that command. */
  const noted = (name) => `tr '\\0' '\\n' < /proc/$$/environ >> "$seen/${name}.environments"\nexec "$real" "$@"`;
  const NOTED = { seq: noted("seq"), sleep: noted("sleep"), mkdir: noted("mkdir") };
  /** The step with the keys, in a place where `could.txt` says `could`. */
  const start = (could, env, inPlace = {}) => {
    const at = place();
    writeFileSync(join(at.temp, "could.txt"), `${could}\n`);
    writeFileSync(join(at.temp, "job.json"), JSON.stringify(A_JOB));
    // A job started by its schedule: GitHub hands the step `false` for each kind not asked for.
    const ended = at.bash(job.script(START), {
      env: { SMOKE: "false", BASELINES: "false", ...env },
      inPlace: { node: LISTENS, ...NOTED, ...inPlace },
    });
    const wrote = (name) => readFileSync(join(at.seen, name), "utf8");
    const stopped = () => at.bash(job.script(STOP));
    // For a test that is not of the step that stops them: whatever was started is ended at once.
    const end = () => {
      for (const name of PROVIDER_NAMES) {
        const file = join(at.temp, "proxies", `${name}.pid`);
        if (!existsSync(file)) continue;
        try {
          process.kill(Number(readFileSync(file, "utf8")), "SIGKILL");
        } catch {
          // It has ended already.
        }
      }
    };
    return { ...at, ended, wrote, stopped, end };
  };
  const CEILING = { CEILING_MICRO_USD: "12000000" };

  it("gives a smoke run's proxy a ceiling of the environment's or $15, whichever is lower", () => {
    const ceilingOf = (smoke, ceiling) => {
      const at = start("anthropic", { [KEY.anthropic]: SECRET.anthropic, SMOKE: smoke, CEILING_MICRO_USD: ceiling });
      try {
        expect(at.ended.status).toBe(0);
        const args = lines(at.wrote("anthropic.args"));
        return [args[args.indexOf("--ceiling-micro-usd") + 1], at.ended.stdout];
      } finally {
        at.end();
      }
    };
    const NO_USE = "openai: no configuration could be run with it, so no proxy is started for it\n";
    const ONLY = "a smoke run: only the anthropic proxy is started\n";
    expect(ceilingOf("true", "20000000")).toEqual([
      "15000000",
      `${ONLY}a smoke run: its spend ceiling is $15\nanthropic: its proxy is running\n`,
    ]);
    expect(ceilingOf("true", "4000000")).toEqual(["4000000", `${ONLY}anthropic: its proxy is running\n`]);
    expect(ceilingOf("false", "20000000")).toEqual(["20000000", `${NO_USE}anthropic: its proxy is running\n`]);
    // The smoke's ceiling has room for a call with Claude's whole worst case (its model's full
    // input at the dearest input-side rate and its full output: the cap Claude Code asks for),
    // and a few dollars of spend before that: a ceiling below one call's worst case refuses every call.
    const prices = JSON.parse(readFileSync(join(here, "../benchmarks/memory/prices.json"), "utf8"));
    const claude = loadDefinitions().agents.get("claude-code");
    const worst = worstCaseMicroUsd(prices.anthropic[claude.model]);
    expect(15_000_000 - worst).toBeGreaterThanOrEqual(4_000_000);
  });

  it("shares one total ceiling between the proxies it starts, so their spend and reservations together never pass it", () => {
    // A proxy's spend and outstanding reservations never pass the ceiling it is handed
    // (provider-proxy.js, held by its own tests). So the job's total holds where the ceilings
    // handed over add up to no more than the environment's, whichever providers have a key.
    const handed = (could, env) => {
      const at = start(could, env);
      try {
        expect(at.ended.status).toBe(0);
        return PROVIDER_NAMES.filter((name) => existsSync(join(at.seen, `${name}.args`))).map((name) => {
          const args = lines(at.wrote(`${name}.args`));
          return Number(args[args.indexOf("--ceiling-micro-usd") + 1]);
        });
      } finally {
        at.end();
      }
    };
    // A total too small to share starts no proxy, and the step still ends well.
    expect(handed("anthropic,openai", { ...KEYS, CEILING_MICRO_USD: "1" })).toEqual([]);
    for (const total of [65_000_000, 65_000_001, 3, 2]) {
      const both = handed("anthropic,openai", { ...KEYS, CEILING_MICRO_USD: String(total) });
      expect(both).toHaveLength(2);
      expect(both[0]).toBe(both[1]);
      expect(both[0] + both[1]).toBeLessThanOrEqual(total);
      expect(total - (both[0] + both[1])).toBeLessThan(2);
    }
    // One provider started: it is handed the whole total.
    expect(handed("anthropic", { ...KEYS, CEILING_MICRO_USD: "65000000" })).toEqual([65_000_000]);
    expect(handed("anthropic,openai", { [KEY.openai]: SECRET.openai, CEILING_MICRO_USD: "65000000" })).toEqual([
      65_000_000,
    ]);
    const prices = JSON.parse(readFileSync(join(here, "../benchmarks/memory/prices.json"), "utf8"));
    // The schedule's $65 has room for one call with Claude's whole worst case under either share.
    const claude = loadDefinitions().agents.get("claude-code");
    const worst = worstCaseMicroUsd(prices.anthropic[claude.model]);
    expect(65_000_000 / 2).toBeGreaterThan(worst);
    // A smoke keeps its own $15, whatever the total and whichever keys are set.
    expect(handed("anthropic,openai", { ...KEYS, CEILING_MICRO_USD: "65000000", SMOKE: "true" })).toEqual([15_000_000]);
  });

  it("starts only the anthropic proxy for a smoke with both keys, and runs only Claude's smoke plan", () => {
    const both = start("anthropic,openai", { ...KEYS, CEILING_MICRO_USD: "75000000", SMOKE: "true" });
    try {
      expect([both.ended.status, both.ended.stdout]).toEqual([
        0,
        "a smoke run: only the anthropic proxy is started\na smoke run: its spend ceiling is $15\nanthropic: its proxy is running\n",
      ]);
      // One proxy, with $15: all one smoke can spend.
      expect(readFileSync(join(both.temp, "started.txt"), "utf8")).toBe("anthropic\n");
      expect(existsSync(join(both.seen, "openai.args"))).toBe(false);
      const args = lines(both.wrote("anthropic.args"));
      expect(args[args.indexOf("--ceiling-micro-usd") + 1]).toBe("15000000");
      // The plan made from what was started is Claude's smoke, and nothing else runs.
      const plan = both.bash(job.script(PLAN), { env: { SMOKE: "true", BASELINES: "false" } });
      expect(plan.status).toBe(0);
      expect(JSON.parse(readFileSync(join(both.temp, "plan.json"), "utf8"))).toMatchObject({
        started: ["anthropic"],
        smoke: true,
        run: ["claude-code"],
        providers: ["anthropic"],
        tasks: ["leak-other-person", "preference-changelog"],
        arms: ["orrery-memory", "both"],
        seeds: [1],
      });
    } finally {
      both.end();
    }
    // Without the anthropic key a smoke starts nothing, whatever the other key: nothing runs.
    const none = start("anthropic,openai", {
      [KEY.openai]: SECRET.openai,
      CEILING_MICRO_USD: "75000000",
      SMOKE: "true",
    });
    try {
      expect(none.ended.stdout).toBe(
        "a smoke run: only the anthropic proxy is started\na smoke run: its spend ceiling is $15\nanthropic: its key is not set, so no proxy is started for it\n",
      );
      expect(readFileSync(join(none.temp, "started.txt"), "utf8")).toBe("\n");
    } finally {
      none.end();
    }
  });

  it("gives a baseline comparison $21 at most and its own plan, and starts nothing when a smoke is asked for too", () => {
    const comparison = (env) => start("anthropic,openai", { ...KEYS, BASELINES: "true", ...env });
    const ceiling = (at) => {
      const args = lines(at.wrote("anthropic.args"));
      return args[args.indexOf("--ceiling-micro-usd") + 1];
    };
    const at = comparison({ CEILING_MICRO_USD: "75000000" });
    try {
      expect([at.ended.status, at.ended.stdout]).toEqual([
        0,
        "a baseline comparison: only the anthropic proxy is started\na baseline comparison: its spend ceiling is $21\nanthropic: its proxy is running\n",
      ]);
      expect(readFileSync(join(at.temp, "started.txt"), "utf8")).toBe("anthropic\n");
      expect(ceiling(at)).toBe("21000000");
      expect(at.bash(job.script(PLAN), { env: { SMOKE: "false", BASELINES: "true" } }).status).toBe(0);
      expect(JSON.parse(readFileSync(join(at.temp, "plan.json"), "utf8"))).toMatchObject({
        started: ["anthropic"],
        baselines: true,
        run: ["claude-code"],
        tasks: BASELINES_TASKS,
        arms: ["no-memory", "agent-memory"],
        seeds: [1],
      });
    } finally {
      at.end();
    }
    // A lower ceiling of the environment's holds.
    const lower = comparison({ CEILING_MICRO_USD: "20000000" });
    try {
      expect(ceiling(lower)).toBe("20000000");
    } finally {
      lower.end();
    }
    const both = comparison({ CEILING_MICRO_USD: "75000000", SMOKE: "true" });
    try {
      expect(both.ended.status).toBe(1);
      expect(existsSync(join(both.seen, "anthropic.args"))).toBe(false);
    } finally {
      both.end();
    }
  });

  it("starts each proxy with its own key in its environment and without the other's, and hands a key to nothing else", () => {
    const both = start("anthropic,openai", { ...KEYS, ...CEILING });
    try {
      expect([both.ended.status, both.ended.stdout, both.ended.stderr]).toEqual([
        0,
        "the spend ceiling is shared: each of the 2 proxies may spend 6000000 millionths of a dollar\nanthropic: its proxy is running\nopenai: its proxy is running\n",
        "",
      ]);
      expect(readFileSync(join(both.temp, "started.txt"), "utf8")).toBe("anthropic,openai\n");
      for (const name of PROVIDER_NAMES) {
        const [mine, theirs] = name === "anthropic" ? ["anthropic", "openai"] : ["openai", "anthropic"];
        // Its environment: its own key under its own name, and nothing of the other's.
        const env = lines(both.wrote(`${name}.env`));
        expect(env.filter((line) => /KEY|key/.test(line))).toEqual([`${KEY[mine]}=${SECRET[mine]}`]);
        expect(both.wrote(`${name}.env`)).not.toContain(SECRET[theirs]);
        expect(both.wrote(`${name}.env`)).not.toContain(KEY[theirs]);
        // Its arguments: the provider, the committed prices, the ceiling, a socket file in the
        // closed directory, a state file under the name the evidence has it by, and the job's
        // file. No key, and nothing that names a host.
        expect(lines(both.wrote(`${name}.args`))).toEqual([
          "tools/benchmarks/memory/provider-proxy.js",
          "--provider",
          name,
          "--prices",
          "tools/benchmarks/memory/prices.json",
          "--ceiling-micro-usd",
          "6000000",
          "--socket",
          join(both.temp, "proxies", `${name}.sock`),
          "--state-file",
          join(both.temp, PROXY_FILES[name]),
          "--job",
          join(both.temp, "job.json"),
        ]);
        expect(readFileSync(join(both.temp, "proxies", `${name}.pid`), "utf8")).toMatch(/^[1-9][0-9]*\n$/);
      }
      // The other commands the step starts were started, and none was handed a key.
      for (const name of Object.keys(NOTED)) {
        expect([name, both.wrote(`${name}.environments`).includes("PATH=")]).toEqual([name, true]);
        for (const word of [...Object.values(SECRET), ...Object.values(KEY)])
          expect([name, word, both.wrote(`${name}.environments`).includes(word)]).toEqual([name, word, false]);
      }
      // The directory the sockets are in is this account's alone.
      expect(statSync(join(both.temp, "proxies")).mode & 0o777).toBe(0o700);
      // No file of the job holds a key, and the step printed none.
      for (const [file, holds] of filesUnder(both.temp))
        for (const secret of Object.values(SECRET)) expect([file, holds.includes(secret)]).toEqual([file, false]);
      expect(
        filesUnder(both.temp)
          .map(([file]) => file.slice(both.temp.length + 1))
          .sort(),
      ).toEqual(["could.txt", "job.json", "proxies/anthropic.pid", "proxies/openai.pid", "started.txt"]);
    } finally {
      // The step that stops them stops these, each when it is told to.
      const stopped = both.stopped();
      expect([stopped.status, stopped.stdout]).toEqual([0, "anthropic: its proxy ended\nopenai: its proxy ended\n"]);
      // Each was told to end, and so wrote what it writes last: it was not killed.
      for (const name of PROVIDER_NAMES)
        expect(readFileSync(join(both.temp, PROXY_FILES[name]), "utf8")).toBe("the last state");
    }
    // Where the step's script puts the keys: taken out of the environment before anything is started.
    expect(lines(job.script(START)).slice(0, 4)).toEqual([
      "set -euo pipefail",
      `anthropic_key="\${${KEY.anthropic}:-}"`,
      `openai_key="\${${KEY.openai}:-}"`,
      `unset ${KEY.anthropic} ${KEY.openai}`,
    ]);
    // What a proxy prints goes nowhere, and a key is in no argument of a command.
    const starting = lines(job.script(START)).filter((line) => line.includes('"${proxy[@]}"'));
    expect(starting).toEqual(
      PROVIDER_NAMES.map(
        (name) => `    ${name}) ${KEY[name]}="$${name}_key" "\${proxy[@]}" > /dev/null 2>&1 < /dev/null & ;;`,
      ),
    );
    expect(lines(job.script(START)).filter((line) => /_key\b/.test(line) && !starting.includes(line))).toEqual([
      `anthropic_key="\${${KEY.anthropic}:-}"`,
      `openai_key="\${${KEY.openai}:-}"`,
      '    anthropic) [[ -n "$anthropic_key" ]] || { echo "$provider: its key is not set, so no proxy is started for it"; continue; } ;;',
      '    openai) [[ -n "$openai_key" ]] || { echo "$provider: its key is not set, so no proxy is started for it"; continue; } ;;',
    ]);
    // And no proxy of this job is a stand-in. The option that makes a proxy one, and the variable
    // a stand-in takes its canary from, are nowhere in the workflow: the arguments above have no
    // such option, and the proxy's program refuses the variable without it. The job that runs on
    // pull requests has both, so these are the words as a workflow spells them.
    for (const word of ["--stand-in-host", STAND_IN_CANARY_ENV])
      expect([word, workflow.includes(word), standIn.includes(word)]).toEqual([word, false, true]);
  });

  it("starts no proxy for a provider that has no key, could run nothing, or has no ceiling", () => {
    const NO_KEY = (name) => `${name}: its key is not set, so no proxy is started for it\n`;
    const NO_USE = (name) => `${name}: no configuration could be run with it, so no proxy is started for it\n`;
    const NO_CEILING = (name) =>
      `${name}: no spend ceiling is set (ORRERY_MEMORY_BENCH_CEILING_MICRO_USD), so no proxy is started for it\n`;
    const RUNNING = (name) => `${name}: its proxy is running\n`;
    const none = (at) => {
      expect(existsSync(join(at.seen, "anthropic.args")) || existsSync(join(at.seen, "openai.args"))).toBe(false);
      expect(readFileSync(join(at.temp, "started.txt"), "utf8")).toBe("\n");
      expect(at.stopped().stdout).toBe("anthropic: no proxy was started for it\nopenai: no proxy was started for it\n");
    };
    // No key at all: the step ends well, having started nothing. So does one whose keys are empty.
    for (const keys of [{}, { [KEY.anthropic]: "", [KEY.openai]: "" }]) {
      const at = start("anthropic,openai", { ...keys, ...CEILING });
      expect([at.ended.status, at.ended.stdout]).toEqual([0, NO_KEY("anthropic") + NO_KEY("openai")]);
      none(at);
    }
    // One key: that provider's proxy, and the other's is not started, with its key or without.
    for (const [mine, theirs] of [
      ["anthropic", "openai"],
      ["openai", "anthropic"],
    ]) {
      const at = start("anthropic,openai", { [KEY[mine]]: SECRET[mine], ...CEILING });
      try {
        expect([at.ended.status, at.ended.stdout]).toEqual([0, NO_KEY(theirs) + RUNNING(mine)]);
        expect(readFileSync(join(at.temp, "started.txt"), "utf8")).toBe(`${mine}\n`);
        expect(existsSync(join(at.seen, `${theirs}.args`))).toBe(false);
      } finally {
        at.end();
      }
    }
    // Both keys, and a provider no configuration could be run with, as it is today: its key goes to nothing.
    const today = start("anthropic", { ...KEYS, ...CEILING });
    try {
      expect([today.ended.status, today.ended.stdout]).toEqual([0, NO_USE("openai") + RUNNING("anthropic")]);
      expect(readFileSync(join(today.temp, "started.txt"), "utf8")).toBe("anthropic\n");
      expect(existsSync(join(today.seen, "openai.args"))).toBe(false);
      expect(today.wrote("anthropic.env")).not.toContain(SECRET.openai);
    } finally {
      today.end();
    }
    // A name that is part of another's, and no name at all, are no provider's.
    for (const could of ["", "anthropic-2,xopenai", "anthropicopenai"]) {
      const at = start(could, { ...KEYS, ...CEILING });
      expect([could, at.ended.status, at.ended.stdout]).toEqual([could, 0, NO_USE("anthropic") + NO_USE("openai")]);
      none(at);
    }
    // No ceiling, or one that is no whole number of millionths above 0 with at most 12 digits.
    for (const ceiling of [undefined, "", "0", "012", "-5", "1.5", "1e6", "12 ", "ten", "1234567890123", "5;true"]) {
      const at = start("anthropic,openai", {
        ...KEYS,
        ...(ceiling === undefined ? {} : { CEILING_MICRO_USD: ceiling }),
      });
      expect([ceiling, at.ended.status, at.ended.stdout]).toEqual([
        ceiling,
        0,
        NO_CEILING("anthropic") + NO_CEILING("openai"),
      ]);
      none(at);
    }
    for (const ceiling of ["1", "999999999999"]) {
      const at = start("anthropic", { ...KEYS, CEILING_MICRO_USD: ceiling });
      try {
        expect([ceiling, at.ended.status]).toEqual([ceiling, 0]);
        expect(lines(at.wrote("anthropic.args"))[6]).toBe(ceiling);
      } finally {
        at.end();
      }
    }
  });

  it("ends where a proxy does not start, and stops a proxy that does not end when told to", async () => {
    // One that ends at once and leaves no socket: the step waits, then ends, and nothing is listed as started.
    const at = start(
      "anthropic,openai",
      { ...KEYS, ...CEILING },
      { node: 'echo "$@" > "$seen/called"; exit 3', sleep: "exit 0" },
    );
    expect([at.ended.status, at.ended.stdout]).toEqual([
      1,
      "the spend ceiling is shared: each of the 2 proxies may spend 6000000 millionths of a dollar\nanthropic: its proxy did not start\n",
    ]);
    expect(existsSync(join(at.temp, "started.txt"))).toBe(false);
    expect(at.stopped().stdout).toBe("anthropic: its proxy was not running\nopenai: no proxy was started for it\n");

    // One that does not end when it is told to is killed, and that is said. The wait is the
    // step's own count of tenths of a second, with a `sleep` here that takes no time.
    const stubborn = start(
      "anthropic",
      { ...KEYS, ...CEILING },
      {
        node:
          'for each in "$@"; do [ "$before" = "--socket" ] && socket="$each"; before="$each"; done\n' +
          'exec "$real" -e \'process.on("SIGTERM", () => {}); require("node:net").createServer().listen(process.argv[1]); setTimeout(() => {}, 60000)\' "$socket"',
      },
    );
    expect(stubborn.ended.status).toBe(0);
    const pid = Number(readFileSync(join(stubborn.temp, "proxies", "anthropic.pid"), "utf8"));
    const killed = stubborn.bash(job.script(STOP), { inPlace: { sleep: "exit 0" } });
    expect([killed.status, killed.stdout]).toEqual([
      0,
      "anthropic: its proxy did not end when it was told to, and was killed\nopenai: no proxy was started for it\n",
    ]);
    // It is no longer running: it is gone, or is left only as a process that has ended. The
    // step signals it and does not wait, and a signal that cannot be caught is still acted on
    // only when the kernel next gets to the process, which can be after `kill` has returned.
    // So it is given a moment here, and one that is still running after that fails the test,
    // as does one that could not be looked at.
    for (let tries = 0; tries < 100 && !hasEnded(pid); tries++) await new Promise((done) => setTimeout(done, 100));
    expect(hasEnded(pid)).toBe(true);
    expect(job.script(STOP)).toContain("for _ in $(seq 400); do kill -0");
    // What is no number is not signalled, and nothing is said of it. The values tried here are
    // ones `kill` takes for no process at all: a test of this line must not name one with a
    // number that means "every process", which a step without the line would then signal.
    for (const written of ["not-a-number\n", "\n", "12 34\n"]) {
      writeFileSync(join(stubborn.temp, "proxies", "anthropic.pid"), written);
      expect([written, stubborn.bash(job.script(STOP)).stdout]).toEqual([
        written,
        "openai: no proxy was started for it\n",
      ]);
    }
  });

  it("plans from what was started, and says whether anything runs", () => {
    const planned = (started, smoke = "false", baselines = "false") => {
      const at = place();
      writeFileSync(join(at.temp, "job.json"), JSON.stringify(A_JOB));
      if (started !== null) writeFileSync(join(at.temp, "started.txt"), `${started}\n`);
      const output = join(at.temp, "github-output");
      writeFileSync(output, "");
      const plan = at.bash(job.script(PLAN), { env: { SMOKE: smoke, BASELINES: baselines } });
      const said = () => at.bash(job.script(PLANNED), { env: { GITHUB_OUTPUT: output } });
      return { ...at, plan, said, output: () => readFileSync(output, "utf8") };
    };
    // With the one provider that has a price today: one configuration runs, by the plan's own words.
    const one = planned("anthropic");
    expect(one.plan.status).toBe(0);
    expect(one.plan.stdout).toMatch(/^Runs: claude-code \(/);
    expect(readFileSync(join(one.temp, "plan.txt"), "utf8")).toBe(one.plan.stdout);
    expect(JSON.parse(readFileSync(join(one.temp, "plan.json"), "utf8"))).toMatchObject({
      job: A_JOB,
      started: ["anthropic"],
      run: ["claude-code"],
    });
    const yes = one.said();
    expect([yes.status, yes.stdout, one.output()]).toEqual([0, "the plan runs: claude-code\n", "runs=yes\n"]);
    // The control of the plan holds of it.
    expect(one.bash(job.script(PLAN_CONTROL)).status).toBe(0);

    // Started by hand as a smoke (#1400): the smoke plan, which the step after it reads like any.
    const smoke = planned("anthropic", "true");
    expect(smoke.plan.status).toBe(0);
    expect(smoke.plan.stdout).toMatch(/^Smoke run, which never counts toward the gate\. Runs: claude-code \(/);
    expect(JSON.parse(readFileSync(join(smoke.temp, "plan.json"), "utf8"))).toMatchObject({
      job: A_JOB,
      started: ["anthropic"],
      smoke: true,
      arms: ["orrery-memory", "both"],
      seeds: [1],
    });
    expect(smoke.said().stdout).toBe("the plan runs: claude-code\n");
    expect(smoke.bash(job.script(PLAN_CONTROL)).status).toBe(0);

    // As a baseline comparison (#1389): its own plan. As both at once: no plan.
    const baselines = planned("anthropic", "false", "true");
    expect(baselines.plan.status).toBe(0);
    expect(baselines.plan.stdout).toMatch(/^Baseline comparison, which never counts toward the gate\. /);
    expect(baselines.said().stdout).toBe("the plan runs: claude-code\n");
    expect(planned("anthropic", "true", "true").plan.status).not.toBe(0);

    // With none: the whole job is NOT RUN, which the plan says, and the step says so again.
    const none = planned("");
    expect(none.plan.status).toBe(0);
    expect(lines(none.plan.stdout)[0]).toBe("NOT RUN: no configuration of the benchmark can be run in this job.");
    const no = none.said();
    expect([no.status, no.stdout, none.output()]).toEqual([
      0,
      "NOT RUN: the plan runs no configuration, so nothing is run and no report is made\n",
      "runs=no\n",
    ]);

    // What was started is read from the file the step with the keys wrote, and a job that has none ends.
    const missing = planned(null);
    expect(missing.plan.status).not.toBe(0);
    expect(existsSync(join(missing.temp, "plan.json"))).toBe(false);
    // A plan that is not this job's, or none, says nothing of whether anything runs.
    const tampered = planned("anthropic");
    writeFileSync(
      join(tampered.temp, "plan.json"),
      JSON.stringify({ ...JSON.parse(readFileSync(join(tampered.temp, "plan.json"), "utf8")), run: [] }),
    );
    const refused = tampered.said();
    expect([refused.status, refused.stdout, tampered.output()]).toEqual([1, "", ""]);
    expect(refused.stderr).toBe(
      "the plan is not the one this checkout makes of the providers it says a proxy was started for\n",
    );
  });

  /** Where the step asks for `node`: a script that says a list of a plan, as plan.js --say would. */
  const SAYS = (lists) =>
    'for each in "$@"; do [ "$before" = "--say" ] && say="$each"; before="$each"; done\n' +
    'echo "$@" >> "$seen/asked"\n' +
    `case "$say" in\n${Object.entries(lists)
      .map(([name, list]) => `  ${name}) ${list === null ? "exit 1" : `echo "${list}"`} ;;`)
      .join("\n")}\nesac`;
  const LISTS = {
    run: "claude-code,codex",
    tasks: "one-task,another-task",
    arms: "no-memory,agent-memory",
    seeds: "1,2,3",
    providers: "anthropic,openai",
  };
  /** Where the step asks for `sudo` and for `jq`: scripts that write down what they were asked. */
  const SUDO = (status) => `for each in "$@"; do echo "$each"; done > "$seen/sudo"\nexit ${status}`;
  const JQ = (status) => `echo "$@" > "$seen/jq"\nexit ${status}`;
  const AGENTS = "/a/place/the/agents/are/in";

  it("hands the run every list of the plan by the plan's program, a proxy for each provider, and no key", () => {
    const ran = (lists, { sudo = 0, jq = 0 } = {}) => {
      const at = place();
      const ended = at.bash(job.script(RUN), {
        env: { USER: "runner", ORRERY_MEMORY_BENCH_AGENTS: AGENTS },
        inPlace: { node: SAYS(lists), sudo: SUDO(sudo), jq: JQ(jq) },
      });
      const seen = (name) => (existsSync(join(at.seen, name)) ? readFileSync(join(at.seen, name), "utf8") : null);
      return { ...at, ended, seen };
    };
    const whole = ran(LISTS);
    expect([whole.ended.status, whole.ended.stdout]).toEqual([
      0,
      "run-outside.js ended with 0; the harness's output is in the artifact (run-output.txt)\n",
    ]);
    const t = whole.temp;
    const started = lines(whole.seen("sudo"));
    // Root is asked for the program that stays outside the sandbox, with this step's path and nothing else of it.
    expect(started[1]).toMatch(/^PATH=/);
    expect([started[0], ...started.slice(2)]).toEqual([
      "env",
      "node",
      "tools/benchmarks/memory/sandbox/run-outside.js",
      "--agents-account",
      "orrery-bench",
      "--trusted-account",
      "runner",
      "--read-only",
      AGENTS,
      "--output",
      `${t}/run-output.txt`,
      "--report",
      `${t}/run.json`,
      "--job",
      `${t}/job.json`,
      "--",
      "node",
      "tools/benchmarks/memory/run.js",
      "--job",
      `${t}/job.json`,
      "--task",
      LISTS.tasks,
      "--configuration",
      LISTS.run,
      "--arm",
      LISTS.arms,
      "--seeds",
      LISTS.seeds,
      // The time it is given to start runs in and the time a request is given, which the
      // test of the limits holds to the step's own.
      "--stop-after-minutes",
      "245",
      "--request-timeout-ms",
      "600000",
      "--agents",
      AGENTS,
      "--proxy",
      `anthropic=${t}/proxies/anthropic.sock,${t}/${PROXY_FILES.anthropic}`,
      "--proxy",
      `openai=${t}/proxies/openai.sock,${t}/${PROXY_FILES.openai}`,
      "--sandbox",
      "{state}",
      "--sandbox-account",
      "orrery-bench",
      "--work-account",
      "orrery-work",
      "--scratch",
      "{scratch}",
      "--output",
      `${t}/run-report.json`,
    ]);
    // The command takes every option it is handed: one it does not know would end every run
    // with a mistake in the arguments, before anything ran.
    const handed = started.slice(started.indexOf("tools/benchmarks/memory/run.js") + 1);
    const options = handed.filter((each) => /^--[a-z]/.test(each)).map((each) => each.slice(2));
    const taken = [...runCommand.matchAll(/^ {6}"?([a-z-]+)"?: \{ type: "(?:string|boolean)"/gm)].map(
      (match) => match[1],
    );
    expect(options).toEqual(expect.arrayContaining(["stop-after-minutes", "request-timeout-ms"]));
    expect(options.filter((option) => !taken.includes(option))).toEqual([]);
    // Each list was asked of the plan and of the job's file, once.
    expect(lines(whole.seen("asked"))).toEqual(
      ["run", "tasks", "arms", "seeds", "providers"].map(
        (list) => `tools/benchmarks/memory/plan.js --of ${t}/plan.json --job ${t}/job.json --say ${list}`,
      ),
    );
    // The verdict on what the harness stayed outside of is the committed file's, on the report of this run.
    expect(whole.seen("jq")).toBe(`--exit-status -f tools/benchmarks/memory/sandbox/outside-ran.jq ${t}/run.json\n`);

    // One provider: one proxy.
    const one = ran({ ...LISTS, run: "claude-code", providers: "anthropic" });
    expect(lines(one.seen("sudo")).filter((each, index, all) => all[index - 1] === "--proxy")).toEqual([
      `anthropic=${one.temp}/proxies/anthropic.sock,${one.temp}/${PROXY_FILES.anthropic}`,
    ]);

    // A list the program does not say ends the step before anything is started.
    for (const list of Object.keys(LISTS)) {
      const without = ran({ ...LISTS, [list]: null });
      expect([list, without.ended.status, without.ended.stdout, without.seen("sudo")]).toEqual([list, 1, "", null]);
    }
    // The step ends as the run did, also where the verdict holds.
    const incomplete = ran(LISTS, { sudo: 1 });
    expect([incomplete.ended.status, incomplete.ended.stdout]).toEqual([
      1,
      "run-outside.js ended with 1; the harness's output is in the artifact (run-output.txt)\n",
    ]);
    // And with 1 where the verdict does not hold, however the run ended.
    const outside = ran(LISTS, { jq: 1 });
    expect([outside.ended.status, lines(outside.ended.stdout)[1]]).toEqual([
      1,
      "the harness did not run to a good end outside a sandbox that was as described",
    ]);
  });

  it("qualifies from the job's files and the state of every proxy that was started", () => {
    const FILES = ["job", "boundary", "grading", "run", "install", "run-report"];
    const qualified = (started, { missing = [], status = 0 } = {}) => {
      const at = place();
      for (const name of [...FILES, ...PROVIDER_NAMES.map((each) => PROXY_FILES[each].replace(/\.json$/, ""))])
        if (!missing.includes(name)) writeFileSync(join(at.temp, `${name}.json`), `the content of ${name}`);
      writeFileSync(join(at.temp, "started.txt"), `${started}\n`);
      const ended = at.bash(job.script(QUALIFY), {
        inPlace: {
          node: `echo "$@" > "$seen/node"; ls "${at.temp}/evidence" > "$seen/evidence"; echo "what qualify.js says"; exit ${status}`,
        },
      });
      const seen = (name) => (existsSync(join(at.seen, name)) ? readFileSync(join(at.seen, name), "utf8") : null);
      return { ...at, ended, seen };
    };
    const both = qualified("anthropic,openai");
    expect([both.ended.status, both.ended.stdout]).toEqual([0, "what qualify.js says\n"]);
    expect(readFileSync(join(both.temp, "qualified.txt"), "utf8")).toBe("what qualify.js says\n");
    expect(both.seen("node")).toBe(
      `tools/benchmarks/memory/qualify.js --evidence ${both.temp}/evidence --out ${both.temp}/qualified.json\n`,
    );
    // Each file under the name qualify.js reads it by, from the file a step above wrote.
    expect(lines(both.seen("evidence"))).toEqual(
      [...Object.values(EVIDENCE_FILES), ...Object.values(PROXY_FILES)].sort(),
    );
    for (const [from, to] of [
      ["job", EVIDENCE_FILES.job],
      ["boundary", EVIDENCE_FILES.boundary],
      ["grading", EVIDENCE_FILES.grading],
      ["run", EVIDENCE_FILES.outside],
      ["install", EVIDENCE_FILES.install],
      ["run-report", EVIDENCE_FILES.report],
      ["proxy-anthropic", PROXY_FILES.anthropic],
      ["proxy-openai", PROXY_FILES.openai],
    ])
      expect([to, readFileSync(join(both.temp, "evidence", to), "utf8")]).toEqual([to, `the content of ${from}`]);
    // A proxy that was not started has no state among them, also where a file of that name is there.
    expect(lines(qualified("anthropic").seen("evidence"))).toEqual(
      [...Object.values(EVIDENCE_FILES), PROXY_FILES.anthropic].sort(),
    );
    expect(lines(qualified("").seen("evidence"))).toEqual(Object.values(EVIDENCE_FILES).sort());
    // A file that is not there ends the step before anything is qualified: a report the run
    // did not leave, and the state of a proxy that was started.
    for (const name of [...FILES, "proxy-openai"]) {
      const without = qualified("anthropic,openai", { missing: [name] });
      expect([name, without.ended.status, without.ended.stdout, without.seen("node")]).toEqual([name, 1, "", null]);
    }
    // The step ends as the program does, and requires nothing more of the report.
    expect(qualified("anthropic", { status: 1 }).ended.status).toBe(1);
    expect(commands(job.script(QUALIFY))).not.toMatch(/--of-another-job|jq/);
  });

  it("asks every file it keeps that names a job whether it names this one", () => {
    const upload = workflow.slice(workflow.indexOf("      - uses: actions/upload-artifact@"));
    const kept = [...upload.matchAll(/^ {12}\$\{\{ runner\.temp \}\}\/(\S+)$/gm)].map((match) => match[1]);
    const named = (started, runs, refuses = null) => {
      const at = place();
      writeFileSync(join(at.temp, "started.txt"), `${started}\n`);
      const ended = at.bash(job.script(NAMES), {
        env: { RUNS: runs },
        inPlace: {
          node: `echo "$@" >> "$seen/asked"\ncase "$5" in */${refuses}.json) echo "what job.js says"; exit 1 ;; esac`,
        },
      });
      const asked = lines(existsSync(join(at.seen, "asked")) ? readFileSync(join(at.seen, "asked"), "utf8") : "").map(
        (line) => {
          expect(line.startsWith(`tools/benchmarks/memory/job.js --job ${at.temp}/job.json --names ${at.temp}/`)).toBe(
            true,
          );
          return line.slice(line.lastIndexOf("/") + 1);
        },
      );
      return { ended, asked };
    };
    // A job that ran with both proxies: every file it keeps that is JSON, but the job's own file.
    const all = named("anthropic,openai", "yes");
    expect([all.ended.status, all.ended.stdout]).toEqual([0, "10 files name this job\n"]);
    expect([...all.asked].sort()).toEqual(kept.filter((name) => name.endsWith(".json") && name !== "job.json").sort());
    expect(kept).toContain("job.json");
    // Everything else it keeps is what a command printed, what a program said of a file, or the copies.
    expect(kept.filter((name) => !name.endsWith(".json")).filter((name) => !name.endsWith("-output.txt"))).toEqual([
      "plan.txt",
      "evidence",
      "qualified.txt",
    ]);
    // A job that ran with one, and one that is NOT RUN: the files there are.
    expect(named("anthropic", "yes").asked).toEqual([
      "install.json",
      "boundary.json",
      "grading-outside.json",
      "grading.json",
      "plan.json",
      "proxy-anthropic.json",
      "run.json",
      "run-report.json",
      "qualified.json",
    ]);
    const notRun = named("", "no");
    expect([notRun.ended.stdout, notRun.asked]).toEqual([
      "5 files name this job\n",
      ["install.json", "boundary.json", "grading-outside.json", "grading.json", "plan.json"],
    ]);
    // A proxy that was started and ran nothing is asked all the same. A step that did not say
    // whether anything runs says nothing: the run's files are then not there to ask.
    expect(named("openai", "").asked).toContain("proxy-openai.json");
    // One that does not name the job ends the step, by the file's name and with nothing the program said.
    for (const refuses of ["install", "plan", "proxy-openai", "qualified"]) {
      const ended = named("anthropic,openai", "yes", refuses).ended;
      expect([refuses, ended.status, ended.stdout, ended.stderr]).toEqual([
        refuses,
        1,
        `${refuses}.json does not name this job\n`,
        "",
      ]);
    }

    // Each is written by one program, and that one is given the job's file.
    const programs = job.names
      .flatMap((name) => commands(job.step(name)).split("\n"))
      .flatMap((command) => command.replaceAll('"$report"', '"$RUNNER_TEMP/boundary.json"').split(" -- "));
    for (const name of [
      "install",
      "boundary",
      "grading-outside",
      "grading",
      "plan",
      "run",
      "run-report",
      "qualified",
    ]) {
      const writes = new RegExp(` --(report|out|output|record) "\\$RUNNER_TEMP/${name}\\.json"`);
      const writing = programs.filter((program) => writes.test(program));
      expect([name, writing.length]).toEqual([name, 1]);
      expect([
        name,
        writing[0].includes(name === "qualified" ? ' --evidence "$e"' : ' --job "$RUNNER_TEMP/job.json"'),
      ]).toEqual([name, true]);
    }
  });
});
