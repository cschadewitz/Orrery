/**
 * Proof that ci.yml ran the whole suite once, however it was split (docs/ci-runners.md, "The suite's receipt").
 *
 *   node tools/ci-suite.js shard <dir> <report.json>             beside a shard's blob: what it ran, and the blob's digest
 *   node tools/ci-suite.js check <dir>                           before the merge: the shards are one complete run
 *   node tools/ci-suite.js merged <dir> <report.json> <out>      after it: the merged report says the same; the receipt
 *   node tools/ci-suite.js whole <report.json> <out>             the suite in one job: the same receipt
 *
 * `<dir>` has `blobs/blob-<shard>.json`, which Vitest merges, and `receipts/receipt-<shard>.json`.
 * A receipt holds paths, counts and percentages. No test name, message or output is copied into one.
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, matchesGlob, relative, resolve, sep } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { pathToFileURL } from "node:url";

const require = createRequire(import.meta.url);
const readJson = (path) => JSON.parse(readFileSync(path, "utf8"));
const local = (path) => relative(process.cwd(), path).split(sep).join("/");
const digest = (path) => createHash("sha256").update(readFileSync(path)).digest("hex");
const METRICS = ["statements", "branches", "functions", "lines"];
/** The whole suite, and the parts of the app that vitest.config.ts holds to thresholds of their own. */
export const SCOPES = ["all", "**/packages/app/renderer/src/**", "**/packages/app/src/**"];
const COUNTED = { passed: "passed", failed: "failed", skipped: "skipped", pending: "skipped", todo: "todo" };

/** The run, commit and tools that every shard has to share. */
export function identity(env = process.env) {
  return {
    run: env.GITHUB_RUN_ID ?? "local",
    candidate: execFileSync("git", ["rev-parse", "HEAD"], { encoding: "utf8" }).trim(),
    node: process.version,
    vitest: require("vitest/package.json").version,
    system: `${process.platform}-${process.arch}`,
  };
}

/** Vitest's JSON report as `{ path: { passed, failed, skipped, todo } }`. */
export function filesOf(report) {
  const files = {};
  for (const { name, assertionResults } of report.testResults) {
    const path = local(name);
    if (files[path]) throw new Error(`${path} is in the report twice`);
    const counts = { passed: 0, failed: 0, skipped: 0, todo: 0 };
    for (const { status } of assertionResults) {
      if (!COUNTED[status]) throw new Error(`${path} has a test with the unknown result "${status}"`);
      counts[COUNTED[status]] += 1;
    }
    files[path] = counts;
  }
  return files;
}

/** Every way the executed files differ from the ones that Vitest finds. */
export function compareFiles(files, discovered) {
  const found = new Set(discovered);
  return [
    ...discovered.filter((path) => !files[path]).map((path) => `${path} did not run`),
    ...Object.keys(files)
      .filter((path) => !found.has(path))
      .map((path) => `${path} ran and is not in the suite`),
    ...Object.entries(files)
      .filter(([, counts]) => counts.failed > 0)
      .map(([path]) => `${path} has a failed test`),
    ...Object.entries(files)
      .filter(([, counts]) => Object.values(counts).every((count) => count === 0))
      .map(([path]) => `${path} holds no test`),
  ];
}

/**
 * Every reason why `receipts` (`{ name, blob, receipt }`: a receipt's file name, its blob's digest and its content)
 * are not `total` different shards of one run over `discovered`. A re-run shard has a later attempt than the others.
 */
export function checkShards(receipts, { total, own, attempt, discovered }) {
  const wrong = [];
  const files = {};
  const seen = new Map();
  for (const { name, blob, receipt } of receipts) {
    const shape = malformed(receipt);
    if (shape.length > 0) {
      wrong.push(...shape.map((problem) => `${name} is malformed: ${problem}`));
      continue;
    }
    if (name !== `receipt-${receipt.shard}.json`) wrong.push(`${name} is the receipt of shard ${receipt.shard}`);
    if (seen.has(receipt.shard)) wrong.push(`shard ${receipt.shard} is there twice`);
    seen.set(receipt.shard, name);
    if (receipt.total !== total) wrong.push(`${name} is one of ${receipt.total} shards, not of ${total}`);
    if (blob !== receipt.blob) wrong.push(`${name} is not the receipt of the blob beside it`);
    for (const key of Object.keys(own))
      if (receipt.identity[key] !== own[key])
        wrong.push(`${name} is from ${key} ${receipt.identity[key]}, not ${own[key]}`);
    if (receipt.attempt > attempt) wrong.push(`${name} is from attempt ${receipt.attempt} of ${attempt}`);
    for (const [path, counts] of Object.entries(receipt.files)) {
      if (files[path]) wrong.push(`${path} ran in two shards`);
      files[path] = counts;
    }
  }
  for (let shard = 1; shard <= total; shard += 1) if (!seen.has(shard)) wrong.push(`shard ${shard} is missing`);
  if (receipts.length !== total) wrong.push(`${receipts.length} receipts for ${total} shards`);
  return { wrong: [...wrong, ...compareFiles(files, discovered)], files };
}

