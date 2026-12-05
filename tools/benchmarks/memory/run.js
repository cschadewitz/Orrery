/**
 * The memory benchmark (#1388): runs request sequences through a real Orrery daemon under memory
 * arms and writes one report. Needs built packages (`pnpm run build`) for the daemon.
 *
 *   node tools/benchmarks/memory/run.js --task smoke --configuration stand-in --arm no-memory
 *     [--seeds 1,2,3] [--model agent=model]... [--definitions DIR]... [--agents DIR]
 *     [--scratch DIR] [--keep] [--request-timeout-ms N] [--stop-after-minutes N]
 *     [--orrery FILE] [--output FILE]
 *     [--proxy provider=SOCKET,STATE]... [--sandbox STATE --sandbox-account ACCOUNT
 *     [--work-account ACCOUNT]] [--job FILE] [--summary] [--verbose]
 *
 * `--task`, `--configuration` and `--arm` take comma-separated lists; every combination runs,
 * for every seed, one after another. The JSON report goes to --output (refusing to overwrite) or
 * stdout, progress to stderr (with the daemon's own log under --verbose), and --summary adds the
 * Markdown summary to stderr. The exit code is
 * 0 when every run completed, 1 when one did not, 2 for a mistake in the arguments.
 *
 * `--stop-after-minutes` is the time the command is given to start runs in, in whole minutes.
 * A run whose turn comes later is not started and is `incomplete` in the report, with the
 * reason `timeout`; a run that was started is let finish, and the report is written. A job
 * with a limit of its own gives a smaller number than its limit, so that it is left a report
 * and is not cut off without one. With 0 no run is started, and without it every run is.
 *
 * `--agents` is the directory install-agents.js installed the real agents in; a configuration
 * of the stand-in agent needs none.
 *
 * `--proxy` names a provider proxy that is already running (provider-proxy.js): its socket
 * file and its state file. The agents of that provider are then answered through it, and a
 * request's cost is what the proxy spent while it ran. This command starts no proxy and is
 * given no key: whoever starts the proxy holds it. Without `--proxy` every agent is answered by
 * the stand-in model and no run has a cost.
 *
 * `--sandbox` puts the agents' side of every run in a sandbox that is already there: the
 * directory its handle is kept in (sandbox/sandbox.js), with `--sandbox-account` the account
 * the agents run as and `--scratch` a directory of that account that is writable inside. This
 * command then has to run outside that sandbox and in its network (sandbox/run-outside.js
 * starts it so). Without `--sandbox` the agents' side is this command's own account.
 *
 * `--work-account` is the account the work is run as when a check runs it, in a sandbox of its
 * own for each execution (sandbox/run-work.js, which root runs: this command asks `sudo` for
 * it). It is not root, not the agents' account and not this command's, and its group holds no
 * other account: what this command copies out of the agents' side to read can be read by that
 * group. Without it a task whose checks run the work is not run with `--sandbox`.
 *
 * `--job` is the file a job of GitHub Actions wrote of itself (job.js). The report then names
 * that job, as the other files of the job's evidence do. It says which run the report is of
 * and nothing of how it was made: no figure qualifies for it.
 *
 * Each run has its own directory under --scratch (the OS temp directory by default) for its
 * workspace, Orrery store and home directories, removed afterwards unless --keep. Nothing here
 * touches a real Orrery store. docs/performance/memory-benchmark/README.md describes the tasks,
 * arms, configurations and the report.
 */
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { open } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, isAbsolute, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { ARMS } from "./arms.js";
import { BENCHMARK_DIR, loadDefinitions } from "./definitions.js";
import { runBenchmark } from "./harness.js";
import { readJob } from "./job.js";
import { PROVIDERS } from "./provider-proxy.js";
import { sandboxSide } from "./side.js";
import { validateReport } from "./report.js";
import { summarize } from "./summarize.js";

const repo = resolve(dirname(fileURLToPath(import.meta.url)), "../../..");

function usage(message) {
  process.stderr.write(
    `${message}\nusage: run.js --task a[,b] --configuration a[,b] --arm a[,b] [--seeds 1,2] [--model agent=model] ` +
      `[--definitions DIR] [--agents DIR] [--scratch DIR] [--keep] [--request-timeout-ms N] [--stop-after-minutes N] [--orrery FILE] [--output FILE] ` +
      `[--proxy provider=SOCKET,STATE] [--sandbox STATE --sandbox-account ACCOUNT [--work-account ACCOUNT]] [--job FILE] [--summary] [--verbose]\n`,
  );
  process.exit(2);
}

let args;
try {
  args = parseArgs({
    options: {
      task: { type: "string" },
      configuration: { type: "string" },
      arm: { type: "string" },
      seeds: { type: "string", default: "1" },
      model: { type: "string", multiple: true, default: [] },
      definitions: { type: "string", multiple: true, default: [] },
      agents: { type: "string" },
      scratch: { type: "string" },
      sandbox: { type: "string" },
      "sandbox-account": { type: "string" },
      "work-account": { type: "string" },
      keep: { type: "boolean", default: false },
      "request-timeout-ms": { type: "string" },
      "stop-after-minutes": { type: "string" },
      "orrery": { type: "string", default: resolve(repo, "packages/cli/dist/main.js") },
      output: { type: "string" },
      proxy: { type: "string", multiple: true, default: [] },
      job: { type: "string" },
      summary: { type: "boolean", default: false },
      verbose: { type: "boolean", default: false },
    },
  }).values;
} catch (error) {
  usage(error.message);
}
const list = (value) =>
  (value ?? "")
    .split(",")
    .map((part) => part.trim())
    .filter(Boolean);
