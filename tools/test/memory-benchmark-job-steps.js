/**
 * A workflow of the memory benchmark, read as its steps, for the tests that hold a job to what
 * it says of itself by its own text and by running its steps' scripts as they are written
 * (memory-benchmark-scheduled-job.test.js). It reads the file's lines and is no parser of
 * YAML: a job's steps are the ones at the indentation the benchmark's workflows have them at.
 */
import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

/** A step's commands, without what the text says about them. */
export const commands = (text) =>
  text
    .split("\n")
    .filter((line) => !/^\s*#/.test(line))
    .join("\n");

/** Whether a line begins a step, or the comment above one. */
const begins = (line) => line.startsWith("      - ") || line.startsWith("      #");

/**
 * The steps of `workflow` (its text): `names` in the job's order, and of a step by its name
 * `step` (its text, with the lines a backslash continues joined), `script` (the lines under
 * `run: |` as the runner hands them to `bash`), `block` (the step with the comment above it,
 * as written) and `keys` (the keys it has beside `run`, with their values, as written).
 * A name that is not there once is thrown.
 */
export function jobSteps(workflow) {
  const lines = workflow.split("\n");
  const at = (name) => {
    const found = lines.flatMap((line, index) => (line === `      - name: ${name}` ? [index] : []));
    if (found.length !== 1) throw new Error(`${found.length} steps are named "${name}"`);
    return found[0];
  };
  const end = (from) => {
    let index = from + 1;
    while (index < lines.length && !begins(lines[index])) index++;
    return index;
  };
  const raw = (name) => lines.slice(at(name), end(at(name)));
  return {
    names: lines.flatMap((line) => (line.startsWith("      - name: ") ? [line.slice("      - name: ".length)] : [])),
    step: (name) =>
      raw(name)
        .join("\n")
        .replace(/ ?\\\n\s*/g, " "),
    script: (name) => {
      const body = raw(name);
      const from = body.indexOf("        run: |");
      if (from === -1) throw new Error(`the step "${name}" has no script`);
      return body
        .slice(from + 1)
        .map((line) => line.slice(10))
        .join("\n");
    },
    block: (name) => {
      let from = at(name);
      while (from > 0 && lines[from - 1].startsWith("      #")) from--;
      return lines.slice(from, end(at(name))).join("\n");
    },
    keys: (name) => {
      const body = raw(name).slice(1);
      const to = body.findIndex((line) => line.startsWith("        run:"));
      return (to === -1 ? body : body.slice(0, to)).filter((line) => line !== "");
    },
  };
}

/** How long a step's script is given here. None of them waits for anything that takes long. */
const STEP_MS = 20 * 1000;

/** Where a command of that name is found on this test's own path. */
const places = new Map();
const found = (name) => {
  if (!places.has(name))
    places.set(name, spawnSync("bash", ["-c", `command -v ${name}`], { encoding: "utf8" }).stdout.trim());
  return places.get(name);
};

/**
 * A place to run a step's script in: `temp` stands for the runner's `RUNNER_TEMP`, `seen` is
 * a directory beside it for what a stand-in writes down, and `bash(text, { env, inPlace })`
 * runs `text` with `bash` in `cwd`, with `PATH`, `RUNNER_TEMP` and `env` and nothing else,
 * for no longer than `STEP_MS`.
 * `inPlace` maps a command's name to a shell script that is found where the step asks for
 * that command; in it `$seen` is that directory and `$real` the command it stands in for.
 */
export function runner(dir, cwd) {
  const temp = join(dir, "temp");
  const seen = join(dir, "seen");
  for (const each of [dir, temp, seen]) mkdirSync(each);
  let made = 0;
  const bash = (text, { env = {}, inPlace = {} } = {}) => {
    let path = process.env.PATH;
    if (Object.keys(inPlace).length > 0) {
      const stood = join(dir, `in-place-${made++}`);
      mkdirSync(stood);
      for (const [name, does] of Object.entries(inPlace)) {
        writeFileSync(join(stood, name), `#!/bin/sh\nseen='${seen}'\nreal='${found(name)}'\n${does}\n`, {
          mode: 0o755,
        });
      }
      path = `${stood}:${path}`;
    }
    // A script that does not end is ended, and then has no status: something it started
    // that holds its output open would otherwise be waited for.
    return spawnSync("bash", ["-c", text], {
      cwd,
      encoding: "utf8",
      env: { PATH: path, RUNNER_TEMP: temp, ...env },
      timeout: STEP_MS,
      killSignal: "SIGKILL",
    });
  };
  return { temp, seen, bash };
}
