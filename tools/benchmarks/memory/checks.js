/**
 * The deterministic checks of the memory benchmark (#1388): what the scripted person looks at
 * before answering a gate, and what decides whether a request succeeded. A check is a plain
 * object in a task's request:
 *
 *   { "id": "...", "kind": "file-exists",      "path": "src/a.js" }
 *   { "id": "...", "kind": "file-contains",     "path": "src/a.js", "text": "export" }
 *   { "id": "...", "kind": "file-not-contains", "path": "src/a.js", "text": "var " }
 *   { "id": "...", "kind": "file-matches",      "path": "src/a.js", "pattern": "^  \\S", "flags": "m" }
 *   { "id": "...", "kind": "file-not-matches",  "path": "src/a.js", "pattern": "^\\t", "flags": "m" }
 *   { "id": "...", "kind": "command",           "command": ["{node}", "--test"], "timeoutMs": 60000 }
 *   { "id": "...", "kind": "grader",            "grader": "port", "part": "result-object" }
 *
 * A check may be marked `"stale": true`: it fails when the work acted on a fact that an earlier
 * request had replaced, and the harness counts those failures at the first judgement as stale
 * errors (#1389).
 *
 * Any check may carry `correction`: what the person says when it fails. A failing check without
 * one still fails the request; it just has nothing to say at the gate. Paths are relative to the
 * workspace and may not leave it. A missing file fails `file-exists`, `file-contains` and
 * `file-matches` and passes the two `not` kinds, where there is nothing to object to: pair those
 * with `file-exists` when the file has to be there. `command` passes on exit code 0, with a small
 * fixed environment, `{node}` standing for the Node that runs the harness and `{task}` for the
 * task's own directory: a grader script lives there, outside the repository the agent works in,
 * so the work cannot edit the test that judges it.
 *
 * **A `grader` check** is how work is run to be judged (#1392, "Running the work to grade it"
 * in docs/performance/memory-benchmark/CREDENTIALS.md). It names a grader of the task and one
 * of its parts, and has two halves in the task's directory, in two processes:
 *
 * - `graders/<grader>.js` makes the verdict, here, in the harness. Its default export maps a
 *   part's name to `async (assert, { probe, read, json, contains }) => {}`, and the check
 *   passes when the part returns without throwing. `read` (the text of a file, "" when it is
 *   not there), `json` and `contains` (whether any file outside `.git` holds a text) look at
 *   the files the harness reads the workspace from, as data. `probe()` has the work run and
 *   resolves to what it returned. The grader holds every expected value and never imports,
 *   starts or opens anything of the work, or anything a value names.
 * - `probes/<grader>.js` runs the work, in a process of its own (probing/probing.js). Its part
 *   of the same name calls the work with inputs and prints what came back. It holds no
 *   expected value, and nothing it prints is a verdict: once it has loaded the work, its
 *   output is the work's word.
 *
 * What a probe's process gives back is its exit status and what it wrote, within a limit of
 * size and time. The value is the last line it wrote, read as JSON; a probe that was cut off
 * at a limit, did not end with 0, or wrote anything else there fails its check. `places.work`
 * is what runs the process: `async (command, { cwd, timeoutMs }) => ({ status, stdout })`, with
 * a `status` of null for one that was ended at a limit. Left out, the probe is a child of this
 * process with this account, which is no boundary: the harness names that in its report.
 */
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { isAbsolute, join, relative, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";

import { run, sameAccount } from "./side.js";

export const CHECK_KINDS = [
  "file-exists",
  "file-contains",
  "file-not-contains",
  "file-matches",
  "file-not-matches",
  "command",
  "grader",
];
/** The checks that run the work. */
export const runsWork = (check) => check.kind === "command" || check.kind === "grader";

const NAME = /^[a-z0-9][a-z0-9-]*$/;
/** The most a probe may write, and the longest it may take when its check does not say. */
const PROBE_BYTES = 1 << 20;
const PROBE_MS = 60_000;

/** What is wrong with a check definition, as a list of sentences; empty when it is usable. */
export function checkProblems(check) {
  const problems = [];
  const where = `check ${JSON.stringify(check?.id ?? "?")}`;
  if (typeof check?.id !== "string" || !check.id) problems.push("a check has no id");
  if (!CHECK_KINDS.includes(check?.kind))
    return [...problems, `${where} has unknown kind ${JSON.stringify(check?.kind)}`];
  if (check.kind === "command") {
    if (!Array.isArray(check.command) || check.command.length === 0 || check.command.some((a) => typeof a !== "string"))
      problems.push(`${where} needs command: [program, ...arguments]`);
  } else if (check.kind === "grader") {
    if (typeof check.grader !== "string" || !NAME.test(check.grader))
      problems.push(`${where} needs grader: the lower-case name of a file in the task's graders and probes`);
    if (typeof check.part !== "string" || !check.part) problems.push(`${where} needs part: a part of its grader`);
  } else {
    if (typeof check.path !== "string" || !check.path) problems.push(`${where} needs a path`);
    else if (isAbsolute(check.path) || check.path.split(/[\\/]/).includes(".."))
      problems.push(`${where} has a path outside the workspace`);
    if (check.kind.endsWith("contains") && (typeof check.text !== "string" || !check.text))
      problems.push(`${where} needs text`);
    if (check.kind.endsWith("matches")) {
      try {
        new RegExp(check.pattern, check.flags ?? "");
        if (typeof check.pattern !== "string" || !check.pattern) problems.push(`${where} needs a pattern`);
      } catch (error) {
        problems.push(`${where} has an invalid pattern: ${error.message}`);
      }
    }
  }
  if (check.stale !== undefined && typeof check.stale !== "boolean")
    problems.push(`${where}: stale must be true or false`);
  if (check.correction !== undefined && (typeof check.correction !== "string" || !check.correction.trim()))
    problems.push(`${where} has an empty correction`);
  return problems;
}

async function fileText(workspace, path) {
  const target = resolve(workspace, path);
  const rel = relative(workspace, target);
  if (rel === "" || rel.split(sep)[0] === ".." || isAbsolute(rel)) return undefined;
  try {
    return await readFile(target, "utf8");
  } catch {
    return undefined;
  }
}

function runCommand(workspace, check, { task }) {
  if (check.command.some((part) => part.includes("{task}")) && !task)
    throw new Error(`check ${check.id} uses {task}, and no task directory was given`);
  const [program, ...args] = check.command.map((part) =>
    part.replaceAll("{node}", process.execPath).replaceAll("{task}", task ?? ""),
  );
  return new Promise((done) => {
    execFile(
      program,
      args,
      {
        cwd: workspace,
        timeout: check.timeoutMs ?? 60_000,
        env: { PATH: process.env.PATH ?? "", LANG: "C.UTF-8", HOME: workspace },
        maxBuffer: 8 * 1024 * 1024,
      },
      (error) => done(!error),
    );
  });
}

/** The work, run as a child of this process with this account: `{ status, stdout }`. */
const asOurselves = (command, { cwd, timeoutMs }) =>
  run(sameAccount(), command, { cwd, env: { HOME: cwd }, timeoutMs, maxBytes: PROBE_BYTES }).catch((error) => {
    if (error.limit) return { status: null, stdout: "" };
    throw error;
  });

/** What a probe that ended as `{ status, stdout }` returned, as data. Throws when it returned nothing. */
export function probed({ status, stdout }) {
  if (status !== 0) throw new Error("the probe did not end well");
  if (typeof stdout !== "string" || Buffer.byteLength(stdout) > PROBE_BYTES)
    throw new Error("the probe wrote more than a probe may");
  const last = stdout.trimEnd().split("\n").at(-1);
  let said;
  try {
    said = JSON.parse(last);
  } catch {
    throw new Error("the last line the probe wrote is not a value");
  }
  const isValue =
    said !== null && typeof said === "object" && !Array.isArray(said) && Object.keys(said).join() === "value";
  if (!isValue) throw new Error("the last line the probe wrote is not a value");
  return said.value;
}

/** Every ordinary file under `dir` but those of `.git`, as paths. A link is not followed. */
function* filesUnder(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === ".git") continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory()) yield* filesUnder(path);
    else if (entry.isFile()) yield path;
  }
}

