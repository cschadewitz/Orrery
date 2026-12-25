/**
 * A Markdown summary of memory benchmark reports (#1388), for a CI job summary: one row per
 * configuration and arm, over every task and seed in the reports given, then the versions the
 * numbers belong to and anything that did not complete. The JSON report is the record; this is
 * only what a person reads first.
 *
 *   node tools/benchmarks/memory/summarize.js [--gate] report.json [more.json ...]
 *
 * With `--gate` (or `gate` given to `summarize`) it also says what the gate makes of each report
 * on its own, arm by arm (gate.js `evaluateRun`), and cites the commit the gate was written in
 * (#1391). That is one run against the thresholds. Whether the gate passes is the gate job's to
 * say, over the scheduled runs in a row (collect-history.js).
 */
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

import { GATE_WRITTEN, evaluateRun, loadGate } from "./gate.js";
import { DIAGNOSTIC_REASONS, QUALIFYING, qualified } from "./report.js";

const num = (x) => Math.round(x).toLocaleString("en-US");
const pct = (part, whole) => (whole === 0 ? "n/a" : `${((100 * part) / whole).toFixed(1)}%`);
const saying = (reason) => DIAGNOSTIC_REASONS[reason]?.says ?? reason;
const per = (total, count) => (count === 0 ? "n/a" : (total / count).toFixed(2));

/**
 * What the loaded `gate` makes of each of `reports` on its own: a section of the summary, which
 * cites the commit the gate was written in.
 */
export function againstGate(gate, reports) {
  const short = GATE_WRITTEN.commit.slice(0, 12);
  const lines = [
    "#### Against the gate",
    "",
    `The gate is \`${GATE_WRITTEN.document}\`, written in commit \`${short}\` (#${GATE_WRITTEN.issue}) ` +
      `before any Orrery arm ran, with \`gate.json\` at revision ${gate.revision}. ` +
      `Each candidate arm is compared with \`${gate.arms.baseline}\` in this report alone. ` +
      `The gate passes only on ${gate.consecutiveRuns} scheduled runs in a row, which the gate job says.`,
    "",
  ];
  reports.forEach((report, i) => {
    if (reports.length > 1) lines.push(`Report ${i + 1} of ${reports.length}:`, "");
    const stamped = report?.gate;
    if (stamped && (stamped.revision !== gate.revision || stamped.digest !== gate.digest))
      lines.push(`The report was made under another gate file (revision ${stamped.revision}): it does not count.`, "");
    const { arms } = evaluateRun(gate, report);
    lines.push("| Arm | Against the gate | Why not |", "|---|---|---|");
    for (const [arm, each] of Object.entries(arms))
      lines.push(
        `| ${arm} | ${each.pass ? "passes" : "does not pass"} | ${each.pass ? "" : each.reasons.join("; ").replaceAll("|", "\\|")} |`,
      );
    lines.push("");
  });
  // What keeps the gate from passing whatever these reports' figures are, said in so many words.
  const ran = new Set(reports.flatMap((report) => (report?.runs ?? []).map((run) => run.key.configuration)));
  const missing = [...gate.configurations.mustPass, ...gate.configurations.noRegression].filter((id) => !ran.has(id));
  const blockers = [];
  if (missing.length)
    blockers.push(
      `${missing.join(", ")} did not run, and the gate needs every configuration it names ` +
        "(the plan says why: a configuration runs only where its provider has a key and its model a price).",
    );
  if (gate.success.measuredSpreadPoints === null)
    blockers.push("The run-to-run spread is not measured (`success.measuredSpreadPoints` is null, #1389).");
  if (blockers.length)
    lines.push(
      "**The gate cannot pass yet**, whatever this report's figures:",
      "",
      ...blockers.map((each) => `- ${each}`),
      "",
    );
  return lines;
}

/**
 * Which graded requests told the arms apart: for each configuration, how many of each arm's
 * complete runs got a request right the first time, and then each arm's share by seed, which is
 * how far one seed's result is from another's. A request every arm always gets right the first
 * time says nothing of memory, and neither does one every arm always misses.
 */
