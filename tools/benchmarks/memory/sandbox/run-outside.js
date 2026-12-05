/**
 * Runs one command outside a sandbox of its own and in its network, as the trusted account,
 * and ends the sandbox with it (#1392, step 3 of the build order in
 * docs/performance/memory-benchmark/CREDENTIALS.md). It is how a benchmark run is started with
 * the harness and the gateway outside and the agents inside: the command is the harness
 * (`run.js --sandbox`), which puts the Orrery daemon, and with it the agents, into the sandbox
 * through the launcher.
 *
 *   sudo env "PATH=$PATH" node tools/benchmarks/memory/sandbox/run-outside.js \
 *     --agents-account orrery-bench --trusted-account "$USER" [--read-only <dir>]... \
 *     [--env NAME=VALUE]... [--cwd <dir>] [--output <file>] [--report report.json] -- command...
 *
 * In the command, `{state}` stands for the directory the sandbox's handle is kept in and
 * `{scratch}` for the runs' directory: `run.js --sandbox {state} --scratch {scratch}`.
 *
 * The sandbox is the closed one of run-inside.js, with two differences:
 *
 * - one directory in it can be written, the runs' directory. It is made here, new and empty,
 *   belongs to the agents' account and is closed to every other. It is where a run's
 *   workspace, Orrery store and home directories are, and it is removed with the sandbox;
 * - the benchmark's tasks are not there: the checkout is bound in, read-only, with that
 *   directory empty. The fixtures, the graders and the values they expect stay outside.
 *
 * Before the command starts, a probe is put into the sandbox as the agents' account
 * (closed-probe.js) and what it saw is judged here: what run-inside.js judges, and those two
 * differences. A sandbox that is not as described never runs the command.
 *
 * The command then runs as the trusted account in the runner's own process and mount
 * namespaces, with the sandbox's network and nothing else of it (sandbox.js `joinNetwork`). It
 * gets `PATH`, `HOME` (the trusted account's), `LANG` and the `--env` variables. So it listens
 * and calls on the sandbox's loopback, and reads and writes the runner's files as the trusted
 * account does; what it starts inside, it starts through launch.js.
 *
 * What the command writes to its standard output and error is not passed on to this process's
 * own: a harness's log holds what the agents' side said (a daemon's lines, an error's text),
 * and a job's log is read for commands by the runner that keeps it. It goes to the `--output`
 * file, the first 8 MiB of it, or nowhere.
 *
 * Of an error that stopped it, the report and what is printed say the stage and a code, each
 * one of a fixed list (`STAGES` of run-inside.js, and the codes of stopped.js), and nothing of
 * the error, as run-inside.js does. A probe that did not end well leaves its status and how
 * much it wrote, and an option that is not as it has to be gets a line of this file's own
 * words, without what was given.
 *
 * It exits with the command's own status when the command ran (1 when a signal ended it), and
 * with 125 when it did not. `--report` is written whatever the outcome, with `status` one of
 * `ran`, `open` and `not-made`. `--render report.json` prints such a report again.
 */
import { execFileSync } from "node:child_process";
import {
  chmodSync,
  chownSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import {
  KEPT,
  NOT_RUN,
  OUTPUT_BYTES,
  OUTSIDE,
  OWN,
  STAGES,
  Usage,
  capture,
  closedSpec,
  expectedRoots,
  judgeClosed,
  output,
  safe,
} from "./run-inside.js";
import { readJob } from "../job.js";
import { accountIds, createSandbox, destroySandbox, joinNetwork, launch } from "./sandbox.js";
import { stoppedAt, where } from "./stopped.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../../..");
const TASKS = join(repo, "tools/benchmarks/memory/tasks");

/**
 * What the probe saw of the two things this sandbox has and run-inside.js's has not, judged:
 * `[{ id, check, ok, saw }]`. `observed` is the probe's; `runs` and `tasks` are the two
 * directories.
 */
export function judgeOutside(observed, { runs, tasks }) {
  const listed = observed.roots?.[tasks];
  return [
    {
      id: "runs-directory-writable",
      check: "the runs' directory, and it alone of what is bound in, can be written",
      ok: observed.writes?.[runs] === "written",
      saw: observed.writes?.[runs] ?? null,
    },
    {
      id: "tasks-not-readable",
      check: "the benchmark's tasks are not there to read",
      ok: Array.isArray(listed) && listed.length === 0,
      saw: listed ?? null,
    },
  ];
}

