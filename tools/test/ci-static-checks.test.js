/**
 * ci.yml's jobs: the static checks run beside the runtime tests, and `check (node 24)`, the name the
 * rulesets require, is a job of its own that needs every other one and runs no code from the change.
 * The split suite on GitHub-hosted runners is in ci-shards.test.js.
 */
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { describe, expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const { jobs, permissions } = parse(readFileSync(new URL("../../.github/workflows/ci.yml", import.meta.url), "utf8"));
/** The jobs that check the change out and run it. */
const WORK = ["static", "runtime", "test", "coverage"];
const CODE = "steps.classify.outputs.code != 'false'";

describe("the static and runtime jobs", () => {
  it("runs every static check once, beside the tests", () => {
    for (const run of ["pnpm run typecheck", "pnpm run design:check", "pnpm run format:check", "pnpm run lint"]) {
      const step = jobs.static.steps.find((entry) => entry.run === run);
      expect(step?.if, run).toBe(CODE);
      expect(step["continue-on-error"], run).toBeUndefined();
      expect(jobs.runtime.steps.some((entry) => entry.run === run)).toBe(false);
    }
    expect(jobs.static.needs).toBeUndefined();
    expect(jobs.static.if).toBeUndefined();
    expect(jobs.runtime.needs).toBe("runner");
  });

  it("gives no job that runs the change more than read access to the contents", () => {
    expect(permissions).toEqual({ contents: "read" });
    for (const name of WORK) expect(jobs[name].permissions, name).toBeUndefined();
  });

  it("classifies the change the same way in every job, before anything depends on it", () => {
    const classify = jobs.static.steps.find((step) => step.id === "classify");
    expect(classify.run).toBe("node tools/ci-shadow/docs.js");
    for (const name of WORK) {
      const { steps } = jobs[name];
      const at = steps.findIndex((step) => step.id === "classify");
      expect(steps[at], name).toEqual(classify);
      expect(steps.slice(0, at).some((step) => step.if?.includes("steps.classify"))).toBe(false);
      expect(steps[0].with).toEqual({ "fetch-depth": 0, "persist-credentials": false });
    }
  });

  it("lets no test, build or check fail quietly", () => {
    for (const step of WORK.flatMap((name) => jobs[name].steps).filter(({ run }) =>
      /pnpm (run|exec|install)/.test(run),
    ))
      expect(step["continue-on-error"], step.run).toBeUndefined();
  });

  it("requires the production MCP wherever the suite runs, and refuses skips in the retry acceptance", () => {
    const { steps } = jobs.runtime;
    const suite = steps.find(({ name }) => name === "Test with coverage");
    expect(suite.env.ORRERY_MCP_REQUIRE_PRODUCTION).toBe("1");
    expect(suite.run).toContain(
      'pnpm run test:coverage --retry="$retry" --bail="$bail" --reporter=default --reporter=json',
    );
    const retry = steps.find(({ name }) => name === "Retry admission acceptance (CLI and ACP)");
    expect(retry).toMatchObject({ if: CODE, "timeout-minutes": 3, env: { ORRERY_RETRY_INTEGRATION: "1" } });
    expect(steps.find(({ run }) => run === "node packages/cli/dist/main.js demo").if).toBe(CODE);
  });

  it("measures coverage without Node's compile cache", () => {
    const step = jobs.runtime.steps.find(({ name }) => name === "Test with coverage");
    expect(step.env.NODE_DISABLE_COMPILE_CACHE).toBe("1");
  });
});

describe("check (node 24)", () => {
  it("needs every other job, always runs, and holds nothing", () => {
    const { check } = jobs;
    expect(check.name).toBe("check (node 24)");
    expect(check.needs.toSorted()).toEqual(
      Object.keys(jobs)
        .filter((name) => name !== "check")
        .toSorted(),
    );
    expect(check.if).toBe("always()");
    expect(check.permissions).toEqual({});
    expect(check["runs-on"]).toBe("ubuntu-slim");
    expect(check["continue-on-error"]).toBeUndefined();
    // One step, a script: no checkout and no action.
    expect(check.steps).toEqual([
      {
        name: "Require every job",
        env: {
          STATIC: "${{ needs.static.result }}",
          RUNTIME: "${{ needs.runtime.result }}",
          SHARDS: "${{ needs.test.result }}",
          COVERAGE: "${{ needs.coverage.result }}",
          PICKED: "${{ needs.runner.result }}",
          SHARD_TOTAL: "${{ needs.runner.outputs.shard_total }}",
          NO_SUITE: "${{ github.event_name == 'workflow_dispatch' && !inputs.full_tests }}",
        },
        run: expect.any(String),
      },
    ]);
    // No other job may carry the required name.
    expect(Object.values(jobs).filter((job) => job.name?.startsWith("check (node"))).toHaveLength(1);
  });

  it.skipIf(process.platform === "win32")(
    "passes only when every job succeeded, and lets the split suite be skipped only where it was not split",
    () => {
      const passes = (env) =>
        spawnSync("bash", ["-e", "-c", jobs.check.steps[0].run], { env: { PATH: process.env.PATH, ...env } }).status ===
        0;
      const done = { PICKED: "success", STATIC: "success", RUNTIME: "success", NO_SUITE: "false" };
      const split = { ...done, SHARDS: "success", COVERAGE: "success", SHARD_TOTAL: "4" };
      const whole = { ...done, SHARDS: "skipped", COVERAGE: "skipped", SHARD_TOTAL: "1" };
      const manual = { ...split, SHARDS: "skipped", COVERAGE: "skipped", NO_SUITE: "true" };
      for (const good of [split, whole, manual, { ...whole, NO_SUITE: "true" }]) {
        expect(passes(good)).toBe(true);
        // Every other result GitHub gives a needed job, an empty one included, in each place.
        for (const job of ["PICKED", "STATIC", "RUNTIME", "SHARDS", "COVERAGE"])
          for (const result of ["success", "failure", "cancelled", "skipped", ""])
            expect(passes({ ...good, [job]: result }), `${job} ${result} in ${JSON.stringify(good)}`).toBe(
              result === good[job],
            );
        // No plan, or one this workflow does not know, is no reason to skip anything.
        for (const SHARD_TOTAL of ["", "0", "2", "14"]) expect(passes({ ...good, SHARD_TOTAL })).toBe(false);
      }
    },
  );
});
