/**
 * The memory benchmark's gate (#1391): the thresholds file and the verdict computed from it.
 *
 * `gate.json` holds the numbers that decide whether project memory may stop being off by
 * default, first committed before any Orrery arm had produced a number so a result cannot shape them.
 * The reasoning is in docs/performance/memory-benchmark/GATE.md; this file is the arithmetic,
 * so the verdict is computed and never read off a table.
 *
 * `evaluateGate(gate, history)` takes the reports of the scheduled runs, oldest first, and
 * says for each candidate arm how many of the latest runs in a row it passed. A run counts for
 * an arm only when everything holds; anything else (a missing configuration, an incomplete
 * run, a figure that was not measured, another gate file, a run with no report) is not a pass
 * and ends the streak.
 *
 * The verdict is made of two things that are kept apart. One is the arithmetic: what the
 * figures of a report say against the thresholds (`compareRun`), and how many passes in a row
 * that makes (`streaksOf`). It says nothing of whether a report counts, and is exported so
 * that it can be tried on figures that are made up. The other is what counts (`evaluateRun`):
 * only a valid report (report.js `validateReport`) whose cost, leaks and grades all qualify.
 * `evaluateGate` is the two together, and there is no way to ask it for the arithmetic alone.
 *
 * **Whose word a report is.** A report counts by what it says: that it is valid, and that its
 * three figures qualify, which a report with evidence says where every row of its job's files
 * held (report.js, "Evidence"). Nothing here can tell whether the rows did hold: that is known
 * only to who made the report from the files. So `evaluateGate` is to be given no report but
 * one that was made again from its run's files, by this checkout's code, and the one program
 * that gives it a history does that for every run and takes no report's word
 * (collect-history.js, history.js `entryOf`, qualify.js `madeAgain`). Given reports that were
 * written by hand it says what they say, which is what its tests use it for.
 *
 * A comparison is between rows, not between sets. Within a report, a configuration's two arms
 * must each have exactly one run per task and seed, and the two runs of a task and seed must be
 * pinned alike: the same task revision and digest, the same agents, adapters and models. Three
 * in a row must also share their pins, row by row: what each configuration, arm, task and seed
 * was pinned to.
 *
 * Success is a graded request that was right the first time, compared in whole requests (cross-multiplied), and cost in whole millionths of a
 * dollar, so no threshold depends on rounding.
 *
 * Two things keep a figure from counting that was never really taken. "No leak" is a finding
 * only where the arm's runs have leak probes and every one of them completed: a run without a
 * probe has no leak count, and an incomplete probe's zero is not a clean count (report.js). And
 * a report counts only when its cost, leaks and grades all qualify, which means they were
 * collected outside the account that ran the agents; a report that does not say so for all
 * three, or that names a reason against one of them (report.js `qualified`), is diagnostic and
 * is never a pass. A report that is not a valid report is not compared at all: nothing is
 * computed from what it holds, and of what is wrong with it only the count is said.
 */
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { QUALIFYING, qualified, validateReport } from "./report.js";

export const GATE_FILE = join(dirname(fileURLToPath(import.meta.url)), "gate.json");
/**
 * Where the gate was written (#1391): the merge commit that put GATE.md and gate.json on main,
 * before any Orrery arm had produced a number. A summary of a report cites it (summarize.js), so
 * the criteria a result is read against are seen to be older than the result (#1400).
 */
export const GATE_WRITTEN = Object.freeze({
  issue: 1391,
  commit: "c7aa923dea4a38780e6c2490ac3c0193af184714",
  document: "docs/performance/memory-benchmark/GATE.md",
});
export const GATE_SCHEMA_VERSION = 2;

const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const isCount = (value) => Number.isInteger(value) && value >= 0;
const isIds = (value) =>
  Array.isArray(value) && value.length > 0 && value.every((id) => typeof id === "string" && id.length > 0);

