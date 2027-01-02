/** tools/ci-suite.js: the shards of a run are the whole suite, once, or the run fails. */
import { execFileSync, spawnSync } from "node:child_process";
import {
  cpSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import {
  checkShards,
  compareFiles,
  coverageOf,
  filesOf,
  malformed,
  missedThresholds,
  SCOPES,
  thresholdsOf,
} from "../ci-suite.js";

const own = { run: "7", candidate: "a".repeat(40), node: "v24.0.0", vitest: "5.1.2", system: "linux-x64" };
const ok = { passed: 1, failed: 0, skipped: 0, todo: 0 };
const shard = (number, files, change = {}) => ({
  name: `receipt-${number}.json`,
  blob: String(number).repeat(64),
  receipt: {
    ...{ shard: number, total: 2, attempt: 1, identity: own, blob: String(number).repeat(64) },
    files: Object.fromEntries(files.map((path) => [path, ok])),
    ...change,
  },
});
const expected = { total: 2, own, attempt: 2, discovered: ["a", "b", "c"] };
const problems = (...receipts) => checkShards(receipts, expected).wrong;

describe("the shards", () => {
  it("are accepted as one complete run, a re-run one among them", () => {
    expect(problems(shard(1, ["a", "b"]), shard(2, ["c"], { attempt: 2 }))).toEqual([]);
  });

  it.each([
    ["a missing shard", [shard(1, ["a", "b", "c"])], "shard 2 is missing"],
    [
      "a shard given twice",
      [shard(1, ["a", "b"]), { ...shard(1, ["c"]), name: "receipt-2.json" }],
      "shard 1 is there twice",
    ],
    [
      "a renamed shard",
      [shard(1, ["a"]), { ...shard(1, ["b", "c"]), name: "receipt-2.json" }],
      "receipt-2.json is the receipt of shard 1",
    ],
    [
      "a shard of another plan",
      [shard(1, ["a", "b"]), shard(2, ["c"], { total: 4 })],
      "receipt-2.json is one of 4 shards, not of 2",
    ],
    ["a third shard", [shard(1, ["a"]), shard(2, ["b"]), shard(3, ["c"])], "3 receipts for 2 shards"],
    [
      "another shard's blob",
      [shard(1, ["a", "b"]), { ...shard(2, ["c"]), blob: "1".repeat(64) }],
      "receipt-2.json is not the receipt of the blob beside it",
    ],
    ["a file run by both", [shard(1, ["a", "b"]), shard(2, ["b", "c"])], "b ran in two shards"],
    ["a file run by neither", [shard(1, ["a"]), shard(2, ["b"])], "c did not run"],
    ["a file outside the suite", [shard(1, ["a", "b"]), shard(2, ["c", "d"])], "d ran and is not in the suite"],
    [
      "a later attempt than this one",
      [shard(1, ["a", "b"]), shard(2, ["c"], { attempt: 3 })],
      "receipt-2.json is from attempt 3 of 2",
    ],
  ])("are refused with %s", (_, receipts, problem) => expect(problems(...receipts)).toContain(problem));

  it.each([
    ["run", "8"],
    ["candidate", "b".repeat(40)],
    ["node", "v24.0.1"],
    ["vitest", "5.1.3"],
    ["system", "linux-arm64"],
  ])("are refused when one has another %s", (key, value) => {
    const other = shard(2, ["c"], { identity: { ...own, [key]: value } });
    expect(problems(shard(1, ["a", "b"]), other)).toEqual([`receipt-2.json is from ${key} ${value}, not ${own[key]}`]);
  });

  it("are refused when a receipt is malformed, without repeating what it says", () => {
    const { receipt } = shard(1, ["packages/a/test/a.test.ts"]);
    expect(malformed(receipt)).toEqual([]);
    const text = "::warning::SECRET";
    for (const change of [
      { more: text },
      { shard: text },
      { shard: 0 },
      { attempt: 1.5 },
      { total: "2" },
      { blob: text },
      { identity: { ...own, more: text } },
      { identity: text },
      ...Object.keys(own).map((key) => ({ identity: { ...own, [key]: text } })),
      { identity: { ...own, node: "v24.0.0\nSECRET" } },
      { files: {} },
      { files: [text] },
      ...[text, "../a", "/a", "a//b", "a/./b", "a\nb"].map((path) => ({ files: { [path]: ok } })),
      ...[-1, 0.5, "1", null, NaN].map((passed) => ({ files: { a: { ...ok, passed } } })),
      { files: { a: { ...ok, more: 1 } } },
      { files: { a: text } },
    ]) {
      const wrong = malformed({ ...receipt, ...change });
      expect(wrong, JSON.stringify(change)).toHaveLength(1);
      expect(wrong[0]).not.toContain("SECRET");
      expect(problems(shard(1, ["a", "b"]), shard(2, ["c"], change)).join("\n")).not.toContain("SECRET");
    }
    for (const none of [null, [], text, 1]) expect(malformed(none)).toHaveLength(1);
  });
});

it("refuses a failed test, a file without one, a result it does not know and a file reported twice", () => {
  expect(compareFiles({ a: { ...ok, failed: 1 }, b: { ...ok, passed: 0 } }, ["a", "b"])).toEqual([
    "a has a failed test",
    "b holds no test",
  ]);
  const file = (...results) => ({ name: resolve("a.js"), assertionResults: results.map((status) => ({ status })) });
  expect(filesOf({ testResults: [file("passed", "skipped", "pending", "todo")] })).toEqual({
    "a.js": { passed: 1, failed: 0, skipped: 2, todo: 1 },
  });
  expect(() => filesOf({ testResults: [file("maybe")] })).toThrow("unknown result");
  expect(() => filesOf({ testResults: [file("passed"), file("passed")] })).toThrow("twice");
});

describe("the coverage in the receipt", () => {
  const [all, renderer, node] = SCOPES;
  const four = (value) => ({ statements: value, branches: value, functions: value, lines: value });
  const set = { ...four(88), [renderer]: four(86), [node]: four(95) };
  const reached = { [all]: four(90), [renderer]: four(90), [node]: four(96) };

  it("is held to exactly the scopes that vitest.config.ts has", async () => {
    vi.stubEnv("VITEST_SHARD_REPORT", "");
    vi.resetModules();
    const { default: config } = await import("../../vitest.config.ts");
    vi.unstubAllEnvs();
    const thresholds = thresholdsOf(config.test.coverage.thresholds);
    expect(Object.keys(thresholds).toSorted()).toEqual(SCOPES.toSorted());
    expect(missedThresholds(Object.fromEntries(SCOPES.map((scope) => [scope, four(100)])), thresholds)).toEqual([]);
    expect(missedThresholds(Object.fromEntries(SCOPES.map((scope) => [scope, four(50)])), thresholds)).toHaveLength(12);
  });

  it("is refused below a threshold, without one, and for a scope that is missing or unknown", () => {
    expect(missedThresholds(reached, thresholdsOf(set))).toEqual([]);
    for (const scope of SCOPES) {
      expect(missedThresholds({ ...reached, [scope]: { ...four(99), lines: 50 } }, thresholdsOf(set))).toHaveLength(1);
      expect(missedThresholds({ ...reached, [scope]: undefined }, thresholdsOf(set))).toHaveLength(4);
      expect(missedThresholds(reached, { ...thresholdsOf(set), [scope]: undefined })).toHaveLength(4);
      expect(missedThresholds(reached, { ...thresholdsOf(set), [scope]: { ...four(1), lines: 0 } })).toHaveLength(1);
    }
    expect(missedThresholds(reached, thresholdsOf({ ...set, "**/other/**": four(1) }))).toHaveLength(1);
    expect(missedThresholds(reached, thresholdsOf(undefined))).toHaveLength(12);
  });

  it("is summed over the files of each scope", () => {
    const entry = (covered, total) => ({ ...four({ covered, total }) });
    const at = (path) => resolve("packages/app", path);
    expect(
      coverageOf({
        total: entry(2, 3),
        [at("renderer/src/a.ts")]: entry(1, 3),
        [at("renderer/src/deep/b.ts")]: entry(1, 3),
        [at("src/c.ts")]: entry(9, 10),
        [resolve("packages/core/src/d.ts")]: entry(0, 100),
      }),
    ).toEqual({ [all]: four(66.66), [renderer]: four(33.33), [node]: four(90) });
    expect(coverageOf({ total: entry(1, 1) })).toEqual({ [all]: four(100), [renderer]: four(0), [node]: four(0) });
  });
});

describe("with real Vitest shards", () => {
  const script = resolve("tools/ci-suite.js");
  const vitest = resolve("node_modules/vitest/vitest.mjs");
  const reporter = resolve("tools/ci-blob-reporter.js");
  let dir;
  const inherited = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => !/^(VITEST|NODE_V8_COV)/.test(name)),
  );
  const node = (args, env = {}) =>
    spawnSync(process.execPath, args, {
      cwd: dir,
      encoding: "utf8",
      env: { ...inherited, SHARD_TOTAL: "2", GITHUB_RUN_ID: "7", GITHUB_RUN_ATTEMPT: "1", ...env },
    });
  const passes = (args, env) => {
    const done = node(args, env);
    expect(done.status, done.stdout + done.stderr).toBe(0);
  };
  const check = (suite) => node([script, "check", suite]);

  beforeAll(() => {
    dir = realpathSync(mkdtempSync(join(tmpdir(), "ci-suite-")));
    symlinkSync(resolve("node_modules"), join(dir, "node_modules"), "junction");
    writeFileSync(join(dir, "package.json"), '{ "type": "module" }');
    writeFileSync(
      join(dir, "vitest.config.js"),
      `const least = Number(process.env.LEAST ?? 100);
const all = { statements: least, branches: least, functions: least, lines: least };
export default { test: { include: ["*.test.js"], coverage: { provider: "v8", include: ["packages/**/*.js"], reporter: ["json-summary"],
  thresholds: process.env.VITEST_SHARD_REPORT ? {} : { ...all, "**/packages/app/renderer/src/**": all, "**/packages/app/src/**": all } } } };
`,
    );
    for (const path of ["packages/app/src", "packages/app/renderer/src"]) {
      mkdirSync(join(dir, path), { recursive: true });
      writeFileSync(join(dir, path, "used.js"), "export const a = () => 1;\nexport const b = () => 2;\n");
    }
    for (const name of ["a", "b"])
      writeFileSync(
        join(dir, `${name}.test.js`),
        `import { expect, it } from "vitest";\nimport { ${name} } from "./packages/app/src/used.js";
import { ${name} as shown } from "./packages/app/renderer/src/used.js";
console.log("PRINTED at load");
it("runs", { retry: 1 }, ({ task }) => {
  console.error("PRINTED in a test");
  task.meta.note = "NOTED";
  if (task.result.retryCount === 0) throw new Error("THROWN at first");
  expect(${name}() + shown()).toBeGreaterThan(0);
});\nit.skip("later", () => {});\n`,
      );
    const git = (...args) =>
      execFileSync("git", ["-c", "user.name=CI", "-c", "user.email=ci@example.invalid", ...args], { cwd: dir });
    git("init", "-q");
    git("add", "*.js", "packages");
    git("commit", "-qm", "suite");
    for (const SHARD of ["1", "2"]) {
      const out = [`--outputFile.blob=suite/blobs/blob-${SHARD}.json`, "--outputFile.json=shard.json"];
      const args = ["run", "--coverage", `--shard=${SHARD}/2`, "--reporter=json", `--reporter=${reporter}`, ...out];
      passes([vitest, ...args], { VITEST_SHARD_REPORT: "1" });
      passes([script, "shard", "suite", "shard.json"], { SHARD });
    }
  }, 60_000);
  afterAll(() => rmSync(dir, { recursive: true, force: true }));

  const merge = (env) =>
    node(
      [vitest, "run", "--merge-reports=suite/blobs", "--coverage", "--reporter=json", "--outputFile.json=merged.json"],
      env,
    );

  it("merges them to full coverage, which neither has alone, and writes the receipt", () => {
    expect(check("suite").status).toBe(0);
    expect(merge().status).toBe(0);
    passes([script, "merged", "suite", "merged.json", "receipt.json"]);
    const receipt = JSON.parse(readFileSync(join(dir, "receipt.json"), "utf8"));
    const one = { passed: 1, failed: 0, skipped: 1, todo: 0 };
    expect(receipt).toMatchObject({
      identity: { run: "7", node: process.version },
      shards: [
        { shard: 1, attempt: 1 },
        { shard: 2, attempt: 1 },
      ],
      counts: { files: 2, passed: 2, failed: 0, skipped: 2, todo: 0 },
      coverage: Object.fromEntries(SCOPES.map((scope) => [scope, { statements: 100, lines: 100 }])),
      thresholds: Object.fromEntries(SCOPES.map((scope) => [scope, { statements: 100, lines: 100 }])),
      files: { "a.test.js": one, "b.test.js": one },
    });
    // The suite in one job gives the same receipt, but for its one shard.
    passes([vitest, "run", "--coverage", "--reporter=json", "--outputFile.json=whole.json"]);
    passes([script, "whole", "whole.json", "whole-receipt.json"]);
    expect(JSON.parse(readFileSync(join(dir, "whole-receipt.json"), "utf8"))).toEqual({
      ...receipt,
      shards: [{ shard: 1, attempt: 1 }],
    });
  }, 60_000);

  it("leaves what the tests printed out of the blobs", () => {
    for (const shard of [1, 2]) {
      const blob = readFileSync(join(dir, `suite/blobs/blob-${shard}.json`), "utf8");
      expect(blob).toContain("runs");
      expect(blob).not.toMatch(/PRINTED|NOTED|THROWN/);
    }
  });

  it("fails the merge on a missed threshold, and the receipt when none was set", () => {
    expect(merge({ LEAST: "101" }).status).toBe(1);
    expect(merge({ VITEST_SHARD_REPORT: "1" }).status).toBe(0);
    const done = node([script, "merged", "suite", "merged.json", "none.json"], { VITEST_SHARD_REPORT: "1" });
    expect(done.status).toBe(1);
    expect(done.stderr).toContain("with a threshold of undefined");
  }, 60_000);

  it.each([
    [
      "a missing shard",
      (path) => ["blobs/blob-2.json", "receipts/receipt-2.json"].forEach((f) => rmSync(join(path, f))),
    ],
    ["a missing receipt", (path) => rmSync(join(path, "receipts/receipt-2.json"))],
    [
      "a shard copied over the other",
      (path) => {
        cpSync(join(path, "blobs/blob-1.json"), join(path, "blobs/blob-2.json"));
        cpSync(join(path, "receipts/receipt-1.json"), join(path, "receipts/receipt-2.json"));
      },
    ],
    [
      "a blob that is another shard's",
      (path) => cpSync(join(path, "blobs/blob-1.json"), join(path, "blobs/blob-2.json")),
    ],
    [
      "a renamed shard",
      (path) => {
        renameSync(join(path, "blobs/blob-2.json"), join(path, "blobs/blob-3.json"));
        renameSync(join(path, "receipts/receipt-2.json"), join(path, "receipts/receipt-3.json"));
      },
    ],
    ["no shard at all", (path) => rmSync(path, { recursive: true })],
  ])("refuses %s", (_, change) => {
    cpSync(join(dir, "suite"), join(dir, "changed"), { recursive: true });
    change(join(dir, "changed"));
    const done = check("changed");
    rmSync(join(dir, "changed"), { recursive: true, force: true });
    expect(done.status, done.stdout).toBe(1);
  });

  it("refuses shards that lack a test file of the suite", () => {
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "c.test.js"), 'import { it } from "vitest";\nit("is new", () => {});\n');
    const done = check("suite");
    rmSync(join(dir, "c.test.js"));
    expect(done.status).toBe(1);
    expect(done.stderr).toContain("c.test.js did not run");
  });
});
