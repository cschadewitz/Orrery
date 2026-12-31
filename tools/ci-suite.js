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
import { join, relative, resolve, sep } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { pathToFileURL } from "node:url";

const require = createRequire(import.meta.url);
const readJson = (path) => JSON.parse(readFileSync(path, "utf8"));
const local = (path) => relative(process.cwd(), path).split(sep).join("/");
const digest = (path) => createHash("sha256").update(readFileSync(path)).digest("hex");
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
    if (name !== `receipt-${receipt.shard}.json`) wrong.push(`${name} is the receipt of shard ${receipt.shard}`);
    if (seen.has(receipt.shard)) wrong.push(`shard ${receipt.shard} is there twice`);
    seen.set(receipt.shard, name);
    if (receipt.total !== total) wrong.push(`${name} is one of ${receipt.total} shards, not of ${total}`);
    if (blob !== receipt.blob) wrong.push(`${name} is not the receipt of the blob beside it`);
    if (!isDeepStrictEqual(receipt.identity, own))
      wrong.push(`${name} is from ${JSON.stringify(receipt.identity)}, not ${JSON.stringify(own)}`);
    if (!Number.isInteger(receipt.attempt) || receipt.attempt < 1 || receipt.attempt > attempt)
      wrong.push(`${name} is from attempt ${receipt.attempt} of ${attempt}`);
    for (const [path, counts] of Object.entries(receipt.files)) {
      if (files[path]) wrong.push(`${path} ran in two shards`);
      files[path] = counts;
    }
  }
  for (let shard = 1; shard <= total; shard += 1) if (!seen.has(shard)) wrong.push(`shard ${shard} is missing`);
  if (receipts.length !== total) wrong.push(`${receipts.length} receipts for ${total} shards`);
  return { wrong: [...wrong, ...compareFiles(files, discovered)], files };
}

/** The whole-suite coverage that misses its threshold; a threshold that is not set misses too. */
export const missedThresholds = (coverage, thresholds) =>
  Object.entries(coverage)
    .filter(([name, percent]) => !(thresholds?.[name] > 0 && percent >= thresholds[name]))
    .map(([name, percent]) => `coverage of ${name} is ${percent}%, with a threshold of ${thresholds?.[name]}`);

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
  const { total } = readJson("coverage/coverage-summary.json");
  const names = ["statements", "branches", "functions", "lines"];
  const coverage = Object.fromEntries(names.map((name) => [name, total[name].pct]));
  const { resolveConfig } = await import("vitest/node");
  const { test } = await resolveConfig({ root: process.cwd() });
  const set = test.coverage.thresholds;
  demand(missedThresholds(coverage, set));
  const thresholds = Object.fromEntries(names.map((name) => [name, set[name]]));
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
