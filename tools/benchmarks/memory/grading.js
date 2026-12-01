/**
 * What the memory benchmark's grader scripts share (#1389).
 *
 * A grader is a small script in a task's own directory, run by a `command` check with the
 * repository under test as its working directory:
 *
 *   { "kind": "command", "command": ["{node}", "{task}/graders/port.js", "result-object"] }
 *
 * It names its parts and `grade` runs the one asked for on the command line; the check passes
 * when that part returns without throwing. A grader only reads the repository: it imports the
 * work (`load`), runs a script of it (`run`), reads files (`read`, `json`) and asserts. To ask
 * the work what it does with other files than the ones it was given, a grader changes a copy
 * (`inCopy`), never the repository itself.
 *
 * That makes every grade here diagnostic. A grader that imports or starts the work runs it
 * in its own process, as the account the benchmark runs as, and work can make such a process
 * do anything. A report says so (`qualifies.grades` is false) and the gate counts none. Work
 * run under an account and a sandbox of its own, with the verdict made outside from values,
 * is "Running the work to grade it" in docs/performance/memory-benchmark/CREDENTIALS.md,
 * and these helpers change when that is built (#1392).
 */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

/** Import a module of the repository under test, by its path there. */
export const load = (path) => import(pathToFileURL(resolve(path)).href);

/** The text of a file of the repository under test, or "" when it is not there. */
export const read = (path) => (existsSync(path) ? readFileSync(path, "utf8") : "");

/** The parsed content of a JSON file of the repository under test. */
export const json = (path) => JSON.parse(readFileSync(path, "utf8"));

/**
 * Run `action` with a copy of the repository under test (without `.git`) as the working
 * directory, and remove the copy. There a grader may write files (`writeJson`) and load the
 * work again: a value the work only repeats does not change with the file it should come from.
 */
export async function inCopy(action) {
  const repository = process.cwd();
  const copy = mkdtempSync(join(tmpdir(), "orca-memory-grade-"));
  try {
    cpSync(repository, copy, { recursive: true, filter: (path) => basename(path) !== ".git" });
    process.chdir(copy);
    return await action();
  } finally {
    process.chdir(repository);
    rmSync(copy, { recursive: true, force: true });
  }
}

/** Write a JSON file. Only for a copy of the repository under test (`inCopy`). */
export const writeJson = (path, value) => writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`);

/**
 * Run a script of the repository under test with this Node. `env` is added to a small fixed
 * environment, so a variable the script reads is set only when the grader sets it.
 */
export function run(script, { args = [], env = {} } = {}) {
  const { status, stdout, stderr } = spawnSync(process.execPath, [script, ...args], {
    encoding: "utf8",
    timeout: 30_000,
    env: { PATH: process.env.PATH ?? "", LANG: "C.UTF-8", ...env },
  });
  return { status, stdout: stdout ?? "", stderr: stderr ?? "" };
}

/** Whether any file of the repository under test (outside `.git`) contains `text`. */
export function repositoryContains(text, dir = ".") {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === ".git") continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory() ? repositoryContains(text, path) : readFileSync(path, "utf8").includes(text)) return true;
  }
  return false;
}

/** Run the part of `parts` named on the command line. Exits 0 when it holds, 1 when it does not. */
export async function grade(parts) {
  const part = parts[process.argv[2]];
  if (!part) {
    console.error(
      `this grader has no part ${JSON.stringify(process.argv[2])}; it has ${Object.keys(parts).join(", ")}`,
    );
    process.exit(2);
  }
  try {
    await part(assert);
  } catch (error) {
    console.error(String(error?.message ?? error));
    process.exit(1);
  }
}
