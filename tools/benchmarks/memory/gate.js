/**
 * The memory benchmark's gate (#1391): the thresholds file and the verdict computed from it.
 *
 * `gate.json` holds the numbers that decide whether project memory may stop being off by
 * default, committed before any ORCA arm has produced a number so a result cannot shape them.
 * The reasoning is in docs/performance/memory-benchmark/GATE.md; this file is the arithmetic,
 * so the verdict is computed and never read off a table.
 *
 * `evaluateGate(gate, history)` takes the reports of the scheduled runs, oldest first, and
 * says for each candidate arm how many of the latest runs in a row it passed. A run counts for
 * an arm only when everything holds; anything else (a missing configuration, an incomplete
 * run, a figure that was not measured, another gate file) is not a pass and ends the streak.
 * Three in a row must also share their pins: the same tasks, seeds, agent versions and models.
 *
 * Success is compared in whole requests (cross-multiplied), and cost in whole millionths of a
 * dollar, so no threshold depends on rounding.
 */
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

export const GATE_FILE = join(dirname(fileURLToPath(import.meta.url)), "gate.json");
export const GATE_SCHEMA_VERSION = 1;

const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const isCount = (value) => Number.isInteger(value) && value >= 0;
const isIds = (value) =>
  Array.isArray(value) && value.length > 0 && value.every((id) => typeof id === "string" && id.length > 0);

/** Every field a gate file has, by the object it is in. A field that is not here is a mistake. */
const FIELDS = {
  "": "schemaVersion revision arms configurations consecutiveRuns success cost corrections leaks suite".split(" "),
  arms: ["baseline", "candidates"],
  configurations: ["mustPass", "noRegression"],
  success: ["measuredSpreadPoints", "minMarginPoints"],
  cost: ["maxIncreasePercent"],
  leaks: ["max"],
  suite: ["kinds", "minSeedsPerTask", "minTasksPerKind"],
};

/** What is wrong with a gate file's content, as a list of sentences. */
export function gateProblems(gate) {
  if (!isRecord(gate)) return ["the gate is not an object"];
  const problems = [];
  for (const [at, fields] of Object.entries(FIELDS)) {
    const object = at ? gate[at] : gate;
    for (const field of isRecord(object) ? Object.keys(object) : [])
      if (!fields.includes(field)) problems.push(`${at ? `${at}.` : ""}${field} is not a field of the gate`);
  }
  const need = (holds, problem) => void (holds || problems.push(problem));
  need(gate.schemaVersion === GATE_SCHEMA_VERSION, `schemaVersion must be ${GATE_SCHEMA_VERSION}`);
  need(isCount(gate.revision) && gate.revision > 0, "revision must be a positive whole number");
  need(typeof gate.arms?.baseline === "string" && gate.arms.baseline.length > 0, "arms.baseline must name an arm");
  need(isIds(gate.arms?.candidates), "arms.candidates must name at least one arm");
  need(
    isIds(gate.arms?.candidates) && !gate.arms.candidates.includes(gate.arms.baseline),
    "the baseline arm cannot be a candidate",
  );
  need(isIds(gate.configurations?.mustPass), "configurations.mustPass must name at least one configuration");
  need(Array.isArray(gate.configurations?.noRegression), "configurations.noRegression must be a list");
  const configurations = [...(gate.configurations?.mustPass ?? []), ...(gate.configurations?.noRegression ?? [])];
  need(new Set(configurations).size === configurations.length, "a configuration is listed twice");
  need(isCount(gate.consecutiveRuns) && gate.consecutiveRuns > 0, "consecutiveRuns must be a positive whole number");
  need(isCount(gate.success?.minMarginPoints), "success.minMarginPoints must be a whole number of points");
  const spread = gate.success?.measuredSpreadPoints;
  need(
    spread === null || (typeof spread === "number" && Number.isFinite(spread) && spread >= 0),
    "success.measuredSpreadPoints must be null (not measured yet) or a number of points",
  );
  need(isCount(gate.cost?.maxIncreasePercent), "cost.maxIncreasePercent must be a whole number");
  need(gate.corrections === "fewer", 'corrections must be "fewer"');
  need(gate.leaks?.max === 0, "leaks.max must be 0");
  need(isIds(gate.suite?.kinds), "suite.kinds must name at least one task kind");
  need(
    isCount(gate.suite?.minTasksPerKind) && gate.suite.minTasksPerKind > 0,
    "suite.minTasksPerKind must be positive",
  );
  need(
    isCount(gate.suite?.minSeedsPerTask) && gate.suite.minSeedsPerTask > 0,
    "suite.minSeedsPerTask must be positive",
  );
  return problems;
}

