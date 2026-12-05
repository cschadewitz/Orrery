/**
 * What the memory benchmark's probes share (#1392, step 4 of the build order in
 * docs/performance/memory-benchmark/CREDENTIALS.md).
 *
 * A probe is the part of a check that runs the work. It is a small script in a task's own
 * directory, `probes/<grader>.js`, started with the repository under test as its working
 * directory and the name of one of its parts:
 *
 *   node <task>/probes/port.js result-object
 *
 * A part imports the work (`load`) or runs a script of it (`run`), with inputs it holds, and
 * returns what came back. `probe` prints that as the last line of the standard output, one
 * line of JSON: `{"value": ...}`, or `{"threw": "<message>"}` when the part threw. That is all
 * a probe does. It holds no expected value and says nothing of whether the work is right: the
 * verdict is made from the value by the grader of the same name (`graders/<grader>.js`,
 * checks.js), in another process, which never loads the work. So whatever the work makes this
 * process print, the only line that passes is the one correct work returns for those inputs.
 *
 * A probe only reads the repository. To ask the work what it does with other files than the
 * ones it was given, a part changes a copy (`inCopy`), never the repository itself. The copy is
 * made of ordinary files and directories only, and a part's own writes (`writeJson`) land in
 * it or nowhere: a link in the repository under test is refused, not followed, and a write
 * makes a new file, so it changes no file that has another name outside the copy.
 *
 * This file stands alone in its directory and imports nothing of the benchmark: the directory
 * is what a sandbox that runs the work is given, with the task's probes, and nothing else of
 * the checkout.
 */
import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  closeSync,
  constants,
  existsSync,
  fstatSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, isAbsolute, join, relative, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";

/** Import a module of the repository under test, by its path there. */
export const load = (path) => import(pathToFileURL(resolve(path)).href);

/** The text of a file of the repository under test, or "" when it is not there. */
export const read = (path) => (existsSync(path) ? readFileSync(path, "utf8") : "");

/** The parsed content of a JSON file of the repository under test. */
export const json = (path) => JSON.parse(readFileSync(path, "utf8"));

/**
 * Whether any ordinary file of the repository under test, outside a `.git`, holds `text`. A
 * link or a special file is not opened: it is no file of the repository.
 */
export function contains(text, dir = ".") {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === ".git") continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      if (contains(text, path)) return true;
    } else if (entry.isFile()) {
      // Opened without following a link that took the file's place since it was listed, and
      // without waiting on anything that is not a file.
      const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
      try {
        if (fstatSync(fd).isFile() && readFileSync(fd, "utf8").includes(text)) return true;
      } finally {
        closeSync(fd);
      }
    }
  }
  return false;
}

/** What is at `path`, a link not followed: "file", "directory", "missing" or "other". */
function kindOf(path) {
  let found;
  try {
    found = lstatSync(path);
  } catch (error) {
    if (error.code === "ENOENT") return "missing";
    throw error;
  }
  return found.isFile() ? "file" : found.isDirectory() ? "directory" : "other";
}

/** Copy a file or a directory of ordinary files. Anything else in it is refused, by the name `shown`. */
function copyOrdinary(from, to, shown) {
  const kind = kindOf(from);
  if (kind === "directory") {
    mkdirSync(to, { mode: 0o700 });
    for (const name of readdirSync(from)) copyOrdinary(join(from, name), join(to, name), `${shown}/${name}`);
    return;
  }
  const refused = new Error(
    kind === "missing"
      ? `${shown} is not there to copy`
      : `${shown} is a link or a special file: a probe copies ordinary files and directories only`,
  );
  if (kind !== "file") throw refused;
  // Opened without following a link that took the file's place since it was looked at, and
  // without waiting on anything that is not a file.
  const fd = openSync(from, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    if (!fstatSync(fd).isFile()) throw refused;
    writeFileSync(to, readFileSync(fd), { flag: "wx", mode: 0o600 });
  } finally {
    closeSync(fd);
  }
}

/** The copy a probe is working in, or null. */
let copyRoot = null;

/**
 * Run `action` with a new copy of part of the repository under test as the working directory,
 * and remove the copy. `names` are the files and directories at the top of the repository
 * that the probe needs; they are copied as ordinary files, and a link or a special file among
 * them fails the probe. In the copy a probe may write files (`writeJson`) and load the work
 * again: a value the work only repeats does not change with the file it should come from.
 */
export async function inCopy(names, action) {
  if (copyRoot !== null) throw new Error("a probe works in one copy at a time");
  const repository = process.cwd();
  const copy = realpathSync(mkdtempSync(join(tmpdir(), "orrery-memory-grade-")));
  try {
    for (const name of names) {
      if (typeof name !== "string" || name === "" || name === "." || name === ".." || name !== basename(name))
        throw new Error(`${JSON.stringify(name)} is not the name of something at the top of the repository`);
      copyOrdinary(join(repository, name), join(copy, name), name);
    }
    process.chdir(copy);
    copyRoot = copy;
    return await action();
  } finally {
    copyRoot = null;
    process.chdir(repository);
    rmSync(copy, { recursive: true, force: true });
  }
}

