/**
 * Which configurations a job of the memory benchmark runs (#1392, step 5: "One-time setup" in
 * docs/performance/memory-benchmark/CREDENTIALS.md). A job runs a configuration only when
 * every agent of it can be answered and priced: a proxy was started for the agent's provider,
 * which the job does only where that provider's key and a spend ceiling are set, and the price
 * file has the model the agent asks for, which a proxy forwards no call without. Every other
 * configuration is NOT RUN, by name and with the reason, so that a run nobody could have made
 * is never taken for one that was made, and a job with no key at all says that it ran nothing.
 *
 *   node tools/benchmarks/memory/plan.js --providers anthropic,openai [--out plan.json]
 *   node tools/benchmarks/memory/plan.js --every-provider
 *
 * `--providers` are the providers a proxy was started for: a list of names, which may be
 * empty. The configurations looked at are the ones the gate file names (gate.js), and the
 * tasks are the suite's: every task of a kind the gate names. The plan is written to `--out`
 * (not over a file) or to the standard output:
 *
 *   { "run": ["<configuration>", ...],
 *     "notRun": [{ "configuration", "why" }, ...],
 *     "providers": ["<provider>", ...],
 *     "tasks": ["<task>", ...], "arms": [...], "seeds": [...] }
 *
 * `providers` are the ones an agent of a configuration that runs is answered by: the proxies
 * the run is given. `--every-provider` is the plan there would be with a proxy for every
 * provider, and its `providers` are the ones a key could be used for at all. A job asks that
 * before it starts a proxy, and starts none for a provider that is not among them.
 *
 * It reads the definitions, the price file and the gate file of this checkout and nothing
 * else: no key, no environment variable, nothing of a proxy. It exits with 0 when it wrote a
 * plan, whatever the plan runs, with 1 when `--out` could not be written, and with 2 when it
 * was not called as above.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

import { ARMS } from "./arms.js";
import { BENCHMARK_DIR, loadDefinitions } from "./definitions.js";
import { loadGate } from "./gate.js";
import { PROVIDERS } from "./provider-proxy.js";

/** The arms a job runs today: the two baselines. ORCA's own arms are not built (#1400). */
export const PLANNED_ARMS = ["no-memory", "agent-memory"];

/**
 * The plan of a job that started a proxy for each of `providers`. `definitions` are the
 * loaded definitions, `prices` the price file's content and `gate` the loaded gate file.
 */
export function plan({ definitions, prices, gate, providers }) {
  for (const provider of providers)
    if (!Object.hasOwn(PROVIDERS, provider)) throw new Error(`no proxy can be started for ${JSON.stringify(provider)}`);
  const run = [];
  const notRun = [];
  for (const id of [...gate.configurations.mustPass, ...gate.configurations.noRegression]) {
    const configuration = definitions.configurations.get(id);
    if (!configuration) {
      notRun.push({ configuration: id, why: "the gate names it and no configuration of that name is defined" });
      continue;
    }
    const why = [];
    for (const agentId of [...new Set(Object.values(configuration.roles))]) {
      const agent = definitions.agents.get(agentId);
      if (!Object.hasOwn(PROVIDERS, agent.provider))
        why.push(`its agent ${agentId} is answered by no provider (${agent.provider})`);
      // A model without a price is the reason whatever was started: no proxy is started for
      // a provider nothing could be run with, and one that was would forward no call for it.
      else if (!Object.hasOwn(prices[agent.provider] ?? {}, agent.model))
        why.push(`the price file has no ${agent.provider} model ${agent.model}, which its agent ${agentId} asks for`);
      else if (!providers.includes(agent.provider))
        why.push(`no proxy was started for ${agent.provider}, which its agent ${agentId} is answered by`);
    }
    if (why.length > 0) notRun.push({ configuration: id, why: why.join("; ") });
    else run.push(id);
  }
  const tasks = [...definitions.tasks.values()]
    .filter((task) => gate.suite.kinds.includes(task.kind))
    .map((task) => task.id)
    .sort();
  for (const arm of PLANNED_ARMS) if (!ARMS.has(arm)) throw new Error(`there is no arm ${arm}`);
  const used = new Set(
    run.flatMap((id) =>
      Object.values(definitions.configurations.get(id).roles).map(
        (agentId) => definitions.agents.get(agentId).provider,
      ),
    ),
  );
  return {
    run,
    notRun,
    providers: Object.keys(PROVIDERS).filter((provider) => used.has(provider)),
    tasks,
    arms: PLANNED_ARMS,
    seeds: Array.from({ length: gate.suite.minSeedsPerTask }, (_, i) => i + 1),
  };
}

/** A plan for a person: what runs, and what is NOT RUN and why. */
export function render(made) {
  const lines = [];
  if (made.run.length === 0) lines.push("NOT RUN: no configuration of the benchmark can be run in this job.");
  else
    lines.push(
      `Runs: ${made.run.join(", ")} (${made.tasks.length} tasks, arms ${made.arms.join(", ")}, seeds ${made.seeds.join(", ")}).`,
    );
  for (const { configuration, why } of made.notRun) lines.push(`NOT RUN: ${configuration}: ${why}.`);
  return lines.join("\n");
}

function main() {
  let values;
  try {
    ({ values } = parseArgs({
      options: { providers: { type: "string" }, "every-provider": { type: "boolean" }, out: { type: "string" } },
    }));
    if ((values.providers === undefined) === (values["every-provider"] !== true))
      throw new Error("one of --providers and --every-provider is needed");
    if (!/^([a-z]+(,[a-z]+)*)?$/.test(values.providers ?? "")) throw new Error("--providers is a list of names");
  } catch (error) {
    process.stderr.write(`${error.message}\nusage: plan.js (--providers a[,b] | --every-provider) [--out FILE]\n`);
    process.exit(2);
  }
  const providers = values["every-provider"]
    ? Object.keys(PROVIDERS)
    : values.providers === ""
      ? []
      : values.providers.split(",");
  let made;
  try {
    made = plan({
      definitions: loadDefinitions(),
      prices: JSON.parse(readFileSync(join(BENCHMARK_DIR, "prices.json"), "utf8")),
      gate: loadGate(),
      providers,
    });
  } catch (error) {
    process.stderr.write(`${error.message}\n`);
    process.exit(2);
  }
  const text = `${JSON.stringify(made, null, 2)}\n`;
  if (values.out === undefined) process.stdout.write(text);
  else {
    try {
      writeFileSync(values.out, text, { flag: "wx" });
    } catch (error) {
      process.stderr.write(`the plan was not written: ${error.code ?? error.message}\n`);
      process.exit(1);
    }
    process.stdout.write(`${render(made)}\n`);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) main();
