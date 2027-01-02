/** The retry pilot: which CI runs may retry a failing test, and what is said when a retry rescued one. */
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { describeRetries, rescuedTests } from "../retry-report.js";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");

let dir;
beforeAll(() => {
  dir = mkdtempSync(join(tmpdir(), "orrery-retry-"));
});
afterAll(() => rmSync(dir, { recursive: true, force: true }));

describe.skipIf(process.platform === "win32")("the full-suite step", () => {
  const steps = parse(readFileSync(resolve(".github/workflows/ci.yml"), "utf8")).jobs.runtime.steps;
  const step = steps.find((s) => s.name === "Test with coverage");

  /** Runs the step's own script with a stand-in `pnpm` that prints its arguments. */
  const run = (event, { selector, bail } = {}) => {
    const output = join(dir, "output");
    writeFileSync(output, "");
    const env = { ...process.env, GITHUB_EVENT_NAME: event, GITHUB_OUTPUT: output, RUNNER_TEMP: dir };
    delete env.VITEST_RETRY;
    if (bail !== undefined) env.DISPATCH_BAIL = bail;
    if (selector !== undefined) env.VITEST_RETRY = selector;
    const script = `pnpm() { printf '%s\\n' "$@"; }\nnode() { :; }\n${step.run}`;
    const printed = execFileSync("bash", ["-eo", "pipefail", "-c", script], { encoding: "utf8", env, stdio: "pipe" });
    const argument = (name) => new RegExp(`^--${name}=(.*)$`, "m").exec(printed)?.[1];
    const limits = { retry: argument("retry"), bail: argument("bail") };
    expect(readFileSync(output, "utf8")).toBe(`retry=${limits.retry}\nbail=${limits.bail}\n`);
    return limits;
  };
  const limit = (event, selector) => run(event, { selector }).retry;

  it("retries once on a pull request whose runner opted in", () => {
    expect(limit("pull_request", "1")).toBe("1");
  });
  it.each([undefined, "", "0", "2", "10", "-1", "true", "1 --bail=1"])(
    "does not retry a pull request when the selector is %j",
    (selector) => expect(limit("pull_request", selector)).toBe("0"),
  );
  it.each(["push", "merge_group", "workflow_dispatch"])("never retries on %s", (event) =>
    expect(limit(event, "1")).toBe("0"),
  );
  it("stops a pull request after its first failed test, whatever the input says", () => {
    expect(run("pull_request").bail).toBe("1");
    expect(run("pull_request", { selector: "1", bail: "5" })).toEqual({ retry: "1", bail: "1" });
  });
  it.each(["push", "merge_group"])("never stops early on %s", (event) =>
    expect(run(event, { bail: "5" }).bail).toBe("0"),
  );
  it.each([
    ["", "0"],
    ["0", "0"],
    ["3", "3"],
  ])("takes %j from a manual run as %s", (bail, used) => expect(run("workflow_dispatch", { bail }).bail).toBe(used));
  it.each(["abc", "-1", "1.5", "1 --retry=1", "1\n2"])("refuses %j from a manual run", (bail) =>
    expect(() => run("workflow_dispatch", { bail })).toThrow(/bail must be a whole number/),
  );
  it("is the only step that stops early, and is followed by what that leaves out", () => {
    expect(step.env.DISPATCH_BAIL).toBe("${{ inputs.bail }}");
    expect(steps.filter((s) => s.run?.includes("--bail"))).toEqual([step]);
    for (const path of ["vitest.config.ts", "vitest.renderer.config.ts"])
      expect(readFileSync(resolve(path), "utf8")).not.toMatch(/VITEST_BAIL|\bbail:/);
    const report = steps[steps.indexOf(step) + 2];
    expect(report.run).toBe('node tools/partial-suite.js "$RUNNER_TEMP/full-suite.json"');
    expect(report.if).toBe(
      "${{ failure() && steps.full-suite.outcome == 'failure' && steps.full-suite.outputs.bail > 0 }}",
    );
    expect(report["continue-on-error"]).toBe(true);
  });
  it("is the only reader of the selector, and is followed by the report", () => {
    expect(steps.filter((s) => JSON.stringify(s).includes("VITEST_RETRY"))).toEqual([step]);
    for (const path of ["vitest.config.ts", "vitest.renderer.config.ts"])
      expect(readFileSync(resolve(path), "utf8")).not.toMatch(/VITEST_RETRY|\bretry:/);
    const report = steps[steps.indexOf(step) + 1];
    expect(report.run).toBe('node tools/retry-report.js "$RUNNER_TEMP/full-suite.json"');
    expect(report.if).toBe("${{ !cancelled() && steps.full-suite.outputs.retry == '1' }}");
    expect(report["continue-on-error"]).toBe(true);
  });
});

describe("the report", () => {
  it("finds a test the pinned Vitest retried, and not one that passed or failed outright", () => {
    const probe = join(dir, "probe.test.mjs");
    writeFileSync(
      probe,
      `import { expect, it } from "vitest";
let runs = 0;
it("fails once", () => expect(++runs, "hunter2").toBe(2));
it("passes", () => {});
it("always fails", () => expect(1, "hunter2").toBe(2));
`,
    );
    const file = join(dir, "real.json");
    const vitest = resolve("node_modules/vitest/vitest.mjs");
    const args = [vitest, "run", "--root", dir, "--retry=1", "--reporter=json", `--outputFile.json=${file}`];
    const run = spawnSync(process.execPath, args, { encoding: "utf8", cwd: dir });
    expect(run.status, run.stderr).toBe(1); // The persistent failure stays red.
    expect(rescuedTests(JSON.parse(readFileSync(file, "utf8")), dir)).toEqual([
      { file: "probe.test.mjs", name: "fails once" },
    ]);
    const { log, summary } = describeRetries(file, dir);
    expect(log.filter((line) => line.startsWith("::warning"))).toHaveLength(1);
    expect(log).toContain('rescued by retry: {"file":"probe.test.mjs","name":"fails once"}');
    expect(summary).toContain("passed on the retry: 1.");
    expect([...log, summary].join("\n")).not.toContain("hunter2");
  });

  const write = (results) => {
    const file = join(dir, "report.json");
    writeFileSync(file, JSON.stringify({ testResults: results }));
    return file;
  };
  it("states zero without a warning", () => {
    const file = write([{ name: join(dir, "a.test.ts"), assertionResults: [{ status: "passed", fullName: "a" }] }]);
    expect(describeRetries(file, dir).log).toEqual([expect.stringMatching(/^Retries were on.*: 0\.$/)]);
  });
  it("keeps a name or path from becoming a workflow command or markup", () => {
    const assertionResults = [{ status: "passed", fullName: "x\n::error::y", failureMessages: ["e"] }];
    const { log, summary } = describeRetries(write([{ name: join(dir, "`<b>.test.ts"), assertionResults }]), dir);
    expect(log.join("\n")).not.toMatch(/^::error/m);
    expect(summary).toContain("(path not shown)");
    expect(summary).not.toContain("<b>");
  });
  it.each(["missing", "malformed", "empty"])("says unknown, not zero, for a %s report", (kind) => {
    const file = kind === "empty" ? write([]) : join(dir, `${kind}.json`);
    if (kind === "malformed") writeFileSync(file, "{");
    const { log, summary } = describeRetries(file, dir);
    expect(log).toEqual([expect.stringMatching(/^::warning .*unknown\.$/)]);
    expect(summary).toContain("unknown");
  });
});
