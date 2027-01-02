#!/usr/bin/env node
/**
 * The judge budget payload's scoped receipt as its own reported job (#701), read from the strict job's report of the
 * same run attempt, without a second VM run. It never replaces the strict job: it says only whether, in the replayed
 * states, no tested next-start reservation succeeded below the acknowledged count (judge-receipt.mjs).
 *
 *   node tools/power-cut/judge-scoped.mjs <report.json>
 *
 * Binds the report to GITHUB_RUN_ID, GITHUB_RUN_ATTEMPT and POWER_CUT_HEAD_SHA; a missing, malformed, stale or
 * mismatched report fails, as does an incomplete run or a failed scoped receipt. Recomputes the receipt from the
 * report's results rather than trusting the verdict stored in it.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { scopedJudgeReceipt } from "./judge-receipt.mjs";

/** The verdict for a report and the expected binding: `{ passed, reasons, scoped }`. */
export function evaluate(text, expected) {
  const reasons = [];
  let report;
  try {
    report = JSON.parse(text);
  } catch {
    return { passed: false, reasons: ["the report is not JSON"] };
  }
  if (report === null || typeof report !== "object") return { passed: false, reasons: ["the report is not an object"] };
  if (report.payload !== "judge-budget") reasons.push(`payload ${JSON.stringify(report.payload)}, not judge-budget`);
  for (const key of ["id", "attempt", "head"]) {
    if (typeof expected[key] !== "string" || expected[key] === "")
      reasons.push(`no expected ${key} to bind the report to`);
    else if (report.run?.[key] !== expected[key])
      reasons.push(`run ${key} ${JSON.stringify(report.run?.[key])}, expected ${JSON.stringify(expected[key])}`);
  }
  if (typeof report.finishedAt !== "string") reasons.push("the report never finished");
  if (report.incomplete) reasons.push(`incomplete: ${report.incomplete}`);
  if (!Array.isArray(report.results) || report.results.length === 0) reasons.push("no replayed states");
  if (!Number.isInteger(report.workload?.acked)) reasons.push("no workload acknowledgement count");
  if (reasons.length) return { passed: false, reasons, run: report.run };
  const scoped = scopedJudgeReceipt(report.results, report.workload);
  if (scoped.unproved.length) reasons.push(`no proof from ${scoped.unproved.join(", ")}`);
  if (scoped.missing.length) reasons.push(`not reached: ${scoped.missing.join("; ")}`);
  return { passed: reasons.length === 0, reasons, scoped, run: report.run };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const path = process.argv[2];
  let text = "";
  try {
    text = readFileSync(path, "utf8");
  } catch (error) {
    console.error(`cannot read ${path}: ${error.message}`);
  }
  const verdict = text
    ? evaluate(text, {
        id: process.env.GITHUB_RUN_ID,
        attempt: process.env.GITHUB_RUN_ATTEMPT,
        head: process.env.POWER_CUT_HEAD_SHA,
      })
    : { passed: false, reasons: ["no report from the strict job"] };
  const lines = [
    "## Judge budget scoped receipt (reported, not a gate) (#701)",
    "",
    "Claim: in the replayed states, no tested next-start reservation succeeded below the acknowledged count. The strict receipt is the power-cut job's own result and is not replaced.",
    "",
    `**Scoped receipt: ${verdict.passed ? "PASSED" : "FAILED"}.**`,
    "",
    `Report from run ${verdict.run?.id ?? "?"} attempt ${verdict.run?.attempt ?? "?"}, PR head ${verdict.run?.head ?? "?"}, checkout ${verdict.run?.checkout ?? "?"}; this job's checkout ${process.env.POWER_CUT_CHECKOUT ?? "?"}.`,
    "",
    ...verdict.reasons.map((r) => `- ${r}`),
    ...(verdict.scoped?.corruptRefused ?? []).map(
      (r) =>
        `- diagnosed by NTFS and refused: \`${r.state}\` after ${r.acked}, budget.json ${r.before} -> ${r.after}, NTFS events ${r.events.join(",")}`,
    ),
  ];
  if (process.env.GITHUB_STEP_SUMMARY)
    writeFileSync(process.env.GITHUB_STEP_SUMMARY, lines.join("\n") + "\n", { flag: "a" });
  process.stdout.write(lines.join("\n") + "\n");
  process.exitCode = verdict.passed ? 0 : 1;
}
