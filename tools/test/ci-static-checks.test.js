/**
 * ci.yml's jobs: the static checks run beside the runtime tests, and `check (node 24)`, the name the
 * rulesets require, is a job of its own that needs both and runs no code from the change.
 */
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { describe, expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const { jobs, permissions } = parse(readFileSync(new URL("../../.github/workflows/ci.yml", import.meta.url), "utf8"));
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

  it("gives neither more than read access to the contents", () => {
    expect(permissions).toEqual({ contents: "read" });
    expect(jobs.static.permissions).toBeUndefined();
    expect(jobs.runtime.permissions).toBeUndefined();
  });

  it("classifies the change the same way in both, before anything depends on it", () => {
    const [ours, theirs] = [jobs.static, jobs.runtime].map((job) => job.steps.find((step) => step.id === "classify"));
    expect(ours).toEqual(theirs);
    expect(ours.run).toBe("node tools/ci-shadow/docs.js");
    for (const job of [jobs.static, jobs.runtime]) {
      const at = job.steps.findIndex((step) => step.id === "classify");
      expect(job.steps.slice(0, at).some((step) => step.if?.includes("steps.classify"))).toBe(false);
      expect(job.steps[0].with).toEqual({ "fetch-depth": 0, "persist-credentials": false });
    }
  });

  it("plans a selection only where one can be used", () => {
    const plan = jobs.runtime.steps.find((step) => step.id === "selection");
    expect(plan.if).toBe(`${CODE} && github.event_name == 'pull_request'`);
  });

  it("measures coverage without Node's compile cache", () => {
    const step = jobs.runtime.steps.find(({ name }) => name === "Test with coverage");
    expect(step.env.NODE_DISABLE_COMPILE_CACHE).toBe("1");
  });
});

describe("check (node 24)", () => {
  it("needs both jobs, always runs, and holds nothing", () => {
    const { check } = jobs;
    expect(check.name).toBe("check (node 24)");
    expect(check.needs).toEqual(["static", "runtime"]);
    expect(check.if).toBe("always()");
    expect(check.permissions).toEqual({});
    expect(check["runs-on"]).toBe("ubuntu-slim");
    expect(check["continue-on-error"]).toBeUndefined();
    // One step, a script: no checkout and no action.
    expect(check.steps).toHaveLength(1);
    expect(check.steps[0]).toEqual({
      name: "Require both jobs",
      env: { STATIC: "${{ needs.static.result }}", RUNTIME: "${{ needs.runtime.result }}" },
      run: expect.any(String),
    });
    // No other job may carry the required name.
    expect(Object.values(jobs).filter((job) => job.name?.startsWith("check (node"))).toHaveLength(1);
  });

  it.skipIf(process.platform === "win32")("passes only when both succeeded", () => {
    // Every result GitHub gives a needed job, and an empty one.
    const results = ["success", "failure", "cancelled", "skipped", ""];
    for (const STATIC of results)
      for (const RUNTIME of results) {
        const { status } = spawnSync("bash", ["-e", "-c", jobs.check.steps[0].run], {
          env: { PATH: process.env.PATH, STATIC, RUNTIME },
        });
        expect(status === 0, `static ${STATIC}, runtime ${RUNTIME}`).toBe(
          STATIC === "success" && RUNTIME === "success",
        );
      }
  });
});
