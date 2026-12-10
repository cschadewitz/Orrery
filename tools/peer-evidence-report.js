// Renders the five-agent proof's evidence (#1856, written by `writeFiveAgentEvidence` in
// packages/testing/src/five-agents.ts) as the markdown report the operator guide links to
// (docs/peer-collaboration.md, "Evidence"). It says first what the evidence is (its level; today
// only `synthetic`, a driver against a PeerService, which is not a native five-agent
// qualification), then one row per run with its status, one row per required case with how many
// runs passed, failed or skipped it and why, where each delivery ended, and every invariant that
// did not hold. A run that skipped a required case is `incomplete`, never passed. The figures are
// the test's size; the report makes no latency promise, and says so.
//
// Usage:
//   ORRERY_PEER_EVIDENCE=/tmp/peer-evidence.json pnpm exec vitest run packages/testing/test/five-agents-1856.test.ts
//   node tools/peer-evidence-report.js /tmp/peer-evidence.json [--out report.md]
// Exit status: 0 every run passed, 1 a run failed, 3 none failed but a run is incomplete, 2 usage.
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const STATES = ["pending", "claimed", "received", "acknowledged", "expired", "cancelled", "undeliverable", "failed"];

/** What each level of evidence is, in the report's words. */
const LEVELS = {
  synthetic:
    "Synthetic: a driver calls a PeerService directly, with no agent processes, daemon transport or tunnel. It checks the mailbox's contract under the faults. It is not a native five-agent qualification of an installed Orrery.",
};

/** A table cell: never a raw pipe or line break, which would split the row. */
const cell = (value) => String(value).replaceAll("|", "\\|").replaceAll("\n", " ");

const STATUS_WORD = { passed: "passed", failed: "**failed**", incomplete: "*incomplete*" };

/** The worst status across runs: failed, then incomplete, then passed. */
export function overallStatus(runs) {
  if (runs.some((run) => run.status === "failed")) return "failed";
  if (!runs.length || runs.some((run) => run.status !== "passed")) return "incomplete";
  return "passed";
}

/**
 * The report, as markdown. Throws on a document that is not version 2 five-agent evidence, so a
 * wrong or older file is a loud failure rather than a report that reads as a pass.
 * @param {{ kind: string; version: number; note?: string; runs: any[] }} doc
 */
export function renderPeerEvidence(doc) {
  if (doc?.kind !== "orrery.peer-five-agents.report-input" || doc.version !== 2 || !Array.isArray(doc.runs))
    throw new Error("not five-agent evidence: expected kind orrery.peer-five-agents.report-input, version 2");
  const runs = doc.runs;
  const count = (status) => runs.filter((run) => run.status === status).length;
  const levels = [...new Set(runs.map((run) => run.level))].sort();
  const faults = [...new Set(runs.flatMap((run) => run.faults.map((f) => f.fault)))].sort();
  const lines = [
    "# Peer collaboration: five-agent evidence",
    "",
    ...levels.map((level) => `**Level: ${level}.** ${LEVELS[level] ?? "A level this report does not know."}`),
    "",
    `Overall: ${STATUS_WORD[overallStatus(runs)]}. ${runs.length} seeded run${runs.length === 1 ? "" : "s"}: ${count("passed")} passed, ${count("incomplete")} incomplete, ${count("failed")} failed.`,
    "A run is incomplete when it skipped a required case; a skipped case is never a pass.",
    "These figures state the test's size. They make no latency promise.",
    "",
    "## Runs",
    "",
    "| Seed | Level | Status | Messages | Deliveries | Cases passed | Missing |",
    "| --- | --- | --- | --- | --- | --- | --- |",
    ...runs.map((run) => {
      const passed = run.faults.filter((f) => f.result === "passed").length;
      return `| ${run.seed} | ${cell(run.level)} | ${STATUS_WORD[run.status] ?? cell(run.status)} | ${run.size.messages} | ${run.size.deliveries} | ${passed} of ${run.faults.length} | ${cell(run.missing.join(", ") || "none")} |`;
    }),
    "",
    "## Required cases",
    "",
    "How many runs passed, failed and skipped each case, and why the skipped ones were not run.",
    "",
    "| Case | Passed | Failed | Skipped | Skipped, because |",
    "| --- | --- | --- | --- | --- |",
    ...faults.map((fault) => {
      const records = runs.map((run) => run.faults.find((f) => f.fault === fault)).filter(Boolean);
      const of = (result) => records.filter((r) => r.result === result).length;
      const reasons = [...new Set(records.filter((r) => r.result === "skipped").map((r) => r.outcome))];
      return `| ${fault} | ${of("passed")} | ${of("failed")} | ${of("skipped")} | ${cell(reasons.join("; ") || "—")} |`;
    }),
    "",
    "## Where deliveries ended",
    "",
    `| Seed | ${STATES.join(" | ")} |`,
    `| --- | ${STATES.map(() => "---").join(" | ")} |`,
    ...runs.map((run) => `| ${run.seed} | ${STATES.map((state) => run.states[state] ?? 0).join(" | ")} |`),
    "",
    "## Invariants",
    "",
  ];
  const broken = runs.flatMap((run) =>
    run.invariants
      .filter((i) => !i.held)
      .map((i) => `- seed ${run.seed}: ${i.name}${i.detail ? ` (${i.detail})` : ""}`),
  );
  const names = [...new Set(runs.flatMap((run) => run.invariants.map((i) => i.name)))];
  if (broken.length) lines.push("Did not hold:", "", ...broken, "");
  else lines.push(`All ${names.length} invariants held in every run that checked them:`, "");
  lines.push(...names.map((name) => `- ${name}`), "");
  return lines.join("\n");
}

function main(argv) {
  const [file, ...rest] = argv;
  if (!file) {
    console.error("usage: node tools/peer-evidence-report.js <evidence.json> [--out report.md]");
    return 2;
  }
  const out = rest[0] === "--out" ? rest[1] : undefined;
  const doc = JSON.parse(readFileSync(file, "utf8"));
  const report = renderPeerEvidence(doc);
  if (out) writeFileSync(out, report);
  else process.stdout.write(report);
  return { passed: 0, failed: 1, incomplete: 3 }[overallStatus(doc.runs)];
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href)
  process.exitCode = main(process.argv.slice(2));
