// Lists the tests that passed only after a retry, from a Vitest JSON report. With VITEST_RETRY set
// (vitest.config.ts) a flaky test no longer turns the job red, so this keeps it visible: one
// `::warning` annotation per test, which GitHub shows on the run and on the pull request, and a
// table appended to $GITHUB_STEP_SUMMARY. A test that passed after a failed attempt is reported by
// Vitest as status "passed" with its failed attempts' messages still in `failureMessages`.
//
// Usage: node tools/flaky-report.js [path/to/report.json]   (a missing report is not an error)
import { appendFileSync, readFileSync } from "node:fs";
import { relative } from "node:path";
import { pathToFileURL } from "node:url";

/** @returns {{ file: string, name: string, message: string }[]} */
export function findFlaky(report, root = process.cwd()) {
  const flaky = [];
  for (const result of report?.testResults ?? []) {
    for (const test of result.assertionResults ?? []) {
      if (test.status !== "passed" || !(test.failureMessages?.length > 0)) continue;
      const message = String(test.failureMessages[0]).split("\n", 1)[0].slice(0, 200);
      flaky.push({ file: relative(root, result.name ?? ""), name: test.fullName ?? test.title ?? "", message });
    }
  }
  return flaky;
}

// GitHub's workflow-command escaping for a message and for a property value.
const escapeData = (s) => s.replace(/%/g, "%25").replace(/\r/g, "%0D").replace(/\n/g, "%0A");
const escapeProperty = (s) => escapeData(s).replace(/:/g, "%3A").replace(/,/g, "%2C");

export function annotations(flaky) {
  return flaky.map(
    (t) =>
      `::warning file=${escapeProperty(t.file)},title=${escapeProperty("Flaky test")}::${escapeData(
        `${t.name} failed, then passed on a retry. First failure: ${t.message}`,
      )}`,
  );
}

export function summaryTable(flaky) {
  const cell = (s) => s.replace(/\\/g, "\\\\").replace(/\|/g, "\\|").replace(/\n/g, " ");
  return [
    `### Flaky tests (${flaky.length})`,
    "",
    "These failed and then passed on a retry, so they did not fail the job.",
    "",
    "| Test file | Test | First failure |",
    "| --- | --- | --- |",
    ...flaky.map((t) => `| ${cell(t.file)} | ${cell(t.name)} | ${cell(t.message)} |`),
    "",
  ].join("\n");
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const file = process.argv[2] ?? "report.json";
  let report;
  try {
    report = JSON.parse(readFileSync(file, "utf8"));
  } catch {
    console.log(`flaky-report: no Vitest report at ${file}; nothing to report`);
    process.exit(0);
  }
  const flaky = findFlaky(report);
  if (flaky.length === 0) process.exit(0);
  for (const line of annotations(flaky)) console.log(line);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${summaryTable(flaky)}\n`);
}
