/**
 * Whether an hour-long Windows test must run for a pull request (#2492). The workflow's own `paths`
 * filter has already matched; this skips the run only where git shows that nothing the test reads
 * is new. Two cases, and anything else, or anything unexpected, runs the test:
 *
 * - **Sync.** The release bot's `feature-sync/*` pull request into a `feature/*` branch, whose head
 *   merges a commit of `main`, and whose files under the workflow's `paths` are exactly that
 *   commit's. The name alone proves nothing.
 * - **Lockfile** (with `--lockfile`). Into `main` only, where `pnpm-lock.yaml` is the one matching
 *   file that changed, and everything the packaged app is built from resolves as before: the root's,
 *   the app's, the bundled daemon's and the dashboard's dependencies, development ones included, all
 *   the way down, with the lockfile's settings, overrides and patches.
 *
 * A pull request into a release branch is therefore never skipped.
 *
 * Usage: node tools/windows-scope.js .github/workflows/<name>.yml [--lockfile]
 * Run in a full clone of the pull request's merge commit; writes `run=true|false` to GITHUB_OUTPUT.
 */
import { execFileSync } from "node:child_process";
import { appendFileSync, readFileSync } from "node:fs";
import { posix } from "node:path";
import { pathToFileURL } from "node:url";

const LOCKFILE = "pnpm-lock.yaml";
const SYNC_BOT = "orca-release-bot[bot]";
/** What the desktop package is built from; workspace links are followed from here. */
const APP_IMPORTERS = [".", "packages/app", "packages/cli", "packages/dashboard"];
/** Linked from the root for `pnpm run lint` alone: no build loads ESLint or its plugins. */
const LINT_ONLY = "tools/eslint-config";

/** The `pull_request` paths of a workflow, as git pathspecs. */
export function workflowPaths(text) {
  const block = text.match(/^ {2}pull_request:\n(?: {4}branches: .*\n)?(?: {4}paths:\n)((?: {6}- .*\n)+)/m);
  if (!block) throw new Error("the workflow has no plain pull_request paths");
  return block[1]
    .trimEnd()
    .split("\n")
    .map((line) => {
      const path = line.slice(8).trim();
      if (!/^[\w./*-]+$/.test(path)) throw new Error(`a path this cannot read: ${path}`);
      return `:(glob)${path}`;
    });
}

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

/** Everything the lockfile says about what the packaged app is built from, as one comparable text. */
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
  return JSON.stringify([lock.head, [...seen].sort(([a], [b]) => (a < b ? -1 : 1))]);
}

/** `{ run, why }` for the pull request `event`, whose merge commit is checked out in `cwd`. */
export function decide({ event, workflow, lockfile, cwd }) {
  const git = (...args) => execFileSync("git", args, { cwd, encoding: "utf8", maxBuffer: 1 << 28 }).trim();
  const pull = event.pull_request;
  if (!pull) return { run: true, why: "not a pull request" };
  const paths = workflowPaths(git("show", `HEAD:${workflow}`));
  const changed = (from, to) =>
    git("diff", "--name-only", "--no-renames", from, to, "--", ...paths)
      .split("\n")
      .filter(Boolean);

  if (pull.head.ref.startsWith("feature-sync/")) {
    if (
      pull.head.repo?.full_name !== pull.base.repo.full_name ||
      pull.user.login !== SYNC_BOT ||
      pull.user.type !== "Bot"
    )
      return { run: true, why: "named like a sync, but not the release bot's" };
    if (!pull.base.ref.startsWith("feature/")) return { run: true, why: `a sync into ${pull.base.ref}` };
    const [, ...parents] = git("rev-list", "--parents", "-n", "1", pull.head.sha).split(" ");
    if (parents.length !== 2) return { run: true, why: "the sync's head is not one merge" };
    const main = parents[1];
    if (git("merge-base", main, "refs/remotes/origin/main") !== main)
      return { run: true, why: "the sync's head does not merge a commit of main" };
    const differs = changed(main, "HEAD");
    return differs.length
      ? { run: true, why: `differs from main ${main} in ${differs.join(", ")}` }
      : { run: false, why: `every file this test covers is as in main ${main}` };
  }

  if (lockfile && pull.base.ref === "main") {
    const files = changed("HEAD^1", "HEAD");
    if (files.length === 1 && files[0] === LOCKFILE) {
      const [before, after] = ["HEAD^1", "HEAD"].map((at) => appInputs(git("show", `${at}:${LOCKFILE}`)));
      return before === after
        ? { run: false, why: "the lockfile changed, but nothing the packaged app is built from" }
        : { run: true, why: "the lockfile changes what the packaged app is built from" };
    }
  }
  return { run: true, why: "its files changed" };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [workflow, option] = process.argv.slice(2);
  let result;
  try {
    const event = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH, "utf8"));
    result = decide({ event, workflow, lockfile: option === "--lockfile", cwd: process.cwd() });
  } catch (error) {
    result = { run: true, why: `could not tell: ${error.message}` };
  }
  console.log(`${result.run ? "running" : "skipping"}: ${result.why}`);
  appendFileSync(process.env.GITHUB_OUTPUT, `run=${result.run}\n`);
}
