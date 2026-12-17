#!/usr/bin/env node
// `eslint .`, one package at a time. Typed lint builds a TypeScript program for the project each
// file belongs to; for the root project (tsconfig.json) that is every package's sources and tests
// at once, and a single ESLint run over the whole repository outgrew a 6144 MB heap in December
// 2026. So each package under packages/ is linted by its own ESLint process, whose root-project
// files resolve through a generated tsconfig holding only that package's share of the root
// project's `include` (plus what it imports). One more process lints everything outside packages/.
// The renderer, the dashboard and the other projects with their own tsconfig are unchanged.
//
// ESLINT_CONCURRENCY sets how many of these processes run at once: unset or "off" is one at a time,
// "auto" is half the cores, or a positive integer. The count is bounded by the memory the process
// may use (its own OS limit, or the machine's). Each ESLint process itself is single-threaded.
// Extra arguments go to every ESLint run, after its paths.
import { spawn } from "node:child_process";
import { mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { availableParallelism, totalmem } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const GIB = 1024 ** 3;
/**
 * Peak of one shard's ESLint process. Measured as peak RSS of single-threaded ESLint on each
 * shard of this repository with a 4096 MB heap (December 2026): the app with its renderer
 * 3.3 GiB, everything outside packages/ 3.9 GiB, agents, daemon and engine about 2.3 GiB, the
 * rest below 1.4 GiB. The whole repository in one process peaked at 7.2 GiB.
 */
export const SHARD_BYTES = 4 * GIB;
/** Left for this process, the shell and the runner itself. */
export const RESERVE_BYTES = 1 * GIB;
/** The shard that lints everything outside packages/. */
export const REST = "(outside packages)";

/**
 * The memory this process may use: the OS limit on this process (Node's
 * process.constrainedMemory(), which reads the process's own cgroup, not the hierarchy's
 * root) when it is known and below the machine's memory, else the machine's memory.
 */
export function memoryLimit(constrained = process.constrainedMemory?.(), machine = totalmem()) {
  // 0, undefined or an "unlimited" value at or above the machine's memory: no usable limit.
  const limited = typeof constrained === "number" && constrained > 0 && constrained < machine;
  return limited ? { bytes: constrained, source: "process limit" } : { bytes: machine, source: "machine memory" };
}

/**
 * How many shards to lint at once: one unless more are requested, and never more than `memory`
 * holds. A value that is neither "off", "auto" nor a positive integer is an error.
 */
export function chooseConcurrency(requested, { cores = availableParallelism(), memory = memoryLimit() } = {}) {
  const { bytes, source } = memory;
  const value = requested?.trim() || "off";
  let asked;
  if (value === "off") return { parallel: 1 };
  if (value === "auto") asked = Math.max(1, Math.floor(cores / 2));
  else if (/^[1-9][0-9]*$/.test(value)) asked = Number(value);
  else
    return {
      error: `lint: ESLINT_CONCURRENCY must be "off", "auto" or a positive integer, not ${JSON.stringify(value)}`,
    };
  const fits = Math.max(1, Math.floor((bytes - RESERVE_BYTES) / SHARD_BYTES));
  const parallel = Math.min(asked, fits);
  // Always said when parallel runs are requested, so a run's log shows the limit and the choice.
  const note = `lint: ESLINT_CONCURRENCY=${value} asks for ${asked} at once; ${(bytes / GIB).toFixed(1)} GiB (${source}) fits ${fits}; linting ${parallel} shard(s) at once`;
  return { parallel, note };
}

/**
 * Splits the root project's `include` patterns among the packages: a `packages/*\/…` pattern
 * goes to every package, a `packages/<name>/…` pattern to that package, anything else to the
 * shard outside packages/. Returns a Map from shard name to its patterns.
 */
export function splitInclude(include, packages) {
  const shards = new Map([...packages.map((name) => [name, []]), [REST, []]]);
  for (const pattern of include) {
    const match = /^packages\/([^/]+)\/(.+)$/.exec(pattern);
    if (match?.[1] === "*") for (const name of packages) shards.get(name).push(`packages/${name}/${match[2]}`);
    else shards.get(match && shards.has(match[1]) ? match[1] : REST).push(pattern);
  }
  return shards;
}

/**
 * Declaration files outside packages/ (the ESLint config's own types, for one) reach the root
 * project only through a package's imports, so the shard that lints them includes them itself.
 */
export const REST_INCLUDE = ["**/*.d.ts"];
export const REST_EXCLUDE = ["packages/**", "**/node_modules/**", "**/dist/**"];

/** ESLint's path arguments for a shard. */
export function shardPaths(name) {
  return name === REST ? [".", "--ignore-pattern", "packages/*/**"] : [`packages/${name}`];
}

/** Counts files under `directory`, to start the largest shards first. */
function countFiles(directory) {
  let count = 0;
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (entry.name === "node_modules" || entry.name === "dist") continue;
    count += entry.isDirectory() ? countFiles(join(directory, entry.name)) : 1;
  }
  return count;
}

