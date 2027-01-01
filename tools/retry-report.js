// Says what Vitest's retry hid. ci.yml runs it after a pull request's full suite when the runner
// turned the one permitted retry on (docs/ci-runners.md, "Retry pilot"). A rescued test is one the
// JSON report calls "passed" while still holding a failed attempt's messages.
//
// Only counts, file paths and test names are shown, never a failure message: an assertion can print
// anything. Paths reach the job summary only when plain; names go to the log as JSON strings.
// Advisory: it always exits 0, and a report it cannot read is "unknown", never zero.
//
// Usage: node tools/retry-report.js path/to/report.json
import { appendFileSync, readFileSync } from "node:fs";
import { relative } from "node:path";
import { pathToFileURL } from "node:url";
import { isPartial, unfinished } from "./partial-suite.js";

/** @returns {{ file: string, name: string }[]} Throws when `report` is not a Vitest JSON report. */
export function rescuedTests(report, root = process.cwd()) {
  if (!Array.isArray(report?.testResults) || report.testResults.length === 0) throw new Error("not a Vitest report");
  return report.testResults.flatMap((result) => {
    const path = relative(root, String(result.name));
    const file = /^[\w@][\w@./-]*$/.test(path) ? path : "(path not shown)";
    return result.assertionResults
      .filter((test) => test.status === "passed" && test.failureMessages?.length > 0)
      .map((test) => ({ file, name: String(test.fullName) }));
  });
}

/** The job log's lines and the job summary's Markdown for a report file. */
export function describeRetries(path, root) {
  let rescued;
  let partial;
  try {
    const report = JSON.parse(readFileSync(path, "utf8"));
    rescued = rescuedTests(report, root);
    partial = isPartial(unfinished(report));
  } catch {
    const text = "Retries were on, but the test report is missing or unreadable: rescued tests are unknown.";
    return { log: [`::warning title=Vitest retry pilot::${text}`], summary: `### Vitest retry pilot\n\n${text}\n` };
  }
  const text = `Retries were on (limit 1). Tests that failed, then passed on the retry: ${rescued.length}.${partial ? " The suite stopped early, so this count is partial." : ""}`;
  const files = [...new Set(rescued.map((test) => test.file))].sort();
  return {
    log: [
      rescued.length > 0 ? `::warning title=Vitest retry pilot::${text}` : text,
      ...rescued.map((test) => `rescued by retry: ${JSON.stringify(test)}`),
    ],
    summary: ["### Vitest retry pilot", "", text, "", ...files.map((file) => `- \`${file}\``), ""].join("\n"),
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { log, summary } = describeRetries(process.argv[2] ?? "");
  for (const line of log) console.log(line);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${summary}\n`);
}
