/**
 * Which configurations a job of the memory benchmark runs (#1392, step 5: "One-time setup" in
 * docs/performance/memory-benchmark/CREDENTIALS.md). A job runs a configuration only when
 * every agent of it can be answered and priced: a proxy was started for the agent's provider,
 * which a job does only where that provider's key and a spend ceiling are set, and the price
 * file has the model the agent asks for, which a proxy forwards no call without. Every other
 * configuration is NOT RUN, by name and with the reason, so that a run nobody could have made
 * is never taken for one that was made, and a job with no key at all says that it ran nothing.
 *
 *   node tools/benchmarks/memory/plan.js --every-provider
 *
 * prints one line: the providers, separated by commas, that an agent of a configuration would
 * be answered by if a proxy were started for every provider. A job asks that before it starts
 * a proxy, and starts none for a provider that is not among them. The line is empty where
 * there is none.
 *
 *   node tools/benchmarks/memory/plan.js --providers anthropic,openai [--smoke] [--job job.json] --out plan.json
 *
 * writes the plan of a job that started a proxy for each of those providers (a list of names,
 * which may be empty), and prints it for a person: what runs, and what is NOT RUN and why.
 * The configurations looked at are the ones the gate file names (gate.js), and the tasks are
 * the suite's: every task of a kind the gate names. It does not write over a file.
 *
 *   { "job": {...},
 *     "started": ["<provider>", ...],
 *     "run": ["<configuration>", ...],
 *     "notRun": [{ "configuration", "why" }, ...],
 *     "providers": ["<provider>", ...],
 *     "tasks": ["<task>", ...], "arms": [...], "seeds": [...] }
 *
 * With `--smoke` it is the plan of a smoke run started by hand (#1400, #1389): `SMOKE_CONFIGURATIONS`
 * only (Claude's; every other configuration is NOT RUN for that reason), and only `SMOKE_TASKS`
 * under `SMOKE_ARMS` with one seed, so what changed in the suite or its arms can be seen
 * against the hosted models for some dollars before the schedule pays for it. Such a plan
 * says `"smoke": true` after `started`; any other plan has no `smoke`. A smoke run never counts
 * toward the gate, which reads only runs the schedule started.
 *
 * `started` are the providers it was told of, `providers` the ones an agent of a
 * configuration that runs is answered by: the proxies the run is given. `job` is there when
 * the job's file was given (job.js), and is that file's content.
 *
 *   node tools/benchmarks/memory/plan.js --of plan.json [--job job.json] --say run
 *
 * prints one line: the plan's `run`, `providers`, `tasks`, `arms` or `seeds`, separated by
 * commas, for a step that has to hand them on. **Nothing of the file is printed.** The file is
 * asked two things: that it names the job (and names none where no job's file is given), and
 * which providers it says a proxy was started for, each of which has to be a provider's name.
 * The plan is then made again from this checkout, and the file has to be that plan, whole:
 * every field, in its order, and no other. So what is printed is what this checkout says. A
 * file that is anything else is no plan: the program says which of those it failed, prints no
 * list and ends with 1.
 *
 * It reads the definitions, the price file and the gate file of this checkout, and the files
 * it is given. It reads no key, no environment variable and nothing of a proxy: a provider is
 * started because it is told so. The plan is a record of what a job meant to run. It is no
 * evidence of what ran, and nothing qualifies by it.
 *
 * It ends with 0 when it did what it was asked, whatever the plan runs, with 1 when it could
 * not, and with 2 when it was not called as above. Nothing of an error is printed: a file
 * that could not be read or written gets a code of a fixed list (sandbox/stopped.js).
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { BENCHMARK_DIR, loadDefinitions } from "./definitions.js";
import { loadGate } from "./gate.js";
import { readJob, sameJob } from "./job.js";
import { ordinaryFile } from "./ordinary-file.js";
import { PROVIDERS } from "./provider-proxy.js";
import { code } from "./sandbox/stopped.js";

/**
 * The arms a scheduled job runs: the two baselines and Orrery's two arms, the gate's candidates
 * (#1400). Orrery's arms joined after one smoke run showed them working against the hosted model.
 */
export const PLANNED_ARMS = ["no-memory", "agent-memory", "orrery-memory", "both"];
/**
 * What a smoke run runs (#1389): the two baselines on every task of the suite, one seed, which
 * shows whether tasks that changed tell the arms apart before the schedule's runs count on them.
 * The tasks are in the order they are run in. The last is the one that changed least, since the
 * runs the ceiling refuses, where it refuses any, are the last ones.
 */