/** What is wrong with the shape of a receipt. Nothing of its content is repeated. */
export function malformed(receipt) {
  const count = (value) => Number.isSafeInteger(value) && value >= 0;
  const record = (value) => typeof value === "object" && value !== null && !Array.isArray(value);
  const keys = (value, names) => record(value) && isDeepStrictEqual(Object.keys(value).sort(), [...names].sort());
  const path = (value) =>
    /^[\w@.+()[\]-]+(?:\/[\w@.+()[\]-]+)*$/.test(value) &&
    !value.split("/").some((part) => part === "." || part === "..");
  const forms = {
    run: /^(?:\d{1,20}|local)$/,
    candidate: /^[0-9a-f]{40}$/,
    node: /^v\d+\.\d+\.\d+$/,
    vitest: /^\d+\.\d+\.\d+$/,
    system: /^[a-z0-9]+-[a-z0-9]+$/,
  };
  if (!keys(receipt, ["shard", "total", "attempt", "identity", "blob", "files"])) return ["it has other fields"];
  const { identity: from, files } = receipt;
  const wrong = [];
  for (const name of ["shard", "total", "attempt"])
    if (!count(receipt[name]) || receipt[name] < 1) wrong.push(`its ${name} is no number above 0`);
  if (typeof receipt.blob !== "string" || !/^[0-9a-f]{64}$/.test(receipt.blob)) wrong.push("its blob is no digest");
  if (!keys(from, Object.keys(forms))) wrong.push("its identity has other fields");
  else
    for (const [name, form] of Object.entries(forms))
      if (typeof from[name] !== "string" || !form.test(from[name])) wrong.push(`its ${name} is malformed`);
  if (!record(files) || Object.keys(files).length === 0) return [...wrong, "it names no files"];
  if (!Object.keys(files).every(path)) wrong.push("it names a file by something other than a path in the repository");
  if (
    !Object.values(files).every(
      (counts) => keys(counts, ["passed", "failed", "skipped", "todo"]) && Object.values(counts).every(count),
    )
  )
    wrong.push("its counts are malformed");
  return wrong;
}

/** `{ scope: { metric: percent } }` from coverage-summary.json, for the thresholds' scopes. Vitest enforces them itself. */
export function coverageOf(summaryJson) {
  const { total, ...files } = summaryJson;
  const percent = (entries, metric) => {
    const sum = (key) => entries.reduce((all, entry) => all + entry[metric][key], 0);
    // As istanbul rounds: down, to two digits.
    return entries.length === 0
      ? 0
      : sum("total") === 0
        ? 100
        : Math.floor((sum("covered") * 1e4) / sum("total")) / 100;
  };
  return Object.fromEntries(
    SCOPES.map((scope) => {
      const entries =
        scope === "all"
          ? [total]
          : Object.keys(files)
              .filter((path) => matchesGlob(local(path), scope))
              .map((path) => files[path]);
      return [scope, Object.fromEntries(METRICS.map((metric) => [metric, percent(entries, metric)]))];
    }),
  );
}

/** The configured thresholds by scope. */
export const thresholdsOf = (set = {}) => ({
  ...Object.fromEntries(Object.entries(set).filter(([, value]) => typeof value === "object")),
  all: Object.fromEntries(METRICS.filter((metric) => metric in set).map((metric) => [metric, set[metric]])),
});

/** Every scope without its four thresholds, or that misses one, and every scope this script does not know. */
export function missedThresholds(coverage, thresholds) {
  return [
    ...Object.keys(thresholds)
      .filter((scope) => !SCOPES.includes(scope))
      .map((scope) => `${scope} has thresholds that the receipt does not cover`),
    ...SCOPES.flatMap((scope) =>
      METRICS.filter((metric) => {
        const least = thresholds[scope]?.[metric];
        return !(least > 0 && coverage[scope]?.[metric] >= least);
      }).map(
        (metric) =>
          `${metric} of ${scope}: ${coverage[scope]?.[metric]}% covered, with a threshold of ${thresholds[scope]?.[metric]}`,
      ),
    ),
  ];
}

