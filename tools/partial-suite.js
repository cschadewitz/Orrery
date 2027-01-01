// Says when a test run stopped before its end, so its report isn't read as the whole suite's. ci.yml
// stops a pull request's suite after the first failed test (docs/ci-runners.md, "Stopping early").
//
// Vitest's JSON report doesn't say so itself: a file that never started is there as "failed" with no
// tests and no message (a file that could not load has a message), and a test that never ran is "pending"
// (a skipped one is "skipped").
//
// Only counts are shown. Advisory: it always exits 0, and a report it cannot read is "unknown".
//
// Usage: node tools/partial-suite.js path/to/report.json
import { appendFileSync, readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

/** How much of the suite a report lacks. Throws when `report` is not a Vitest JSON report. */
export function unfinished(report) {
  if (!Array.isArray(report?.testResults) || report.testResults.length === 0) throw new Error("not a Vitest report");
  const notRun = (file) => file.status === "failed" && file.assertionResults.length === 0 && !file.message;
  const cut = (file) => file.assertionResults.some((test) => test.status === "pending");
  const files = report.testResults;
  return { total: files.length, notStarted: files.filter(notRun).length, cutShort: files.filter(cut).length };
}

export const isPartial = ({ notStarted, cutShort }) => notStarted > 0 || cutShort > 0;

/** One sentence or two on a report file, and whether it deserves a warning. */
export function describeSuite(path) {
  let parts;
  try {
    parts = unfinished(JSON.parse(readFileSync(path, "utf8")));
  } catch {
    return { warn: true, text: "The test report is missing or unreadable: how much of the suite ran is unknown." };
  }
  if (!isPartial(parts)) return { warn: false, text: "Every test file ran to its end." };
  const { total, notStarted, cutShort } = parts;
  return {
    warn: true,
    text:
      `The suite stopped early, so its results are partial: of ${total} test files, ${notStarted} never started ` +
      `and ${cutShort} were cut short. There is no coverage for this run, and more tests may fail.`,
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { warn, text } = describeSuite(process.argv[2] ?? "");
  console.log(warn ? `::warning title=Partial test run::${text}` : text);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `### Test suite\n\n${text}\n\n`);
}
