/**
 * Whether the hour-long desktop update test must run for a pull request (#2492). The workflow's
 * `paths` filter has already matched. The test builds the app and its bundled daemon from the whole
 * merge tree, so it is skipped in one case only, and anything else, or anything unexpected, runs it:
 * a pull request into `main` that changes `pnpm-lock.yaml`, and besides it at most the
 * `package.json` of workspace packages the app is not built from, where everything the packaged app
 * is built from resolves as before. That is the root's, the app's, the bundled daemon's and the
 * dashboard's dependencies, development ones included, all the way down, with the lockfile's
 * settings, overrides and patches.
 *
 * Usage: node tools/windows-scope.js
 * Run in a clone of the pull request's merge commit and its parents; writes `run=true|false` to
 * GITHUB_OUTPUT.
 */
import { execFileSync } from "node:child_process";
import { appendFileSync, readFileSync } from "node:fs";
import { posix } from "node:path";
import { pathToFileURL } from "node:url";

const LOCKFILE = "pnpm-lock.yaml";
/** What the desktop package is built from; workspace links are followed from here. */
const APP_IMPORTERS = [".", "packages/app", "packages/cli", "packages/dashboard"];
/** Linked from the root for `pnpm run lint` alone: no build loads ESLint or its plugins. */
const LINT_ONLY = "tools/eslint-config";

const unquote = (text) => (/^'.*'$/.test(text) ? text.slice(1, -1).replaceAll("''", "'") : text);

/** A pnpm lockfile's text as `{ head, importers, packages, snapshots }`, each entry's lines by name. */
function sections(text) {
  // The last document is the workspace's; one before it pins pnpm itself, and counts as settings.
  const start = text.lastIndexOf("\nlockfileVersion:") + 1;
  const found = { head: text.slice(0, start), importers: new Map(), packages: new Map(), snapshots: new Map() };
  let section;
  let entry;
  for (const line of text.slice(start).split("\n")) {
    const top = line.match(/^(\S+):/);
    if (top) {
      section = ["importers", "packages", "snapshots"].includes(top[1]) ? found[top[1]] : undefined;
      entry = undefined;
    }
    if (!section) found.head += `${line}\n`;
    else if (/^ {2}\S/.test(line)) {
      const named = line.match(/^ {2}(.+):( \{\})?$/);
      if (!named) throw new Error(`a lockfile line this cannot read: ${line}`);
      section.set(unquote(named[1]), (entry = []));
    } else if (line.trim() && !top) {
      if (!entry) throw new Error(`a lockfile line this cannot read: ${line}`);
      entry.push(line);
    }
  }
  for (const name of ["importers", "packages", "snapshots"])
    if (!found[name].size) throw new Error(`the lockfile has no ${name}`);
  return found;
}

/** The `[name, version]` pairs of an entry's dependency blocks. */
function dependencies(lines, importer) {
  const pairs = [];
  let inside = false;
  let name;
  for (const line of lines) {
    const block = line.match(/^ {4}(\S+):/);
    if (block) inside = ["dependencies", "devDependencies", "optionalDependencies"].includes(block[1]);
    else if (inside) {
      const pair = line.match(importer ? /^ {8}version: (.+)$/ : /^ {6}(.+?): (.+)$/);
      const named = importer && line.match(/^ {6}(\S+):$/);
      if (named) name = unquote(named[1]);
      else if (pair) pairs.push(importer ? [name, unquote(pair[1])] : [unquote(pair[1]), unquote(pair[2])]);
      else if (!importer || !/^ {8}specifier: /.test(line))
        throw new Error(`a lockfile line this cannot read: ${line}`);
    }
  }
  return pairs;
}

/**
 * What the lockfile says the packaged app is built from: all of it as one comparable `text`, and
 * the workspace packages (`others`) that are no part of it.
 */
export function appInputs(text) {
  const lock = sections(text);
  const seen = new Map();
  const queue = APP_IMPORTERS.map((path) => ({ importer: path }));
  while (queue.length) {
    const { importer, key } = queue.pop();
    const id = importer === undefined ? key : `importer ${importer}`;
    if (seen.has(id)) continue;
    const lines = importer === undefined ? lock.snapshots.get(key) : lock.importers.get(importer);
    if (!lines) throw new Error(`the lockfile has no ${id}`);
    const base = key?.replace(/\(.*$/, "");
    const resolved = key === undefined ? [] : lock.packages.get(base);
    if (!resolved) throw new Error(`the lockfile does not resolve ${base}`);
    seen.set(id, [...resolved, ...lines].join("\n"));
    for (const [name, version] of dependencies(lines, importer !== undefined)) {
      if (version.startsWith("link:")) {
        if (importer === undefined) throw new Error(`${key} links ${name}`);
        const linked = posix.join(importer, version.slice(5));
        if (linked !== LINT_ONLY) queue.push({ importer: linked });
      } else {
        // An alias names its whole target in place of a version.
        const own = `${name}@${version}`;
        const target = lock.snapshots.has(own) ? own : version;
        if (!lock.snapshots.has(target)) throw new Error(`the lockfile does not have ${own}`);
        queue.push({ key: target });
      }
    }
  }
  return {
    text: JSON.stringify([lock.head, [...seen].sort(([a], [b]) => (a < b ? -1 : 1))]),
    others: new Set([...lock.importers.keys()].filter((path) => !seen.has(`importer ${path}`))),
  };
}

/** `{ run, why }` for the pull request `event`, whose merge commit is checked out in `cwd`. */
export function decide({ event, cwd }) {
  const git = (...args) => execFileSync("git", args, { cwd, encoding: "utf8", maxBuffer: 1 << 28 }).trim();
  if (!event.pull_request) return { run: true, why: "not a pull request" };
  if (event.pull_request.base.ref !== "main") return { run: true, why: `into ${event.pull_request.base.ref}` };
  // Every changed file, not only those under the workflow's `paths`.
  const files = git("diff", "--name-only", "--no-renames", "HEAD^1", "HEAD").split("\n").filter(Boolean);
  if (!files.includes(LOCKFILE)) return { run: true, why: "its files changed" };
  const [before, after] = ["HEAD^1", "HEAD"].map((at) => appInputs(git("show", `${at}:${LOCKFILE}`)));
  const apart = (file) =>
    file === LOCKFILE ||
    (posix.basename(file) === "package.json" &&
      before.others.has(posix.dirname(file)) &&
      after.others.has(posix.dirname(file)));
  const more = files.filter((file) => !apart(file));
  if (more.length) return { run: true, why: `more than the lockfile changed: ${more.slice(0, 5).join(", ")}` };
  return before.text === after.text
    ? { run: false, why: "the lockfile changed, but nothing the packaged app is built from" }
    : { run: true, why: "the lockfile changes what the packaged app is built from" };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  let result;
  try {
    result = decide({ event: JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH, "utf8")), cwd: process.cwd() });
  } catch (error) {
    result = { run: true, why: `could not tell: ${error.message}` };
  }
  console.log(`${result.run ? "running" : "skipping"}: ${result.why}`);
  appendFileSync(process.env.GITHUB_OUTPUT, `run=${result.run}\n`);
}
