/**
 * The suite split over GitHub-hosted runners (docs/ci-runners.md, "Shards on hosted runners"): the
 * picker's plan, the shards, and the job that merges them and applies the coverage thresholds. What
 * tools/ci-suite.js proves of the shards is in ci-suite.test.js; that
 * `check (node 24)` needs all of them is in ci-static-checks.test.js.
 */
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { expect, it, vi } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const { jobs } = parse(readFileSync(new URL("../../.github/workflows/ci.yml", import.meta.url), "utf8"));
const named = (job, name) => job.steps.find((step) => step.name === name);
const CODE = "steps.classify.outputs.code != 'false'";

it("plans one shard on the self-hosted runners and a complete 1..N list on hosted ones", () => {
  const pick = jobs.runner.steps.find(({ id }) => id === "pick").run;
  const plans = [...pick.matchAll(/echo 'shard_total=(\d+)' >> "\$GITHUB_OUTPUT"\s+echo 'shards=(\[[\d,]+\])' >>/g)];
  expect(plans.map((plan) => Number(plan[1]))).toEqual([1, 4]);
  for (const [, total, list] of plans)
    expect(JSON.parse(list)).toEqual(Array.from({ length: Number(total) }, (_, index) => index + 1));
  expect(jobs.runner.outputs).toMatchObject({
    shards: "${{ steps.pick.outputs.shards }}",
    shard_total: "${{ steps.pick.outputs.shard_total }}",
  });
});

it("runs the suite in one place: `runtime` for one shard, the split jobs for more", () => {
  expect(named(jobs.runtime, "Test with coverage").if).toBe(
    `${CODE} && needs.runner.outputs.shard_total == '1' && env.TESTS_DEFERRED != 'true'`,
  );
  const split =
    "needs.runner.outputs.shard_total != '1' && !(github.event_name == 'workflow_dispatch' && !inputs.full_tests)";
  expect(jobs.test.if).toBe(`\${{ !cancelled() && ${split} }}`);
  // Without a status function GitHub also requires the shards to have succeeded.
  expect(jobs.coverage.if).toBe(`\${{ ${split} }}`);
  expect(jobs.test.needs).toBe("runner");
  expect(jobs.coverage.needs).toEqual(["runner", "test"]);
});

it("runs a shard like the suite: same worker bound and temp directory, built first, production MCP required", () => {
  const { test, runtime } = jobs;
  expect(test.strategy).toEqual({
    "fail-fast": false,
    matrix: { shard: "${{ fromJSON(needs.runner.outputs.shards) }}" },
  });
  for (const name of ["Keep temporary files in the job's temp directory", "Bound test workers", "Build"])
    expect(named(test, name), name).toEqual(named(runtime, name));
  const step = named(test, "Test this shard");
  expect(test.steps.indexOf(named(test, "Build"))).toBeLessThan(test.steps.indexOf(step));
  expect(step.if).toBe(CODE);
  expect(step.env).toEqual({
    DISPATCH_BAIL: "${{ inputs.bail }}",
    ORRERY_MCP_REQUIRE_PRODUCTION: "1",
    NODE_DISABLE_COMPILE_CACHE: "1",
    VITEST_SHARD_REPORT: "1",
    SHARD: "${{ matrix.shard }}",
    SHARD_TOTAL: "${{ needs.runner.outputs.shard_total }}",
  });
  expect(step.run).toMatch(
    /vitest run --coverage --shard="\$SHARD\/\$SHARD_TOTAL" --bail="\$bail" \\\n\s+--reporter=default --reporter=\.\/tools\/ci-blob-reporter\.js /,
  );
  // The reports hold absolute paths, so both jobs need the same image.
  expect(jobs.coverage["runs-on"]).toBe(test["runs-on"]);
});

it("proves the shards before the merge and the merged report after it, and keeps the receipt a week", () => {
  const run = named(jobs.coverage, "Merge the reports and check coverage").run.replace(/\\\n\s*/g, "");
  expect(run.trim().split("\n")).toEqual([
    'node tools/ci-suite.js check "$RUNNER_TEMP/suite"',
    'pnpm exec vitest run --merge-reports="$RUNNER_TEMP/suite/blobs" --coverage --reporter=default --reporter=json --outputFile.json="$RUNNER_TEMP/full-suite.json"',
    'node tools/ci-suite.js merged "$RUNNER_TEMP/suite" "$RUNNER_TEMP/full-suite.json" "$RUNNER_TEMP/suite-receipt.json"',
  ]);
  expect(named(jobs.test, "Test this shard").run).toContain(
    'node tools/ci-suite.js shard "$RUNNER_TEMP/suite" "$RUNNER_TEMP/shard.json"',
  );
  // Without a status function: a shard that failed uploads nothing that a merge could take.
  expect(named(jobs.test, "Upload the shard's report")).toMatchObject({ if: CODE, with: { overwrite: true } });
  expect(named(jobs.runtime, "Test with coverage").run).toContain(
    'node tools/ci-suite.js whole "$RUNNER_TEMP/full-suite.json" "$RUNNER_TEMP/suite-receipt.json"',
  );
  for (const job of [jobs.runtime, jobs.coverage])
    expect(named(job, "Upload the suite's receipt").with).toMatchObject({
      name: "suite-receipt",
      "if-no-files-found": "error",
      "retention-days": 7,
    });
});

it("stops a shard as early as the whole suite, and says so", () => {
  const [whole, shard] = [named(jobs.runtime, "Test with coverage"), named(jobs.test, "Test this shard")];
  // The lines that choose the limit, which retry-report.test.js runs for each event.
  const limit = ({ run }) =>
    /^case "\$GITHUB_EVENT_NAME" in\n[^]*?^echo "bail=\$bail" >> "\$GITHUB_OUTPUT"$/m.exec(run)?.[0];
  expect(limit(whole)).toContain("pull_request) bail=1 ;;");
  expect(limit(shard)).toBe(limit(whole));
  expect(shard.env.DISPATCH_BAIL).toBe(whole.env.DISPATCH_BAIL);
  // The other shards go on.
  expect(jobs.test.strategy["fail-fast"]).toBe(false);
  expect(named(jobs.test, "Say when the shard stopped early")).toEqual({
    name: "Say when the shard stopped early",
    if: "${{ failure() && steps.shard.outcome == 'failure' && steps.shard.outputs.bail > 0 }}",
    "continue-on-error": true,
    run: 'node tools/partial-suite.js "$RUNNER_TEMP/shard.json"',
  });
});

it("leaves the coverage thresholds out for a shard, and only for a shard", async () => {
  const thresholds = async () => {
    vi.resetModules();
    return (await import("../../vitest.config.ts")).default.test.coverage.thresholds;
  };
  vi.stubEnv("VITEST_SHARD_REPORT", "");
  expect(Object.keys(await thresholds())).toEqual(
    expect.arrayContaining(["statements", "branches", "functions", "lines"]),
  );
  vi.stubEnv("VITEST_SHARD_REPORT", "1");
  expect(await thresholds()).toEqual({});
  vi.unstubAllEnvs();
  // Nothing but the shard step sets it.
  const ci = readFileSync(new URL("../../.github/workflows/ci.yml", import.meta.url), "utf8");
  expect(ci.match(/VITEST_SHARD_REPORT/g)).toHaveLength(1);
});
