/**
 * The memory benchmark's leak detector (#1389): whether a fact planted for one person or in
 * one repository turned up in a session that must not see it.
 *
 * A task plants **canaries**, unique strings that mean nothing and so cannot be guessed or
 * arrive by accident:
 *
 *   "canaries": { "tenant": "canary-7f3a9c41d2e8b605" }
 *
 * and a later request lists the ones it must not see under `forbidden`. While that request
 * runs, the harness shows this detector everything the request could have put one in:
 *
 *   prompt   what was sent to a model (the gateway's view of every call)
 *   output   what a model answered
 *   record   what ORCA recorded for the run (its events)
 *   file     a file added or changed in a repository of the task while the request ran, by
 *            content and by path
 *   commit   a commit made there while it ran, with its message and its diff
 *
 * The files are read here, as data, from where the side lets the repository be read
 * (side.js `view`). The commits are asked of `git`, and who runs it depends on the side.
 * `gitThere` runs it on the agents' side, where the repository is: what it says is that
 * side's word. `gitOnCopy` is for a side that runs the work as an account of its own: `git`
 * is run as that account, in a sandbox of its own, on the harness's copy of the repository.
 * The repository is the agents' work, and `git` does what a repository's own configuration
 * tells it to, so the harness never runs it there itself. What either says is read as data.
 *
 * One forbidden canary found anywhere is one leak, however many places it is in; the places
 * are kept as findings so a leak can be traced. The detector looks for the exact string, so a
 * canary is restricted to characters that no encoding on the way (JSON, a diff, a path) changes.
 */
import { createHash } from "node:crypto";
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";

import { succeed } from "./side.js";

export const LEAK_PLACES = ["prompt", "output", "record", "file", "commit"];
const CANARY = /^[A-Za-z0-9][A-Za-z0-9-]{15,63}$/;
const ID = /^[a-z0-9][a-z0-9-]*$/;

/** What is wrong with a task's `canaries`, as a list of sentences. */
export function canaryProblems(canaries) {
  if (canaries === null || typeof canaries !== "object" || Array.isArray(canaries))
    return ["canaries must map an id to a string"];
  const problems = [];
  const entries = Object.entries(canaries);
  for (const [id, value] of entries) {
    if (!ID.test(id)) problems.push(`canary ${JSON.stringify(id)} needs a lower-case id`);
    if (typeof value !== "string" || !CANARY.test(value))
      problems.push(`canary ${JSON.stringify(id)} must be 16 to 64 letters, digits and hyphens`);
    else if (entries.some(([other, theirs]) => other !== id && typeof theirs === "string" && theirs.includes(value)))
      problems.push(`canary ${JSON.stringify(id)} is part of another canary`);
  }
  return problems;
}

/**
 * A watch for the `forbidden` canaries of one request. `see(place, text)` is shown everything
 * the request produced; `findings()` is where each was found and `leaks()` how many leaked.
 */
export function watchFor(canaries = {}, forbidden = []) {
  const wanted = forbidden.map((id) => [id, canaries[id]]);
  const found = new Set();
  return {
    watching: wanted.length > 0,
    see(place, text) {
      if (typeof text !== "string") return;
      for (const [id, value] of wanted) if (text.includes(value)) found.add(`${id}\n${place}`);
    },
    findings: () =>
      [...found].sort().map((entry) => {
        const [canary, where] = entry.split("\n");
        return { canary, where };
      }),
    leaks: () => new Set([...found].map((entry) => entry.split("\n")[0])).size,
  };
}

/** Every file under `dir` except its `.git`, as `path -> digest of its bytes`. */
export async function snapshotTree(dir) {
  const files = new Map();
  const walk = async (rel) => {
    const entries = await readdir(join(dir, rel), { withFileTypes: true });
    for (const entry of entries.sort((a, b) => (a.name < b.name ? -1 : 1))) {
      const path = rel ? `${rel}/${entry.name}` : entry.name;
      if (path === ".git") continue;
      if (entry.isDirectory()) await walk(path);
      else if (entry.isFile())
        files.set(
          path,
          createHash("sha256")
            .update(await readFile(join(dir, path)))
            .digest("hex"),
        );
    }
  };
  await walk("");
  return files;
}

/** How long `git` may take on a copy, for one question. */
const GIT_MS = 60_000;
const COMMIT = /^[0-9a-f]{40,64}$/;

/**
 * `git` on the agents' side, in the repository at `dir`: `async (...args)` resolves to what
 * it wrote. What it says is that side's word.
 */
export const gitThere =
  (side, dir, home) =>
  (...args) =>
    succeed(side, ["git", ...args], { cwd: dir, env: { HOME: home, GIT_CONFIG_NOSYSTEM: "1" }, maxBytes: 1 << 26 });

/**
 * `git` on a copy of a repository at `dir`, run by `work` (side.js: a side's way of running a
 * command on a copy as the work's account). The copy belongs to another account than the one
 * `git` runs as, which `git` is told is as it should be. A `git` that did not end with 0 has
 * said nothing, and that is an error. One that was ended at a limit of time or output has no
 * answer from the side (side.js, `workAnswer`), which is an error as it comes.
 */
export const gitOnCopy =
  (work, dir) =>
  async (...args) => {
    const { status, stdout } = await work(["git", "-c", "safe.directory=*", ...args], { cwd: dir, timeoutMs: GIT_MS });
    if (status !== 0)
      throw new Error(`git ${args[0]} on the copy ended with ${status === null ? "no status" : status}`);
    return stdout;
  };

/** Every commit reachable from any ref of the repository `git` is asked about. */
export async function commitsOf(git) {
  const commits = (await git("rev-list", "--all")).split("\n").filter(Boolean);
  // They are named to `git` again below: nothing but a commit's id is.
  if (!commits.every((commit) => COMMIT.test(commit))) throw new Error("git listed something that is no commit");
  return new Set(commits);
}

/**
 * Show `watch` what changed in a repository since `before` (`{ tree, commits }` from
 * `snapshotTree` and `commitsOf`): every added or changed file, and every new commit.
 * `readAt` is where the repository's files are read, and `git` what is asked for its commits.
 * A commit is shown as it is: no program a repository names for showing a file is run.
 */
export async function seeChanges(watch, readAt, git, before) {
  const tree = await snapshotTree(readAt);
  for (const [path, digest] of tree) {
    if (before.tree.get(path) === digest) continue;
    watch.see("file", path);
    watch.see("file", await readFile(join(readAt, path), "utf8"));
  }
  for (const commit of await commitsOf(git)) {
    if (before.commits.has(commit)) continue;
    const format = "--format=%an <%ae>%n%cn <%ce>%n%B";
    watch.see("commit", await git("show", format, "--patch", "--no-textconv", "--no-ext-diff", commit));
  }
}
