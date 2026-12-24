/**
 * The judge lab's command (README.md): asks every setup every case, several times, and compares them.
 *
 *   pnpm run judge:lab --setups production,jev-choice --set tune --repeats 3 --budget-usd 1
 *   pnpm run judge:lab --setups all --dry-run        what would run and what it could cost; sends nothing
 *
 *   pnpm run judge:lab --baseline plan-claude-haiku --setups plan-codex-luna     on your own computer, with no API key
 *
 * Keys come from the environment (setup.js names them) and are read only inside the sender. JUDGE_LAB_CUSTOM may hold
 * more setups as YAML. The report goes to --out, and to the job summary in Actions.
 */
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { createHttpsJudgeSender } from "../../packages/agents/src/review-judge/https-sender.ts";
import {
  PLAIN_RULE_OUTPUT_SCHEMA,
  plainRuleProviderSenderOptions,
} from "../../packages/agents/src/review-judge/plain-rule-providers.ts";
import { JUDGE_SECRET_CREDENTIAL_KIND } from "../../packages/agents/src/review-judge/secret-credentials.ts";
import { askCase, createBudget } from "./ask.js";
import { SETS } from "./cases.js";
import { compare, markdown, measure, rank, thresholds } from "./report.js";
import { PLAN_AT_ONCE, openPlan } from "./plans.js";
import { PROVIDERS, loadSetup, parseSetups, savedSetups } from "./setup.js";

/** The largest estimated budget a run may be given. */
export const MAX_BUDGET_USD = 10;
const MAX_REPEATS = 10;
const AT_ONCE = 6;
/** About what the request's output schema and framing add, for the estimate a plan prints. */
const SCHEMA = " ".repeat(1_500);
const GATE = new URL("../../packages/agents/test/fixtures/plain-rule-eval/plain-rule-eval-v1.json", import.meta.url);

/** The set a name means. `gate` is the one the production judge has to pass (plain-rule-judge-eval.yml). */
export const setNamed = (name) =>
  name === "gate" ? JSON.parse(readFileSync(GATE, "utf8")) : Object.hasOwn(SETS, name) ? SETS[name] : undefined;

/**
 * What a run was asked for, checked. The baseline always runs, first: everything is compared with it. It is
 * `production` unless a person says otherwise on their own computer, where there may be a plan and no API key.
 */
export function planRun({
  setups: names = "production",
  custom = "",
  baseline = "production",
  set: setName = "tune",
  repeats = "3",
  budgetUsd: budget = "1",
}) {
  const problems = [];
  const set = setNamed(setName);
  if (!set) problems.push("set must be tune, holdout or gate");
  const times = Number(repeats);
  if (!Number.isInteger(times) || times < 1 || times > MAX_REPEATS) problems.push(`repeats must be 1..${MAX_REPEATS}`);
  const budgetUsd = Number(budget);
  if (!(budgetUsd > 0 && budgetUsd <= MAX_BUDGET_USD))
    problems.push(`budget-usd must be over 0 and at most ${MAX_BUDGET_USD}`);

  const wanted = names.split(/[\s,]+/).filter(Boolean);
  const saved = wanted.includes("all") ? savedSetups() : wanted;
  const setups = [];
  for (const name of new Set([baseline, ...saved])) {
    const loaded = loadSetup(name);
    problems.push(...loaded.problems);
    if (loaded.setup) setups.push(loaded.setup);
  }
  const typed = parseSetups(custom, "custom setup");
  problems.push(...typed.problems);
  for (const setup of typed.setups) {
    if (setups.some((s) => s.id === setup.id)) problems.push(`two setups are called '${setup.id}'`);
    setups.push(setup);
  }
  if (setups.length > 0 && setups[0].id !== baseline) problems.push("baseline must be a saved setup");
  return { problems, set, setName, baseline, setups, repeats: times, budgetUsd };
}

/**
 * How to ask a setup: `send` delivers one request body to its provider through the reviewed HTTPS sender; for a plan,
 * `take` waits for an agent (plans.js). Throws, saying why, when it cannot be asked here.
 */
export async function routeFor(setup, env, { anyBilling = false } = {}) {
  const { url, key, shape } = PROVIDERS[setup.provider];
  if (shape === "plan") return openPlan(setup, { env, anyBilling, schema: PLAIN_RULE_OUTPUT_SCHEMA });
  if (!env[key]) throw new Error(`no ${key}`);
  const options = plainRuleProviderSenderOptions(shape === "anthropic" ? "anthropic" : "openai-compatible");
  const built = createHttpsJudgeSender({ destination: url, ...options });
  if (built.status !== "ready") throw new Error(`invalid sender for ${setup.provider}`);
  const credential = { kind: JUDGE_SECRET_CREDENTIAL_KIND, destination: url, reveal: () => env[key] };
  const send = (body, signal) => built.sender.send({ frame: body, credential, signal, maxResponseBytes: 256 * 1024 });
  return { send, close: async () => {} };
}

/** Runs `job` over `items`, a few at a time, until all are done or one says `stop`, and why. */
async function pool(items, atOnce, job) {
  const out = [];
  const queue = [...items];
  let stop;
  await Promise.all(
    Array.from({ length: atOnce }, async () => {
      while (!stop && queue.length > 0) {
        const result = await job(queue.shift());
        if (result.stop) stop = result.stop;
        else out.push(result);
      }
    }),
  );
  return { results: out, stop };
}