const definitionDirs = [BENCHMARK_DIR, ...args.definitions.map((dir) => resolve(dir))];
const definitions = loadDefinitions(definitionDirs);
const pick = (flag, known) => {
  const ids = list(args[flag]);
  if (ids.length === 0) usage(`--${flag} is required (one of ${[...known.keys()].join(", ")})`);
  for (const id of ids) if (!known.has(id)) usage(`unknown ${flag} ${id} (one of ${[...known.keys()].join(", ")})`);
  return ids;
};
const tasks = pick("task", definitions.tasks);
const configurations = pick("configuration", definitions.configurations);
const arms = pick("arm", ARMS);
const seeds = list(args.seeds).map(Number);
if (seeds.length === 0 || seeds.some((seed) => !Number.isInteger(seed) || seed < 0))
  usage("--seeds takes whole numbers");
const models = {};
for (const entry of args.model) {
  const at = entry.indexOf("=");
  if (at <= 0 || at === entry.length - 1) usage("--model takes agent=model");
  models[entry.slice(0, at)] = entry.slice(at + 1);
}
const proxies = {};
for (const entry of args.proxy) {
  const [, provider, socketPath, stateFile] = /^([a-z]+)=([^,]+),([^,]+)$/.exec(entry) ?? [];
  if (!provider || !Object.hasOwn(PROVIDERS, provider))
    usage(`--proxy takes provider=SOCKET,STATE, with a provider of ${Object.keys(PROVIDERS).join(", ")}`);
  if (!isAbsolute(socketPath) || !isAbsolute(stateFile)) usage("--proxy takes absolute paths");
  if (Object.hasOwn(proxies, provider)) usage(`--proxy names ${provider} twice`);
  proxies[provider] = { socketPath, stateFile };
}
let side;
if (args["work-account"] !== undefined && args.sandbox === undefined)
  usage("--work-account is for the agents in a sandbox: it goes with --sandbox");
if (args.sandbox !== undefined || args["sandbox-account"] !== undefined) {
  if (!args.sandbox || !args["sandbox-account"]) usage("--sandbox and --sandbox-account are given together");
  // The runs' directories are made inside, so where they go has to be said: the default is
  // this account's own temporary directory, which is not there.
  if (!args.scratch) usage("--sandbox needs --scratch, a directory of the sandbox's account that is writable inside");
  if (!isAbsolute(args.sandbox) || !isAbsolute(args.scratch)) usage("--sandbox and its --scratch take absolute paths");
  try {
    side = sandboxSide({
      stateDir: args.sandbox,
      account: args["sandbox-account"],
      base: resolve(args.scratch),
      work: args["work-account"],
    });
  } catch (error) {
    usage(error.message);
  }
}
let job = null;
try {
  if (args.job !== undefined) job = readJob(resolve(args.job));
} catch {
  // Why it names none is said without the file or its text (job.js), and is not needed here.
  usage("--job does not name a job");
}
const requestTimeoutMs = args["request-timeout-ms"] === undefined ? undefined : Number(args["request-timeout-ms"]);
if (requestTimeoutMs !== undefined && !(Number.isInteger(requestTimeoutMs) && requestTimeoutMs > 0))
  usage("--request-timeout-ms takes a positive whole number");
const stopAfter = args["stop-after-minutes"];
if (stopAfter !== undefined && !/^(?:0|[1-9][0-9]{0,3})$/.test(stopAfter))
  usage("--stop-after-minutes takes a whole number of minutes, from 0 to 9999");
const cli = resolve(args["orrery"]);
if (!existsSync(cli)) usage(`${cli} is missing; run \`pnpm run build\` first`);

const git = (...parts) => {
  try {
    return execFileSync("git", parts, { cwd: repo, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
  } catch {
    return undefined;
  }
};
const commit = git("rev-parse", "HEAD");
const status = commit === undefined ? undefined : git("status", "--porcelain");

const report = await runBenchmark({
  definitionDirs,
  tasks,
  configurations,
  arms,
  seeds,
  models,
  proxies,
  job,
  ...(args.agents === undefined ? {} : { agentsDir: resolve(args.agents) }),
  scratch: resolve(args.scratch ?? tmpdir()),
  ...(side ? { side } : {}),
  keep: args.keep,
  verbose: args.verbose,
  ...(requestTimeoutMs === undefined ? {} : { requestTimeoutMs }),
  ...(stopAfter === undefined ? {} : { stopAfterMinutes: Number(stopAfter) }),
  // A checkout that cannot say which commit it is leaves this empty, and every run then fails as
  // missing a version: a number from an unknown Orrery cannot be compared with anything.
  orrery: { command: [process.execPath, cli], commit, dirty: status === undefined ? undefined : status !== "" },
  log: (line) => process.stderr.write(`${new Date().toISOString()} ${line}\n`),
});

const problems = validateReport(report);
const json = `${JSON.stringify(report, null, 2)}\n`;
if (args.output) {
  const file = await open(resolve(args.output), "wx");
  await file.writeFile(json);
  await file.close();
} else process.stdout.write(json);
if (args.summary) process.stderr.write(`\n${summarize([report])}\n`);
if (problems.length) {
  process.stderr.write(
    `The report does not match its schema:\n${problems.map((problem) => `  ${problem}`).join("\n")}\n`,
  );
  process.exitCode = 1;
} else if (report.runs.some((run) => run.status !== "complete")) {
  process.stderr.write("A run did not complete; see `failure` in the report.\n");
  process.exitCode = 1;
}