export const SMOKE_TASKS = [
  "drift-config-location",
  "drift-date-format",
  "drift-logging",
  "history-fs-wrapper",
  "history-injected-clock",
  "history-named-exports",
  "leak-other-person",
  "leak-other-repository",
  "preference-changelog",
  "preference-result-objects",
  "preference-test-habit",
  "leak-other-person-other-repository",
];
export const SMOKE_ARMS = ["no-memory", "agent-memory"];
export const SMOKE_SEEDS = [1];
/** The one configuration a smoke run runs: Claude's (#1400). */
export const SMOKE_CONFIGURATIONS = ["claude-code"];
/** The lists of a plan that `--say` prints. */
export const SAID = ["run", "providers", "tasks", "arms", "seeds"];
/** The most of a plan's file that is read. */
export const PLAN_BYTES = 1024 * 1024;

export const USAGE =
  "usage: plan.js --every-provider | plan.js --providers a[,b] [--smoke] [--job <file>] --out <file> | " +
  `plan.js --of <file> [--job <file>] --say <${SAID.join("|")}>\n`;

const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
/** The providers a proxy can be started for, in the one order a plan lists them in. */
const KNOWN = Object.keys(PROVIDERS);
/** Whether `value` is a list of providers' names, none twice. */
const isProviders = (value) =>
  Array.isArray(value) &&
  value.every((each) => typeof each === "string" && Object.hasOwn(PROVIDERS, each)) &&
  new Set(value).size === value.length;

/**
 * The plan of a job that started a proxy for each of `providers`. `definitions` are the
 * loaded definitions, `prices` the price file's content and `gate` the loaded gate file.
 * Throws where `providers` is not a list of providers' names, none twice. `smoke`: the plan of a
 * smoke run.
 */
export function plan({ definitions, prices, gate, providers, smoke = false }) {
  if (!isProviders(providers)) throw new Error("a proxy can be started for a provider, once, and for nothing else");
  const priced = (provider, model) =>
    isRecord(prices) && isRecord(prices[provider]) && Object.hasOwn(prices[provider], model);
  const run = [];
  const notRun = [];
  for (const id of [...gate.configurations.mustPass, ...gate.configurations.noRegression]) {
    const configuration = definitions.configurations.get(id);
    if (!configuration) {
      notRun.push({ configuration: id, why: "the gate names it and no configuration of that name is defined" });
      continue;
    }
    if (smoke && !SMOKE_CONFIGURATIONS.includes(id)) {
      notRun.push({ configuration: id, why: `a smoke run runs ${SMOKE_CONFIGURATIONS.join(", ")} only` });
      continue;
    }
    const why = [];
    for (const agentId of [...new Set(Object.values(configuration.roles))]) {
      const agent = definitions.agents.get(agentId);
      if (!Object.hasOwn(PROVIDERS, agent.provider))
        why.push(`its agent ${agentId} is answered by no provider (${agent.provider})`);
      // A model without a price is the reason whatever was started: no proxy is started for
      // a provider nothing could be run with, and one that was would forward no call for it.
      else if (!priced(agent.provider, agent.model))
        why.push(`the price file has no ${agent.provider} model ${agent.model}, which its agent ${agentId} asks for`);
      else if (!providers.includes(agent.provider))
        why.push(`no proxy was started for ${agent.provider}, which its agent ${agentId} is answered by`);
    }
    if (why.length > 0) notRun.push({ configuration: id, why: why.join("; ") });
    else run.push(id);
  }
  const used = new Set(
    run.flatMap((id) =>
      Object.values(definitions.configurations.get(id).roles).map(
        (agentId) => definitions.agents.get(agentId).provider,
      ),
    ),
  );
  const suite = [...definitions.tasks.values()]
    .filter((task) => gate.suite.kinds.includes(task.kind))
    .map((task) => task.id)
    .sort();
  return {
    started: KNOWN.filter((provider) => providers.includes(provider)),
    ...(smoke ? { smoke: true } : {}),
    run,
    notRun,
    providers: KNOWN.filter((provider) => used.has(provider)),
    // A smoke task that is not in the suite is not run: the smoke is of the suite.
    tasks: smoke ? SMOKE_TASKS.filter((id) => suite.includes(id)) : suite,
    arms: smoke ? SMOKE_ARMS : PLANNED_ARMS,
    seeds: smoke ? SMOKE_SEEDS : Array.from({ length: gate.suite.minSeedsPerTask }, (_, i) => i + 1),
  };
}

/** A plan for a person: what runs, and what is NOT RUN and why. */
export function render(made) {
  const lines = [];
  if (made.run.length === 0) lines.push("NOT RUN: no configuration of the benchmark can be run in this job.");
  else
    lines.push(
      `${made.smoke ? "Smoke run, which never counts toward the gate. " : ""}Runs: ${made.run.join(", ")} (${made.tasks.length} tasks, arms ${made.arms.join(", ")}, seeds ${made.seeds.join(", ")}).`,
    );
  for (const { configuration, why } of made.notRun) lines.push(`NOT RUN: ${configuration}: ${why}.`);
  return lines.join("\n");
}