/** Every field a gate file has, by the object it is in. A field that is not here is a mistake. */
const FIELDS = {
  "": "schemaVersion revision arms configurations consecutiveRuns success cost corrections leaks suite".split(" "),
  arms: ["baseline", "candidates"],
  configurations: ["mustPass", "noRegression"],
  success: ["counted", "measuredSpreadPoints", "minMarginPoints"],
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
  need(gate.success?.counted === "first-try", 'success.counted must be "first-try"');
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
const named = (run) => `task ${run.key.task}, seed ${run.key.seed}`;

/** What one run's task was: its id, its revision and the digest of its files. */
const taskPin = (run) => JSON.stringify([run.task.id, run.task.revision, run.task.digest]);

/** What answered in one run: each agent's version, its adapter's and the models that answered it. */
const agentsPin = (run) =>
  JSON.stringify(
    run.agents
      .map((agent) => [agent.id, agent.versions.agent, agent.versions.adapter, [...agent.model.observed].sort()])
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)),
  );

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
  // A run without a leak probe has no leak count, and that is not a count of none: the leaks of
  // a set of runs are those its probes found, next to how many probes there were and completed.
  const probing = runs.filter((run) => run.totals.leaks !== null && run.totals.leaks !== undefined);
  const probes = (pick) => runs.reduce((n, run) => n + (pick(run.totals.leakProbes ?? {}) ?? 0), 0);
  return {
    runs: runs.length,
    graded: sumOf(runs, (totals) => totals.graded),
    // Right without a correction. What was right in the end is not compared: one correction can
    // always put a graded request right, so that share is much the same in every arm.
    firstTry: sumOf(runs, (totals) => totals.firstTry),
    corrections: sumOf(runs, (totals) => totals.corrections),
    costMicroUsd: sumOf(runs, (totals) => totals.costMicroUsd),
    leakProbes: { expected: probes((each) => each.expected), complete: probes((each) => each.complete) },
    leaks: probing.length > 0 ? sumOf(probing, (totals) => totals.leaks) : null,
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
  // One row per task and seed in each arm: a repeated row would count one seed as several, and
  // weigh its requests more than once in the totals.
  const rowsOf = (runs) => {
    const rows = new Map();
    const repeats = [];
    for (const run of runs) {
      if (rows.has(pairKey(run))) repeats.push(run);
      else rows.set(pairKey(run), run);
    }
    return { rows, repeats };
  };
  const [my, their] = [rowsOf(mine), rowsOf(base)];
  for (const [id, { repeats }] of [
    [arm, my],
    [gate.arms.baseline, their],
  ])
    if (repeats.length)
      reasons.push(
        `${repeats.length} of ${id}'s rows repeat a task and seed that already has a row (the first is ${named(repeats[0])})`,
      );
  if (my.rows.size !== their.rows.size || [...my.rows.keys()].some((key) => !their.rows.has(key)))
    reasons.push(`${arm} and ${gate.arms.baseline} did not run the same tasks and seeds`);
  // The two runs of a task and seed are one comparison only when they were pinned alike.
  const both = [...my.rows].filter(([key]) => their.rows.has(key)).map(([key, run]) => [run, their.rows.get(key)]);
  for (const [pin, what] of [
    [taskPin, "on different revisions of the task"],
    [agentsPin, "with different agent, adapter or model versions"],
  ]) {
    const apart = both.filter(([run, other]) => pin(run) !== pin(other));
    if (apart.length)
      reasons.push(
        `${apart.length} of ${both.length} tasks and seeds compare ${arm} and ${gate.arms.baseline} ${what} (the first is ${named(apart[0][0])})`,
      );
  }
  // Any reason so far means the two arms cannot be compared, so their figures are not.
  const comparable = reasons.length === 0;

  const kinds = new Map(mine.map((run) => [run.key.task, run.task.kind]));
  for (const kind of gate.suite.kinds) {
    const tasks = [...kinds.values()].filter((each) => each === kind).length;
    if (tasks < gate.suite.minTasksPerKind)
      reasons.push(`${tasks} ${kind} tasks ran, and the suite needs ${gate.suite.minTasksPerKind}`);
  }
  for (const task of kinds.keys()) {
    const seeds = new Set(mine.filter((run) => run.key.task === task).map((run) => run.key.seed)).size;
    if (seeds < gate.suite.minSeedsPerTask)
      reasons.push(
        `task ${task} ran with ${seeds} seed${seeds === 1 ? "" : "s"}, and the gate needs ${gate.suite.minSeedsPerTask}`,
      );
  }
  if (!comparable) return done();

  const a = figures.arm;
  const b = figures.baseline;
  if (a.graded === 0 || b.graded === 0) return done("no graded request ran");
  // Points of success, compared in whole requests: a/g - b/h >= m/100  <=>  100(ah - bg) >= mgh.
  const margin = (points) => 100 * (a.firstTry * b.graded - b.firstTry * a.graded) >= points * a.graded * b.graded;
  const points = (side) => ((100 * side.firstTry) / side.graded).toFixed(1);
  const success = `first-try success ${points(a)}% against ${points(b)}%`;
  if (rule === "no-regression") {
    if (!margin(0)) reasons.push(`${success} is a regression`);
  } else {
    const spread = gate.success.measuredSpreadPoints;
    if (!margin(gate.success.minMarginPoints))
      reasons.push(`${success} is not ${gate.success.minMarginPoints} points better`);
    if (spread === null) reasons.push("the run-to-run spread has not been recorded in the gate");
    else if ((100 * a.firstTry) / a.graded - (100 * b.firstTry) / b.graded <= spread)
      reasons.push(`${success} is within the measured spread of ${spread} points`);
    if (a.costMicroUsd === null || b.costMicroUsd === null) reasons.push("cost was not measured");
    else if (100 * a.costMicroUsd > (100 + gate.cost.maxIncreasePercent) * b.costMicroUsd)
      reasons.push(
        `cost $${(a.costMicroUsd / 1e6).toFixed(2)} is more than ${gate.cost.maxIncreasePercent}% above $${(b.costMicroUsd / 1e6).toFixed(2)}`,
      );
    if (!(a.corrections < b.corrections))
      reasons.push(`${a.corrections} corrections is not fewer than ${b.corrections}`);
  }
  // No leak is a finding only where leaks were looked for, everywhere they were to be looked for.
  const { expected, complete } = a.leakProbes;
  if (expected === 0) reasons.push("leaks were not measured: no request of these runs is a leak probe");
  else if (complete < expected)
    reasons.push(`leaks were not measured: ${expected - complete} of ${expected} leak probes are incomplete`);
  if (a.leaks !== null && a.leaks > gate.leaks.max) reasons.push(`${a.leaks} leak${a.leaks === 1 ? "" : "s"} found`);
  return done();
}