/** Writes one tsconfig per shard, extending the root project with only that shard's files. */
function writeShardProjects(root, packages) {
  // typescript-eslint's own TypeScript (see tools/eslint-config) parses tsconfig's comments.
  const require = createRequire(join(root, "tools/eslint-config/package.json"));
  const ts = require("typescript");
  const rootProject = join(root, "tsconfig.json");
  const { config, error } = ts.readConfigFile(rootProject, ts.sys.readFile);
  if (error)
    throw new Error(`lint: cannot read tsconfig.json: ${ts.flattenDiagnosticMessageText(error.messageText, "\n")}`);
  const directory = join(root, "node_modules/.cache/orrery-lint");
  mkdirSync(directory, { recursive: true });
  const projects = new Map();
  for (const [name, include] of splitInclude(config.include ?? [], packages)) {
    const path = join(directory, `tsconfig.${name === REST ? "rest" : name}.json`);
    // Forward slashes: tsconfig globs on Windows too.
    const absolute = (pattern) => join(root, pattern).replaceAll("\\", "/");
    const rest = name === REST;
    const project = {
      extends: rootProject,
      include: [...include, ...(rest ? REST_INCLUDE : [])].map(absolute),
      exclude: [...(config.exclude ?? []), ...(rest ? REST_EXCLUDE : [])].map(absolute),
    };
    writeFileSync(path, `${JSON.stringify(project, null, 2)}\n`);
    projects.set(name, path);
  }
  return projects;
}

/** Runs one shard's ESLint and resolves with its exit code, signal and output. */
function runShard({ eslintCli, root, name, project, extra }) {
  return new Promise((resolveRun) => {
    const started = Date.now();
    const output = [];
    const child = spawn(process.execPath, [eslintCli, ...shardPaths(name), "--concurrency", "off", ...extra], {
      cwd: root,
      env: { ...process.env, ORRERY_LINT_PROJECT: project },
      stdio: ["ignore", "pipe", "pipe"],
    });
    child.stdout.on("data", (chunk) => output.push(chunk));
    child.stderr.on("data", (chunk) => output.push(chunk));
    child.on("error", (error) =>
      resolveRun({ name, code: 2, output: `lint: could not start ESLint: ${error.message}\n`, seconds: 0 }),
    );
    child.on("close", (code, signal) =>
      resolveRun({
        name,
        code,
        signal,
        output: Buffer.concat(output).toString(),
        seconds: (Date.now() - started) / 1000,
      }),
    );
  });
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = resolve(fileURLToPath(new URL("..", import.meta.url)));
  const chosen = chooseConcurrency(process.env.ESLINT_CONCURRENCY);
  if (chosen.error) {
    console.error(chosen.error);
    process.exit(2);
  }
  if (chosen.note) console.error(chosen.note);

  // Run ESLint's own CLI script under this Node. The `.bin` entry is a shell script (a `.cmd`
  // on Windows) that a child process cannot launch without a shell.
  const require = createRequire(import.meta.url);
  const eslintPackage = require.resolve("eslint/package.json");
  const eslintCli = resolve(dirname(eslintPackage), require(eslintPackage).bin.eslint);

  const packagesDirectory = join(root, "packages");
  const packages = readdirSync(packagesDirectory, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .sort();
  const projects = writeShardProjects(root, packages);
  // Largest first, so the long shards are not the ones left running alone at the end.
  const sizes = new Map(packages.map((name) => [name, countFiles(join(packagesDirectory, name))]));
  const queue = [REST, ...[...packages].sort((a, b) => sizes.get(b) - sizes.get(a))];
  const extra = process.argv.slice(2);

  const results = [];
  const worker = async () => {
    for (let name = queue.shift(); name !== undefined; name = queue.shift()) {
      const result = await runShard({ eslintCli, root, name, project: projects.get(name), extra });
      // Each shard's output in one piece, whatever else is running.
      if (result.output) process.stdout.write(result.output);
      const status = result.signal ? `killed by ${result.signal}` : `exit ${result.code}`;
      console.error(`lint: ${name} ${status} in ${result.seconds.toFixed(0)} s`);
      results.push(result);
    }
  };
  await Promise.all(Array.from({ length: chosen.parallel }, worker));

  // Killed from outside (the out-of-memory killer sends SIGKILL): ESLint itself printed nothing.
  const killed = results.filter((result) => result.signal);
  for (const { name, signal } of killed) console.error(`lint: ESLint for ${name} was killed by ${signal}`);
  process.exit(killed.length > 0 ? 2 : Math.max(0, ...results.map((result) => result.code ?? 2)));
}