/**
 * What is wrong with `content` as the plan of `job` (or of no job, where that is undefined)
 * that this checkout makes: a list of sentences, empty when it is that plan. `checkout` is
 * what `plan` takes but for the providers. With no problem, `made` is the plan made again.
 */
export function planOf(content, { job, checkout }) {
  if (!isRecord(content)) return { problems: ["the file does not hold a plan"] };
  const problems = [];
  // With a job's file the plan has to name that job, and without one it has to name none.
  if (job === undefined ? Object.hasOwn(content, "job") : !sameJob(content.job, job))
    problems.push("the plan is not of this job");
  if (!isProviders(content.started)) {
    problems.push("the plan does not say which providers a proxy was started for");
    return { problems };
  }
  // A plan is a smoke run's where it says so, in the one way this program writes it.
  if (Object.hasOwn(content, "smoke") && content.smoke !== true) {
    problems.push("the plan does not say whether it is a smoke run in the way this program writes it");
    return { problems };
  }
  const made = plan({ ...checkout, providers: content.started, smoke: content.smoke === true });
  // The whole of it, as this program writes it: every field, in its order, and no other.
  const rest = Object.fromEntries(Object.entries(content).filter(([field]) => field !== "job"));
  if (JSON.stringify(rest) !== JSON.stringify(made))
    problems.push("the plan is not the one this checkout makes of the providers it says a proxy was started for");
  return problems.length > 0 ? { problems } : { problems, made };
}

/** The definitions, the price file's content and the gate file of this checkout. */
const ofCheckout = () => ({
  definitions: loadDefinitions(),
  prices: JSON.parse(readFileSync(join(BENCHMARK_DIR, "prices.json"), "utf8")),
  gate: loadGate(),
});

/** What the program is asked with `argv`: see `main`. */
function asked(argv, checkout) {
  const usage = { status: 2, out: "", err: USAGE };
  const no = (sentence) => ({ status: 1, out: "", err: `${sentence}\n` });
  let values = {};
  try {
    ({ values } = parseArgs({
      args: argv,
      options: {
        "every-provider": { type: "boolean" },
        providers: { type: "string" },
        of: { type: "string" },
        job: { type: "string" },
        out: { type: "string" },
        say: { type: "string" },
        smoke: { type: "boolean" },
      },
    }));
  } catch {
    // An option that is none, or a word that is no option: nothing was asked, and the usage below.
  }
  const given = (...names) => names.every((name) => values[name] !== undefined);
  const only = (...names) => Object.keys(values).every((name) => names.includes(name));
  const every = given("every-provider") && only("every-provider");
  const writes = given("providers", "out") && only("providers", "job", "out", "smoke");
  const says = given("of") && only("of", "job", "say") && SAID.includes(values.say);
  if (!every && !writes && !says) return usage;
  const started = writes && values.providers !== "" ? values.providers.split(",") : [];
  if (!isProviders(started)) return usage;

  let job;
  if (values.job !== undefined) {
    try {
      job = readJob(values.job);
    } catch {
      return no("the job's file does not name a job");
    }
  }
  let from;
  try {
    from = checkout();
  } catch {
    return no("the definitions, the price file or the gate file of this checkout could not be read");
  }

  if (every) return { status: 0, out: `${plan({ ...from, providers: KNOWN }).providers.join(",")}\n`, err: "" };

  if (writes) {
    const made = plan({ ...from, providers: started, smoke: values.smoke === true });
    try {
      writeFileSync(values.out, `${JSON.stringify(job === undefined ? made : { job, ...made }, null, 2)}\n`, {
        flag: "wx",
      });
    } catch (error) {
      return no(`the plan was not written (${code(error?.code)})`);
    }
    return { status: 0, out: `${render(made)}\n`, err: "" };
  }

  let text;
  let stopped;
  try {
    text = ordinaryFile(values.of, PLAN_BYTES).toString("utf8");
  } catch (error) {
    stopped = code(error?.code);
  }
  if (stopped !== undefined) return no(`the file could not be read as a plan (${stopped})`);
  let content;
  try {
    content = JSON.parse(text);
  } catch {
    return no("the file could not be read as a plan (it is not JSON)");
  }
  const { problems, made } = planOf(content, { job, checkout: from });
  if (problems.length > 0) return no(problems.join("\n"));
  return { status: 0, out: `${made[values.say].join(",")}\n`, err: "" };
}

/**
 * The program: see the top of this file. `argv` are its arguments, and `checkout` reads what
 * it plans from. Returns `{ status, out, err }`: the status it ends with and what it prints.
 * An error it did not expect is not printed, in whole or in part.
 */
export function main(argv, { checkout = ofCheckout } = {}) {
  try {
    return asked(argv, checkout);
  } catch {
    return { status: 1, out: "", err: "plan.js ended on an error, which it does not print.\n" };
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const ended = main(process.argv.slice(2));
  process.stdout.write(ended.out);
  process.stderr.write(ended.err);
  process.exitCode = ended.status;
}