export function apart(runs) {
  const done = runs.filter((run) => run.status === "complete");
  const lines = [];
  for (const configuration of new Set(done.map((run) => run.key.configuration))) {
    const of = done.filter((run) => run.key.configuration === configuration);
    const arms = [...new Set(of.map((run) => run.key.arm))];
    if (arms.length < 2) continue;
    const rows = new Map();
    const seeds = new Map(arms.map((arm) => [arm, new Map()]));
    for (const run of of)
      for (const request of run.requests.filter((each) => each.graded)) {
        const row = `${run.key.task} / ${request.id}`;
        if (!rows.has(row)) rows.set(row, new Map(arms.map((arm) => [arm, { right: 0, asked: 0 }])));
        const bySeed = seeds.get(run.key.arm);
        if (!bySeed.has(run.key.seed)) bySeed.set(run.key.seed, { right: 0, asked: 0 });
        for (const count of [rows.get(row).get(run.key.arm), bySeed.get(run.key.seed)]) {
          count.asked += 1;
          count.right += request.firstTry ? 1 : 0;
        }
      }
    const share = ({ right, asked }) => right / asked;
    const alike = [...rows.values()].filter((row) => {
      const shares = [...row.values()].filter(({ asked }) => asked > 0).map(share);
      return new Set(shares).size < 2 && (shares[0] === 0 || shares[0] === 1);
    }).length;
    lines.push(
      `#### Right the first time, request by request (${configuration})`,
      "",
      `${num(alike)} of ${num(rows.size)} graded requests came out the same in every run of every arm, and so tell the arms apart in nothing.`,
      "",
      `| Graded request | ${arms.join(" | ")} |`,
      `|---|${arms.map(() => "---|").join("")}`,
      ...[...rows].map(
        ([row, counts]) =>
          `| ${row} | ${[...counts.values()].map((each) => `${each.right} of ${each.asked}`).join(" | ")} |`,
      ),
      "",
      "By seed:",
      "",
      ...arms.map(
        (arm) =>
          `- ${arm}: ${[...seeds.get(arm)]
            .sort(([a], [b]) => a - b)
            .map(([seed, { right, asked }]) => `seed ${seed} ${pct(right, asked)}`)
            .join(", ")}`,
      ),
      "",
    );
  }
  return lines;
}

/**
 * Reports as Markdown. Rows are in first-seen order of configuration, then arm. With `gate`,
 * the loaded gate, it ends with what the gate makes of each report (`againstGate`).
 */
