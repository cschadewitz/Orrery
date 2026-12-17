import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { describe, expect, it } from "vitest";
import { annotations, findFlaky, summaryTable } from "../flaky-report.js";

const root = "/repo";
const report = {
  testResults: [
    {
      name: "/repo/packages/a/test/a.test.ts",
      assertionResults: [
        { fullName: "a clean test", status: "passed", failureMessages: [] },
        {
          fullName: "a flaky | test",
          status: "passed",
          failureMessages: ["AssertionError: expected 1 to be 2\n    at x"],
        },
        { fullName: "a failing test", status: "failed", failureMessages: ["boom", "boom"] },
        { fullName: "a skipped test", status: "skipped", failureMessages: [] },
      ],
    },
    { name: "/repo/packages/b/test/b.test.ts", assertionResults: [{ fullName: "fine", status: "passed" }] },
  ],
};

describe("flaky report", () => {
  it("lists only tests that passed after a failed attempt", () => {
    expect(findFlaky(report, root)).toEqual([
      { file: "packages/a/test/a.test.ts", name: "a flaky | test", message: "AssertionError: expected 1 to be 2" },
    ]);
    expect(findFlaky({}, root)).toEqual([]);
  });

  it("escapes what a workflow command and a table cell cannot hold", () => {
    const flaky = [{ file: "a,b:c.test.ts", name: "100% | done\nnow", message: "m" }];
    expect(annotations(flaky)[0]).toBe(
      "::warning file=a%2Cb%3Ac.test.ts,title=Flaky test::100%25 | done%0Anow failed, then passed on a retry. First failure: m",
    );
    expect(summaryTable(flaky)).toContain("| a,b:c.test.ts | 100% \\| done now | m |");
  });

  it("prints annotations and appends the table when run on a report, and ignores a missing one", () => {
    const dir = mkdtempSync(join(tmpdir(), "flaky-"));
    const file = join(dir, "r.json");
    const summary = join(dir, "summary.md");
    writeFileSync(
      file,
      JSON.stringify({
        testResults: [
          {
            name: join(process.cwd(), "x.test.ts"),
            assertionResults: [{ fullName: "t", status: "passed", failureMessages: ["e"] }],
          },
        ],
      }),
    );
    const run = (path) =>
      spawnSync(process.execPath, [resolve("tools/flaky-report.js"), path], {
        encoding: "utf8",
        env: { ...process.env, GITHUB_STEP_SUMMARY: summary },
      });
    const ok = run(file);
    expect(ok.status).toBe(0);
    expect(ok.stdout).toContain("::warning file=x.test.ts,title=Flaky test::t failed, then passed on a retry.");
    expect(readFileSync(summary, "utf8")).toContain("### Flaky tests (1)");
    const missing = run(join(dir, "none.json"));
    expect(missing.status).toBe(0);
    expect(missing.stdout).toContain("nothing to report");
  });
});
