/**
 * A local bare git repository that stands in for a pull request's remote (part of #1852).
 *
 * `createBareRemote` makes a bare repository with real `git`, seeds its default branch with one
 * commit, and lets a test add a branch per pull request or move one, as another pusher would,
 * without a working tree. A publisher under test pushes to `url` (with `--force-with-lease` or
 * any other way) and the test reads the result back with `head`. `openPullRequestOnRemote` and
 * `syncHead` tie a branch to a pull request on the fake GitHub (`./fake-github.ts`).
 *
 * Commits are built with plumbing and fixed identities and dates, so the same sequence of calls
 * gives the same commit IDs on every run and platform. Every git command gets a small
 * environment: no system or user config (an empty file stands in for the global one, which
 * works on Windows too), no background maintenance and no prompts; `env` is that environment,
 * for the test's own git commands.
 */
import { spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import type { FakeGitHub, FakePullRequest } from "./fake-github.js";

/** Path → content. `null` removes the file. */
export type FileChanges = Readonly<Record<string, string | null>>;

export interface BareRemote {
  /** The bare repository's directory. */
  readonly dir: string;
  /** A `file:` URL for `git push` and `git clone`. */
  readonly url: string;
  readonly defaultBranch: string;
  /** The seeded commit on the default branch. */
  readonly seed: string;
  /** The environment every command here uses; pass it to the test's own git commands. */
  readonly env: Readonly<Record<string, string>>;
  /** The commit `refs/heads/<branch>` names, or `undefined` when there is no such branch. */
  head(branch: string): Promise<string | undefined>;
  /**
   * Commit `files` on top of `branch` (or on `from` for a new branch) and move the branch to it,
   * only if it still names what it did when read; returns the new commit. `from` for a branch
   * that exists is refused.
   */
  commit(branch: string, files: FileChanges, options?: { from?: string; message?: string }): Promise<string>;
  /** Clone into a new temporary directory, removed by `close`. */
  clone(): Promise<string>;
  /** Remove the repository and every clone. Safe to call twice. */
  close(): Promise<void>;
}

/** Branch names and commit IDs reach git as arguments, so anything that could read as an option is refused. */
const BRANCH = /^(?![-./])(?!.*(?:\.\.|\/\/|@\{|\.lock$|[./]$))[\w./-]+$/;
const FILE = /^(?!.*(?:\.\.|\/\/))[\w@+-][\w ./@+-]*(?<!\/)$/;
const COMMIT = /^[0-9a-f]{40}([0-9a-f]{24})?$/;
const checked = (pattern: RegExp, value: string, what: string) => {
  if (!pattern.test(value)) throw new Error(`not a ${what}: ${JSON.stringify(value)}`);
  return value;
};

const IDENTITY = { name: "Orrery Fixture", email: "fixture@example.invalid" };
const EPOCH = Date.UTC(2026, 0, 1) / 1000;

export async function createBareRemote(
  options: { defaultBranch?: string; files?: FileChanges } = {},
): Promise<BareRemote> {
  const root = await mkdtemp(join(tmpdir(), "orrery-bare-remote-"));
  const dir = join(root, "remote.git");
  const emptyConfig = join(root, "empty.gitconfig");
  await writeFile(emptyConfig, "");
  const defaultBranch = checked(BRANCH, options.defaultBranch ?? "main", "branch name");
  const env: Record<string, string> = {
    PATH: process.env.PATH ?? "",
    ...(process.env.SYSTEMROOT ? { SYSTEMROOT: process.env.SYSTEMROOT } : {}),
    HOME: root,
    LANG: "C",
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: emptyConfig,
    GIT_TERMINAL_PROMPT: "0",
    GIT_AUTHOR_NAME: IDENTITY.name,
    GIT_AUTHOR_EMAIL: IDENTITY.email,
    GIT_COMMITTER_NAME: IDENTITY.name,
    GIT_COMMITTER_EMAIL: IDENTITY.email,
    GIT_CONFIG_COUNT: "3",
    GIT_CONFIG_KEY_0: "maintenance.auto",
    GIT_CONFIG_VALUE_0: "false",
    GIT_CONFIG_KEY_1: "gc.auto",
    GIT_CONFIG_VALUE_1: "0",
    GIT_CONFIG_KEY_2: "core.autocrlf",
    GIT_CONFIG_VALUE_2: "false",
  };
  let ticks = 0;
  let clones = 0;

  const git = (args: readonly string[], cwd = dir, extra: Record<string, string> = {}, input?: string) =>
    new Promise<string>((resolve, reject) => {
      const child = spawn("git", args, { cwd, env: { ...env, ...extra }, stdio: ["pipe", "pipe", "pipe"] });
      const out: Buffer[] = [];
      const err: Buffer[] = [];
      child.stdout.on("data", (chunk: Buffer) => out.push(chunk));
      child.stderr.on("data", (chunk: Buffer) => err.push(chunk));
      child.on("error", reject);
      child.on("close", (code) => {
        if (code === 0) resolve(Buffer.concat(out).toString("utf8").trim());
        else
          reject(
            new Error(`git ${args.join(" ")} exited ${String(code)}: ${Buffer.concat(err).toString("utf8").trim()}`),
          );
      });
      // A git that exits before reading its input is answered by its exit code, not by EPIPE.
      child.stdin.on("error", () => undefined);
      child.stdin.end(input ?? "");
    });

  const head = async (branch: string) => {
    const ref = `refs/heads/${checked(BRANCH, branch, "branch name")}`;
    // `for-each-ref` matches a pattern up to a slash, so `refs/heads/a` also lists `refs/heads/a/b`;
    // only the line whose name is exactly `ref` answers.
    const out = await git(["for-each-ref", "--format=%(objectname) %(refname)", ref]);
    const exact = out
      .split("\n")
      .map((line) => line.split(" "))
      .filter(([, name]) => name === ref);
    if (exact.length > 1) throw new Error(`${ref} is listed twice`);
    return exact[0]?.[0];
  };

  /** A commit of `parent`'s tree with `files` applied, built in a scratch index. */
  const build = async (parent: string | undefined, files: FileChanges, message: string) => {
    const index = { GIT_INDEX_FILE: join(root, `index-${++ticks}`) };
    await git(parent ? ["read-tree", parent] : ["read-tree", "--empty"], dir, index);
    for (const [path, content] of Object.entries(files)) {
      // The path goes into `--cacheinfo` and a line of `--index-info`.
      if (!FILE.test(path)) throw new Error(`bad path ${JSON.stringify(path)}`);
      if (content === null) {
        // `--force-remove` wants a work tree; a mode-0 entry removes the path without one.
        await git(["update-index", "--index-info"], dir, index, `0 ${"0".repeat(40)}\t${path}\n`);
      } else {
        const blob = await git(["hash-object", "-w", "--stdin"], dir, {}, content);
        await git(["update-index", "--add", "--cacheinfo", `100644,${blob},${path}`], dir, index);
      }
    }
    const tree = await git(["write-tree"], dir, index);
    await rm(index.GIT_INDEX_FILE, { force: true });
    const date = `@${EPOCH + ticks} +0000`;
    return git(["commit-tree", tree, ...(parent ? ["-p", parent] : []), "-m", message], dir, {
      GIT_AUTHOR_DATE: date,
      GIT_COMMITTER_DATE: date,
    });
  };

  try {
    await git(["init", "--bare", "-q", `--initial-branch=${defaultBranch}`, dir], root);
    const seed = await build(undefined, options.files ?? { "README.md": "# fixture\n" }, "seed");
    await git(["update-ref", `refs/heads/${defaultBranch}`, seed, ""]);

    let closing: Promise<void> | undefined;
    return {
      dir,
      url: pathToFileURL(dir).href,
      defaultBranch,
      seed,
      env,
      head,
      async commit(branch, files, opts = {}) {
        const current = await head(branch);
        if (current && opts.from !== undefined)
          throw new Error(`branch ${branch} exists; \`from\` only starts a new branch`);
        const parent = current ?? (opts.from === undefined ? undefined : checked(COMMIT, opts.from, "commit id"));
        if (!parent) throw new Error(`no branch ${branch}, and no commit to start it from`);
        const created = await build(parent, files, opts.message ?? `change ${branch}`);
        // The expected old value makes this a compare-and-swap, like a real concurrent push.
        await git(["update-ref", `refs/heads/${branch}`, created, current ?? ""]);
        return created;
      },
      async clone() {
        const target = join(root, `clone-${++clones}`);
        await git(["clone", "-q", pathToFileURL(dir).href, target], root);
        return target;
      },
      close: () => (closing ??= rm(root, { recursive: true, force: true, maxRetries: 5 })),
    };
  } catch (error) {
    await rm(root, { recursive: true, force: true });
    throw error;
  }
}

/** Create `branch` on the remote with one commit over the seed, and open a pull request for it. */
export async function openPullRequestOnRemote(
  github: FakeGitHub,
  remote: BareRemote,
  repositoryId: number,
  options: { branch: string; files?: FileChanges } & Omit<Parameters<FakeGitHub["openPullRequest"]>[1], "head">,
): Promise<FakePullRequest> {
  const { branch, files, ...rest } = options;
  if (await remote.head(branch)) throw new Error(`branch ${branch} already exists`);
  const sha = await remote.commit(branch, files ?? { [`${branch.replace(/[^\w.-]/g, "_")}.txt`]: `${branch}\n` }, {
    from: remote.seed,
  });
  return github.openPullRequest(repositoryId, { ...rest, head: { ref: branch, sha } });
}

/** Point the pull request's head at what its branch names on the remote now, as GitHub does after a push. */
export async function syncHead(
  github: FakeGitHub,
  remote: BareRemote,
  repositoryId: number,
  number: number,
): Promise<FakePullRequest> {
  const pr = github.pullRequest(repositoryId, number);
  const sha = await remote.head(pr.head.ref);
  if (!sha) throw new Error(`branch ${pr.head.ref} is gone from the remote`);
  return github.moveHead(repositoryId, number, sha);
}