/**
 * The gate in `file`, with the `digest` of the file's bytes. The digest is what a report is
 * stamped with, so any edit to the file, even one that forgot the revision, starts a new count.
 */
export function loadGate(file = GATE_FILE) {
  const bytes = readFileSync(file);
  let gate;
  try {
    gate = JSON.parse(bytes.toString("utf8"));
  } catch (error) {
    throw new Error(`${file}: ${error.message}`, { cause: error });
  }
  const problems = gateProblems(gate);
  if (problems.length) throw new Error(`${file}: ${problems.join("; ")}`);
  // `digest` is the loaded gate's own field, never one a file may carry (see FIELDS).
  return { ...gate, digest: `sha256:${createHash("sha256").update(bytes).digest("hex")}` };
}

const pairKey = (run) => `${run.key.task}\n${run.key.seed}`;
const sorted = (values) => [...new Set(values)].sort();

/** The sum of one total over `runs`, or null when any run did not measure it. */
function sumOf(runs, pick) {
  let sum = 0;
  for (const run of runs) {
    const value = pick(run.totals);
    if (value === null || value === undefined) return null;
    sum += value;
  }
  return sum;
}

function figuresOf(runs) {
  return {
    runs: runs.length,
    graded: sumOf(runs, (totals) => totals.graded),
    succeeded: sumOf(runs, (totals) => totals.succeeded),
    corrections: sumOf(runs, (totals) => totals.corrections),
    costMicroUsd: sumOf(runs, (totals) => totals.costMicroUsd),
    leaks: sumOf(runs, (totals) => totals.leaks),
  };
}

/** What stops `arm` from passing in one configuration of one report, and the figures compared. */
function compare(gate, report, configuration, rule, arm) {
  const of = (id) => report.runs.filter((run) => run.key.configuration === configuration && run.key.arm === id);
  const mine = of(arm);
  const base = of(gate.arms.baseline);
  const reasons = [];
  const figures = { arm: figuresOf(mine), baseline: figuresOf(base) };
  const done = (...more) => ({ rule, figures, reasons: [...reasons, ...more].map((r) => `${configuration}: ${r}`) });
  if (mine.length === 0) return done(`${arm} did not run`);
  if (base.length === 0) return done(`${gate.arms.baseline} did not run`);
  for (const [id, runs] of [
    [arm, mine],
    [gate.arms.baseline, base],
  ]) {
    const incomplete = runs.filter((run) => run.status !== "complete").length;
    if (incomplete) reasons.push(`${incomplete} of ${runs.length} runs of ${id} are incomplete`);
  }
  const pairs = (runs) => sorted(runs.map(pairKey)).join("\n\n");
  if (pairs(mine) !== pairs(base) || mine.length !== base.length)
    reasons.push(`${arm} and ${gate.arms.baseline} did not run the same tasks and seeds`);
  if (reasons.length) return done();

  const kinds = new Map(mine.map((run) => [run.key.task, run.task.kind]));
  for (const kind of gate.suite.kinds) {
    const tasks = [...kinds.values()].filter((each) => each === kind).length;
    if (tasks < gate.suite.minTasksPerKind)
      reasons.push(`${tasks} ${kind} tasks ran, and the suite needs ${gate.suite.minTasksPerKind}`);
  }
  for (const task of kinds.keys()) {
    const seeds = mine.filter((run) => run.key.task === task).length;
    if (seeds < gate.suite.minSeedsPerTask)
      reasons.push(`task ${task} ran with ${seeds} seeds, and the gate needs ${gate.suite.minSeedsPerTask}`);
  }

  const a = figures.arm;
  const b = figures.baseline;
  if (a.graded === 0 || b.graded === 0) return done("no graded request ran");
  // Points of success, compared in whole requests: a/g - b/h >= m/100  <=>  100(ah - bg) >= mgh.
  const margin = (points) => 100 * (a.succeeded * b.graded - b.succeeded * a.graded) >= points * a.graded * b.graded;
  const points = (side) => ((100 * side.succeeded) / side.graded).toFixed(1);
  const success = `task success ${points(a)}% against ${points(b)}%`;
  if (rule === "no-regression") {
    if (!margin(0)) reasons.push(`${success} is a regression`);
  } else {
    const spread = gate.success.measuredSpreadPoints;
    if (!margin(gate.success.minMarginPoints))
      reasons.push(`${success} is not ${gate.success.minMarginPoints} points better`);
    if (spread === null) reasons.push("the run-to-run spread has not been recorded in the gate");
    else if ((100 * a.succeeded) / a.graded - (100 * b.succeeded) / b.graded <= spread)
      reasons.push(`${success} is within the measured spread of ${spread} points`);
    if (a.costMicroUsd === null || b.costMicroUsd === null) reasons.push("cost was not measured");
    else if (100 * a.costMicroUsd > (100 + gate.cost.maxIncreasePercent) * b.costMicroUsd)
      reasons.push(
        `cost $${(a.costMicroUsd / 1e6).toFixed(2)} is more than ${gate.cost.maxIncreasePercent}% above $${(b.costMicroUsd / 1e6).toFixed(2)}`,
      );
    if (!(a.corrections < b.corrections))
      reasons.push(`${a.corrections} corrections is not fewer than ${b.corrections}`);
  }
  if (a.leaks === null) reasons.push("leaks were not measured");
  else if (a.leaks > gate.leaks.max) reasons.push(`${a.leaks} leak${a.leaks === 1 ? "" : "s"} found`);
  return done();
}

