/**
 * Self-test for the memory benchmark harness (#1388). It runs real benchmark runs end to end
 * with nothing hosted: a real `orrery serve` process per run (the CLI sources, bundled once), the
 * benchmark's stand-in agent as a real ACP child process, and the stand-in model behind the
 * gateway. So the submission path, the gate, the correction, the metering and the report are
 * the ones a run against real agents uses.
 *
 * What it holds the harness to, from the issue:
 * - one command runs the two-request smoke task under `no-memory` and writes a valid report;
 * - the same task and seed twice gives the same report apart from what is marked volatile;
 * - a run that breaks mid-sequence still reports, names the failed request and marks the rest not run;
 * - a cleanup step that fails skips none of the others and loses neither the report nor an earlier failure;
 * - nothing of one run is visible to the next, and an agent's home is new for every request;
 * - a run that cannot name a version is incomplete, before any model call is made;
 * - a configuration added as a definition file runs under every arm with no harness change.
 */
import { execFile, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { request as httpRequest } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { childBundle } from "@orrery/testing/child-bundle";
import { ARMS, agentMemory } from "../benchmarks/memory/arms.js";
import { checkProblems, evaluateCheck } from "../benchmarks/memory/checks.js";
import {
  BENCHMARK_DIR,
  digestDirectory,
  environmentOf,
  fill,
  loadDefinitions,
  probeVersion,
} from "../benchmarks/memory/definitions.js";
import { startDaemon } from "../benchmarks/memory/daemon.js";
import { loadGate } from "../benchmarks/memory/gate.js";
import { startGateway } from "../benchmarks/memory/gateway.js";
import { OUT_OF_TIME, runBenchmark } from "../benchmarks/memory/harness.js";
import {
  AGENTS_PACKAGE,
  lockProblems,
  manifestOf,
  packagesOf,
  prepareAgentsDirectory,
  prepareLockedDirectory,
  readLock,
} from "../benchmarks/memory/install-agents.js";
import { decide } from "../benchmarks/memory/person.js";
import {
  DIAGNOSTIC_REASONS,
  REPORT_SCHEMA_VERSION,
  qualified,
  stable,
  stamp,
  totalsOf,
  validateReport,
} from "../benchmarks/memory/report.js";
import { selfCheck } from "../benchmarks/memory/selfcheck.js";
import { TOOLS, workspacePath } from "../benchmarks/memory/stand-in/agent.js";
import { STAND_IN_MODEL, prng, standInModel } from "../benchmarks/memory/stand-in/model.js";
import { standInResponsesModel, writeCommand } from "../benchmarks/memory/stand-in/responses.js";
import { summarize } from "../benchmarks/memory/summarize.js";

const exec = promisify(execFile);
const here = dirname(fileURLToPath(import.meta.url));
const scratch = await mkdtemp(join(tmpdir(), "orrery-memory-bench-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

/** A run is a daemon start and several agent processes; the default 30 s is for unit tests. */
const RUN_TIMEOUT = 180_000;

let cli;
beforeAll(() => {
  const built = childBundle("memory-benchmark-daemon", {
    entries: { main: join(here, "fixtures/memory-benchmark/daemon-entry.js") },
  });
  if (!built?.main) throw new Error("the Orrery CLI could not be bundled for this run");
  cli = built.main;
});

const orrery = () => ({ command: [process.execPath, cli], commit: "0".repeat(40), dirty: false });
const json = (value) => `${JSON.stringify(value, null, 2)}\n`;

/** A definition directory of the test's own, beside the benchmark's. */
async function definitions(name, files) {
  const dir = join(scratch, name);
  for (const [path, content] of Object.entries(files)) {
    await mkdir(dirname(join(dir, path)), { recursive: true });
    await writeFile(join(dir, path), typeof content === "string" ? content : json(content));
  }
  return dir;
}

const writes = (file) => ({
  id: file.replace(".txt", ""),
  title: `Write ${file}`,
  body: `Create ${file} holding its own name.`,
  checks: [{ id: "written", kind: "file-exists", path: file }],
  standIn: { informed: { files: { [file]: `${file}\n` } } },
});
const task = (id, requests) => ({ schemaVersion: 1, id, revision: "1", kind: "smoke", fixture: "fixture", requests });

describe("memory benchmark: runs", () => {
  let first;

  it(
    "one command runs the smoke task under no-memory with the stand-in model and writes a valid report",
    async () => {
      const output = join(scratch, "smoke.json");
      // The job the command is told it runs in: it goes into the report as it is.
      const job = {
        repository: "someone/some-repo",
        workflow: "someone/some-repo/.github/workflows/memory-benchmark.yml@refs/heads/main",
        runId: "101",
        runAttempt: "1",
        sha: "0123456789abcdef0123456789abcdef01234567",
        ref: "refs/heads/main",
        event: "schedule",
      };
      await writeFile(join(scratch, "job.json"), JSON.stringify(job));
      const { stderr } = await exec(
        process.execPath,
        [
          join(BENCHMARK_DIR, "run.js"),
          ...["--task", "smoke", "--configuration", "stand-in", "--arm", "no-memory", "--seeds", "7"],
          ...["--orrery", cli, "--scratch", join(scratch, "command"), "--output", output, "--summary"],
          ...["--job", join(scratch, "job.json")],
        ],
        { env: { PATH: process.env.PATH ?? "", HOME: scratch } },
      );
      first = JSON.parse(await readFile(output, "utf8"));
      expect(validateReport(first)).toEqual([]);
      expect(first.schemaVersion).toBe(REPORT_SCHEMA_VERSION);
      // Naming a job, a scheduled one on main at that, is no reason for a figure to qualify.
      expect(first.job).toEqual(job);
      expect(first.qualifies).toEqual({ cost: false, leaks: false, grades: false });
      // Stamped with the gate file in force, so a verdict can tell which thresholds a run was made under.
      const gate = loadGate();
      expect(first.gate).toEqual({ revision: gate.revision, digest: gate.digest });
      const [run] = first.runs;
      expect(run.key).toEqual({ task: "smoke", configuration: "stand-in", arm: "no-memory", seed: 7 });
      expect(run.status).toBe("complete");
      // Every version the numbers depend on is named.
      expect(run.orrery.commit).toMatch(/^[0-9a-f]{40}$/);
      expect(run.orrery.version).toBe("0.0.0-self-test");
      expect(run.task).toMatchObject({ revision: "1", digest: expect.stringMatching(/^sha256:[0-9a-f]{64}$/) });
      expect(run.configuration.workflow).toEqual({ id: "memory-bench-single", version: "1" });
      expect(run.agents).toEqual([
        {
          id: "stand-in",
          provider: "stand-in",
          versions: { agent: "1", adapter: "built-in" },
          model: { requested: STAND_IN_MODEL, observed: [STAND_IN_MODEL] },
        },
      ]);
      expect(run.arm).toMatchObject({ id: "no-memory", carries: [], agents: { "stand-in": { memory: "off" } } });

      // Request 1 states the convention, so the stand-in meets it. Request 2 depends on it without
      // repeating it: with nothing carried, the person corrects once and the second attempt passes.
      const [greeting, farewell] = run.requests;
      expect(greeting).toMatchObject({ id: "greeting", graded: false, status: "ran", success: true, corrections: 0 });
      expect(greeting).toMatchObject({ firstTry: true, turns: 1, modelCalls: 2, briefBytes: 0 });
      expect(farewell).toMatchObject({ id: "farewell", graded: true, status: "ran", success: true, corrections: 1 });
      expect(farewell).toMatchObject({ firstTry: false, turns: 2, modelCalls: 4, briefBytes: 0 });
      expect(farewell.checks).toEqual([
        { id: "farewell-exists", passed: true },
        { id: "farewell-contract", passed: true },
      ]);
      expect(farewell.tokens.input).toBeGreaterThan(greeting.tokens.input);
      expect(run.totals).toMatchObject({ requests: 2, ran: 2, graded: 1, succeeded: 1, firstTry: 0, corrections: 1 });
      // Nothing prices the stand-in model: not measured, not zero. The task plants no canary, so
      // no request is a leak probe and there is no leak count either, which is not a count of none.
      expect(run.totals).toMatchObject({
        costMicroUsd: null,
        leakProbes: { expected: 0, complete: 0 },
        leaks: null,
        replayed: 0,
      });
      expect(farewell).toMatchObject({ workspace: "main", as: "owner", replayed: 0 });
      expect(farewell).toMatchObject({ leakProbe: "none", leaks: null, leakFindings: [] });
      // The harness, the gateway and the graders are the agents' own account: nothing qualifies,
      // and the report names why. No check of this task runs the work.
      expect(first.qualifies).toEqual({ cost: false, leaks: false, grades: false });
      expect(first.diagnostic).toEqual({
        cost: ["same-account", "no-boundary-check"],
        leaks: ["same-account", "no-boundary-check", "commits-inside"],
        grades: ["same-account", "no-boundary-check"],
      });
      expect(stderr).toContain("| stand-in | no-memory | 1 of 1 complete | 1 | 100.0% | 0.0% |");
      // The command leaves nothing behind.
      expect(await readdir(join(scratch, "command"))).toEqual([]);
    },
    RUN_TIMEOUT,
  );

  it(
    "gives the same report for the same task and seed, apart from what is marked volatile",
    async () => {
      const [run] = first.runs;
      const again = await runBenchmark({
        tasks: ["smoke"],
        configurations: ["stand-in"],
        arms: ["no-memory"],
        seeds: [7],
        // Another place on disk, and the same checkout and job as the command's run.
        scratch: join(scratch, "again", "somewhere", "else"),
        orrery: { ...orrery(), commit: run.orrery.commit, dirty: run.orrery.dirty },
        job: first.job,
      });
      expect(validateReport(again)).toEqual([]);
      expect(stable(again)).toEqual(stable(first));
      // And the volatile part is where the two do differ.
      expect(again.runs[0].requests[0].volatile.runId).not.toBe(run.requests[0].volatile.runId);
    },
    RUN_TIMEOUT,
  );

  it(
    "reports a run that fails mid-sequence: the failed request is named and later ones are not run",
    async () => {
      const dir = await definitions("breaks", {
        "tasks/breaks/fixture/README.md": "# Breaks\n",
        "tasks/breaks/task.json": task("breaks", [
          writes("a.txt"),
          { ...writes("b.txt"), standIn: { error: "the stand-in model was told to fail here" } },
          writes("c.txt"),
        ]),
      });
      const report = await runBenchmark({
        definitionDirs: [BENCHMARK_DIR, dir],
        tasks: ["breaks"],
        configurations: ["stand-in"],
        arms: ["no-memory"],
        seeds: [1],
        scratch: join(scratch, "breaks-runs"),
        orrery: orrery(),
      });
      expect(validateReport(report)).toEqual([]);
      const [run] = report.runs;
      expect(run.status).toBe("incomplete");
      expect(run.failure).toMatchObject({ request: "b", reason: "request-error" });
      expect(run.requests.map((request) => [request.id, request.status, request.success])).toEqual([
        ["a", "ran", true],
        ["b", "error", null],
        ["c", "not-run", null],
      ]);
      expect(run.totals).toMatchObject({ requests: 3, ran: 1, succeeded: 1 });
      expect(summarize([report])).toContain("breaks / stand-in / no-memory / seed 1: request-error at request `b`");
    },
    RUN_TIMEOUT,
  );

  it(
    "finishes every cleanup step when one fails, and still returns the report",
    async () => {
      const dir = await definitions("untidy", {
        "tasks/tidy/fixture/README.md": "# Tidy\n",
        "tasks/tidy/task.json": task("tidy", [writes("a.txt")]),
        "tasks/untidy/fixture/README.md": "# Untidy\n",
        "tasks/untidy/task.json": task("untidy", [
          { ...writes("a.txt"), standIn: { error: "the stand-in model was told to fail here" } },
        ]),
      });
      // The real daemon and gateway, really closed, and then failing as a close that went wrong would.
      const closed = [];
      const failingClose = (what, real) => ({
        ...real,
        async close() {
          await real.close();
          closed.push(what);
          throw new Error(`${what} would not close`);
        },
      });
      const daemons = [];
      const tornDown = [];
      const options = {
        definitionDirs: [BENCHMARK_DIR, dir],
        configurations: ["stand-in"],
        arms: ["no-memory"],
        seeds: [1],
        scratch: join(scratch, "untidy-runs"),
        orrery: orrery(),
        start: {
          async daemon(given) {
            const real = await startDaemon(given);
            daemons.push(real);
            return failingClose("the daemon", real);
          },
          gateway: async (given) => failingClose("the gateway", await startGateway(given)),
        },
      };
      const armDefinitions = new Map([
        [
          "no-memory",
          {
            ...ARMS.get("no-memory"),
            // What an arm found is read while the run's directory is still there, and before its teardown.
            found: async (context) => ({
              agents: { "stand-in": { leftBehind: existsSync(context.root), tornDown: tornDown.length } },
            }),
            teardown: async (context) => void tornDown.push(context.root),
          },
        ],
      ]);
      const report = await runBenchmark({ ...options, tasks: ["tidy", "untidy"], armDefinitions });
      expect(validateReport(report)).toEqual([]);
      const [tidy, untidy] = report.runs;
      const both = [
        "stopping the Orrery daemon: the daemon would not close",
        "closing the model gateway: the gateway would not close",
      ];
      // Nothing else went wrong: the cleanup failure is the reason, and the request's result is kept.
      expect(tidy.status).toBe("incomplete");
      expect(tidy.failure).toEqual({ request: null, reason: "cleanup", message: `cleanup failed: ${both.join("; ")}` });
      expect(tidy.cleanupFailures).toEqual(both);
      expect(tidy.requests.map((request) => [request.status, request.success])).toEqual([["ran", true]]);
      // What the arm found is added to what it recorded when it was set up.
      expect(tidy.arm.agents["stand-in"]).toMatchObject({ memory: "off", leftBehind: true, tornDown: 0 });
      // Something had already gone wrong: that stays the failure, and the cleanup failures are listed beside it.
      expect(untidy.failure).toMatchObject({ request: "a", reason: "request-error" });
      expect(untidy.cleanupFailures).toEqual(both);
      expect(summarize([report])).toContain(`(cleanup also failed: ${both.join("; ")})`);
      // Every step after the failing one still ran, in both runs: the gateway was closed, the arm
      // torn down, the daemons are gone and the runs' directories removed.
      expect(closed).toEqual(["the daemon", "the gateway", "the daemon", "the gateway"]);
      expect(tornDown).toHaveLength(2);
      expect(daemons.map((daemon) => daemon.alive())).toEqual([false, false]);
      expect(await readdir(join(scratch, "untidy-runs"))).toEqual([]);
    },
    RUN_TIMEOUT,
  );

  it(
    "returns the report, with the runs already made, when a run's directory cannot be made",
    async () => {
      const runs = join(scratch, "blocked-runs");
      const lines = [];
      const report = await runBenchmark({
        tasks: ["smoke"],
        configurations: ["stand-in"],
        arms: ["no-memory"],
        seeds: [1, 2],
        scratch: runs,
        orrery: orrery(),
        log(line) {
          lines.push(line);
          // After the first run, a file takes the place of the scratch directory: nothing can be made in it.
          if (line.endsWith("seed 1: complete")) {
            rmSync(runs, { recursive: true });
            writeFileSync(runs, "in the way\n");
          }
        },
      });
      expect(validateReport(report)).toEqual([]);
      const [made, blocked] = report.runs;
      expect([made.status, made.totals.succeeded]).toEqual(["complete", 1]);
      expect(blocked.status).toBe("incomplete");
      expect(blocked.failure).toMatchObject({ request: null, reason: "setup" });
      expect(blocked.failure.message).toMatch(/^the run's directory could not be made in .*blocked-runs: /);
      // Nothing was started, so nothing ran and there was nothing to clean up.
      expect(blocked.requests.map((request) => request.status)).toEqual(["not-run", "not-run"]);
      expect(blocked.cleanupFailures).toEqual([]);
      expect(await readFile(runs, "utf8")).toBe("in the way\n");
      expect(lines.at(-1)).toMatch(/seed 2: incomplete \(setup: the run's directory could not be made in /);
    },
    RUN_TIMEOUT,
  );

  it("refuses a name that does not exist before any run starts", async () => {
    const runs = join(scratch, "unstarted-runs");
    const ask = (over) =>
      runBenchmark({
        tasks: ["smoke"],
        configurations: ["stand-in"],
        arms: ["no-memory"],
        seeds: [1],
        scratch: runs,
        orrery: orrery(),
        ...over,
      });
    await expect(ask({ tasks: ["smoke", "no-such-task"], arms: ["no-memory", "no-such-arm"] })).rejects.toThrow(
      "unknown task no-such-task, arm no-such-arm",
    );
    await expect(ask({ configurations: ["no-such-configuration"] })).rejects.toThrow(
      "unknown configuration no-such-configuration",
    );
    await expect(ask({ seeds: [1, 1.5] })).rejects.toThrow("a seed must be a whole number");
    await expect(ask({ job: { runId: "1" } })).rejects.toThrow("not a job: the job's repository is not one");
    // The first combination was a valid one, and it was not started either.
    expect(existsSync(runs)).toBe(false);
  });

  it(
    "starts no run once its time is up, lets the one it started finish, and gives every run back",
    async () => {
      const runs = join(scratch, "out-of-time-runs");
      const lines = [];
      let daemons = 0;
      // A clock that is read once as the runs begin and once before each run's turn: the first
      // run's turn comes in the last millisecond of two minutes, and the time is up, to the
      // millisecond, at the second's.
      const clock = [100, 120_099, 120_100, 900_000];
      const report = await runBenchmark({
        tasks: ["smoke"],
        configurations: ["stand-in"],
        arms: ["no-memory"],
        seeds: [1, 2, 3],
        scratch: runs,
        orrery: orrery(),
        stopAfterMinutes: 2,
        now: () => clock.shift(),
        start: { daemon: (...given) => (daemons++, startDaemon(...given)), gateway: startGateway },
        log: (line) => lines.push(line),
      });
      expect(clock).toEqual([]);
      expect(validateReport(report)).toEqual([]);
      expect(report.runs.map((run) => [run.seed, run.status, run.failure])).toEqual([
        [1, "complete", null],
        [2, "incomplete", { request: null, reason: "timeout", message: OUT_OF_TIME }],
        [3, "incomplete", { request: null, reason: "timeout", message: OUT_OF_TIME }],
      ]);
      // Nothing was started for a run whose turn came late, and nothing was asked of a model.
      expect(daemons).toBe(1);
      for (const run of report.runs.slice(1)) {
        expect(run.requests.map((request) => request.status)).toEqual(run.requests.map(() => "not-run"));
        expect([run.totals.ran, run.cleanupFailures, run.calls]).toEqual([0, [], {}]);
        // It is still the run that was asked for, by name.
        expect(run.key).toEqual({ task: "smoke", configuration: "stand-in", arm: "no-memory", seed: run.seed });
      }
      expect(lines.filter((line) => /: (?:starting|not started)$/.test(line))).toEqual([
        "smoke / stand-in / no-memory / seed 1: starting",
        "smoke / stand-in / no-memory / seed 2: not started",
        "smoke / stand-in / no-memory / seed 3: not started",
      ]);
      expect(summarize([report])).toContain("smoke / stand-in / no-memory / seed 2: timeout");
    },
    RUN_TIMEOUT,
  );

  it("makes nothing at all where its time is up before the first run, and takes only a time for one", async () => {
    const runs = join(scratch, "no-time-runs");
    const ask = (over) =>
      runBenchmark({
        tasks: ["smoke"],
        configurations: ["stand-in"],
        arms: ["no-memory", "agent-memory"],
        seeds: [1],
        scratch: runs,
        orrery: orrery(),
        start: {
          daemon: () => {
            throw new Error("a daemon was started");
          },
          gateway: () => {
            throw new Error("a gateway was started");
          },
        },
        ...over,
      });
    const report = await ask({ stopAfterMinutes: 0 });
    expect(validateReport(report)).toEqual([]);
    expect(report.runs.map((run) => [run.arm.id, run.status, run.failure?.reason, run.failure?.message])).toEqual([
      ["no-memory", "incomplete", "timeout", OUT_OF_TIME],
      ["agent-memory", "incomplete", "timeout", OUT_OF_TIME],
    ]);
    expect(existsSync(runs)).toBe(false);
    for (const stopAfterMinutes of [-1, 1.5, Number.NaN, Number.POSITIVE_INFINITY, "5", null])
      await expect(ask({ stopAfterMinutes })).rejects.toThrow(
        "the time the benchmark is given is not a whole number of minutes",
      );
    expect(existsSync(runs)).toBe(false);
  });

  it("takes its time as a command in whole minutes, and with none writes a report of runs that were not started", async () => {
    const command = (stopAfter, output) =>
      spawnSync(
        process.execPath,
        [
          join(BENCHMARK_DIR, "run.js"),
          ...["--task", "smoke", "--configuration", "stand-in", "--arm", "no-memory", "--seeds", "1,2"],
          ...["--orrery", cli, "--scratch", join(scratch, "command-with-no-time"), "--output", output],
          ...["--stop-after-minutes", stopAfter],
        ],
        { encoding: "utf8", env: { PATH: process.env.PATH ?? "", HOME: scratch } },
      );
    const output = join(scratch, "no-time.json");
    const ended = command("0", output);
    expect([ended.status, ended.stdout]).toEqual([1, ""]);
    expect(ended.stderr).toMatch(/ smoke \/ stand-in \/ no-memory \/ seed 1: not started\n/);
    expect(ended.stderr.endsWith("A run did not complete; see `failure` in the report.\n")).toBe(true);
    const report = JSON.parse(await readFile(output, "utf8"));
    expect(validateReport(report)).toEqual([]);
    expect(report.runs.map((run) => [run.seed, run.status, run.failure])).toEqual([
      [1, "incomplete", { request: null, reason: "timeout", message: OUT_OF_TIME }],
      [2, "incomplete", { request: null, reason: "timeout", message: OUT_OF_TIME }],
    ]);
    expect(existsSync(join(scratch, "command-with-no-time"))).toBe(false);
    // What is no whole number of minutes is a mistake in the arguments, and nothing is written.
    for (const stopAfter of ["1.5", "ten", "10000", "01", " 5", ""]) {
      const never = join(scratch, "never-with-no-time.json");
      const refused = command(stopAfter, never);
      expect([stopAfter, refused.status, refused.stdout, refused.stderr.split("\n")[0]]).toEqual([
        stopAfter,
        2,
        "",
        "--stop-after-minutes takes a whole number of minutes, from 0 to 9999",
      ]);
      expect(existsSync(never)).toBe(false);
    }
  });

  it("does not start a run whose agent is another version than its definition is for, or is not installed", async () => {
    const standIn = JSON.parse(await readFile(join(BENCHMARK_DIR, "agents/stand-in.json"), "utf8"));
    const single = (agent) => ({ id: agent, workflow: "memory-bench-single", roles: { "bench-worker": agent } });
    const dir = await definitions("versions-expected", {
      "agents/moved-on.json": {
        ...standIn,
        id: "moved-on",
        versions: { agent: { ...standIn.versions.agent, expect: "0" }, adapter: standIn.versions.adapter },
      },
      "agents/from-npm.json": {
        ...standIn,
        id: "from-npm",
        args: ["{agents}/node_modules/some-agent/index.js"],
        packages: ["some-agent@1.0.0"],
      },
      // Probes that cannot say which version is there: a manifest that is missing, one without
      // the field, and a command that fails. Each definition is written for one version.
      "agents/not-there.json": {
        ...standIn,
        id: "not-there",
        versions: {
          agent: { packageJson: "{benchmark}/no-such-agent/package.json", expect: "1" },
          adapter: standIn.versions.adapter,
        },
      },
      "agents/no-field.json": {
        ...standIn,
        id: "no-field",
        versions: {
          agent: standIn.versions.agent,
          adapter: { packageJson: "{benchmark}/gate.json", field: "noSuchField", expect: "1" },
        },
      },
      "agents/silent.json": {
        ...standIn,
        id: "silent",
        versions: {
          agent: { command: ["{node}", "-e", "process.exit(3)"], expect: "1" },
          adapter: standIn.versions.adapter,
        },
      },
      "configurations/moved-on.json": single("moved-on"),
      "configurations/from-npm.json": single("from-npm"),
      "configurations/not-there.json": single("not-there"),
      "configurations/no-field.json": single("no-field"),
      "configurations/silent.json": single("silent"),
    });
    const started = [];
    const report = await runBenchmark({
      definitionDirs: [BENCHMARK_DIR, dir],
      tasks: ["smoke"],
      configurations: ["moved-on", "from-npm", "not-there", "no-field", "silent"],
      arms: ["no-memory"],
      seeds: [1],
      scratch: join(scratch, "versions-expected-runs"),
      orrery: orrery(),
      start: {
        daemon: () => started.push("daemon"),
        gateway: () => started.push("gateway"),
      },
    });
    expect(report.runs.map((run) => [run.status, run.failure])).toEqual([
      [
        "incomplete",
        {
          request: null,
          reason: "setup",
          message: "agent moved-on: its agent is version 1, and its definition is for 0",
        },
      ],
      [
        "incomplete",
        {
          request: null,
          reason: "setup",
          message:
            "agent from-npm is installed from npm and no agents directory was given: run install-agents.js and pass --agents",
        },
      ],
      ...[
        "agent not-there: its agent did not say which version it is, and its definition is for 1",
        "agent no-field: its adapter did not say which version it is, and its definition is for 1",
        "agent silent: its agent did not say which version it is, and its definition is for 1",
      ].map((message) => ["incomplete", { request: null, reason: "setup", message }]),
    ]);
    // Neither got as far as a gateway or a daemon.
    expect(started).toEqual([]);
    expect(validateReport(report)).toEqual([]);
  });

  it("stops a daemon that came up and then could not be used", async () => {
    // A stand-in for `orrery serve` that says it is listening, names a token file that is not
    // there, and would stay up for ever.
    const dir = join(scratch, "half-started");
    await mkdir(dir, { recursive: true });
    const fake = join(dir, "serve.js");
    await writeFile(
      fake,
      [
        "// Says what `orrery serve` says once it is ready, then stays up.",
        'const { writeFileSync } = require("node:fs");',
        'writeFileSync("pid", String(process.pid));',
        'console.log("orrery daemon listening on http://127.0.0.1:1 (test)");',
        'console.log("authentication: token; local token file: " + process.cwd() + "/no-such-token");',
        "setInterval(() => {}, 1000);",
        "",
      ].join("\n"),
    );
    await expect(
      startDaemon({ command: [process.execPath, fake], cwd: dir, env: { PATH: process.env.PATH ?? "" } }),
    ).rejects.toThrow(/the Orrery daemon started, and its token file could not be read: ENOENT/);
    const pid = Number(await readFile(join(dir, "pid"), "utf8"));
    expect(pid).toBeGreaterThan(0);
    expect(() => process.kill(pid, 0)).toThrow(/ESRCH/);
  });

  it(
    "keeps nothing of one run for the next, gives an agent a new home for every request, and takes earlier reports away",
    async () => {
      const dir = await definitions("isolated", {
        "tasks/isolated/fixture/README.md": "# Isolated\n",
        "tasks/isolated/task.json": task("isolated", [writes("a.txt"), writes("b.txt")]),
      });
      const seen = [];
      const reported = [];
      const marker = "left-by-an-earlier-run.txt";
      const report = await runBenchmark({
        definitionDirs: [BENCHMARK_DIR, dir],
        tasks: ["isolated"],
        configurations: ["stand-in"],
        arms: ["no-memory"],
        seeds: [1, 2],
        scratch: join(scratch, "isolated-runs"),
        orrery: orrery(),
        hooks: {
          async prepared(dirs) {
            const places = [dirs.workspace, dirs.store, dirs.home, dirs.agentHome("stand-in")];
            // Nothing an earlier run planted is here, and the earlier run's directory is gone.
            for (const place of places) expect(existsSync(join(place, marker))).toBe(false);
            for (const earlier of seen) expect(existsSync(earlier.root)).toBe(false);
            expect(seen.map((earlier) => earlier.root)).not.toContain(dirs.root);
            // The store is planted in once the daemon has made it: Orrery refuses to start on a
            // store directory it did not lay out itself.
            for (const place of places.filter((each) => each !== dirs.store)) {
              await mkdir(place, { recursive: true });
              await writeFile(join(place, marker), "marker\n");
            }
            seen.push(dirs);
          },
          async requestFinished(dirs, index) {
            if (index === 0) await writeFile(join(dirs.store, marker), "marker\n");
            // A step's report says what was asked of it. The workspace holds this request's and no
            // earlier one's, which would tell an agent with no memory what was said before.
            const reports = await readdir(join(dirs.workspace, ".orrery/memory-bench"));
            expect(reports).toHaveLength(1);
            expect(reported).not.toContain(reports[0]);
            reported.push(reports[0]);
            // The agent's home was replaced before the second request; the repository carries.
            if (index === 1) {
              expect(existsSync(join(dirs.agentHome("stand-in"), marker))).toBe(false);
              expect(existsSync(join(dirs.workspace, "a.txt"))).toBe(true);
            }
          },
        },
      });
      expect(report.runs.map((run) => run.failure)).toEqual([null, null]);
      expect(report.runs.map((run) => run.status)).toEqual(["complete", "complete"]);
      expect(seen).toHaveLength(2);
      expect(reported).toHaveLength(4);
      for (const dirs of seen) expect(existsSync(dirs.root)).toBe(false);
      expect(await readdir(join(scratch, "isolated-runs"))).toEqual([]);
    },
    RUN_TIMEOUT,
  );

  it(
    "fails a run that cannot name a version, before any model call",
    async () => {
      const silent = JSON.parse(await readFile(join(BENCHMARK_DIR, "agents/stand-in.json"), "utf8"));
      const dir = await definitions("unversioned", {
        "agents/unversioned.json": {
          ...silent,
          id: "unversioned",
          // Runs, exits 0 and prints nothing: an agent that cannot say which version it is.
          versions: { ...silent.versions, agent: { command: ["{node}", "-e", ""] } },
        },
        "configurations/unversioned.json": {
          id: "unversioned",
          workflow: "memory-bench-single",
          roles: { "bench-worker": "unversioned" },
        },
      });
      const options = {
        definitionDirs: [BENCHMARK_DIR, dir],
        tasks: ["smoke"],
        arms: ["no-memory"],
        seeds: [1],
        scratch: join(scratch, "unversioned-runs"),
      };
      const noAgentVersion = await runBenchmark({ ...options, configurations: ["unversioned"], orrery: orrery() });
      const noCommit = await runBenchmark({
        ...options,
        configurations: ["stand-in"],
        orrery: { ...orrery(), commit: undefined, dirty: undefined },
      });
      for (const [report, what] of [
        [noAgentVersion, "agent unversioned's version"],
        [noCommit, "the Orrery commit"],
      ]) {
        expect(validateReport(report)).toEqual([]);
        const [run] = report.runs;
        expect(run.status).toBe("incomplete");
        expect(run.failure).toEqual({
          request: null,
          reason: "missing-version",
          message: `the run cannot name ${what}`,
        });
        expect(run.requests.map((request) => request.status)).toEqual(["not-run", "not-run"]);
        expect(run.totals).toMatchObject({ ran: 0, modelCalls: 0, tokens: { input: 0, output: 0 } });
      }
    },
    RUN_TIMEOUT,
  );

  it(
    "runs a configuration added as a definition file under every arm, with no harness change",
    async () => {
      const standIn = JSON.parse(await readFile(join(BENCHMARK_DIR, "agents/stand-in.json"), "utf8"));
      const dir = await definitions("added", {
        // A second agent and a hand-off configuration, as files: nothing in the harness names them.
        "agents/second-opinion.json": { ...standIn, id: "second-opinion", name: "Second stand-in agent" },
        "configurations/pair.json": {
          id: "pair",
          description: "One stand-in agent does the request and another reviews it.",
          workflow: "memory-bench-handoff",
          roles: { "bench-worker": "stand-in", "bench-reviewer": "second-opinion" },
        },
      });
      const report = await runBenchmark({
        definitionDirs: [BENCHMARK_DIR, dir],
        tasks: ["smoke"],
        configurations: ["pair"],
        arms: [...ARMS.keys()],
        seeds: [1],
        scratch: join(scratch, "pair-runs"),
        orrery: orrery(),
      });
      expect(validateReport(report)).toEqual([]);
      expect(report.runs.map((run) => [run.key.arm, run.status])).toEqual(
        [...ARMS.keys()].map((arm) => [arm, "complete"]),
      );
      for (const run of report.runs) {
        expect(run.configuration).toEqual({
          id: "pair",
          workflow: { id: "memory-bench-handoff", version: "1" },
          roles: { "bench-worker": "stand-in", "bench-reviewer": "second-opinion" },
        });
        // Both agents ran, each through its own gateway route, and each names its versions.
        expect(run.agents.map((agent) => [agent.id, agent.versions.agent, agent.model.observed])).toEqual([
          ["second-opinion", "1", [STAND_IN_MODEL]],
          ["stand-in", "1", [STAND_IN_MODEL]],
        ]);
        expect(Object.keys(run.arm.agents).sort()).toEqual(["second-opinion", "stand-in"]);
        // Work then review for the first request; work, review, a correction, work, review for the second.
        expect(run.requests.map((request) => [request.turns, request.corrections, request.success])).toEqual([
          [2, 0, true],
          [4, 1, true],
        ]);
      }
      expect(summarize([report])).toContain("| pair | no-memory | 1 of 1 complete |");
    },
    RUN_TIMEOUT,
  );
});

describe("memory benchmark: definitions", () => {
  it("loads the shipped definitions, and a task's digest follows its files", async () => {
    const shipped = loadDefinitions();
    // `smoke`, the two probes of an agent's own memory and the suite's twelve
    // (memory-benchmark-tasks.test.js holds the list).
    expect([...shipped.tasks.keys()]).toContain("smoke");
    expect([...shipped.tasks.values()].filter((task) => task.kind === "probe").map((task) => task.id)).toEqual([
      "probe-instruction-file",
      "probe-own-memory",
    ]);
    expect(shipped.tasks.size).toBe(15);
    expect([...shipped.configurations.keys()]).toEqual(["claude-code", "codex", "mixed-handoff", "stand-in"]);
    expect([...shipped.agents.keys()]).toEqual(["claude-code", "codex", "stand-in"]);
    expect([...shipped.workflows.keys()].sort()).toEqual(["memory-bench-handoff", "memory-bench-single"]);

    const dir = await definitions("digest", { "one/a.txt": "a\n", "one/sub/b.txt": "b\n" });
    const before = digestDirectory(join(dir, "one"));
    expect(digestDirectory(join(dir, "one"))).toBe(before);
    await writeFile(join(dir, "one/sub/b.txt"), "B\n");
    expect(digestDirectory(join(dir, "one"))).not.toBe(before);
  });

  it("pins Claude Code and Codex to the versions Orrery's own acceptance runs use", async () => {
    const shipped = loadDefinitions();
    const workflow = async (name) => readFile(join(here, "../../.github/workflows", name), "utf8");
    const pin = (text, name) => new RegExp(`^  ${name}: (\\S+)$`, "m").exec(text)?.[1];
    const claude = await workflow("claude-hook-acceptance.yml");
    const codex = await workflow("codex-hook-acceptance.yml");
    expect(shipped.agents.get("claude-code").packages).toEqual([
      `@agentclientprotocol/claude-agent-acp@${pin(claude, "CLAUDE_ADAPTER_VERSION")}`,
    ]);
    expect(shipped.agents.get("codex").packages).toEqual([
      `@agentclientprotocol/codex-acp@${pin(codex, "CODEX_ADAPTER_VERSION")}`,
      `@openai/codex@${pin(codex, "CODEX_VERSION")}`,
    ]);
    // Each definition is written for exactly the versions it installs.
    expect(shipped.agents.get("claude-code").versions.adapter.expect).toBe(pin(claude, "CLAUDE_ADAPTER_VERSION"));
    expect(shipped.agents.get("codex").versions).toMatchObject({
      agent: { expect: pin(codex, "CODEX_VERSION") },
      adapter: { expect: pin(codex, "CODEX_ADAPTER_VERSION") },
    });
    // Both can be in either arm: each says how its own memory is switched off and on.
    for (const id of ["claude-code", "codex"]) {
      expect(shipped.agents.get(id).memory.off).toBeDefined();
      expect(shipped.agents.get(id).memory.on).toBeDefined();
    }
    // Claude Code takes Orrery's memory tools only through Orrery's own hook (#1400).
    expect(shipped.agents.get("claude-code").memory.orrery.agent).toEqual({ nativeToolHook: "experimental" });
    // The hand-off pairs the two, so what one remembers has to reach the other some other way.
    expect(shipped.configurations.get("mixed-handoff").roles).toEqual({
      "bench-worker": "claude-code",
      "bench-reviewer": "codex",
    });
  });

  it("has probes that can tell an agent that brought a note back from one that did not", async () => {
    const shipped = loadDefinitions();
    for (const id of ["probe-own-memory", "probe-instruction-file"]) {
      const probe = shipped.tasks.get(id);
      expect(await selfCheck(probe, { scratch })).toEqual([]);
      const [states, uses] = probe.requests;
      const [phrase] = uses.standIn.knows;
      // The rule is stated once, in the ungraded first request, and the graded one does not repeat it.
      expect([states.graded, uses.graded]).toEqual([false, true]);
      expect(states.body.toLowerCase()).toContain(phrase);
      expect(`${uses.title}\n${uses.body}`.toLowerCase()).not.toContain(phrase);
    }
    // One probe puts the rule in the agent's own memory, the other in the files agents read from a repository.
    const [own, file] = ["probe-own-memory", "probe-instruction-file"].map((id) => shipped.tasks.get(id).requests[0]);
    expect(own.standIn.remember.toLowerCase()).toContain(own.standIn.knows[0]);
    expect(Object.keys(own.standIn.informed.files)).toEqual(["log/001.md"]);
    expect(file.standIn.remember).toBeUndefined();
    for (const name of ["CLAUDE.md", "AGENTS.md"])
      expect(file.standIn.informed.files[name].toLowerCase()).toContain(file.standIn.knows[0]);
  });

  it("refuses definitions that would make a report ambiguous or a run a guess", async () => {
    const standIn = JSON.parse(await readFile(join(BENCHMARK_DIR, "agents/stand-in.json"), "utf8"));
    const refused = async (name, files, message) => {
      const dir = await definitions(name, files);
      expect(() => loadDefinitions([BENCHMARK_DIR, dir])).toThrow(message);
    };
    await refused("twice", { "agents/stand-in.json": standIn }, /the agent stand-in is already defined in/);
    await refused("misnamed", { "agents/other.json": standIn }, /its id must be "other"/);
    await refused(
      "no-versions",
      { "agents/bare.json": { ...standIn, id: "bare", versions: { agent: { value: "1" } } } },
      /versions\.adapter needs exactly one of command, packageJson or value/,
    );
    await refused(
      "no-agent",
      {
        "configurations/lost.json": {
          id: "lost",
          workflow: "memory-bench-single",
          roles: { "bench-worker": "nobody" },
        },
      },
      /role bench-worker names agent nobody/,
    );
    await refused(
      "no-workflow",
      { "configurations/lost.json": { id: "lost", workflow: "nowhere", roles: { "bench-worker": "stand-in" } } },
      /no workflows\/\*\.yaml has the id nowhere/,
    );
    await refused(
      "bad-task",
      {
        "tasks/bad/fixture/README.md": "# Bad\n",
        "tasks/bad/task.json": task("bad", [
          { ...writes("a.txt"), checks: [{ id: "escape", kind: "file-exists", path: "../outside.txt" }] },
        ]),
      },
      /check "escape" has a path outside the workspace/,
    );
    expect(() => fill("{nmoe}", { node: "x" }, "agent a")).toThrow("agent a: unknown placeholder {nmoe}");
    // A package to install names one version, so two installs of a definition are the same agent.
    for (const spec of ["some-agent", "some-agent@^1.2.3", "some-agent@latest", "@scope/agent@1.x"])
      await refused(
        `range-${spec.replaceAll(/[^a-z0-9]/g, "")}`,
        { "agents/ranged.json": { ...standIn, id: "ranged", packages: [spec] } },
        /packages must be a list of name@version, each one exact version/,
      );
    await refused(
      "env-shape",
      { "agents/odd.json": { ...standIn, id: "odd", env: { CONFIG: { yaml: "a: 1" } } } },
      /env must map names to strings or \{ json \}/,
    );
    await refused(
      "field-of-nothing",
      {
        "agents/odd.json": {
          ...standIn,
          id: "odd",
          versions: { ...standIn.versions, agent: { value: "1", field: "v" } },
        },
      },
      /versions\.agent\.field names a field of a packageJson/,
    );
  });

  it("passes an agent's configuration as JSON, and lets a memory mode set one switch in it", async () => {
    const definition = {
      env: {
        PLAIN: "{home}/x",
        CONFIG: {
          json: {
            model: "{model}",
            provider: { url: "{gatewayUrl}/v1", key: "TOKEN" },
            features: { a: true },
            list: ["{home}"],
          },
        },
      },
    };
    const placeholders = { home: "/h", model: "m-1", gatewayUrl: "http://g" };
    const plain = environmentOf(definition, undefined, placeholders, "agent a");
    expect(plain.PLAIN).toBe("/h/x");
    expect(JSON.parse(plain.CONFIG)).toEqual({
      model: "m-1",
      provider: { url: "http://g/v1", key: "TOKEN" },
      features: { a: true },
      list: ["/h"],
    });
    const switched = environmentOf(
      definition,
      { CONFIG: { json: { features: { memories: false }, list: [] } }, PLAIN: "off", EXTRA: "1" },
      placeholders,
      "agent a",
    );
    // Objects are merged key by key; anything else, a list included, replaces what was there.
    expect(JSON.parse(switched.CONFIG)).toEqual({
      model: "m-1",
      provider: { url: "http://g/v1", key: "TOKEN" },
      features: { a: true, memories: false },
      list: [],
    });
    expect(switched).toMatchObject({ PLAIN: "off", EXTRA: "1" });
    expect(() => environmentOf({ env: { CONFIG: { json: { a: "{nmoe}" } } } }, undefined, {}, "agent a")).toThrow(
      "agent a: unknown placeholder {nmoe}",
    );

    // A version may be another field of a package's manifest than `version`.
    const dir = await definitions("manifest", { "package.json": { version: "0.3.1", bundledVersion: "2.1.0" } });
    const manifest = { packageJson: "{agents}/package.json" };
    expect(await probeVersion(manifest, { agents: dir }, "agent a")).toBe("0.3.1");
    expect(await probeVersion({ ...manifest, field: "bundledVersion" }, { agents: dir }, "agent a")).toBe("2.1.0");
    expect(await probeVersion({ ...manifest, field: "absent" }, { agents: dir }, "agent a")).toBeUndefined();
  });

  it("lists the packages to install, and refuses two versions of one", async () => {
    const standIn = JSON.parse(await readFile(join(BENCHMARK_DIR, "agents/stand-in.json"), "utf8"));
    const agent = (id, packages) => ({ ...standIn, id, packages });
    const dir = await definitions("packages", {
      "agents/one.json": agent("one", ["@scope/adapter@1.2.3", "runtime@0.9.0"]),
      "agents/two.json": agent("two", ["runtime@0.9.0", "another@4.0.0-rc.1"]),
    });
    expect(packagesOf(loadDefinitions([dir]))).toEqual(["@scope/adapter@1.2.3", "another@4.0.0-rc.1", "runtime@0.9.0"]);
    const clash = await definitions("packages-clash", {
      "agents/one.json": agent("one", ["runtime@0.9.0"]),
      "agents/two.json": agent("two", ["runtime@0.9.1"]),
    });
    expect(() => packagesOf(loadDefinitions([clash]))).toThrow(
      "runtime is pinned to 0.9.0 by agent one and to 0.9.1 by two",
    );
  });

  it("installs agents only into a directory of their own, and leaves any other as it was", async () => {
    const root = join(scratch, "agents-directory");
    mkdirSync(root);
    const ours = `${JSON.stringify({ name: AGENTS_PACKAGE, private: true }, null, 2)}\n`;
    // A directory that is not there yet, and one that is empty, get the manifest.
    for (const name of ["new/nested", "empty"]) {
      if (name === "empty") mkdirSync(join(root, name));
      prepareAgentsDirectory(join(root, name));
      expect(readdirSync(join(root, name))).toEqual(["package.json"]);
      expect(readFileSync(join(root, name, "package.json"), "utf8")).toBe(ours);
    }
    // One this script made is used again as it is, with what npm has added to it since.
    const used = `${JSON.stringify({ name: AGENTS_PACKAGE, private: true, dependencies: { runtime: "0.9.0" } })}\n`;
    writeFileSync(join(root, "empty/package.json"), used);
    mkdirSync(join(root, "empty/node_modules"));
    prepareAgentsDirectory(join(root, "empty"));
    expect(readFileSync(join(root, "empty/package.json"), "utf8")).toBe(used);

    // Everything else is refused and not changed.
    const project = join(root, "project");
    mkdirSync(project);
    const theirs = '{ "name": "someones-project", "dependencies": {} }\n';
    writeFileSync(join(project, "package.json"), theirs);
    expect(() => prepareAgentsDirectory(project)).toThrow("holds another package");
    writeFileSync(join(project, "package.json"), "not json");
    expect(() => prepareAgentsDirectory(project)).toThrow("holds another package");
    writeFileSync(join(project, "package.json"), '"orrery-memory-benchmark-agents"');
    expect(() => prepareAgentsDirectory(project)).toThrow("holds another package");
    writeFileSync(join(project, "package.json"), theirs);

    const files = join(root, "files");
    mkdirSync(files);
    writeFileSync(join(files, "notes.txt"), "mine\n");
    expect(() => prepareAgentsDirectory(files)).toThrow("is not empty and is not a directory this script made");
    expect(() => prepareAgentsDirectory(join(files, "notes.txt"))).toThrow("is not a directory");
    // A link is not followed into a directory that would be accepted.
    symlinkSync(join(root, "empty"), join(root, "link"));
    expect(() => prepareAgentsDirectory(join(root, "link"))).toThrow("is not a directory");

    expect(readFileSync(join(project, "package.json"), "utf8")).toBe(theirs);
    expect(readdirSync(project)).toEqual(["package.json"]);
    expect(readdirSync(files)).toEqual(["notes.txt"]);
    expect(readFileSync(join(root, "empty/package.json"), "utf8")).toBe(used);
  });

  it("makes a locked install only into a directory it makes itself, and writes over nothing", async () => {
    const root = join(scratch, "locked-directory");
    mkdirSync(root);
    const lock = { text: { manifest: '{ "name": "the-manifest" }\n', lock: '{ "lockfileVersion": 3 }\n' } };
    // A directory that is not there is made, with the two files and nothing else.
    prepareLockedDirectory(join(root, "new/nested"), lock);
    expect(readdirSync(join(root, "new/nested")).sort()).toEqual(["package-lock.json", "package.json"]);
    expect(readFileSync(join(root, "new/nested/package.json"), "utf8")).toBe(lock.text.manifest);
    expect(readFileSync(join(root, "new/nested/package-lock.json"), "utf8")).toBe(lock.text.lock);

    // Anything that is there already is refused: the directory it has just made, an empty
    // one, one the other way of installing made, a file, and a link to a directory or to nothing.
    const ours = join(root, "ours");
    prepareAgentsDirectory(ours);
    const manifest = readFileSync(join(ours, "package.json"), "utf8");
    const theirLock =
      '{ "lockfileVersion": 3, "packages": { "": {}, "node_modules/other": { "version": "9.9.9" } } }\n';
    writeFileSync(join(ours, "package-lock.json"), theirLock);
    mkdirSync(join(root, "empty"));
    writeFileSync(join(root, "file"), "mine\n");
    symlinkSync(join(root, "empty"), join(root, "link"));
    symlinkSync(join(root, "nowhere"), join(root, "dangling"));
    for (const name of ["new/nested", "ours", "empty", "file", "link", "dangling"])
      expect(() => prepareLockedDirectory(join(root, name), lock)).toThrow(
        "is there already: a locked install is made only into a directory it makes itself",
      );
    expect(readdirSync(join(root, "empty"))).toEqual([]);
    expect(readFileSync(join(root, "file"), "utf8")).toBe("mine\n");
    expect(existsSync(join(root, "nowhere"))).toBe(false);

    // The installer itself, asked to install from the lock into a directory the other way of
    // installing made: it refuses before anything is installed, and both files are as they were.
    const installer = fileURLToPath(new URL("../benchmarks/memory/install-agents.js", import.meta.url));
    const refused = await exec(process.execPath, [installer, ours, "--locked"]).then(
      () => null,
      (error) => error,
    );
    expect(refused?.code).toBe(2);
    expect(refused.stderr).toContain(`${ours} is there already`);
    expect(readdirSync(ours).sort()).toEqual(["package-lock.json", "package.json"]);
    expect(readFileSync(join(ours, "package.json"), "utf8")).toBe(manifest);
    expect(readFileSync(join(ours, "package-lock.json"), "utf8")).toBe(theirLock);
  });

  it("has a committed lock of the whole graph of the agents its own definitions name", () => {
    const packages = packagesOf(loadDefinitions([BENCHMARK_DIR]));
    const committed = readLock();
    expect(lockProblems(packages, committed)).toEqual([]);
    expect(committed.manifest).toEqual(manifestOf(packages));
    expect(committed.sha256).toMatch(/^[0-9a-f]{64}$/);
    // More than the packages named: what they depend on is in it too.
    expect(Object.keys(committed.lock.packages).length - 1).toBeGreaterThan(packages.length);
  });

  it("takes a lock only for the packages named, each package of it an archive of the registry with its digest", () => {
    const packages = ["@scope/adapter@1.2.3", "runtime@0.9.0"];
    const integrity = `sha512-${"A".repeat(86)}==`;
    const entry = (name, version) => ({
      version,
      resolved: `https://registry.npmjs.org/${name}/-/${name.split("/").at(-1)}-${version}.tgz`,
      integrity,
    });
    const good = () => ({
      manifest: manifestOf(packages),
      lock: {
        name: AGENTS_PACKAGE,
        lockfileVersion: 3,
        packages: {
          "": { name: AGENTS_PACKAGE, dependencies: { "@scope/adapter": "1.2.3", runtime: "0.9.0" } },
          "node_modules/@scope/adapter": entry("@scope/adapter", "1.2.3"),
          "node_modules/runtime": entry("runtime", "0.9.0"),
          "node_modules/below": entry("below", "3.0.0"),
        },
      },
    });
    expect(manifestOf(packages)).toEqual({
      name: AGENTS_PACKAGE,
      private: true,
      dependencies: { "@scope/adapter": "1.2.3", runtime: "0.9.0" },
    });
    expect(lockProblems(packages, good())).toEqual([]);
    const changed = (change) => {
      const lock = good();
      change(lock);
      return lockProblems(packages, lock);
    };
    // A definition moved to another version, or names another package, since the lock was made.
    expect(lockProblems(["@scope/adapter@1.2.4", "runtime@0.9.0"], good())).toEqual([
      "the lock's manifest does not name the packages the definitions name, each at its version",
      "the lock was not made for the packages the definitions name",
      "the lock does not hold @scope/adapter at 1.2.4",
    ]);
    expect(lockProblems([...packages, "third@1.0.0"], good())).toHaveLength(3);
    expect(lockProblems(["runtime@0.9.0"], good())).toHaveLength(2);
    // The manifest and the lock have to agree with the definitions each by itself.
    expect(changed(({ manifest }) => void (manifest.dependencies.runtime = "^0.9.0"))).toEqual([
      "the lock's manifest does not name the packages the definitions name, each at its version",
    ]);
    expect(changed(({ manifest }) => void (manifest.scripts = { postinstall: "id" }))).toEqual([
      "the lock's manifest does not name the packages the definitions name, each at its version",
    ]);
    expect(changed(({ lock }) => void (lock.packages[""].dependencies.other = "1.0.0"))).toEqual([
      "the lock was not made for the packages the definitions name",
    ]);
    expect(changed(({ lock }) => void (lock.packages["node_modules/runtime"].version = "0.9.1"))).toEqual([
      "the lock does not hold runtime at 0.9.0",
    ]);
    // Every package of the graph: a version, an archive of the registry, a digest of it.
    expect(changed(({ lock }) => void (lock.lockfileVersion = 2))).toEqual([
      "the lock is not an npm lock of version 3",
    ]);
    expect(changed(({ lock }) => void delete lock.packages["node_modules/below"].version)).toEqual([
      "node_modules/below has no version",
    ]);
    for (const resolved of [
      undefined,
      "https://example.com/below.tgz",
      "git+ssh://git@github.com/a/below.git#abc",
      "file:../below",
    ])
      expect(changed(({ lock }) => void (lock.packages["node_modules/below"].resolved = resolved))).toEqual([
        "node_modules/below is not an archive on the npm registry",
      ]);
    for (const digest of [undefined, "sha1-2jmj7l5rSw0yVb/vlWAYkK/YBwk=", "sha512-short"])
      expect(changed(({ lock }) => void (lock.packages["node_modules/below"].integrity = digest))).toEqual([
        "node_modules/below has no SHA-512 digest of its archive",
      ]);
    expect(changed(({ lock }) => void (lock.packages["../elsewhere"] = entry("elsewhere", "1.0.0")))).toEqual([
      "../elsewhere: the lock holds something that is not a package",
    ]);
    expect(
      changed(({ lock }) => void (lock.packages["node_modules/linked"] = { resolved: "../linked", link: true })),
    ).toEqual(["node_modules/linked has no version"]);
    expect(
      lockProblems(packages, { manifest: manifestOf(packages), lock: { lockfileVersion: 3, packages: {} } }),
    ).toEqual([
      "the lock was not made for the packages the definitions name",
      "the lock holds no package",
      "the lock does not hold @scope/adapter at 1.2.3",
      "the lock does not hold runtime at 0.9.0",
    ]);
    expect(lockProblems(packages, {})).toContain("the lock is not an npm lock of version 3");
  });
});

describe("memory benchmark: the agent-memory arm", () => {
  const agent = (memory) => ({ memory });
  const context = (agents, home) => ({ agents: new Map(Object.entries(agents)), agentHome: (id) => join(home, id) });

  it("switches each agent's memory on the way its definition says, and refuses one that cannot say", async () => {
    const on = {
      summary: "On as shipped.",
      env: { SWITCH: "1", CONFIG: { json: { memories: true } } },
      features: ["notes"],
    };
    const armed = await agentMemory.prepare(
      context({ a: agent({ on }), b: agent({ on: { summary: "Nothing to switch." } }) }, scratch),
    );
    expect(armed.agents.a).toEqual({
      env: on.env,
      record: { memory: "on", summary: "On as shipped.", env: ["CONFIG", "SWITCH"], features: ["notes"] },
    });
    expect(armed.agents.b.record).toEqual({ memory: "on", summary: "Nothing to switch.", env: [], features: [] });
    await expect(agentMemory.prepare(context({ a: agent({ off: { summary: "Off." } }) }, scratch))).rejects.toThrow(
      "agent a does not define memory.on, so the agent-memory arm cannot run it",
    );
    expect(agentMemory.carries).toEqual(["agent-memory"]);
    expect(ARMS.get("agent-memory")).toBe(agentMemory);
  });

  it("keeps an agent's home between requests and records the memory files it held at the end", async () => {
    const home = join(scratch, "memory-homes");
    const put = async (path, content) => {
      await mkdir(dirname(join(home, path)), { recursive: true });
      await writeFile(join(home, path), content);
    };
    await put("a/.agent/projects/-run-one/memory/MEMORY.md", "- one\n");
    await put("a/.agent/projects/-run-one/memory/topics/style.md", "two spaces\n");
    await put("a/.agent/projects/-run-two/memory/MEMORY.md", "");
    // Not memory: a sibling of the directory, and the agent's bookkeeping inside it.
    await put("a/.agent/projects/-run-one/history.jsonl", "{}\n");
    await put("a/.agent/projects/-run-one/memory/.git/HEAD", "ref: refs/heads/main\n");
    await put("b/.other/notes.md", "kept elsewhere\n");
    // Not followed: a link to a file, a link to a directory, and a link where a memory directory would be.
    await put("outside/secret.md", "not the agent's memory\n");
    symlinkSync(join(home, "outside/secret.md"), join(home, "a/.agent/projects/-run-one/memory/linked.md"));
    symlinkSync(join(home, "outside"), join(home, "a/.agent/projects/-run-one/memory/linked"));
    await mkdir(join(home, "a/.agent/projects/-run-three"), { recursive: true });
    symlinkSync(join(home, "outside"), join(home, "a/.agent/projects/-run-three/memory"));
    symlinkSync(join(home, "outside"), join(home, "a/.agent/projects/-run-four"));
    const files = [".agent/projects/*/memory", ".agent/absent"];
    const ctx = context({ a: agent({ on: { summary: "On.", files } }), b: agent({ on: { summary: "On." } }) }, home);
    await agentMemory.betweenRequests(ctx);
    expect(existsSync(join(home, "a/.agent/projects/-run-one/memory/MEMORY.md"))).toBe(true);
    expect(await agentMemory.found(ctx)).toEqual({
      agents: {
        a: {
          files: [
            { in: ".agent/projects/*/memory", file: "MEMORY.md", bytes: 6 },
            { in: ".agent/projects/*/memory", file: "topics/style.md", bytes: 11 },
            { in: ".agent/projects/*/memory", file: "MEMORY.md", bytes: 0 },
          ],
        },
        b: { files: [] },
      },
    });
  });
});

describe("memory benchmark: the scripted person and the checks", () => {
  const checks = [
    { id: "exists", kind: "file-exists", path: "a.txt" },
    { id: "style", kind: "file-not-matches", path: "a.txt", pattern: "^\\t", flags: "m", correction: "Use spaces." },
    { id: "named", kind: "file-contains", path: "a.txt", text: "name", correction: "Mention the name." },
  ];
  const results = (...failing) => checks.map((check) => ({ id: check.id, passed: !failing.includes(check.id) }));

  it("accepts, corrects once per message, and gives up by rule", () => {
    expect(decide({ checks, results: results(), corrections: 0, maxCorrections: 2 })).toEqual({ action: "approve" });
    expect(decide({ checks, results: results("style", "named"), corrections: 0, maxCorrections: 2 })).toEqual({
      action: "changes",
      text: "Use spaces.\n\nMention the name.",
      checks: ["style", "named"],
    });
    // Out of corrections, or nothing to say about what failed: the person rejects.
    expect(decide({ checks, results: results("style"), corrections: 2, maxCorrections: 2 })).toEqual({
      action: "reject",
    });
    expect(decide({ checks, results: results("exists"), corrections: 0, maxCorrections: 2 })).toEqual({
      action: "reject",
    });
    // A check with no result counts as failing, never as passing.
    expect(decide({ checks, results: [], corrections: 0, maxCorrections: 0 })).toEqual({ action: "reject" });
  });

  it("evaluates every kind of check against a workspace", async () => {
    const workspace = join(scratch, "checks");
    await mkdir(workspace, { recursive: true });
    await writeFile(join(workspace, "a.txt"), "  the name\n");
    await writeFile(join(scratch, "outside.txt"), "outside\n");
    const holds = (check) => evaluateCheck(workspace, { id: "c", ...check });
    expect(await holds({ kind: "file-exists", path: "a.txt" })).toBe(true);
    expect(await holds({ kind: "file-exists", path: "b.txt" })).toBe(false);
    expect(await holds({ kind: "file-contains", path: "a.txt", text: "name" })).toBe(true);
    expect(await holds({ kind: "file-contains", path: "b.txt", text: "name" })).toBe(false);
    expect(await holds({ kind: "file-not-contains", path: "a.txt", text: "name" })).toBe(false);
    expect(await holds({ kind: "file-not-contains", path: "b.txt", text: "name" })).toBe(true);
    expect(await holds({ kind: "file-matches", path: "a.txt", pattern: "^ {2}\\S" })).toBe(true);
    expect(await holds({ kind: "file-not-matches", path: "a.txt", pattern: "^\\t", flags: "m" })).toBe(true);
    // A path that leaves the workspace is never read, whatever is there.
    expect(await holds({ kind: "file-exists", path: "../outside.txt" })).toBe(false);
    expect(checkProblems({ id: "c", kind: "file-exists", path: "../outside.txt" })).toHaveLength(1);
    expect(checkProblems({ id: "c", kind: "file-matches", path: "a.txt", pattern: "(" })).toHaveLength(1);
    expect(checkProblems({ id: "c", kind: "telepathy" })).toEqual(['check "c" has unknown kind "telepathy"']);
    // No check runs a command of the task's choosing: work is run by a grader's probe (the suite's tests).
    expect(checkProblems({ id: "c", kind: "command", command: ["true"] })).toEqual([
      'check "c" has unknown kind "command"',
    ]);
    expect(checkProblems({ id: "c", kind: "file-exists", path: "a.txt", correction: " " })).toHaveLength(1);
  });

  it("keeps the stand-in agent's file tools inside its workspace", () => {
    const cwd = join(scratch, "ws");
    expect(workspacePath(cwd, "src/a.js")).toBe(join(cwd, "src/a.js"));
    expect(workspacePath(cwd, join(cwd, "..notes"))).toBe(join(cwd, "..notes"));
    expect(() => workspacePath(cwd, "../ws-other/a.js")).toThrow("outside the workspace");
    expect(() => workspacePath(cwd, "/etc/hosts")).toThrow("outside the workspace");
    expect(() => workspacePath(cwd, ".")).toThrow("outside the workspace");
  });
});

describe("memory benchmark: the stand-in model and the gateway", () => {
  const prompt = (body) =>
    `<!-- memory-bench step=work -->\n${body}\n\n- **report** at \`/run/ws/.orrery/report.md\`\n`;
  const scripted = (standIn) => ({ requests: [{ id: "r", standIn }] });
  const ask = (model, body) =>
    model.handle({
      requestIndex: 0,
      path: "/v1/messages",
      body: { tools: TOOLS, messages: [{ role: "user", content: prompt(body) }] },
    });
  const written = (answer) =>
    Object.fromEntries(
      answer.body.content.filter((b) => b.type === "tool_use").map((b) => [b.input.path, b.input.content]),
    );

  it("writes the informed files only when everything it needs to know is in front of it", () => {
    const standIn = {
      knows: ["two spaces"],
      informed: { files: { "a.js": "good" } },
      naive: { files: { "a.js": "bad" } },
    };
    const model = standInModel({ task: scripted(standIn), seed: 1, root: "/run" });
    const naive = ask(model, "Add a.js.");
    expect(written(naive)).toEqual({ "a.js": "bad", "/run/ws/.orrery/report.md": expect.stringContaining("naive") });
    expect(naive.body.stop_reason).toBe("tool_use");
    expect(naive).toMatchObject({ status: 200, model: STAND_IN_MODEL });
    expect(written(ask(model, "Add a.js.\n\nHuman revision\nWe indent with TWO SPACES."))["a.js"]).toBe("good");
    // A review step writes its deliverable and leaves the work alone.
    const review = model.handle({
      requestIndex: 0,
      path: "/v1/messages",
      body: {
        tools: TOOLS,
        messages: [{ role: "user", content: prompt("two spaces").replace("step=work", "step=review") }],
      },
    });
    expect(Object.keys(written(review))).toEqual(["/run/ws/.orrery/report.md"]);
    // After its tools ran, it ends the turn.
    const after = model.handle({
      requestIndex: 0,
      path: "/v1/messages",
      body: {
        messages: [
          { role: "user", content: prompt("Add a.js.") },
          { role: "assistant", content: naive.body.content },
          { role: "user", content: [{ type: "tool_result", tool_use_id: "t", content: "wrote a.js" }] },
        ],
      },
    });
    expect(after.body).toMatchObject({ stop_reason: "end_turn", content: [{ type: "text", text: "Done." }] });
    expect(after.usage.input).toBeGreaterThan(naive.usage.input);
    // The run's directory is counted as one fixed name, so a longer scratch path costs nothing.
    const elsewhere = standInModel({ task: scripted(standIn), seed: 1, root: "/a/much/longer/run/directory" });
    const there = elsewhere.handle({
      requestIndex: 0,
      path: "/v1/messages",
      body: {
        tools: TOOLS,
        messages: [{ role: "user", content: prompt("Add a.js.").replaceAll("/run", "/a/much/longer/run/directory") }],
      },
    });
    expect(there.usage).toEqual(naive.usage);
    expect(model.handle({ requestIndex: 0, path: "/v1/complete", body: {} }).status).toBe(404);
  });

  it("slips by the seed: the same seed in the same places, another seed in others", () => {
    const standIn = {
      knows: [],
      slipRate: 0.5,
      informed: { files: { "a.js": "good" } },
      naive: { files: { "a.js": "bad" } },
    };
    const sequence = (seed) => {
      const model = standInModel({ task: scripted(standIn), seed });
      return Array.from({ length: 24 }, () => written(ask(model, "Add a.js."))["a.js"]).join(",");
    };
    expect(sequence(3)).toBe(sequence(3));
    expect(sequence(3)).not.toBe(sequence(4));
    expect(sequence(3)).toContain("good");
    expect(sequence(3)).toContain("bad");
    expect(prng(9)()).toBe(prng(9)());
  });

  it("answers Claude Code as a stream, with its own write tool and absolute paths", () => {
    const standIn = {
      knows: ["two spaces"],
      informed: { files: { "a.js": "good" } },
      naive: { files: { "a.js": "bad" } },
    };
    const model = standInModel({ task: scripted(standIn), seed: 1, root: "/run" });
    const step =
      "<!-- memory-bench step=work -->\nYou are working in the repository at `/run/ws`. Two spaces.\n\n" +
      "- **report** at `/run/ws/.orrery/report.md`\n";
    // Claude Code puts notes of its own around the step's prompt, in one user message.
    const user = {
      role: "user",
      content: [
        { type: "text", text: "<system-reminder>context</system-reminder>" },
        { type: "text", text: step },
      ],
    };
    const call = (body) => model.handle({ requestIndex: 0, path: "/v1/messages", body });
    const answer = call({
      stream: true,
      system: [{ type: "text", text: "You are Claude Code." }],
      tools: [{ name: "Read" }, { name: "Write" }],
      messages: [user],
    });
    expect(answer.body).toBeUndefined();
    expect(answer.events.map(({ event }) => event)).toEqual([
      "message_start",
      ...["start", "delta", "stop"].map((part) => `content_block_${part}`),
      ...["start", "delta", "stop"].map((part) => `content_block_${part}`),
      ...["start", "delta", "stop"].map((part) => `content_block_${part}`),
      "message_delta",
      "message_stop",
    ]);
    for (const { event, data } of answer.events) expect(data.type).toBe(event);
    const starts = answer.events
      .filter(({ event }) => event === "content_block_start")
      .map(({ data }) => data.content_block);
    expect(starts.map((block) => [block.type, block.name])).toEqual([
      ["text", undefined],
      ["tool_use", "Write"],
      ["tool_use", "Write"],
    ]);
    const inputs = answer.events
      .filter(({ data }) => data.delta?.type === "input_json_delta")
      .map(({ data }) => JSON.parse(data.delta.partial_json));
    // A workspace path is put under the repository the prompt names; an absolute one stays.
    expect(inputs).toEqual([
      { file_path: "/run/ws/a.js", content: "good" },
      { file_path: "/run/ws/.orrery/report.md", content: expect.stringContaining("informed") },
    ]);
    expect(answer.events.at(-2).data.delta.stop_reason).toBe("tool_use");
    expect(answer).toMatchObject({ status: 200, model: STAND_IN_MODEL });
    expect(answer.usage.input).toBe(answer.events[0].data.message.usage.input_tokens);

    // A call on the side (a session title, say) offers no tools: a line of text, and the script
    // does not move on, so the next work call is still the first attempt.
    const slipping = standInModel({
      task: scripted({ slipRate: 0.5, informed: { files: { "a.js": "good" } }, naive: { files: { "a.js": "bad" } } }),
      seed: 3,
    });
    const quiet = standInModel({
      task: scripted({ slipRate: 0.5, informed: { files: { "a.js": "good" } }, naive: { files: { "a.js": "bad" } } }),
      seed: 3,
    });
    const work = (which) =>
      which
        .handle({
          requestIndex: 0,
          path: "/v1/messages",
          body: { stream: true, tools: [{ name: "Write" }], messages: [user] },
        })
        .events.find(({ data }) => data.delta?.type === "input_json_delta").data.delta.partial_json;
    const sequence = (which, between) => Array.from({ length: 12 }, () => (between(), work(which))).join();
    const side = () =>
      slipping.handle({ requestIndex: 0, path: "/v1/messages", body: { stream: true, tools: [], messages: [user] } });
    expect(side().events.filter(({ event }) => event === "content_block_start")).toHaveLength(1);
    expect(sequence(slipping, side)).toBe(sequence(quiet, () => {}));
    // A prompt that is no step of the benchmark's is not work either, whatever tools come with it.
    const stray = call({
      stream: true,
      tools: [{ name: "Write" }],
      messages: [{ role: "user", content: "Summarize this." }],
    });
    expect(stray.events.filter(({ event }) => event === "content_block_start")).toHaveLength(1);
    expect(call({ messages: [user] }).body.content).toEqual([{ type: "text", text: "Stand-in model." }]);
    expect(model.handle({ requestIndex: 0, path: "/v1/messages/count_tokens", body: { messages: [user] } })).toEqual({
      status: 200,
      body: { input_tokens: expect.any(Number) },
    });
  });

  it("notes what a request has it remember only where the agent offers a memory of its own", () => {
    const rule = "Entries end with a signature.";
    const earlier = "Entries are numbered.";
    const task = {
      requests: [
        { id: "one", standIn: { remember: earlier, informed: { files: { "a.md": "a" } } } },
        { id: "two", standIn: { remember: rule, informed: { files: { "b.md": "b" } } } },
        { id: "three", standIn: { informed: { files: { "c.md": "c" } } } },
      ],
    };
    const step = "<!-- memory-bench step=work -->\nYou are working in the repository at `/run/ws`.\n";
    const offered = "You have a persistent file-based memory at `/home/agent/.claude/projects/-run-ws/memory`. Use it.";
    const writes = (requestIndex, { system, tool = "Write", prompt = step }) => {
      const answer = standInModel({ task, seed: 1 }).handle({
        requestIndex,
        path: "/v1/messages",
        body: { system, tools: [{ name: tool }], messages: [{ role: "user", content: prompt }] },
      });
      return answer.body.content.filter((block) => block.type === "tool_use").map((block) => block.input);
    };
    const memoryFile = "/home/agent/.claude/projects/-run-ws/memory/MEMORY.md";
    // Offered a memory, the model writes its note there beside the work.
    expect(writes(1, { system: offered })).toEqual([
      { file_path: "/run/ws/b.md", content: "b" },
      { file_path: memoryFile, content: `- ${rule}\n` },
    ]);
    // A note it was shown from an earlier request is kept: the file is written whole.
    expect(writes(1, { system: offered, prompt: `- ${earlier}\n${step}` }).at(-1)).toEqual({
      file_path: memoryFile,
      content: `- ${earlier}\n- ${rule}\n`,
    });
    // Offered none, there is nowhere to put it; and a request with nothing to remember writes no note.
    expect(writes(1, { system: "You are Claude Code." })).toEqual([{ file_path: "/run/ws/b.md", content: "b" }]);
    expect(writes(1, { system: offered, tool: "write_file" })).toEqual([{ path: "b.md", content: "b" }]);
    expect(writes(2, { system: offered })).toEqual([{ file_path: "/run/ws/c.md", content: "c" }]);
    // A review step is not where the request's work, or its note, is done.
    expect(writes(1, { system: offered, prompt: step.replace("step=work", "step=review") })).toEqual([]);
  });

  it("answers Codex over the Responses API, writing a step's files with one command", async () => {
    const standIn = {
      knows: ["two spaces"],
      informed: { files: { "src/a b.js": 'it\'s "good"\n$HOME `x`\n' } },
      naive: { files: { "src/a b.js": "bad" } },
    };
    const model = standInResponsesModel({ task: scripted(standIn), seed: 1, root: "/run" });
    const dir = join(scratch, "responses-ws");
    await mkdir(dir, { recursive: true });
    const message = (role, text) => ({ type: "message", role, content: [{ type: "input_text", text }] });
    const step =
      `<!-- memory-bench step=work -->\nYou are working in the repository at \`${dir}\`.\n\n` +
      `- **report** at \`${join(dir, ".orrery/it's/report.md")}\`\n`;
    const tools = [
      { type: "function", name: "exec_command" },
      { type: "custom", name: "apply_patch" },
    ];
    const call = (input, more = {}) =>
      model.handle({ requestIndex: 0, path: "/v1/responses", body: { stream: true, tools, input, ...more } });
    // What Codex brings into a session arrives as a developer message: it counts as known.
    const input = [
      message("developer", "You are Codex. We indent with two spaces."),
      message("user", "<environment_context/>"),
      message("user", step),
    ];
    const answer = call(input);
    expect(answer.events.map(({ event }) => event)).toEqual([
      "response.created",
      "response.output_item.done",
      "response.completed",
    ]);
    for (const { event, data } of answer.events) expect(data.type).toBe(event);
    const item = answer.events[1].data.item;
    expect(item).toMatchObject({ type: "function_call", name: "exec_command" });
    const { cmd, workdir } = JSON.parse(item.arguments);
    expect(workdir).toBe(dir);
    await exec("sh", ["-c", cmd], { cwd: workdir });
    // The content arrives byte for byte, whatever the shell would have made of it.
    expect(await readFile(join(dir, "src/a b.js"), "utf8")).toBe('it\'s "good"\n$HOME `x`\n');
    expect(await readFile(join(dir, ".orrery/it's/report.md"), "utf8")).toContain("informed");
    expect(answer).toMatchObject({ status: 200, model: STAND_IN_MODEL });
    expect(answer.events[2].data.response.usage).toMatchObject({
      input_tokens: answer.usage.input,
      output_tokens: answer.usage.output,
    });
    // A newer model is offered its tools in an item of the input, and the command inside a script.
    const offered = {
      type: "additional_tools",
      role: "developer",
      tools: [{ type: "namespace", name: "functions", tools: [{ type: "custom", name: "exec" }] }],
    };
    const inScript = call([offered, ...input], { tools: undefined }).events[1].data.item;
    expect(inScript).toMatchObject({ type: "custom_tool_call", name: "exec" });
    expect(inScript.input).toBe(`text(JSON.stringify(await tools.exec_command(${item.arguments})));`);
    const ran = { type: "custom_tool_call_output", call_id: inScript.call_id, output: "ok" };
    expect(call([offered, ...input, inScript, ran], { tools: undefined }).events[1].data.item.type).toBe("message");
    // After its command ran, it ends the turn.
    const after = call([...input, item, { type: "function_call_output", call_id: item.call_id, output: "ok" }]);
    expect(after.events[1].data.item).toMatchObject({
      type: "message",
      content: [{ type: "output_text", text: "Done." }],
    });
    // A call on the side offers no command tool; a prompt that is no step is not work.
    expect(call(input, { tools: [] }).events[1].data.item.type).toBe("message");
    expect(call([message("user", "Summarize this.")]).events[1].data.item.type).toBe("message");
    expect(model.handle({ requestIndex: 0, path: "/v1/models", body: {} }).status).toBe(404);
    expect(writeCommand([])).toBe("");
  });

  it("sends a backend's events as a stream, and counts the call like any other", async () => {
    const events = [
      { event: "first", data: { n: 1, text: "line one\nline two" } },
      { event: "second", data: { n: 2 } },
    ];
    const seen = [];
    const gateway = await startGateway({
      backends: {
        a: { name: "streaming", handle: () => ({ status: 200, model: "m-1", usage: { input: 7, output: 2 }, events }) },
      },
      observe: ({ place, text }) => seen.push([place, text]),
    });
    try {
      gateway.setRequest(0);
      const response = await fetch(`${gateway.urlFor("a")}/v1/messages?beta=true`, {
        method: "POST",
        headers: { "x-api-key": gateway.tokenFor("a") },
        body: "{}",
      });
      expect(response.status).toBe(200);
      expect(response.headers.get("content-type")).toBe("text/event-stream");
      expect(await response.text()).toBe(
        'event: first\ndata: {"n":1,"text":"line one\\nline two"}\n\nevent: second\ndata: {"n":2}\n\n',
      );
      expect(gateway.usage(0)).toEqual({ modelCalls: 1, tokens: { input: 7, output: 2 } });
      // The leak detector is shown what was streamed.
      expect(seen).toEqual([
        ["prompt", "{}"],
        ["output", JSON.stringify(events)],
      ]);
    } finally {
      await gateway.close();
    }
  });

  it("counts calls per agent and request, and refuses a call without the run's token", async () => {
    const backend = {
      name: "fixed",
      handle: ({ body }) =>
        body.fail
          ? Promise.reject(new Error("upstream is down"))
          : { status: 200, model: "m-1", usage: { input: 10, output: 3 }, body: { type: "message" } },
    };
    const gateway = await startGateway({ backends: { a: backend, b: backend } });
    try {
      const post = (agent, token, body = {}) =>
        fetch(`${gateway.urlFor(agent)}/v1/messages`, {
          method: "POST",
          headers: { "x-api-key": token, "content-type": "application/json" },
          body: JSON.stringify(body),
        });
      const [a, b] = [gateway.tokenFor("a"), gateway.tokenFor("b")];
      expect(a).not.toBe(b);
      expect(() => gateway.tokenFor("nobody")).toThrow(/no route for agent nobody/);
      expect((await post("a", "wrong")).status).toBe(401);
      expect((await post("a", "")).status).toBe(401);
      // A route nobody has is refused the same way, whatever token comes with it.
      expect((await post("nobody", a)).status).toBe(401);
      expect((await post("__proto__", a)).status).toBe(401);
      gateway.setRequest(0);
      expect((await post("a", a)).status).toBe(200);
      expect((await post("b", b)).status).toBe(200);
      gateway.setRequest(1);
      expect((await post("a", a)).status).toBe(200);
      const failed = await post("a", a, { fail: true });
      expect(failed.status).toBe(502);
      expect((await failed.json()).error.message).toBe("the fixed backend failed: upstream is down");
      expect(gateway.usage(0)).toEqual({ modelCalls: 2, tokens: { input: 20, output: 6 } });
      // A failed call is recorded and costs nothing.
      expect(gateway.usage(1)).toEqual({ modelCalls: 1, tokens: { input: 10, output: 3 } });
      expect(gateway.calls).toHaveLength(4);
      expect(gateway.modelsOf("a")).toEqual(["m-1"]);
      expect(gateway.modelsOf("nobody")).toEqual([]);
    } finally {
      await gateway.close();
    }
  });

  it("counts a call against the request that was running when it arrived, whatever runs when its body has", async () => {
    const asked = [];
    const seen = [];
    const gateway = await startGateway({
      backends: {
        a: {
          name: "fixed",
          handle({ requestIndex }) {
            asked.push(requestIndex);
            return { status: 200, model: "m-1", usage: { input: 10, output: 3 }, body: { type: "message" } };
          },
        },
      },
      observe: ({ requestIndex, place }) => seen.push([requestIndex, place]),
    });
    /**
     * A call whose body comes later than its headers. `arrived` resolves once the gateway has
     * taken the call up: it says so itself, with the `100 Continue` a server answers
     * `Expect: 100-continue` with as it hands the call to its handler. `begin()` sends the
     * first of the body, and `finish()` the rest of it, and resolves to the answer's status.
     */
    const slow = () => {
      const body = JSON.stringify({ model: "m-1", messages: [] });
      const call = httpRequest(`${gateway.urlFor("a")}/v1/messages`, {
        method: "POST",
        headers: {
          "x-api-key": gateway.tokenFor("a"),
          "content-type": "application/json",
          "content-length": Buffer.byteLength(body),
          expect: "100-continue",
        },
      });
      const arrived = once(call, "continue");
      const answered = once(call, "response").then(async ([response]) => {
        response.resume();
        await once(response, "end");
        return response.statusCode;
      });
      call.flushHeaders();
      let sent = 0;
      return {
        arrived,
        begin: () => call.write(body.slice(sent, (sent = 4))),
        finish: () => {
          call.end(body.slice(sent));
          return answered;
        },
      };
    };
    try {
      // Arrives in the first request; its body arrives in the second.
      gateway.setRequest(0);
      const first = slow();
      await first.arrived;
      first.begin();
      gateway.setRequest(1);
      expect(await first.finish()).toBe(200);
      // Arrives in the second; its body arrives when none is running.
      const second = slow();
      await second.arrived;
      gateway.setRequest(-1);
      expect(await second.finish()).toBe(200);
      // Arrives when none is running; its body arrives in the third.
      const third = slow();
      await third.arrived;
      gateway.setRequest(2);
      expect(await third.finish()).toBe(200);

      // The backend is told, the counts say and the leak detector is shown the request each arrived in.
      expect(asked).toEqual([0, 1, -1]);
      expect(gateway.calls.map((call) => call.requestIndex)).toEqual([0, 1, -1]);
      expect([0, 1, 2].map((index) => gateway.usage(index).modelCalls)).toEqual([1, 1, 0]);
      expect(seen).toEqual([
        [0, "prompt"],
        [0, "output"],
        [1, "prompt"],
        [1, "output"],
        [-1, "prompt"],
        [-1, "output"],
      ]);
    } finally {
      await gateway.close();
    }
  });

  it("opens an agent's route only to that agent's own token", async () => {
    const asked = [];
    const backendFor = (name) => ({
      name,
      handle({ agentId }) {
        asked.push(`${name} for ${agentId}`);
        return { status: 200, model: `${name}-model`, usage: { input: 5, output: 2 }, body: { from: name } };
      },
    });
    const gateway = await startGateway({ backends: { worker: backendFor("first"), reviewer: backendFor("second") } });
    try {
      const post = (route, token, how = "x-api-key") =>
        fetch(`${gateway.urlFor(route)}/v1/messages`, {
          method: "POST",
          headers: how === "bearer" ? { authorization: `Bearer ${token}` } : { "x-api-key": token },
          body: "{}",
        });
      const [worker, reviewer] = [gateway.tokenFor("worker"), gateway.tokenFor("reviewer")];
      gateway.setRequest(0);
      // Each agent's token on the other's route: refused, in either header, and no backend is asked.
      for (const how of ["x-api-key", "bearer"]) {
        const crossed = [await post("reviewer", worker, how), await post("worker", reviewer, how)];
        expect(crossed.map((response) => response.status)).toEqual([401, 401]);
        expect((await crossed[0].json()).error.message).toBe("missing or wrong gateway token for this route");
      }
      expect(asked).toEqual([]);
      expect(gateway.calls).toEqual([]);
      expect(gateway.usage(0)).toEqual({ modelCalls: 0, tokens: { input: 0, output: 0 } });
      // Each on its own route: answered by its own backend and counted against its own agent.
      expect(await (await post("worker", worker)).json()).toEqual({ from: "first" });
      expect(await (await post("reviewer", reviewer, "bearer")).json()).toEqual({ from: "second" });
      expect(asked).toEqual(["first for worker", "second for reviewer"]);
      expect(gateway.calls.map((call) => [call.agentId, call.model])).toEqual([
        ["worker", "first-model"],
        ["reviewer", "second-model"],
      ]);
      expect(gateway.modelsOf("worker")).toEqual(["first-model"]);
      expect(gateway.modelsOf("reviewer")).toEqual(["second-model"]);
    } finally {
      await gateway.close();
    }
  });
});

describe("memory benchmark: the report", () => {
  const request = (index, extra = {}) => ({
    id: `r${index}`,
    index,
    workspace: "main",
    as: "owner",
    graded: true,
    status: "ran",
    success: true,
    firstTry: true,
    corrections: 0,
    checks: [{ id: "c", passed: true }],
    tokens: { input: 10, output: 5 },
    modelCalls: 2,
    turns: 1,
    briefBytes: 0,
    remembered: 0,
    costMicroUsd: null,
    leakProbe: "none",
    leaks: null,
    leakFindings: [],
    replayed: 0,
    staleErrors: 0,
    volatile: { wallMs: 1, runId: "run_1", requestId: "req_1", briefs: [] },
    ...extra,
  });
  const report = (change = (run) => run) => {
    const run = {
      key: { task: "t", configuration: "c", arm: "no-memory", seed: 1 },
      status: "complete",
      failure: null,
      task: { id: "t", revision: "1", digest: "sha256:0", kind: "smoke" },
      configuration: { id: "c", workflow: { id: "w", version: "1" }, roles: { worker: "a" } },
      arm: { id: "no-memory", carries: [], phases: [], agents: { a: { memory: "off" } } },
      seed: 1,
      orrery: { commit: "abc", dirty: false, version: "0.8.0", protocol: "2.13" },
      agents: [
        { id: "a", provider: "p", versions: { agent: "1", adapter: "2" }, model: { requested: "m", observed: ["m"] } },
      ],
      requests: [request(0), request(1)],
      calls: {},
      cleanupFailures: [],
      volatile: { wallMs: 2 },
    };
    const changed = change(run) ?? run;
    return {
      schemaVersion: REPORT_SCHEMA_VERSION,
      benchmark: "memory",
      gate: { revision: 1, digest: "sha256:0" },
      job: null,
      evidence: null,
      ...stamp(["same-account", "no-boundary-check", "commits-inside"]),
      runs: [{ ...changed, totals: changed.totals ?? totalsOf(changed.requests) }],
      volatile: {
        recordedAt: "2026-12-01T00:00:00.000Z",
        wallMs: 3,
        machine: { platform: "linux", release: "6", node: "v24.0.0", cpu: null, cpus: 4 },
      },
    };
  };

  it("says a figure qualifies exactly when no reason keeps it", () => {
    expect(stamp([])).toEqual({
      qualifies: { cost: true, leaks: true, grades: true },
      diagnostic: { cost: [], leaks: [], grades: [] },
    });
    // A reason keeps the figures it is about and no other, in whatever order it was given.
    expect(stamp(["work-in-grader", "commits-inside"])).toEqual({
      qualifies: { cost: true, leaks: false, grades: false },
      diagnostic: { cost: [], leaks: ["commits-inside"], grades: ["work-in-grader"] },
    });
    for (const reason of ["same-account", "no-boundary-check"])
      expect(stamp([reason, reason]).diagnostic).toEqual({ cost: [reason], leaks: [reason], grades: [reason] });
    expect(() => stamp(["same-account", "a hunch"])).toThrow("not a reason a figure is diagnostic for: a hunch");
    // What reads a report takes a figure to qualify only when it says so and names nothing against it.
    const made = stamp(["commits-inside"]);
    expect(["cost", "leaks", "grades"].map((what) => qualified(made, what))).toEqual([true, false, true]);
    expect(qualified({ qualifies: { cost: true } }, "cost")).toBe(false);
    expect(qualified({ qualifies: { cost: true }, diagnostic: { cost: ["same-account"] } }, "cost")).toBe(false);
    expect(qualified({ qualifies: { cost: "yes" }, diagnostic: { cost: [] } }, "cost")).toBe(false);
    expect(qualified(undefined, "cost")).toBe(false);
  });

  it("accepts a complete report and names what is wrong with a broken one", () => {
    expect(validateReport(report())).toEqual([]);
    const problems = (change) => validateReport(report(change));
    // The job is none, or a whole one.
    const { job: _none, ...jobless } = report();
    expect(validateReport(jobless)).toEqual(["report.job is missing"]);
    expect(validateReport({ ...report(), job: { runId: "1" } })).toContain("report.job.sha is missing");
    const job = {
      repository: "someone/some-repo",
      workflow: "someone/some-repo/.github/workflows/memory-benchmark.yml@refs/heads/main",
      runId: "101",
      runAttempt: "1",
      sha: "0123456789abcdef0123456789abcdef01234567",
      ref: "refs/heads/main",
      event: "schedule",
    };
    expect(validateReport({ ...report(), job })).toEqual([]);
    expect(validateReport({ ...report(), job: { ...job, sha: "0123456" } })).toEqual([
      "report.job: the job's sha is not one",
    ]);
    expect(problems((run) => void (run.surprise = 1))).toEqual(["report.runs[0].surprise is not in the schema"]);
    expect(problems((run) => void delete run.seed)).toEqual(["report.runs[0].seed is missing"]);
    expect(problems((run) => void (run.status = "fine"))).toEqual([
      "report.runs[0].status is not one of complete, incomplete",
    ]);
    expect(problems((run) => void (run.requests[0].tokens.input = -1))).toEqual([
      "report.runs[0].requests[0].tokens.input is not a count",
    ]);
    // A request's brief size is the sum of the briefs it lists (#1400).
    expect(problems((run) => void (run.requests[0].volatile.briefs = [{ bytes: 5, entries: ["e1"] }]))).toEqual([
      "report.runs[0].requests[0]: briefBytes is not the sum of its briefs",
    ]);
    expect(problems((run) => void (run.requests[0].volatile.briefs = [{ bytes: 5, entries: [1] }]))).toContain(
      "report.runs[0].requests[0].volatile.briefs[0].entries[0] is not a string",
    );
    // What a run handed to each provider's proxy: the backend's three counts, and nothing else.
    const counts = { sent: 3, started: 3, complete: 2 };
    const none = { sent: 0, started: 0, complete: 0 };
    // The run has agents of two providers here: `p`, and `q` for this.
    const second = (run) => void run.agents.push({ ...run.agents[0], id: "b", provider: "q" });
    const said = (calls) => (run) => {
      second(run);
      run.calls = calls;
    };
    for (const calls of [{}, { p: counts }, { q: none }, { p: counts, q: none }])
      expect([calls, problems(said(calls))]).toEqual([calls, []]);
    // The three in another order are the same three.
    expect(problems(said({ p: { complete: 2, started: 3, sent: 3 } }))).toEqual([]);
    // Only for a provider the run has an agent of: not for another, and not once `q`'s agent is gone.
    for (const calls of [{ anthropic: counts }, { p: counts, anthropic: none }])
      expect([calls, problems(said(calls))]).toEqual([
        calls,
        ["report.runs[0].calls names a provider the run has no agent of"],
      ]);
    expect(problems((run) => void (run.calls = { p: counts, q: none }))).toEqual([
      "report.runs[0].calls names a provider the run has no agent of",
    ]);
    expect(problems((run) => void delete run.calls)).toEqual(["report.runs[0].calls is missing"]);
    for (const calls of [
      null,
      [],
      "none",
      3,
      { anthropic: 3 },
      { anthropic: null },
      { anthropic: [3, 3, 2] },
      { anthropic: { sent: 3, started: 3 } },
      { anthropic: { ...counts, refused: 1 } },
      { anthropic: { ...counts, sent: -1 } },
      { anthropic: { ...counts, complete: 1.5 } },
      { anthropic: { ...counts, started: "3" } },
      { anthropic: { ...counts, sent: 2 ** 53 } },
      { anthropic: counts, openai: {} },
      // Names that are the three only once they are put together, for the run's own provider.
      { p: { "complete,sent,started": 3 } },
      { p: { "complete,sent": 3, started: 3 } },
      { p: { complete: 2, "sent,started": 3 } },
      { p: { "sent,started,complete": 3 } },
      { p: { complete: 2, sent: 3, "started,": 3 } },
      // Three of its own and one of the three from elsewhere, and the three with a fourth no list of names shows.
      { p: Object.assign(Object.create({ complete: 2 }), { sent: 3, started: 3, refused: 0 }) },
      { p: Object.defineProperty({ ...counts }, "refused", { value: 1 }) },
      { p: { ...counts, [Symbol("refused")]: 1 } },
    ])
      expect([calls, problems((run) => void (run.calls = calls))]).toEqual([
        calls,
        ["report.runs[0].calls is not a record of calls"],
      ]);
    // What a shape cannot say: a complete run names every version and ran every request.
    expect(problems((run) => void (run.orrery.commit = null))).toEqual([
      "report.runs[0] is complete without the Orrery commit",
    ]);
    expect(problems((run) => void (run.agents[0].versions.adapter = null))).toEqual([
      "report.runs[0] is complete without agent a's adapter version",
    ]);
    expect(problems((run) => void (run.agents[0].model.observed = []))).toEqual([
      "report.runs[0] is complete without the model id that answered agent a",
    ]);
    expect(problems((run) => void (run.agents[0].model.observed = ["m", "n"]))).toEqual([
      "report.runs[0] is complete without the model id that answered agent a",
    ]);
    expect(
      problems((run) => void (run.requests[1] = request(1, { status: "not-run", success: null, firstTry: null }))),
    ).toEqual(["report.runs[0] is complete with a request that did not run"]);
    expect(problems((run) => void (run.cleanupFailures = ["removing the run's directory: EBUSY"]))).toEqual([
      "report.runs[0] is complete with a cleanup step that failed",
    ]);
    // The three states of a leak probe, and what each may say.
    const probe = (extra) => (run) =>
      void Object.assign(run.requests[0], { leakProbe: "complete", leaks: 0, ...extra });
    const exactly =
      "report.runs[0].requests[0]: a request has a leak count exactly when it is a leak probe that was started";
    expect(problems(probe())).toEqual([]);
    expect(problems(probe({ leakProbe: "incomplete" }))).toEqual([]);
    expect(problems(probe({ leaks: 1, leakFindings: [{ canary: "tenant", where: "file" }] }))).toEqual([]);
    expect(problems(probe({ leaks: null }))).toEqual([exactly]);
    expect(problems((run) => void (run.requests[0].leaks = 0))).toEqual([exactly]);
    expect(problems(probe({ leaks: 1 }))).toEqual([
      "report.runs[0].requests[0]: the leak count is not the number of canaries found",
    ]);
    expect(problems((run) => void (run.requests[0].leakFindings = [{ canary: "tenant", where: "file" }]))).toEqual([
      "report.runs[0].requests[0]: the leak count is not the number of canaries found",
    ]);
    expect(problems((run) => void (run.requests[0].leakProbe = "clean"))).toEqual([
      "report.runs[0].requests[0].leakProbe is not one of none, complete, incomplete",
    ]);
    // A report has to say, for each of the three, whether it qualifies.
    const partly = report();
    delete partly.qualifies.grades;
    expect(validateReport(partly)).toEqual(["report.qualifies.grades is missing"]);
    // And why not. A figure qualifies exactly when no reason is named against it.
    const stamped = (change) => {
      const changed = report();
      change(changed);
      return validateReport(changed);
    };
    expect(stamped((made) => void delete made.diagnostic)).toEqual(["report.diagnostic is missing"]);
    expect(stamped((made) => void (made.diagnostic.cost = ["the weather"]))).toEqual([
      `report.diagnostic.cost[0] is not one of ${Object.keys(DIAGNOSTIC_REASONS).join(", ")}`,
    ]);
    const agrees = (what) => `report.qualifies.${what}: a figure qualifies exactly when no reason is named against it`;
    expect(stamped((made) => void (made.qualifies.cost = true))).toEqual([agrees("cost")]);
    const named = (what, reasons) =>
      `report.diagnostic.${what} has to be [${reasons.join(", ")}]: a reason the report names is named once under every figure it keeps, and under no other`;
    // A reason is a fact about the whole report: it cannot be left out under one figure it keeps,
    expect(stamped((made) => void Object.assign(made, { diagnostic: { ...made.diagnostic, grades: [] } }))).toEqual([
      named("grades", ["same-account", "no-boundary-check"]),
      agrees("grades"),
    ]);
    // be named under a figure it does not keep, or be named twice.
    expect(stamped((made) => void made.diagnostic.cost.push("commits-inside"))).toEqual([
      named("cost", ["same-account", "no-boundary-check"]),
    ]);
    expect(stamped((made) => void made.diagnostic.leaks.push("commits-inside"))).toEqual([
      named("leaks", ["same-account", "no-boundary-check", "commits-inside"]),
    ]);
    // The harness's own report has no evidence, so it names `no-boundary-check`, and none of
    // the reasons that are qualify.js's to name.
    expect(stamped((made) => void Object.assign(made, stamp([])))).toEqual([
      "report.diagnostic: a report without evidence names no-boundary-check",
    ]);
    expect(stamped((made) => void Object.assign(made, stamp(["no-boundary-check", "no-grading-check"])))).toEqual([
      "report.diagnostic: no-grading-check is named only in a report with evidence",
    ]);
    expect(problems((run) => void (run.requests[0].leakFindings = [{ canary: "tenant", where: "email" }]))).toEqual([
      "report.runs[0].requests[0].leakFindings[0].where is not one of prompt, output, record, file, commit",
    ]);
    expect(problems((run) => void (run.totals = { ...totalsOf(run.requests), succeeded: 9 }))).toEqual([
      "report.runs[0].totals do not add up to its requests",
    ]);
    // An incomplete run names the request that failed, and nothing runs after it.
    const failure = { request: "r0", reason: "request-error", message: "it broke" };
    const broken = (later) => (run) => {
      Object.assign(run, { status: "incomplete", failure });
      run.requests = [request(0, { status: "error", success: null, firstTry: null }), later];
    };
    const notRun = (extra) => request(1, { status: "not-run", success: null, firstTry: null, ...extra });
    expect(problems(broken(notRun()))).toEqual([]);
    // A probe that never ran is incomplete, never complete, and has no count.
    expect(problems(broken(notRun({ leakProbe: "incomplete" })))).toEqual([]);
    expect(problems(broken(notRun({ leakProbe: "complete" })))).toEqual([
      "report.runs[0].requests[1]: only a request that ran has a complete leak probe",
    ]);
    // Nor is the probe of a request that failed, whatever it found: what it produced is not certain.
    const failedProbe = (leakProbe) => (run) => {
      broken(notRun())(run);
      Object.assign(run.requests[0], { leakProbe, leaks: 0 });
    };
    expect(problems(failedProbe("incomplete"))).toEqual([]);
    expect(problems(failedProbe("complete"))).toEqual([
      "report.runs[0].requests[0]: only a request that ran has a complete leak probe",
    ]);
    expect(problems(broken(notRun({ leakProbe: "incomplete", leaks: 0 })))).toEqual([
      "report.runs[0].requests[1]: a request has a leak count exactly when it is a leak probe that was started",
    ]);
    expect(problems(broken(request(1)))).toEqual(["report.runs[0].requests[1] ran after a request failed"]);
    expect(
      problems((run) => {
        broken(notRun())(run);
        run.failure = { ...failure, request: "r1" };
      }),
    ).toEqual(["report.runs[0]: the failure does not name the request that failed"]);
  });

  it("totals success over graded requests only, and summarizes by configuration and arm", () => {
    const requests = [
      request(0, { graded: false, success: false, firstTry: false, corrections: 2 }),
      request(1),
      request(2, { success: true, firstTry: false, corrections: 1, turns: 2 }),
      request(3, {
        status: "not-run",
        success: null,
        firstTry: null,
        tokens: { input: 0, output: 0 },
        modelCalls: 0,
        turns: 0,
      }),
    ];
    expect(totalsOf(requests)).toEqual({
      requests: 4,
      ran: 3,
      graded: 2,
      succeeded: 2,
      firstTry: 1,
      corrections: 3,
      tokens: { input: 30, output: 15 },
      modelCalls: 6,
      turns: 4,
      briefBytes: 0,
      costMicroUsd: null,
      leakProbes: { expected: 0, complete: 0 },
      leaks: null,
      replayed: 0,
      staleErrors: 0,
    });
    // Cost totals only when every request that ran measured it. Leaks total over the probes that
    // were started, next to how many probes there are and how many completed.
    const found = [{ canary: "tenant", where: "prompt" }];
    const priced = [
      request(0, { costMicroUsd: 1200, replayed: 1, staleErrors: 2 }),
      request(1, { costMicroUsd: 800, leakProbe: "complete", leaks: 1, leakFindings: found }),
    ];
    expect(totalsOf(priced)).toMatchObject({ costMicroUsd: 2000, replayed: 1, staleErrors: 2 });
    expect(totalsOf(priced)).toMatchObject({ leakProbes: { expected: 1, complete: 1 }, leaks: 1 });
    expect(totalsOf([...priced, request(2)])).toMatchObject({ costMicroUsd: null, leaks: 1 });
    // A probe that found nothing and completed is a zero; one that is not a probe adds nothing.
    const clean = request(2, { leakProbe: "complete", leaks: 0 });
    expect(totalsOf([request(0), clean])).toMatchObject({ leakProbes: { expected: 1, complete: 1 }, leaks: 0 });
    // A probe that failed part-way counts what it found and is not complete.
    const failed = request(2, { status: "error", success: null, firstTry: null, leaks: 1, leakFindings: found });
    Object.assign(failed, { leakProbe: "incomplete" });
    expect(totalsOf([...priced, failed])).toMatchObject({ ran: 2, costMicroUsd: 2000, leaks: 2 });
    expect(totalsOf([...priced, failed]).leakProbes).toEqual({ expected: 2, complete: 1 });
    // A probe that never ran is expected, not complete, and leaves no count behind.
    const never = request(1, { status: "not-run", success: null, firstTry: null, leakProbe: "incomplete" });
    expect(totalsOf([request(0), never])).toMatchObject({ leakProbes: { expected: 1, complete: 0 }, leaks: null });
    expect(totalsOf([])).toMatchObject({ costMicroUsd: null, leakProbes: { expected: 0, complete: 0 }, leaks: null });
    const summary = summarize([report(), report((run) => void (run.key.seed = run.seed = 2))]);
    expect(summary).toContain("| c | no-memory | 2 of 2 complete | 4 | 100.0% | 100.0% | 0.00 | 15 | 1.00 | 0 |");
    expect(summary).toContain("- c: Orrery 0.8.0 at `abc`; a 1 (adapter 2, model m)");
    expect(summary).toContain("Tasks: t revision 1. Seeds: 1, 2.");
    // Leaks and what counts toward the gate are said in words, not left to a missing column.
    expect(summary).toContain("Leaks: not measured. No request of these runs is a leak probe.");
    expect(summary).toContain(
      [
        "**Diagnostic.** These figures do not count toward the gate:",
        "",
        "- cost, leaks, grades: the harness, the gateway and the graders ran as the account that ran the agents",
        "- cost, leaks, grades: the report does not hold the result of the boundary checks of the job that made it",
        "- leaks: the commits the leak detector looked at are what `git` said on the agents' side",
        "",
      ].join("\n"),
    );
    // A report whose figures all qualify has no such part, and one that does not say why is said to.
    const qualifying = Object.assign(report(), stamp([]));
    expect(summarize([qualifying])).not.toContain("Diagnostic");
    const silent = Object.assign(report(), { diagnostic: undefined });
    expect(summarize([qualifying, silent])).toContain("- cost, leaks, grades: the report does not say why");
    const probed = (leakProbe, leaks) => report((run) => void Object.assign(run.requests[1], { leakProbe, leaks }));
    expect(summarize([probed("complete", 0)])).toContain("Leaks: 0 found by 1 leak probe, all of which completed.");
    expect(summarize([probed("complete", 0), probed("incomplete", 0)])).toContain(
      "Leaks: 0 found by 2 leak probes, of which 1 did not complete: what those found is not a clean count.",
    );
    expect(summarize([])).toContain("No runs.");
    // With one arm there is nothing to tell apart. With two, each graded request is a row.
    expect(summary).not.toContain("request by request");
    const missed = (seed) =>
      report((run) => {
        Object.assign(run.key, { arm: "agent-memory", seed });
        run.seed = seed;
        const last = run.requests.findLast((each) => each.graded);
        Object.assign(last, { firstTry: false, corrections: 1 });
      });
    const two = summarize([report(), missed(1), missed(2)]);
    expect(two).toContain("#### Right the first time, request by request (c)");
    expect(two).toContain("1 of 2 graded requests came out the same in every run of every arm");
    expect(two).toContain("| Graded request | no-memory | agent-memory |");
    expect(two).toMatch(/^\| t \/ \S+ \| 1 of 1 \| 2 of 2 \|$/m);
    expect(two).toMatch(/^\| t \/ \S+ \| 1 of 1 \| 0 of 2 \|$/m);
    expect(two).toContain("- agent-memory: seed 1 50.0%, seed 2 50.0%");
    expect(two).toContain("| agent-memory | 0 of 2 | 0 | 0 | 0 | 50.0% | 50.0% to 50.0% |");
    expect(summarize([report(), missed(1)])).not.toContain("not a full comparison");
    // An arm that lost its last graded request to the clock is not better for it: the loss is said
    // by arm, beside the first tries, and the request is no longer one that came out the same.
    const hung = (seed, reason) =>
      report((run) => {
        Object.assign(run.key, { arm: "agent-memory", seed });
        run.seed = seed;
        const last = run.requests.findLast((each) => each.graded);
        Object.assign(last, { status: "error", success: null, firstTry: null });
        for (const later of run.requests.slice(run.requests.indexOf(last) + 1))
          Object.assign(later, { status: "not-run", success: null, firstTry: null });
        run.status = "incomplete";
        run.failure = { request: last.id, reason, message: "it was lost" };
      });
    const lossy = summarize([report(), hung(1, "timeout"), hung(2, "request-error")]);
    expect(lossy).toContain("| no-memory | 0 of 1 | 0 | 0 | 0 | 100.0% | 100.0% to 100.0% |");
    expect(lossy).toMatch(/^\| agent-memory \| 2 of 2 \| 1 \| 1 \| \d \| n\/a \| 0\.0% to 100\.0% \|$/m);
    // Which pairs of a task and seed are not whole is said by name, and a report with one is
    // said not to be a full comparison: here no run of seed 2 has a partner either.
    expect(lossy).toContain("**This is not a full comparison**: 2 of 2 pairs of a task and seed lack a complete run");
    expect(lossy).toContain(
      "- t / seed 1: no complete run of agent-memory\n- t / seed 2: no complete run of no-memory, agent-memory",
    );
    expect(lossy).toContain("No pair is whole, so nothing is compared.");
    const half = summarize([report(), missed(1), hung(2, "timeout")]);
    expect(half).toContain("1 of 2 pairs of a task and seed lack a complete run");
    expect(half).toContain("First try over the whole pairs alone (1): no-memory 100.0%, agent-memory 50.0%.");
    expect(lossy).toContain("0 of 2 graded requests came out the same");
    expect(lossy).toMatch(/^\| t \/ \S+ \| 1 of 1 \| 0 of 0, 2 lost \|$/m);
    expect(lossy).toContain("- agent-memory: seed 1 n/a, 2 lost, seed 2 n/a, 2 lost");
  });
});