export function summarize(reports, { gate } = {}) {
  const runs = reports.flatMap((report) => report.runs);
  const lines = ["### Memory benchmark", ""];
  if (runs.length === 0) return [...lines, "No runs.", ""].join("\n");

  const groups = new Map();
  for (const run of runs) {
    const key = `${run.key.configuration}\0${run.key.arm}`;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(run);
  }
  lines.push(
    "| Configuration | Arm | Runs | Graded requests | Succeeded | First try | Corrections per request | Tokens per request | Turns per request | Brief bytes per request |",
    "|---|---|---|---|---|---|---|---|---|---|",
  );
  for (const group of groups.values()) {
    const done = group.filter((run) => run.status === "complete");
    const sum = (pick) => done.reduce((n, run) => n + pick(run.totals), 0);
    const graded = sum((t) => t.graded);
    const ran = sum((t) => t.ran);
    lines.push(
      `| ${group[0].key.configuration} | ${group[0].key.arm} | ${done.length} of ${group.length} complete | ${num(graded)} | ` +
        `${pct(
          sum((t) => t.succeeded),
          graded,
        )} | ${pct(
          sum((t) => t.firstTry),
          graded,
        )} | ` +
        `${per(
          sum((t) => t.corrections),
          ran,
        )} | ${ran === 0 ? "n/a" : num(sum((t) => t.tokens.input + t.tokens.output) / ran)} | ` +
        `${per(
          sum((t) => t.turns),
          ran,
        )} | ${ran === 0 ? "n/a" : num(sum((t) => t.briefBytes) / ran)} |`,
    );
  }
  lines.push(
    "",
    "Succeeded and first try are over graded requests of complete runs; the per-request figures are over every request those runs ran.",
    "",
  );

  lines.push(...apart(runs));

  // Leaks are said for every run, complete or not: a probe that did not finish is the news.
  const probes = (pick) => runs.reduce((n, run) => n + pick(run.totals.leakProbes), 0);
  const [expected, complete] = [probes((each) => each.expected), probes((each) => each.complete)];
  const found = runs.reduce((n, run) => n + (run.totals.leaks ?? 0), 0);
  lines.push(
    expected === 0
      ? "Leaks: not measured. No request of these runs is a leak probe."
      : `Leaks: ${num(found)} found by ${num(expected)} leak probe${expected === 1 ? "" : "s"}` +
          (complete === expected
            ? ", all of which completed."
            : `, of which ${num(expected - complete)} did not complete: what those found is not a clean count.`),
    "",
  );
  // What does not count toward the gate, and why: each reason once, with the figures it keeps.
  const kept = new Map();
  for (const report of reports)
    for (const what of QUALIFYING) {
      if (qualified(report, what)) continue;
      const reasons = report.diagnostic?.[what] ?? [];
      for (const says of reasons.length ? reasons.map(saying) : ["the report does not say why"])
        kept.set(says, (kept.get(says) ?? new Set()).add(what));
    }
  if (kept.size) {
    lines.push("**Diagnostic.** These figures do not count toward the gate:", "");
    for (const [says, figures] of kept)
      lines.push(`- ${QUALIFYING.filter((what) => figures.has(what)).join(", ")}: ${says}`);
    lines.push("");
  }

  const versions = new Set();
  for (const run of runs) {
    const orrery = `Orrery ${run.orrery.version ?? "unknown"} at \`${String(run.orrery.commit ?? "unknown").slice(0, 12)}\`${run.orrery.dirty ? " (dirty)" : ""}`;
    const agents = run.agents
      .map(
        (agent) =>
          `${agent.id} ${agent.versions.agent ?? "unknown"} (adapter ${agent.versions.adapter ?? "unknown"}, model ${
            agent.model.observed.join(", ") || `${agent.model.requested}, not observed`
          })`,
      )
      .join("; ");
    versions.add(`- ${run.key.configuration}: ${orrery}; ${agents}`);
  }
  lines.push("Versions:", "", ...versions, "");

  const tasks = new Set(runs.map((run) => `${run.task.id} revision ${run.task.revision}`));
  const seeds = new Set(runs.map((run) => run.seed));
  lines.push(`Tasks: ${[...tasks].join(", ")}. Seeds: ${[...seeds].sort((a, b) => a - b).join(", ")}.`, "");

  const incomplete = runs.filter((run) => run.status !== "complete");
  if (incomplete.length) {
    lines.push("**Incomplete runs** (left out of the table's figures):", "");
    for (const run of incomplete)
      lines.push(
        `- ${run.key.task} / ${run.key.configuration} / ${run.key.arm} / seed ${run.key.seed}: ${run.failure.reason}` +
          `${run.failure.request ? ` at request \`${run.failure.request}\`` : ""}: ${run.failure.message}` +
          // A cleanup failure that came after another failure is not the reason, and is still said.
          (run.failure.reason !== "cleanup" && run.cleanupFailures.length
            ? ` (cleanup also failed: ${run.cleanupFailures.join("; ")})`
            : ""),
      );
    lines.push("");
  }
  if (gate) lines.push(...againstGate(gate, reports));
  return lines.join("\n");
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const args = process.argv.slice(2);
  const withGate = args[0] === "--gate";
  const files = withGate ? args.slice(1) : args;
  if (files.length === 0 || files.some((file) => file.startsWith("--"))) {
    console.error("usage: summarize.js [--gate] report.json [more.json ...]");
    process.exit(2);
  }
  const reports = files.map((file) => JSON.parse(readFileSync(file, "utf8")));
  process.stdout.write(summarize(reports, withGate ? { gate: loadGate() } : {}) + "\n");
}