/** The home directory of an account, from the system's own table. */
function homeOf(account) {
  const { uid } = accountIds(account);
  const entry = execFileSync("getent", ["passwd", String(uid)], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
  }).trim();
  return entry.split(":")[5] || "/";
}

/**
 * Make the sandbox, judge it, run `command` outside it in its network, and end it. Returns the
 * report: `{ status, sandbox, closed, command, output }`. An error that stopped it is in the
 * report as `error`: `{ stage, code }` (stopped.js), beside whatever was found out by then.
 */
export async function runOutside(given) {
  const report = { status: "not-made", sandbox: null, closed: [], command: null, output: null };
  let stage = "setup";
  try {
    await run(given, report, (next) => (stage = next));
  } catch (error) {
    report.error = stoppedAt(STAGES, stage, error);
  }
  return report;
}

/** `runOutside`: fills `report`, and tells `at` each stage as it starts. */
async function run(
  {
    agentsAccount,
    trustedAccount,
    command,
    readOnly = [],
    env = {},
    cwd = repo,
    output: outputFile = null,
    outputLimit = OUTPUT_BYTES,
    log = () => {},
  },
  report,
  at,
) {
  const agents = accountIds(agentsAccount);
  const trusted = accountIds(trustedAccount);
  if (agents.uid === trusted.uid)
    throw Object.assign(new Error("the agents' account and the trusted account are the same"), { code: "EINVAL" });
  const node = process.execPath;
  const roots = readdirSync("/", { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => `/${entry.name}`);

  if (outputFile) rmSync(outputFile, { force: true });
  // Root's own, closed to every other account: the handle, and above the runs' directory.
  const work = mkdtempSync(join(tmpdir(), "orrery-run-outside-"));
  const stateDir = join(work, "state");
  const runs = join(work, "runs");
  let sandbox;
  try {
    mkdirSync(runs, { mode: 0o700 });
    chownSync(runs, agents.uid, agents.gid);
    chmodSync(runs, 0o700);
    const spec = closedSpec({ roots, readOnly: [repo, dirname(dirname(node)), ...readOnly] });
    const readOnlyBinds = spec.binds.map((bind) => bind.path);
    spec.binds.push({ path: runs, readOnly: false });
    spec.empty = [TASKS];
    report.sandbox = { ...spec, kept: KEPT, runs, accounts: { agents, trusted } };
    const given = { PATH: `${dirname(node)}:/usr/bin:/bin`, HOME: "/tmp", LANG: "C.UTF-8" };

    at("sandbox");
    sandbox = await createSandbox({ stateDir, ...spec });
    at("probe");
    const probed = await output(
      launch(sandbox, {
        account: agentsAccount,
        command: [
          node,
          join(here, "closed-probe.js"),
          JSON.stringify({
            connect: OUTSIDE,
            roots: [...OWN, ...spec.hide, TASKS],
            readOnly: [...readOnlyBinds, runs],
          }),
        ],
        cwd: "/tmp",
        env: given,
      }),
    );
    if (probed.status !== 0) {
      // How it ended and how much it wrote. What it wrote is not kept: the report is published.
      report.probe = { status: Number.isInteger(probed.status) ? probed.status : null, wrote: probed.err.length };
      throw Object.assign(new Error("the probe did not end well"), { code: "FAILED" });
    }
    at("judging");
    const observed = JSON.parse(probed.out.toString("utf8"));
    report.closed = [
      ...judgeClosed(observed, {
        uid: agents.uid,
        gid: agents.gid,
        environment: Object.keys(given),
        connect: OUTSIDE.map((target) => target.name),
        roots: expectedRoots(spec),
        readOnly: readOnlyBinds,
      }),
      ...judgeOutside(observed, { runs, tasks: TASKS }),
    ];
    if (!report.closed.every((result) => result.ok)) {
      report.status = "open";
      at("cleanup");
      return;
    }
    log("the sandbox is as described; starting the command outside it, in its network");

    at("command");
    const filled = command.map((part) => part.replaceAll("{state}", stateDir).replaceAll("{scratch}", runs));
    const ran = await capture(
      joinNetwork(sandbox, {
        account: trustedAccount,
        command: ["env", "--chdir", cwd, ...filled],
        env: { PATH: process.env.PATH ?? "/usr/bin:/bin", HOME: homeOf(trustedAccount), LANG: "C.UTF-8", ...env },
      }),
      outputFile,
      outputLimit,
    );
    report.command = { status: ran.status };
    report.output = { file: outputFile, bytes: ran.bytes, kept: outputFile ? ran.kept : 0 };
    report.status = "ran";
    // From here on what could stop it is its own tidying up, below.
    at("cleanup");
  } finally {
    if (sandbox) destroySandbox(sandbox);
    rmSync(work, { recursive: true, force: true });
  }
}

/** A report's checks as lines: what the probe saw is printed through `safe`, and nothing the command wrote. */
export function render(report) {
  const lines = report.closed.map(
    (result) =>
      `${result.ok ? "ok  " : "FAIL"} ${result.check}${result.ok ? "" : `: ${safe(JSON.stringify(result.saw))}`}`,
  );
  const wrote = report.output
    ? ` It wrote ${Number(report.output.bytes)} bytes, ${Number(report.output.kept)} of them kept.`
    : "";
  const said = {
    ran: `The command ran outside the sandbox, in its network, and ended with ${safe(report.command?.status)}.${wrote}`,
    open: "The sandbox was not as described, and the command was not started.",
    "not-made": "The sandbox could not be made and checked, and the command was not started.",
  }[report.status];
  // Read as any report is, whoever wrote it: a stage and a code of the lists, or neither.
  const stopped =
    report.error === undefined || report.error === null
      ? []
      : [`It was stopped by an error at ${where(stoppedAt(STAGES, report.error?.stage, report.error))}.`];
  return [...lines, said, ...stopped].join("\n");
}

async function main() {
  const { values, positionals } = parseArgs({
    allowPositionals: true,
    options: {
      "agents-account": { type: "string" },
      "trusted-account": { type: "string" },
      "read-only": { type: "string", multiple: true, default: [] },
      env: { type: "string", multiple: true, default: [] },
      cwd: { type: "string" },
      output: { type: "string" },
      report: { type: "string" },
      render: { type: "string" },
      job: { type: "string" },
    },
  });
  if (values.render) {
    process.stdout.write(`${render(JSON.parse(readFileSync(values.render, "utf8")))}\n`);
    process.exit(0);
  }
  if (values.report) rmSync(values.report, { force: true });
  let report = { status: "not-made", closed: [], command: null };
  // The job the command is run in, as the job's own file says it (job.js), or none.
  let job = null;
  try {
    try {
      if (values.job) job = readJob(resolve(values.job));
    } catch {
      // Why it names none is text of that file, and is not printed.
      throw new Usage("--job does not name a job");
    }
    if (!values["agents-account"] || !values["trusted-account"] || positionals.length === 0)
      throw new Usage(
        "usage: run-outside.js --agents-account <account> --trusted-account <account> [options] -- command...",
      );
    report = await runOutside({
      agentsAccount: values["agents-account"],
      trustedAccount: values["trusted-account"],
      command: positionals,
      readOnly: values["read-only"],
      env: Object.fromEntries(
        values.env.map((entry) => {
          const at = entry.indexOf("=");
          // What was given can be a value that is not to be printed, and is not.
          if (at <= 0) throw new Usage("--env is <name>=<value>");
          return [entry.slice(0, at), entry.slice(at + 1)];
        }),
      ),
      cwd: values.cwd,
      output: values.output,
      log: (line) => process.stderr.write(`run-outside: ${line}\n`),
    });
  } catch (error) {
    // Only an option stops it here, and what is said of one is this file's own words.
    if (error instanceof Usage) process.stderr.write(`${error.message}\n`);
    report.error = stoppedAt(STAGES, "options", error);
  }
  if (values.report) writeFileSync(values.report, `${JSON.stringify({ ...report, job }, null, 2)}\n`);
  if (report.status !== "ran" || report.error) process.stderr.write(`${render(report)}\n`);
  const status = report.command?.status;
  process.exit(report.status !== "ran" ? NOT_RUN : Number.isInteger(status) && !report.error ? status : 1);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  try {
    await main();
  } catch {
    // Anything else: an option that is none, a file that is no report, a report that cannot be
    // written. Its text can hold what the program was given, and is not printed.
    process.stderr.write("run-outside.js ended on an error, which it does not print.\n");
    process.exit(NOT_RUN);
  }
}
