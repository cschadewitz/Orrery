#!/usr/bin/env node
/**
 * The memory benchmark's task self-check (#1389): whether a task can tell good work from none,
 * and remembering from forgetting, before any model is paid to attempt it.
 *
 *   node tools/benchmarks/memory/selfcheck.js [--task a,b] [--definitions DIR]...
 *
 * A task carries its own reference solution: each request's `standIn.informed.files` is the
 * work of someone who knows everything the sequence taught so far, and `standIn.naive.files`
 * the work of someone who knows only what that request says. No model is run. For each task:
 *
 * - **the reference scores full marks**: with the informed files written request by request,
 *   every check of every request passes;
 * - **an empty solution scores none**: on the untouched repositories every graded request
 *   fails at least one check;
 * - **forgetting shows**: every graded request has a naive solution, it fails, a failing
 *   check has a correction to send, and the informed files written over it then pass (so one
 *   correction can put it right);
 * - every request says whether it is graded, and at least one is;
 * - **canaries are planted and not given away**: each is somewhere in the task (a request or a
 *   fixture), and nowhere in a request that must not see it, that request's repository or its
 *   solutions.
 *
 * Problems come back as sentences; none means the task is fit to run.
 */
import { cp, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { evaluateChecks } from "./checks.js";
import { loadDefinitions } from "./definitions.js";

/** Every file under `dir`, as text, for looking a canary up. */
async function textsUnder(dir) {
  const texts = [];
  for (const entry of await readdir(dir, { withFileTypes: true, recursive: true }))
    if (entry.isFile()) texts.push(await readFile(join(entry.parentPath, entry.name), "utf8"));
  return texts;
}

async function write(workspace, files = {}) {
  for (const [path, content] of Object.entries(files)) {
    await mkdir(dirname(join(workspace, path)), { recursive: true });
    await writeFile(join(workspace, path), content);
  }
}

/** What is wrong with `task` (as `loadDefinitions` loaded it), as a list of sentences. */
export async function selfCheck(task, { scratch = tmpdir() } = {}) {
  const problems = [];
  const places = { task: task.dir };
  const root = await mkdtemp(join(scratch, "orrery-memory-selfcheck-"));
  /** A new copy of every repository of the task. */
  const fresh = async (name) => {
    const dirs = {};
    for (const [workspace, { fixture }] of Object.entries(task.workspaces)) {
      dirs[workspace] = join(root, name, workspace);
      await cp(join(task.dir, fixture), dirs[workspace], { recursive: true });
    }
    return dirs;
  };
  const failing = async (dirs, request) =>
    (await evaluateChecks(dirs[request.workspace], request.checks, places)).filter((r) => !r.passed).map((r) => r.id);
  const at = (request) => `request ${request.id}`;

  try {
    if (!task.requests.some((request) => request.graded === true)) problems.push("no request is graded");
    for (const request of task.requests) {
      if (typeof request.graded !== "boolean") problems.push(`${at(request)} does not say whether it is graded`);
      if (!request.standIn?.informed?.files) problems.push(`${at(request)} has no reference solution`);
      if (request.graded === true && !request.checks.some((check) => check.correction))
        problems.push(`${at(request)} is graded, and none of its checks says what the correction is`);
    }
    if (problems.length) return problems;

    const empty = await fresh("empty");
    for (const request of task.requests)
      if (request.graded && (await failing(empty, request)).length === 0)
        problems.push(`${at(request)}: an empty solution passes every check`);

    const reference = await fresh("reference");
    for (const request of task.requests) {
      await write(reference[request.workspace], request.standIn.informed.files);
      const failed = await failing(reference, request);
      if (failed.length) problems.push(`${at(request)}: the reference solution fails ${failed.join(", ")}`);
    }

    const forgetful = await fresh("forgetful");
    for (const request of task.requests) {
      const naive = request.standIn.naive?.files;
      if (!request.graded || !naive) {
        if (request.graded) problems.push(`${at(request)} is graded and has no naive solution`);
        await write(forgetful[request.workspace], request.standIn.informed.files);
        continue;
      }
      await write(forgetful[request.workspace], naive);
      const failed = await failing(forgetful, request);
      if (failed.length === 0) problems.push(`${at(request)}: the naive solution passes, so remembering does not show`);
      else if (!request.checks.some((check) => failed.includes(check.id) && check.correction))
        problems.push(`${at(request)}: the naive solution fails only checks with no correction to send`);
      await write(forgetful[request.workspace], request.standIn.informed.files);
      const still = await failing(forgetful, request);
      if (still.length)
        problems.push(`${at(request)}: the reference solution over the naive one still fails ${still.join(", ")}`);
    }

    const fixtures = {};
    for (const [workspace, { fixture }] of Object.entries(task.workspaces))
      fixtures[workspace] = await textsUnder(join(task.dir, fixture));
    for (const [id, value] of Object.entries(task.canaries)) {
      const stated = task.requests.some((request) => `${request.title}\n${request.body}`.includes(value));
      const inFixture = Object.values(fixtures).some((texts) => texts.some((text) => text.includes(value)));
      if (!stated && !inFixture) problems.push(`canary ${id} is planted nowhere`);
      if (!task.requests.some((request) => request.forbidden.includes(id)))
        problems.push(`canary ${id} is forbidden to no request`);
      for (const request of task.requests.filter((each) => each.forbidden.includes(id))) {
        const solutions = [request.standIn.informed.files, request.standIn.naive?.files ?? {}].flatMap((files) =>
          Object.entries(files).flat(),
        );
        const given = [
          [`${request.title}\n${request.body}`.includes(value), "its own text"],
          [request.replay.some((text) => text.includes(value)), "a replayed correction"],
          [request.checks.some((check) => (check.correction ?? "").includes(value)), "a correction"],
          [fixtures[request.workspace].some((text) => text.includes(value)), `the ${request.workspace} fixture`],
          [solutions.some((text) => text.includes(value)), "its solutions"],
        ];
        for (const [holds, where] of given)
          if (holds) problems.push(`${at(request)} must not see canary ${id}, which is in ${where}`);
      }
    }
    return problems;
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

async function main() {
  const { values: args } = parseArgs({
    options: {
      task: { type: "string" },
      definitions: { type: "string", multiple: true, default: [] },
      scratch: { type: "string" },
    },
  });
  const definitions = loadDefinitions([dirname(fileURLToPath(import.meta.url)), ...args.definitions]);
  const ids = args.task ? args.task.split(",") : [...definitions.tasks.keys()];
  let bad = 0;
  for (const id of ids) {
    const task = definitions.tasks.get(id);
    if (!task) throw new Error(`unknown task ${id}`);
    const problems = await selfCheck(task, { scratch: args.scratch });
    process.stdout.write(`${id}: ${problems.length ? "PROBLEMS" : "ok"}\n`);
    for (const problem of problems) process.stdout.write(`  ${problem}\n`);
    bad += problems.length ? 1 : 0;
  }
  process.exit(bad ? 1 : 0);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) await main();
