/**
 * The judge lab's command (README.md): asks every setup every case, several times, and compares them.
 *
 *   pnpm run judge:lab --setups production,jev-choice --set tune --repeats 3 --budget-usd 1
 *   pnpm run judge:lab --setups all --dry-run        what would run and what it could cost; sends nothing
 *
 * Keys come from the environment (setup.js names them) and are read only inside the sender. JUDGE_LAB_CUSTOM may hold
 * more setups as YAML. The report goes to --out, and to the job summary in Actions.
 */
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { createHttpsJudgeSender } from "../../packages/agents/src/review-judge/https-sender.ts";
import { plainRuleProviderSenderOptions } from "../../packages/agents/src/review-judge/plain-rule-providers.ts";
import { JUDGE_SECRET_CREDENTIAL_KIND } from "../../packages/agents/src/review-judge/secret-credentials.ts";
import { askCase, createBudget } from "./ask.js";
import { SETS } from "./cases.js";
import { compare, markdown, measure, rank, thresholds } from "./report.js";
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

/** What a run was asked for, checked. `production` always runs, first: everything is compared with it. */
export function planRun({
  setups: names = "production",
  custom = "",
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
  for (const name of new Set(["production", ...saved])) {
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
  return { problems, set, setName, setups, repeats: times, budgetUsd };
}

/** Delivers one request body to the setup's provider through the reviewed HTTPS sender. Null without a key. */
export function senderFor(setup, env) {
  const { url, key, shape } = PROVIDERS[setup.provider];
  if (!env[key]) return null;
  const options = plainRuleProviderSenderOptions(shape === "anthropic" ? "anthropic" : "openai-compatible");
  const built = createHttpsJudgeSender({ destination: url, ...options });
  if (built.status !== "ready") throw new Error(`invalid sender for ${setup.provider}`);
  const credential = { kind: JUDGE_SECRET_CREDENTIAL_KIND, destination: url, reveal: () => env[key] };
  return (body, signal) => built.sender.send({ frame: body, credential, signal, maxResponseBytes: 256 * 1024 });
}

/** Runs `job` over `items`, a few at a time, until all are done or one returns null. */
async function pool(items, job) {
  const out = [];
  const queue = [...items];
  let stopped = false;
  await Promise.all(
    Array.from({ length: AT_ONCE }, async () => {
      while (!stopped && queue.length > 0) {
        const result = await job(queue.shift());
        if (result === null) stopped = true;
        else out.push(result);
      }
    }),
  );
  return out;
}

/** Runs a plan. `sender(setup)` is `senderFor` outside tests. Setups go one after another, so their times are fair. */
export async function runLab(plan, { sender, log = () => {}, wait }) {
  const budget = createBudget(plan.budgetUsd);
  const rows = [];
  const skipped = [];
  let stopped;
  for (const setup of plan.setups) {
    if (stopped) {
      skipped.push({ id: setup.id, why: stopped });
      continue;
    }
    const send = sender(setup);
    if (!send) {
      skipped.push({ id: setup.id, why: `no ${PROVIDERS[setup.provider].key}` });
      // Without the baseline there is nothing to compare with, so nothing more is paid for.
      if (setup.id === "production") stopped = "production was not measured";
      continue;
    }
    const asks = Array.from({ length: plan.repeats }, () => plan.set.cases).flat();
    const results = await pool(asks, (evalCase) => askCase({ setup, evalCase, send, budget, wait }));
    const metrics = measure(setup, results, asks.length);
    rows.push({ setup, results, metrics, thresholds: thresholds(results) });
    if (setup.id === "production" && !metrics.measured) stopped = "production was not measured";
    if (budget.overrun) stopped = "a request cost more than was held for it";
    log(`${setup.id}: asked ${results.length} of ${asks.length}, $${budget.spent.toFixed(4)} so far`);
  }
  const baseline = rows.find((r) => r.setup.id === "production");
  for (const row of rows) if (baseline && row !== baseline) row.comparison = compare(baseline.results, row.results);
  const notes = Object.fromEntries(plan.set.cases.map((c) => [c.id, c.note]));
  return {
    set: { version: plan.set.version, digest: plan.set.digest, cases: plan.set.cases.length },
    holdout: plan.setName === "holdout",
    repeats: plan.repeats,
    budgetUsd: plan.budgetUsd,
    overrun: budget.overrun,
    // Production was measured, and so was something to set beside it (or production was all that was asked for).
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
    rows: rank(rows).map(({ setup, metrics, comparison, results, thresholds: at }) => ({
      setup,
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
      set: { type: "string" },
      repeats: { type: "string" },
      "budget-usd": { type: "string" },
      out: { type: "string" },
      "dry-run": { type: "boolean" },
    },
  });
  const plan = planRun({ ...values, budgetUsd: values["budget-usd"], custom: process.env.JUDGE_LAB_CUSTOM });
  if (plan.problems.length > 0) {
    console.error(plan.problems.map((p) => `judge lab: ${p}`).join("\n"));
    process.exitCode = 2;
    return;
  }
  const calls = plan.set.cases.length * plan.repeats;
  for (const setup of plan.setups) {
    const { key } = PROVIDERS[setup.provider];
    const ready = process.env[key] ? "" : `, will not run: no ${key}`;
    console.log(
      `${setup.id}: ${setup.model}, ${calls} calls, estimated at most $${ceiling(plan, setup).toFixed(2)}${ready}`,
    );
  }
  if (values["dry-run"]) return;

  const run = await runLab(plan, { sender: (setup) => senderFor(setup, process.env), log: console.log });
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
