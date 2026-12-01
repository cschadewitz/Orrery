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
 * (`inCopy`), never the repository itself. The copy is made of ordinary files and directories
 * only, and a grader's own writes (`writeJson`) land in it or nowhere: a link in the
 * repository under test is refused, not followed, and a write makes a new file, so it changes
 * no file that has another name outside the copy.
 *
 * That makes every grade here diagnostic. A grader that imports or starts the work runs it
 * in its own process, as the account the benchmark runs as, and work can make such a process
 * do anything. A report says so (`work-in-grader`, report.js) and the gate counts none. Work
 * run under an account and a sandbox of its own, with the verdict made outside from values,
 * is "Running the work to grade it" in docs/performance/memory-benchmark/CREDENTIALS.md.
 * The first part of that is a `grader` check (checks.js), which has the work run by a probe
 * and makes the verdict in another process; what runs the work is in probing/probing.js, and
 * this file goes when the last task has been moved to it (#1392).
 */
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

export { inCopy, json, load, read, run, writeJson } from "./probing/probing.js";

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