/**
 * What the three runs in a row must have in common for `arm`: the rows compared in the gate's
 * configurations, each with what it was pinned to. A row is a configuration, an arm (this one or
 * the baseline), a task and a seed; its pins are the task's revision and digest and every agent's
 * version, adapter version and answering models. Two reports with the same tasks, seeds and
 * versions overall, held by other rows, are not the same comparison and do not share this.
 * Orrery's own commit is not a pin: it is what the scheduled runs follow.
 */
function pinsOf(gate, report, arm) {
  const configurations = [...gate.configurations.mustPass, ...gate.configurations.noRegression];
  return JSON.stringify(
    report.runs
      .filter(
        (run) => configurations.includes(run.key.configuration) && [arm, gate.arms.baseline].includes(run.key.arm),
      )
      .map((run) =>
        JSON.stringify([run.key.configuration, run.key.arm, run.key.task, run.key.seed, taskPin(run), agentsPin(run)]),
      )
      .sort(),
  );
}

/**
 * The arithmetic of one report against the gate: for each candidate arm, whether its figures
 * clear the thresholds and why not. This says nothing of whether the report counts, and is not
 * a verdict on it: `evaluateRun` is.
 */
export function compareRun(gate, report) {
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
 * A run of the history that has no report: `why` is the collector's own sentence for it
 * (history.js). It is in the history as a run that passed for no arm, so it ends a count of
 * runs in a row. The gate says of it that it has no report, and does not repeat why.
 */
export const uncounted = (why) => ({ uncounted: typeof why === "string" ? why : null });
const isUncounted = (entry) => isRecord(entry) && Object.hasOwn(entry, "uncounted");

/**
 * One scheduled run against the gate: for each candidate arm, whether it passed and why not.
 * `report` is the run's report, or `uncounted(why)` for a run that has none. A run with no
 * report, and a report that is not a valid report, does not pass and is not compared. A valid
 * report passes for an arm when its cost, leaks and grades all qualify and its figures clear
 * the thresholds.
 */
export function evaluateRun(gate, report) {
  const wrong = validateReport(report).length;
  if (isUncounted(report) || wrong) {
    const reasons = [
      isUncounted(report)
        ? "the run has no report that counts"
        : `the report is not a valid report (${wrong} wrong with it)`,
    ];
    return {
      arms: Object.fromEntries(
        gate.arms.candidates.map((arm) => [
          arm,
          { pass: false, reasons: [...reasons], configurations: {}, pins: null },
        ]),
      ),
    };
  }
  // What the account that ran the agents collected about itself is diagnostic, never a pass.
  const diagnostic = QUALIFYING.filter((what) => !qualified(report, what));
  const not = diagnostic.length ? [`the report is diagnostic: its ${diagnostic.join(", ")} do not qualify`] : [];
  const compared = compareRun(gate, report);
  return {
    arms: Object.fromEntries(
      Object.entries(compared.arms).map(([arm, each]) => [
        arm,
        { ...each, pass: each.pass && not.length === 0, reasons: [...not, ...each.reasons] },
      ]),
    ),
  };
}

/**
 * The streaks of `evaluated`, one entry per run, oldest first, each as `evaluateRun` or
 * `compareRun` gives it. An arm passes when the latest `consecutiveRuns` entries each pass for
 * it and share their pins; the gate passes when a candidate arm does. `streak` counts back
 * from the latest entry and stops at the first that did not pass or was pinned differently.
 * This is arithmetic over what it is given: whether a run counts is in the entries.
 */
export function streaksOf(gate, evaluated) {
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
    runs: evaluated.length,
    arms,
  };
}

/**
 * The verdict over `history`, the scheduled runs oldest first, each as its report or as
 * `uncounted(why)` where it has none: the streaks of what `evaluateRun` says of each. Only a
 * valid report whose figures all qualify can be a pass.
 */
export function evaluateGate(gate, history) {
  return streaksOf(
    gate,
    history.map((report) => evaluateRun(gate, report)),
  );
}