/** The files that Vitest itself finds for the suite. */
function discover() {
  const dir = mkdtempSync(join(tmpdir(), "orrery-suite-"));
  try {
    const out = join(dir, "files.json");
    const vitest = join(require.resolve("vitest/package.json"), "..", "vitest.mjs");
    execFileSync(process.execPath, [vitest, "list", "--filesOnly", `--json=${out}`], {
      stdio: ["ignore", "ignore", "inherit"],
    });
    return readJson(out).map(({ file }) => local(file));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function readShards(dir) {
  const list = (kind) => (existsSync(join(dir, `${kind}s`)) ? readdirSync(join(dir, `${kind}s`)).sort() : []);
  const [receipts, blobs] = [list("receipt"), list("blob")];
  const paired = receipts.map((name) => name.replace("receipt-", "blob-"));
  if (!isDeepStrictEqual(paired, blobs))
    throw new Error(`receipts and blobs do not pair: ${[...receipts, ...blobs].join(", ") || "there are none"}`);
  return receipts.map((name, index) => ({
    name,
    blob: digest(join(dir, "blobs", blobs[index])),
    receipt: readJson(join(dir, "receipts", name)),
  }));
}

const demand = (wrong) => {
  if (wrong.length === 0) return;
  for (const line of wrong.slice(0, 50)) console.error(`::error::${line}`);
  throw new Error(`the suite is not proven: ${wrong.length} problem(s)`);
};

const summary = (files) =>
  Object.values(files).reduce(
    (sum, counts) => {
      for (const name of Object.keys(counts)) sum[name] += counts[name];
      return sum;
    },
    { files: Object.keys(files).length, passed: 0, failed: 0, skipped: 0, todo: 0 },
  );

/** The receipt of a finished suite, with the coverage it reached and had to reach. */
async function finish(out, files, shards) {
  const coverage = coverageOf(readJson("coverage/coverage-summary.json"));
  const { resolveConfig } = await import("vitest/node");
  const { test } = await resolveConfig({ root: process.cwd() });
  const thresholds = thresholdsOf(test.coverage.thresholds);
  demand(missedThresholds(coverage, thresholds));
  const counts = summary(files);
  writeFileSync(
    out,
    `${JSON.stringify({ identity: identity(), shards, counts, coverage, thresholds, files }, null, 1)}\n`,
  );
  console.log(`The whole suite ran once: ${JSON.stringify(counts)}; coverage ${JSON.stringify(coverage)}`);
}

async function main([command, ...args]) {
  const { SHARD, SHARD_TOTAL, GITHUB_RUN_ATTEMPT = "1" } = process.env;
  const attempt = Number(GITHUB_RUN_ATTEMPT);
  if (command === "shard") {
    const [dir, report] = args;
    const files = filesOf(readJson(report));
    const receipt = { shard: Number(SHARD), total: Number(SHARD_TOTAL), attempt, identity: identity() };
    const blob = digest(join(dir, "blobs", `blob-${SHARD}.json`));
    mkdirSync(join(dir, "receipts"), { recursive: true });
    writeFileSync(join(dir, "receipts", `receipt-${SHARD}.json`), JSON.stringify({ ...receipt, blob, files }));
    console.log(`Shard ${SHARD} of ${SHARD_TOTAL}: ${JSON.stringify(summary(files))}`);
  } else if (command === "check" || command === "merged") {
    const [dir, report, out] = args;
    const receipts = readShards(dir);
    const expected = { total: Number(SHARD_TOTAL), own: identity(), attempt, discovered: discover() };
    const { wrong, files } = checkShards(receipts, expected);
    demand(wrong);
    if (command === "check") {
      console.log(`${receipts.length} shards are one complete run: ${JSON.stringify(summary(files))}`);
      return;
    }
    const merged = filesOf(readJson(report));
    demand(
      [...new Set([...Object.keys(files), ...Object.keys(merged)])]
        .filter((path) => !isDeepStrictEqual(files[path], merged[path]))
        .map((path) => `${path} has other results in the merged report than in its shard`),
    );
    const shards = receipts.map(({ receipt }) => ({ shard: receipt.shard, attempt: receipt.attempt }));
    await finish(out, merged, shards);
  } else if (command === "whole") {
    const [report, out] = args;
    const files = filesOf(readJson(report));
    demand(compareFiles(files, discover()));
    await finish(out, files, [{ shard: 1, attempt }]);
  } else throw new Error(`unknown command: ${command}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href)
  main(process.argv.slice(2)).catch((error) => {
    console.error(`::error::${error.message}`);
    process.exitCode = 1;
  });
