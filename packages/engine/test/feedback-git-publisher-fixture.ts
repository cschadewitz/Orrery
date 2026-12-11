/**
 * Shared set-up for the feedback git publisher tests (#1852): a bare remote with a pull request
 * branch, a clone that holds a candidate commit on top of the branch's head, and a push intent.
 */
import { execFile } from "node:child_process";
import { mkdir, symlink, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { promisify } from "node:util";
import type { FeedbackEffectIntent } from "@orrery/core";
import { createBareRemote, type BareRemote } from "@orrery/testing/bare-remote";
import type {
  FeedbackPushAuthority,
  FeedbackPushIntent,
  GitPushTarget,
  GitRunner,
} from "../src/triggers/publish/git-publisher.js";
import { spawnGit } from "../src/triggers/publish/git-publisher.js";

const exec = promisify(execFile);

export interface PublishFixture {
  remote: BareRemote;
  /** The clone that holds the candidate; its object directory is the publisher's source. */
  clone: string;
  objectsDir: string;
  head: string;
  candidate: string;
  intent: FeedbackPushIntent;
}

/** A commit in `clone` on top of `parent`, changing `file` (to `content`, or a symlink to `link`). */
export async function commitIn(
  remote: BareRemote,
  clone: string,
  parent: string,
  file: string,
  options: { content?: string; link?: string } = {},
): Promise<string> {
  const git = async (...args: string[]) => (await exec("git", args, { cwd: clone, env: remote.env })).stdout.trim();
  await git("checkout", "-q", "--detach", parent);
  await mkdir(dirname(join(clone, file)), { recursive: true });
  if (options.link !== undefined) await symlink(options.link, join(clone, file));
  else await writeFile(join(clone, file), options.content ?? `${file} ${parent}\n`);
  await git("add", "--", file);
  await git("commit", "-q", "-m", `edit ${file}`);
  return git("rev-parse", "HEAD");
}

export async function publishFixture(): Promise<PublishFixture> {
  const remote = await createBareRemote();
  const head = await remote.commit("feature", { "feature.txt": "one\n" }, { from: remote.seed });
  const clone = await remote.clone();
  const candidate = await commitIn(remote, clone, head, "fix.txt");
  return {
    remote,
    clone,
    objectsDir: join(clone, ".git", "objects"),
    head,
    candidate,
    intent: pushIntent(head, candidate),
  };
}

export function pushIntent(expectedHead: string, candidate: string, effectId = "push-1"): FeedbackPushIntent {
  const intent: FeedbackEffectIntent = {
    v: 1,
    effectId,
    batchId: `sha256:${"b".repeat(64)}`,
    runId: "run-1",
    lane: { workspaceId: "ws", repositoryId: 42, prNumber: 7 },
    createdAt: "2026-12-10T00:00:00.000Z",
    kind: "push",
    ref: "refs/heads/feature",
    expectedHead,
    candidate,
  };
  return intent;
}

/** A runner that records every call and lets a test act before or after a git subcommand. */
export function spyGit(
  hooks: {
    before?: (sub: string) => Promise<void> | void;
    after?: (sub: string, code: number | null) => Promise<number | null | void> | number | null | void;
  } = {},
): { git: GitRunner; calls: Parameters<GitRunner>[0][]; count: (sub: string) => number } {
  const calls: Parameters<GitRunner>[0][] = [];
  const git: GitRunner = async (call) => {
    calls.push(call);
    const sub = call.args[0] ?? "";
    await hooks.before?.(sub);
    const result = await spawnGit(call);
    const replaced = await hooks.after?.(sub, result.code);
    return replaced === undefined ? result : { ...result, code: replaced };
  };
  return { git, calls, count: (sub) => calls.filter((c) => c.args[0] === sub).length };
}

/** The authority the binding of `publishFixture` grants: repository 42, revision 1, its branch. */
export function grantedAuthority(remoteUrl: string): FeedbackPushAuthority {
  return { repositoryId: 42, bindingRevision: 1, remoteUrl, ref: "refs/heads/feature" };
}

/**
 * A push target under binding revision 1 whose authority is `now()` at each read (the granted one
 * by default), counting the reads.
 */
export function pushTarget(
  remoteUrl: string,
  objectsDir: string,
  now: () => FeedbackPushAuthority | undefined = () => grantedAuthority(remoteUrl),
): GitPushTarget & { reads: () => number } {
  let reads = 0;
  return {
    objectsDir,
    bindingRevision: 1,
    authority: async () => {
      reads++;
      return now();
    },
    reads: () => reads,
  };
}