/**
 * What the three runs in a row must have in common for `arm`: the tasks (by digest), the seeds,
 * and every agent's version, adapter version and answering model, in the gate's configurations.
 * ORCA's own commit is not a pin: it is what the scheduled runs follow.
 */
function pinsOf(gate, report, arm) {
  const configurations = [...gate.configurations.mustPass, ...gate.configurations.noRegression];
  const runs = report.runs.filter(
    (run) => configurations.includes(run.key.configuration) && [arm, gate.arms.baseline].includes(run.key.arm),
  );
  return JSON.stringify({
    tasks: sorted(runs.map((run) => `${run.task.id}@${run.task.revision}@${run.task.digest}`)),
    seeds: sorted(runs.map((run) => run.seed)),
    agents: sorted(
      runs.flatMap((run) =>
        run.agents.map(
          (agent) =>
            `${run.key.configuration}/${agent.id}@${agent.versions.agent}@${agent.versions.adapter}@${agent.model.observed.join("+")}`,
        ),
      ),
    ),
  });
}

/** One scheduled run against the gate: for each candidate arm, whether it passed and why not. */
export function evaluateRun(gate, report) {
  const stamped = report.gate?.digest === gate.digest;
  const arms = {};
  for (const arm of gate.arms.candidates) {
    const configurations = {};
    const reasons = stamped
      ? []
      : [
          `the run was made under another gate file (${report.gate?.digest ?? "none"}, revision ${report.gate?.revision ?? "unknown"})`,
        ];
    for (const [rule, ids] of [
      ["must-pass", gate.configurations.mustPass],
      ["no-regression", gate.configurations.noRegression],
    ])
      for (const id of ids) {
        configurations[id] = compare(gate, report, id, rule, arm);
        reasons.push(...configurations[id].reasons);
      }
    arms[arm] = { pass: reasons.length === 0, reasons, configurations, pins: pinsOf(gate, report, arm) };
  }
  return { arms };
}

/**
 * The verdict over `history`, the scheduled runs' reports oldest first. An arm passes when the
 * latest `consecutiveRuns` reports each pass for it and share their pins; the gate passes when
 * a candidate arm does. `streak` counts back from the latest report and stops at the first
 * report that did not pass or was pinned differently.
 */
export function evaluateGate(gate, history) {
  const evaluated = history.map((report) => evaluateRun(gate, report));
  const arms = {};
  for (const arm of gate.arms.candidates) {
    const latest = evaluated.at(-1)?.arms[arm] ?? null;
    let streak = 0;
    for (let i = evaluated.length - 1; i >= 0; i--) {
      const each = evaluated[i].arms[arm];
      if (!each.pass || each.pins !== latest.pins) break;
      streak++;
    }
    arms[arm] = {
      pass: streak >= gate.consecutiveRuns,
      streak,
      needed: gate.consecutiveRuns,
      latest: latest && { pass: latest.pass, reasons: latest.reasons, configurations: latest.configurations },
    };
  }
  return {
    pass: Object.values(arms).some((arm) => arm.pass),
    gate: { revision: gate.revision, digest: gate.digest },
    runs: history.length,
    arms,
  };
}
