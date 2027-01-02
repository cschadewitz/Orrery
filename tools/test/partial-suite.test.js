/** A run that Vitest stopped early: what its report looks like, and that nothing reads it as the whole suite. */
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { describeSuite, unfinished } from "../partial-suite.js";
import { describeRetries } from "../retry-report.js";

let dir;
/** Runs the pinned Vitest over a small suite, one file at a time in the order of their names. */
const suite = (...args) => {
  const file = join(dir, "report.json");
  const coverage = join(dir, "coverage");
  rmSync(file, { force: true });
  rmSync(coverage, { recursive: true, force: true });
  // CI sets this for the outer run, and Vitest puts it above --maxWorkers.
  const env = { ...process.env, VITEST_MAX_WORKERS: "1" };
  const run = spawnSync(
    process.execPath,
    [
      resolve("node_modules/vitest/vitest.mjs"),
      "run",
      `--root=${dir}`,
      "--coverage.enabled",
      "--coverage.reporter=json-summary",
      `--coverage.reportsDirectory=${coverage}`,
      "--reporter=json",
      `--outputFile.json=${file}`,
      ...args,
    ],
    { encoding: "utf8", cwd: dir, env },
  );
  return { status: run.status, file, report: JSON.parse(readFileSync(file, "utf8")), covered: existsSync(coverage) };
};
const write = (name, text) => writeFileSync(join(dir, name), `import { expect, it } from "vitest";\n${text}`);

beforeAll(() => {
  dir = realpathSync(mkdtempSync(join(tmpdir(), "orrery-partial-")));
  mkdirSync(join(dir, "node_modules"));
  writeFileSync(
    join(dir, "vitest.config.mjs"),
    `class ByName {
  shard(files) { return files; }
  sort(files) { return [...files].sort((a, b) => (a.moduleId < b.moduleId ? -1 : 1)); }
}
export default { test: { include: ["*.test.mjs"], sequence: { sequencer: ByName } } };
`,
  );
  write("a.test.mjs", `let runs = 0;\nit("transient", () => expect(++runs).toBe(2));\nit.skip("skipped", () => {});`);
  write("b.test.mjs", `it("first", () => {});`);
  write("d.test.mjs", `it("last", () => {});`);
});
afterAll(() => rmSync(dir, { recursive: true, force: true }));

describe("with one retry and a limit of one failed test", () => {
  it("goes on after a test that its retry rescued", () => {
    rmSync(join(dir, "c.test.mjs"), { force: true });
    const { status, file, report, covered } = suite("--retry=1", "--bail=1");
    expect(status).toBe(0);
    expect(covered).toBe(true);
    expect(unfinished(report)).toEqual({ total: 3, notStarted: 0, cutShort: 0 });
    expect(describeSuite(file)).toEqual({ warn: false, text: "Every test file ran to its end." });
    expect(describeRetries(file, dir).summary).toContain("passed on the retry: 1.\n");
  });

  it("stops after the last attempt of a lasting failure, stays red and is called partial", () => {
    const attempts = join(dir, "attempts");
    rmSync(attempts, { force: true });
    write(
      "c.test.mjs",
      `import { appendFileSync } from "node:fs";
it("lasting", () => { appendFileSync(${JSON.stringify(attempts)}, "x"); expect(1, "hunter2").toBe(2); });
it("after it", () => {});`,
    );
    const { status, file, report, covered } = suite("--retry=1", "--bail=1");
    expect(status).toBe(1);
    expect(readFileSync(attempts, "utf8")).toBe("xx");
    expect(covered).toBe(false);
    expect(unfinished(report)).toEqual({ total: 4, notStarted: 1, cutShort: 1 });
    const { warn, text } = describeSuite(file);
    expect(warn).toBe(true);
    expect(text).toContain("partial: of 4 test files, 1 never started and 1 were cut short");
    expect(text).not.toContain("hunter2");
    expect(describeRetries(file, dir).summary).toContain("this count is partial");

    // The advisory evidence must not repeat that the file which never started failed.
    const temp = join(dir, "temp");
    rmSync(temp, { recursive: true, force: true });
    mkdirSync(join(temp, "ci-shadow-evidence"), { recursive: true });
    writeFileSync(join(temp, "full-suite.json"), JSON.stringify(report));
    const sha = "a".repeat(40);
    const run = { repository: "cschadewitz/Orrery", runId: 1, attempt: 1, event: "pull_request", node: 24 };
    const identity = { ...run, base: sha, head: sha, candidate: sha };
    writeFileSync(join(temp, "ci-shadow-identity.json"), JSON.stringify(identity));
    execFileSync(process.execPath, [resolve("tools/ci-shadow/record.js")], {
      cwd: dir,
      env: { ...process.env, RUNNER_TEMP: temp },
    });
    expect(JSON.parse(readFileSync(join(temp, "ci-shadow-evidence/evidence.json"), "utf8")).suite).toBeNull();
  });

  it("does not call a whole failed run partial, or a file that could not load", () => {
    write("c.test.mjs", `throw new Error("cannot load");`);
    const { status, report } = suite("--bail=0", "--retry=1");
    expect(status).toBe(1);
    expect(unfinished(report)).toEqual({ total: 4, notStarted: 0, cutShort: 0 });
  });
});

it.each(["missing", "malformed", "empty"])("says unknown for a %s report", (kind) => {
  const file = join(dir, `${kind}.json`);
  if (kind !== "missing") writeFileSync(file, kind === "empty" ? '{"testResults":[]}' : "{");
  expect(describeSuite(file)).toEqual({ warn: true, text: expect.stringContaining("unknown") });
});