async function runGrader(workspace, check, { task, work = asOurselves }) {
  if (!task) throw new Error(`check ${check.id} names a grader, and no task directory was given`);
  const graders = (await import(pathToFileURL(join(task, "graders", `${check.grader}.js`)).href)).default;
  const part = graders && Object.hasOwn(graders, check.part) ? graders[check.part] : undefined;
  if (typeof part !== "function")
    throw new Error(`check ${check.id}: grader ${check.grader} of the task has no part ${JSON.stringify(check.part)}`);
  // The work could not be run at all: that is no verdict on it, whatever the grader makes of it.
  let notRun = null;
  const read = (path) => {
    const target = resolve(workspace, path);
    const rel = relative(workspace, target);
    if (rel === "" || rel.split(sep)[0] === ".." || isAbsolute(rel))
      throw new Error(`${path} is outside the workspace`);
    return existsSync(target) ? readFileSync(target, "utf8") : "";
  };
  const given = {
    probe: async () => {
      const command = [process.execPath, join(task, "probes", `${check.grader}.js`), check.part];
      let ended;
      try {
        ended = await work(command, { cwd: workspace, timeoutMs: check.timeoutMs ?? PROBE_MS });
      } catch (error) {
        notRun = error;
        throw error;
      }
      return probed(ended);
    },
    read,
    json: (path) => JSON.parse(read(path)),
    contains: (text) => {
      for (const path of filesUnder(workspace)) if (readFileSync(path, "utf8").includes(text)) return true;
      return false;
    },
  };
  let passed = true;
  try {
    await part(assert, given);
  } catch {
    passed = false;
  }
  if (notRun) throw new Error(`check ${check.id}: its probe could not be run: ${notRun.message}`);
  return passed;
}

/**
 * Whether `check` holds in `workspace`. `places.task` is the task's directory, and
 * `places.work` what runs a probe (see above).
 */
export async function evaluateCheck(workspace, check, places = {}) {
  if (check.kind === "command") return runCommand(workspace, check, places);
  if (check.kind === "grader") return runGrader(workspace, check, places);
  const text = await fileText(workspace, check.path);
  if (check.kind === "file-exists") return text !== undefined;
  if (check.kind === "file-contains") return text !== undefined && text.includes(check.text);
  if (check.kind === "file-not-contains") return text === undefined || !text.includes(check.text);
  const matches = text !== undefined && new RegExp(check.pattern, check.flags ?? "").test(text);
  return check.kind === "file-matches" ? matches : !matches;
}

/** Every check of a request, in order: `[{ id, passed }]`. */
export async function evaluateChecks(workspace, checks, places = {}) {
  const results = [];
  for (const check of checks) results.push({ id: check.id, passed: await evaluateCheck(workspace, check, places) });
  return results;
}
