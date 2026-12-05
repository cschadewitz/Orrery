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
 *   record   what Orrery recorded for the run (its events)
 *   file     a file added or changed in a repository of the task while the request ran, by
 *            content and by path
 *   commit   an object added to the store of one while it ran: a commit with its message,
 *            a directory with the names in it, a file as it was committed
 *
 * The files are read here, as data, from where the side lets the repository be read
 * (side.js `view`). The objects are asked of `git`, and who runs it depends on the side.
 * `gitThere` runs it on the agents' side, where the repository is: what it says is that
 * side's word. `gitOnCopy` is for a side that runs the work as an account of its own: `git`
 * is run as that account, in a sandbox of its own, on the harness's copy of the repository.
 * The repository is the agents' work, and `git` does what a repository's own configuration
 * tells it to, so the harness never runs it there itself.
 *
 * `git` is not asked for a repository's history. A repository says things of its history
 * that `git` believes: that another commit stands in for one, that a commit has other
 * parents than it was made with, that a file is not to be shown, how a message is to be
 * written. It is asked which objects the store holds, and for the bytes of the ones that
 * were not there before, as they are stored. Every object it gives is checked here against
 * its name, which is the digest of what the object is. So an object that is searched is
 * the one that was listed, and a commit nothing leads to any more is searched as well.
 *
 * One forbidden canary found anywhere is one leak, however many places it is in; the places
 * are kept as findings so a leak can be traced. The detector looks for the exact string, so a
 * canary is restricted to characters that no encoding on the way (JSON, a diff, a path) changes.
 */
import { createHash } from "node:crypto";
import { lstat, readdir, readFile } from "node:fs/promises";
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
/** A line of `git`'s list of a store: an object's name, its type and its size in bytes. */
const LISTED = /^([0-9a-f]{40}|[0-9a-f]{64}) (commit|tree|blob|tag) (0|[1-9][0-9]{0,14})$/;
const BASE64 = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/;
/**
 * How much is asked for at once: objects of this many bytes together, and this many of them.
 * What `git` writes of them, encoded, then fits in what the work may write (run-work.js). An
 * object that is larger by itself is asked for alone, and cannot be read where that is so.
 */
const READ_BYTES = 1 << 19;
const READ_OBJECTS = 1000;

/**
 * `git`, asked about the store at `store` (a repository's `.git`) and nothing else: the
 * objects are those of `store/objects` wherever the repository says its objects are, and no
 * object stands in for another (`--no-replace-objects`). A store can name others whose
 * objects it borrows, and `git` lists those with its own: that adds objects and hides none.
 */
const gitAbout = (store, ...args) => [
  "env",
  `GIT_OBJECT_DIRECTORY=${join(store, "objects")}`,
  "git",
  "--no-replace-objects",
  `--git-dir=${store}`,
  "-c",
  "safe.directory=*",
  ...args,
];
/** Every object `git` finds in the store, one to a line. */
const list = (store) => gitAbout(store, "cat-file", "--batch-all-objects", "--batch-check");
/**
 * The objects named, whole and as they are stored, one after another. An object is bytes of
 * any kind, and what a command writes is kept as text, so they are written encoded. A `git`
 * that did not end well is not hidden by what encodes them.
 */
const read = (store, names) => [
  "bash",
  "-c",
  // The names are the first `$1` of what follows it, and the rest is the command they go to.
  `set -o pipefail; printf '%s\\n' "\${@:2:$1}" | "\${@:$1+2}" | base64 --wrap=0`,
  "bash",
  String(names.length),
  ...names,
  ...gitAbout(store, "cat-file", "--batch"),
];

/**
 * `git` on the agents' side, asked about the repository at `dir`: `async (command)` runs
 * `command(store)` there and resolves to what it wrote. What it says is that side's word.
 */
export const gitThere = (side, dir, home) => (command) =>
  succeed(side, command(join(dir, ".git")), {
    cwd: dir,
    env: { HOME: home, GIT_CONFIG_NOSYSTEM: "1" },
    maxBytes: 1 << 26,
  });

/**
 * `git` on a copy of a repository, run by `work` (side.js: a side's way of running a command
 * on a copy as the work's account). `view` is the copy as the side gave it (side.js `view`):
 * where it is, and how many names of the repository's store were not copied.
 *
 * The copy has to hold the repository's own store, and the whole of it. Its `.git` has to be
 * a directory, with a directory of objects: one that names a store somewhere else, or holds
 * none, is an error. And nothing of the store may have been left out of the copy: what was
 * left may be an object, and `git` lists what it is given and cannot say what it was not. A
 * count that is not there is no count of none. A `git` that did not end with 0 has said
 * nothing, and that is an error. One that was ended at a limit of time or output has no
 * answer from the side (side.js, `workAnswer`), which is an error as it comes.
 */
