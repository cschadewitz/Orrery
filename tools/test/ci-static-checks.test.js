/**
 * ci.yml's static checks run beside `check`, and `check (node 24)`, the name the rulesets require,
 * still stands for both: its `Require the static checks` step, run here against a stub `curl`.
 */
import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const { jobs } = parse(readFileSync(new URL("../../.github/workflows/ci.yml", import.meta.url), "utf8"));
const names = (job) => job.steps.map((step) => step.name);
const CODE = "steps.classify.outputs.code != 'false'";

const root = mkdtempSync(join(tmpdir(), "ci-static-"));
afterAll(() => rmSync(root, { recursive: true, force: true }));

describe("the jobs", () => {
  it("runs every static check once, beside the tests and never after them", () => {
    for (const run of ["pnpm run typecheck", "pnpm run design:check", "pnpm run format:check", "pnpm run lint"]) {
      const step = jobs.static.steps.find((entry) => entry.run === run);
      expect(step?.if, run).toBe(CODE);
      expect(step["continue-on-error"], run).toBeUndefined();
      expect(jobs.check.steps.some((entry) => entry.run === run)).toBe(false);
    }
    expect(jobs.static.needs).toBeUndefined();
    expect(jobs.static.if).toBeUndefined();
    expect(jobs.check.needs).toBe("runner");
  });

  it("classifies the change the same way in both, before anything depends on it", () => {
    const [ours, theirs] = [jobs.static, jobs.check].map((job) => job.steps.find((step) => step.id === "classify"));
    expect(ours).toEqual(theirs);
    expect(ours.run).toBe("node tools/ci-shadow/docs.js");
    for (const job of [jobs.static, jobs.check]) {
      const at = job.steps.findIndex((step) => step.id === "classify");
      expect(job.steps.slice(0, at).some((step) => step.if?.includes("steps.classify"))).toBe(false);
      expect(job.steps[0].with).toEqual({ "fetch-depth": 0, "persist-credentials": false });
    }
  });

  it("plans a selection only where one can be used", () => {
    const plan = jobs.check.steps.find((step) => step.id === "selection");
    expect(plan.if).toBe(`${CODE} && github.event_name == 'pull_request'`);
  });

  it("requires the static job after the tests, whatever changed, with read access only", () => {
    const step = jobs.check.steps.find(({ name }) => name === "Require the static checks");
    expect(step.if).toBeUndefined();
    expect(step["continue-on-error"]).toBeUndefined();
    expect(step.run).toContain(`.name == "${jobs.static.name}"`);
    expect(names(jobs.check).indexOf(step.name)).toBeGreaterThan(names(jobs.check).indexOf("Dashboard policy check"));
    expect(jobs.check.permissions).toEqual({ contents: "read", actions: "read" });
  });
});

describe.skipIf(process.platform === "win32")("Require the static checks", () => {
  const step = jobs.check.steps.find(({ name }) => name === "Require the static checks");
  // Answers the next line of $ANSWERS each time, the last one for ever; "fail" is an HTTP error.
  writeFileSync(
    join(root, "curl"),
    `#!/bin/bash
echo "$*" >> "$CALLS"
cat >> "$STDIN"
answer=$(head -n 1 "$ANSWERS")
[ "$(wc -l < "$ANSWERS")" -le 1 ] || sed -i.bak 1d "$ANSWERS"
[ "$answer" != fail ] || exit 22
printf '%s' "$answer"
`,
  );
  chmodSync(join(root, "curl"), 0o755);

  const job = (status, conclusion = null, name = "static checks (node 24)") => ({ name, status, conclusion });
  const other = job("completed", "success", "check (node 24)");
  const run = (...answers) => {
    const files = Object.fromEntries(["ANSWERS", "CALLS", "STDIN"].map((name) => [name, join(root, name)]));
    const lines = answers.map((entry) => (entry === "fail" ? entry : JSON.stringify({ jobs: [other, ...entry] })));
    writeFileSync(files.ANSWERS, `${lines.join("\n")}\n`);
    writeFileSync(files.CALLS, "");
    writeFileSync(files.STDIN, "");
    const result = spawnSync("bash", ["--noprofile", "--norc", "-eo", "pipefail", "-c", step.run], {
      encoding: "utf8",
      timeout: 30_000,
      env: {
        ...files,
        PATH: `${root}:${process.env.PATH}`,
        GH_TOKEN: "SECRET-TOKEN",
        JOBS_URL: "https://api.example/jobs",
        POLL_SECONDS: "0",
      },
    });
    const read = (name) => readFileSync(files[name], "utf8");
    return { ...result, asked: read("CALLS").split("\n").filter(Boolean), stdin: read("STDIN") };
  };

  it("passes once the job has succeeded, waiting for it if need be", () => {
    expect(run([job("completed", "success")])).toMatchObject({ status: 0, asked: { length: 1 } });
    const waited = run([job("queued")], "fail", [job("in_progress")], [job("completed", "success")]);
    expect(waited).toMatchObject({ status: 0, asked: { length: 4 } });
  });

  it.each(["failure", "cancelled", "skipped", "timed_out"])("fails when the job ended in %s", (conclusion) => {
    const result = run([job("completed", conclusion)]);
    expect(result.status).toBe(1);
    expect(result.stdout).toContain(`::error::static checks (node 24): ${conclusion}.`);
  });

  it.each([
    ["the API keeps failing", "fail"],
    ["the job is not in the run", []],
    ["two jobs carry its name", [job("completed", "success"), job("completed", "success")]],
  ])("fails, and does not wait for ever, when %s", (_label, answer) => {
    const result = run(answer);
    expect(result.status).toBe(1);
    expect(result.asked).toHaveLength(10);
    expect(result.stdout).toContain("::error::could not read the result");
  });

  it("keeps the token out of curl's arguments", () => {
    const result = run([job("completed", "success")]);
    expect(result.asked[0]).not.toContain("SECRET-TOKEN");
    expect(result.stdin).toBe('header = "Authorization: Bearer SECRET-TOKEN"\n');
    expect(result.stdout + result.stderr).not.toContain("SECRET-TOKEN");
  });
});
