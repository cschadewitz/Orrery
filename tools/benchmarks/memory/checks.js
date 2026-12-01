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
 */
import { execFile } from "node:child_process";
import { readFile } from "node:fs/promises";
import { isAbsolute, relative, resolve, sep } from "node:path";

export const CHECK_KINDS = [
  "file-exists",
  "file-contains",
  "file-not-contains",
  "file-matches",
  "file-not-matches",
  "command",
];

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

/** Whether `check` holds in `workspace`. `places.task` is the task's directory, for `{task}`. */
export async function evaluateCheck(workspace, check, places = {}) {
  if (check.kind === "command") return runCommand(workspace, check, places);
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