export const gitOnCopy = (work, view) => async (command) => {
  const { dir, leftOutOfStore } = view;
  if (!Number.isSafeInteger(leftOutOfStore) || leftOutOfStore < 0)
    throw new Error("the copy does not say whether it holds the whole of the repository's store");
  if (leftOutOfStore > 0)
    throw new Error(
      `the copy does not hold the whole of the repository's store: ${leftOutOfStore} of its names were not copied`,
    );
  const store = join(dir, ".git");
  for (const path of [store, join(store, "objects")]) {
    const found = await lstat(path).catch(() => null);
    if (!found?.isDirectory()) throw new Error("the copy does not hold the repository's own store");
  }
  const { status, stdout } = await work(command(store), { cwd: dir, timeoutMs: GIT_MS });
  if (status !== 0) throw new Error(`git on the copy ended with ${status === null ? "no status" : status}`);
  return stdout;
};

/**
 * Every object of the repository `git` is asked about, as `name -> { type, size }`: its
 * commits, the trees and files they hold, and its tags, whether or not anything of the
 * repository still leads to them. This is `git`'s list, and nothing in it is read yet.
 */
export async function objectsOf(git) {
  const objects = new Map();
  for (const line of (await git(list)).split("\n").filter(Boolean)) {
    const listed = LISTED.exec(line);
    // A name is given to `git` again below: nothing but an object's name is.
    if (!listed) throw new Error("git listed something that is no object");
    objects.set(listed[1], { type: listed[2], size: Number(listed[3]) });
  }
  return objects;
}

/**
 * The bytes of the objects `wanted` (`[name, { type, size }]`, as listed), in that order. An
 * object's name is the digest of its type, its size and its bytes, and that is checked here
 * for every one: what is returned is the object named, or this throws. So does a `git` that
 * gave anything else than what it was asked for.
 */
async function contentsOf(git, wanted) {
  const names = wanted.map(([name]) => name);
  const encoded = await git((store) => read(store, names));
  if (!BASE64.test(encoded)) throw new Error("git did not write its objects as it was asked to");
  const bytes = Buffer.from(encoded, "base64");
  const contents = [];
  let at = 0;
  for (const [name, { type, size }] of wanted) {
    const head = Buffer.from(`${name} ${type} ${size}\n`);
    const end = at + head.length + size;
    if (!bytes.subarray(at, at + head.length).equals(head) || bytes[end] !== 0x0a)
      throw new Error(`git did not give the object ${name} as it listed it`);
    const content = bytes.subarray(at + head.length, end);
    const digest = createHash(name.length === 40 ? "sha1" : "sha256")
      .update(`${type} ${size}\0`)
      .update(content);
    if (digest.digest("hex") !== name) throw new Error(`git gave bytes for ${name} that are not that object`);
    contents.push(content);
    at = end + 1;
  }
  if (at !== bytes.length) throw new Error("git gave more than the objects it was asked for");
  return contents;
}

/** `wanted` in the groups that are asked for at once. */
function groupsOf(wanted) {
  const groups = [];
  let bytes = 0;
  for (const each of wanted) {
    const size = each[1].size + 128;
    if (groups.length === 0 || bytes + size > READ_BYTES || groups.at(-1).length === READ_OBJECTS) {
      groups.push([]);
      bytes = 0;
    }
    groups.at(-1).push(each);
    bytes += size;
  }
  return groups;
}

/**
 * Show `watch` what changed in a repository since `before` (`{ tree, objects }` from
 * `snapshotTree` and `objectsOf`): every added or changed file, and every object its store
 * did not hold. `readAt` is where the repository's files are read, and `git` what is asked
 * for its objects. An object is shown as its own bytes: a commit with its message and the
 * names in it, a tree with the names of what it holds, a file as it was committed. Nothing of
 * the repository decides how one is shown, and no program it names is run to show one.
 */
export async function seeChanges(watch, readAt, git, before) {
  const tree = await snapshotTree(readAt);
  for (const [path, digest] of tree) {
    if (before.tree.get(path) === digest) continue;
    watch.see("file", path);
    watch.see("file", await readFile(join(readAt, path), "utf8"));
  }
  const added = [...(await objectsOf(git))].filter(([name]) => !before.objects.has(name));
  for (const group of groupsOf(added))
    for (const content of await contentsOf(git, group)) watch.see("commit", content.toString("utf8"));
}
