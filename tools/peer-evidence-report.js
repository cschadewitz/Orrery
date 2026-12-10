// Renders the five-agent proof's evidence (#1856, written by `writeFiveAgentEvidence` in
// packages/testing/src/five-agents.ts) as the markdown report the operator guide links to
// (docs/peer-collaboration.md, "Evidence"). One table per run: what was applied, what was skipped
// and why, every invariant that did not hold, and where each delivery ended. The figures are the
// test's size; the report makes no latency promise, and says so.
//
// Usage:
//   ORRERY_PEER_EVIDENCE=/tmp/peer-evidence.json pnpm exec vitest run packages/testing/test/five-agents-1856.test.ts
//   node tools/peer-evidence-report.js /tmp/peer-evidence.json [--out report.md]
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const STATES = ["pending", "claimed", "received", "acknowledged", "expired", "cancelled", "undeliverable", "failed"];

/** A table cell: never a raw pipe or line break, which would split the row. */
const cell = (value) => String(value).replaceAll("|", "\\|").replaceAll("\n", " ");

/**
 * The report, as markdown. Throws on a document that is not the five-agent evidence, so a wrong
 * file is a loud failure rather than an empty report.
 * @param {{ kind: string; version: number; note?: string; runs: any[] }} doc
 */
export function renderPeerEvidence(doc) {
  if (doc?.kind !== "orrery.peer-five-agents.report-input" || doc.version !== 1 || !Array.isArray(doc.runs))
    throw new Error("not five-agent evidence: expected kind orrery.peer-five-agents.report-input, version 1");
  const runs = doc.runs;
  const passed = runs.filter((run) => run.passed).length;
  const faults = [...new Set(runs.flatMap((run) => run.faults.map((f) => f.fault)))].sort();
  const lines = [
    "# Peer collaboration: five-agent evidence",
    "",
    `${runs.length} seeded run${runs.length === 1 ? "" : "s"}, ${passed} passed every invariant.`,
    "These figures state the test's size. They make no latency promise.",
    "",
    "## Runs",
    "",
    "| Seed | Passed | Messages | Deliveries | Faults applied | Skipped |",
    "| --- | --- | --- | --- | --- | --- |",
    ...runs.map((run) => {
      const skipped = run.faults.filter((f) => !f.applied).map((f) => f.fault);
      return `| ${run.seed} | ${run.passed ? "yes" : "**no**"} | ${run.size.messages} | ${run.size.deliveries} | ${run.size.faults} | ${cell(skipped.join(", ") || "none")} |`;
    }),
    "",
    "## Faults",
    "",
    "How many runs applied each fault, and why the others did not.",
    "",
    "| Fault | Applied | Not applied, because |",
    "| --- | --- | --- |",
    ...faults.map((fault) => {
      const records = runs.map((run) => run.faults.find((f) => f.fault === fault)).filter(Boolean);
      const applied = records.filter((r) => r.applied).length;
      const reasons = [...new Set(records.filter((r) => !r.applied).map((r) => r.outcome))];
      return `| ${fault} | ${applied} of ${runs.length} | ${cell(reasons.join("; ") || "—")} |`;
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
  const report = renderPeerEvidence(JSON.parse(readFileSync(file, "utf8")));
  if (out) writeFileSync(out, report);
  else process.stdout.write(report);
  return report.includes("**no**") ? 1 : 0;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href)
  process.exitCode = main(process.argv.slice(2));