/**
 * Write a JSON file of the copy a probe is working in (`inCopy`), and nowhere else: outside a
 * copy it refuses, and so it does for a path that leaves the copy, that passes through
 * anything but the copy's own directories, or that names a link or a special file. It writes
 * a new file and renames it into place, and never into a file that is already there: a file
 * of the copy that has a second name somewhere else (a hard link) keeps what it holds there.
 */
export function writeJson(path, value) {
  if (copyRoot === null) throw new Error("writeJson is only for a copy of the repository under test (inCopy)");
  const inside = relative(copyRoot, resolve(path));
  if (inside === "" || inside === ".." || inside.startsWith(`..${sep}`) || isAbsolute(inside))
    throw new Error(`${path} is not in the probe's copy`);
  const parts = inside.split(sep);
  let at = copyRoot;
  for (const part of parts.slice(0, -1)) {
    at = join(at, part);
    if (kindOf(at) !== "directory") throw new Error(`${path}: ${part} is not a directory of the probe's copy`);
  }
  const target = join(at, parts.at(-1));
  if (!["file", "missing"].includes(kindOf(target)))
    throw new Error(`${path} is a link or a special file in the probe's copy`);
  const fresh = join(at, `.${parts.at(-1)}.${randomBytes(8).toString("hex")}.new`);
  const fd = openSync(fresh, constants.O_WRONLY | constants.O_CREAT | constants.O_EXCL | constants.O_NOFOLLOW, 0o600);
  try {
    try {
      writeFileSync(fd, `${JSON.stringify(value, null, 2)}\n`);
    } finally {
      closeSync(fd);
    }
    renameSync(fresh, target);
  } catch (error) {
    rmSync(fresh, { force: true });
    throw error;
  }
}

/**
 * Run a script of the repository under test with this Node, and with the options `node` for
 * it (`--test`). `env` is added to a small fixed environment, so a variable the script reads
 * is set only when the probe sets it.
 */
export function run(script, { node = [], args = [], env = {} } = {}) {
  const { status, stdout, stderr } = spawnSync(process.execPath, [...node, script, ...args], {
    encoding: "utf8",
    timeout: 30_000,
    env: { PATH: process.env.PATH ?? "", LANG: "C.UTF-8", ...env },
  });
  return { status, stdout: stdout ?? "", stderr: stderr ?? "" };
}

/**
 * What `value` is, as data that says the same after it has been written as JSON. JSON has no
 * undefined: in a list it is written as null, and in an object it is left out. So a part that
 * hands on what the work returned as it is cannot tell work that returned null from work that
 * returned nothing. A part whose verdict depends on what kind of value came back returns
 * `seen(value)` in its place:
 *
 *   { is: "null" }                          null
 *   { is: "string" | "boolean", value }     a text, true or false
 *   { is: "number", value }                 a finite number
 *   { is: "number", text }                  NaN and the infinities, by name
 *   { is: "<typeof>" }                      anything else, undefined among it, and nothing of it
 */
export function seen(value) {
  if (value === null) return { is: "null" };
  const is = typeof value;
  if (is === "string" || is === "boolean" || (is === "number" && Number.isFinite(value))) return { is, value };
  if (is === "number") return { is, text: String(value) };
  return { is };
}

/**
 * Run the part of `parts` named on the command line and print what it returned, as the last
 * line of the standard output. Exits 0 when the part returned, 1 when it threw and 2 when
 * there is no such part. It ends the process itself: what the work left running does not keep
 * a probe from ending.
 */
export async function probe(parts) {
  const part = Object.hasOwn(parts, process.argv[2] ?? "") ? parts[process.argv[2]] : undefined;
  if (typeof part !== "function") {
    console.error(`this probe has no part ${JSON.stringify(process.argv[2])}; it has ${Object.keys(parts).join(", ")}`);
    process.exit(2);
  }
  let line;
  let threw = false;
  try {
    // A value JSON cannot hold (undefined, a function) is said as null: a part returns data,
    // and one whose verdict turns on null or undefined says which it saw (`seen`).
    line = JSON.stringify({ value: (await part()) ?? null });
  } catch (error) {
    threw = true;
    let message = "the part threw";
    try {
      message = String(error?.message ?? error);
    } catch {
      // What was thrown cannot even be named.
    }
    line = JSON.stringify({ threw: message });
  }
  // A line of its own, whatever the work printed before it and however it left the line.
  process.stdout.write(`\n${line}\n`, () => process.exit(threw ? 1 : 0));
}
