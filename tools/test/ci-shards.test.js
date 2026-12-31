/**
 * The suite split over GitHub-hosted runners (docs/ci-runners.md, "Shards on hosted runners"): the
 * picker's plan, the shards, and the job that merges them and applies the coverage thresholds. That
 * `check (node 24)` needs all of them is in ci-static-checks.test.js.
 */
import { spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it, vi } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const { jobs } = parse(readFileSync(new URL("../../.github/workflows/ci.yml", import.meta.url), "utf8"));
const named = (job, name) => job.steps.find((step) => step.name === name);
const CODE = "steps.classify.outputs.code != 'false'";

const root = mkdtempSync(join(tmpdir(), "ci-shards-"));
afterAll(() => rmSync(root, { recursive: true, force: true }));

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
    ORRERY_MCP_REQUIRE_PRODUCTION: "1",
    NODE_DISABLE_COMPILE_CACHE: "1",
    VITEST_SHARD_REPORT: "1",
    SHARD: "${{ matrix.shard }}",
    SHARD_TOTAL: "${{ needs.runner.outputs.shard_total }}",
  });
  expect(step.run).toMatch(
    /vitest run --coverage --shard="\$SHARD\/\$SHARD_TOTAL" \\\n\s+--reporter=default --reporter=blob /,
  );
  // The reports hold absolute paths, so both jobs need the same image.
  expect(jobs.coverage["runs-on"]).toBe(test["runs-on"]);
});

describe.skipIf(process.platform === "win32")("the merge", () => {
  const step = named(jobs.coverage, "Merge the reports and check coverage");
  let n = 0;
  /** Runs the step's own script with a stand-in `pnpm` that prints its arguments and exits `pnpmExit`. */
  function merge({ blobs, pnpmExit = 0 }) {
    const temp = join(root, `run${(n += 1)}`);
    mkdirSync(join(temp, "bin"), { recursive: true });
    writeFileSync(join(temp, "bin", "pnpm"), `#!/bin/bash\nprintf '%s\\n' "$@"\nexit ${pnpmExit}\n`);
    chmodSync(join(temp, "bin", "pnpm"), 0o755);
    if (blobs > 0) mkdirSync(join(temp, "vitest-blobs"));
    for (let shard = 1; shard <= blobs; shard += 1)
      writeFileSync(join(temp, "vitest-blobs", `blob-${shard}.json`), "{}");
    const env = { PATH: `${join(temp, "bin")}:${process.env.PATH}`, RUNNER_TEMP: temp, SHARD_TOTAL: "4" };
    const done = spawnSync("bash", ["-eo", "pipefail", "-c", step.run], { encoding: "utf8", env });
    return { status: done.status, out: done.stdout };
  }

  it("merges every shard's report with coverage", () => {
    const got = merge({ blobs: 4 });
    expect(got.status).toBe(0);
    expect(got.out).toMatch(/--merge-reports=.*vitest-blobs\n--coverage\n/);
  });
  it.each([
    ["a missing report", { blobs: 3 }],
    ["no report at all", { blobs: 0 }],
    ["a failing merge (a missed threshold)", { blobs: 4, pnpmExit: 1 }],
  ])("fails on %s", (_, input) => expect(merge(input).status).toBe(1));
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