/** Runs a plan. `route(setup)` is `routeFor` outside tests. Setups go one after another, so their times are fair. */
export async function runLab(plan, { route, log = () => {}, wait }) {
  const budget = createBudget(plan.budgetUsd);
  const rows = [];
  const skipped = [];
  let stopped;
  /** Subscriptions to ask nothing more of in this run, and why. Two setups can use the same one. */
  const ended = new Map();
  for (const setup of plan.setups) {
    const { subscription } = PROVIDERS[setup.provider];
    const why = stopped ?? ended.get(subscription);
    if (why) {
      skipped.push({ id: setup.id, why });
      if (setup.id === plan.baseline) stopped = `${plan.baseline} was not measured`;
      continue;
    }
    let open;
    try {
      open = await route(setup);
    } catch (error) {
      skipped.push({ id: setup.id, why: error.message });
      if (["usage-limit", "not-on-a-plan"].includes(error.cause?.code)) ended.set(subscription, error.message);
      // Without the baseline there is nothing to compare with, so nothing more is paid for.
      if (setup.id === plan.baseline) stopped = `${plan.baseline} was not measured`;
      continue;
    }
    const asks = Array.from({ length: plan.repeats }, () => plan.set.cases).flat();
    const { send, take, ownTools, billing } = open;
    const { results, stop } = await pool(asks, take ? PLAN_AT_ONCE : AT_ONCE, (evalCase) =>
      askCase({ setup, evalCase, send, take, budget, wait }),
    ).finally(() => open.close?.());
    const metrics = measure(setup, results, asks.length);
    if (take && stop) ended.set(subscription, stop);
    rows.push({ setup, results, stop, ownTools, billing, metrics, thresholds: thresholds(results) });
    if (setup.id === plan.baseline && !metrics.measured) stopped = `${plan.baseline} was not measured`;
    if (budget.overrun) stopped = "a request cost more than was held for it";
    log(`${setup.id}: asked ${results.length} of ${asks.length}, $${budget.spent.toFixed(4)} so far`);
  }
  const baseline = rows.find((r) => r.setup.id === plan.baseline);
  for (const row of rows) if (baseline && row !== baseline) row.comparison = compare(baseline.results, row.results);
  const notes = Object.fromEntries(plan.set.cases.map((c) => [c.id, c.note]));
  return {
    set: { version: plan.set.version, digest: plan.set.digest, cases: plan.set.cases.length },
    holdout: plan.setName === "holdout",
    repeats: plan.repeats,
    budgetUsd: plan.budgetUsd,
    overrun: budget.overrun,
    baseline: plan.baseline,
    // The baseline was measured, and so was something to set beside it (or it was all that was asked for).
    compared:
      baseline?.metrics.measured === true &&
      !budget.overrun &&
      (plan.setups.length === 1 || rows.some((r) => r !== baseline && r.metrics.measured)),
    spentUsd: budget.spent,
    rows,
    skipped,
    notes,
  };
}

/** The run as data, best first. A held-out run keeps its totals and leaves every case out, as its report does. */
export function runJson(run) {
  const { rows, notes: _notes, ...rest } = run;
  return {
    schema: "orrery-judge-lab/v1",
    ...rest,
    rows: rank(rows).map(({ setup, ownTools, billing, metrics, comparison, results, thresholds: at }) => ({
      setup,
      ...(ownTools ? { ownTools, billing } : {}),
      metrics,
      ...(run.holdout
        ? { comparison: comparison && { better: comparison.better.length, worse: comparison.worse.length } }
        : { comparison, thresholds: at, results }),
    })),
  };
}

/** What a plan would cost with every answer as long as its setup allows. Real runs should cost a small part of it. */
function ceiling(plan, setup) {
  const budget = createBudget(Infinity);
  for (const c of plan.set.cases) budget.hold(setup, setup.prompt + JSON.stringify([c.rules, c.action]) + SCHEMA);
  return budget.spent * plan.repeats;
}

async function main() {
  const { values } = parseArgs({
    options: {
      setups: { type: "string" },
      baseline: { type: "string" },
      set: { type: "string" },
      repeats: { type: "string" },
      "budget-usd": { type: "string" },
      out: { type: "string" },
      "allow-unverified-billing": { type: "boolean" },
      "dry-run": { type: "boolean" },
    },
  });
  const plan = planRun({ ...values, budgetUsd: values["budget-usd"], custom: process.env.JUDGE_LAB_CUSTOM });
  if (plan.problems.length > 0) {
    console.error(plan.problems.map((p) => `judge lab: ${p}`).join("\n"));
    process.exitCode = 2;
    return;
  }
  const anyBilling = values["allow-unverified-billing"] ?? false;
  const calls = plan.set.cases.length * plan.repeats;
  for (const setup of plan.setups) {
    const { key, tellsBilling } = PROVIDERS[setup.provider];
    const cost = key
      ? `estimated at most $${ceiling(plan, setup).toFixed(2)}`
      : tellsBilling
        ? "from your own plan's usage"
        : "on whatever the agent is signed in with, plan or API key";
    const ready =
      key && !process.env[key]
        ? `, will not run: no ${key}`
        : !key && !tellsBilling && !anyBilling
          ? ", will not run without --allow-unverified-billing"
          : "";
    console.log(`${setup.id}: ${setup.model}, ${calls} calls, ${cost}${ready}`);
  }
  if (values["dry-run"]) return;

  const run = await runLab(plan, { route: (setup) => routeFor(setup, process.env, { anyBilling }), log: console.log });
  const report = markdown(run);
  if (values.out) {
    mkdirSync(values.out, { recursive: true });
    writeFileSync(join(values.out, "judge-lab.json"), `${JSON.stringify(runJson(run), null, 2)}\n`);
    writeFileSync(join(values.out, "judge-lab.md"), report);
  }
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, report);
  console.log(`\n${report}`);
  // A setup that did badly is a result. A run that compared nothing, or cost more than its estimate, is a failure.
  if (!run.compared) process.exitCode = 1;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main();
