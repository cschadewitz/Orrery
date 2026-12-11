/**
 * The bare-remote fixture's own tests (part of #1852): a real bare repository whose branches a
 * test can create and move, that a clone pushes to with an exact lease, and whose head a fake
 * GitHub pull request follows.
 */
import { execFile } from "node:child_process";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createBareRemote, openPullRequestOnRemote, syncHead, type BareRemote } from "@orrery/testing/bare-remote";
import { startFakeGitHub, type FakeGitHub } from "@orrery/testing/fake-github";

const run = promisify(execFile);

let remote: BareRemote;
beforeEach(async () => {
  remote = await createBareRemote();
});
afterEach(async () => {
  await remote.close();
});

const inRemote = async (...args: string[]) =>
  (await run("git", args, { cwd: remote.dir, env: { ...remote.env } })).stdout.trim();
const inClone = async (cwd: string, ...args: string[]) =>
  (await run("git", args, { cwd, env: { ...remote.env } })).stdout.trim();

describe("bare remote", () => {
  it("is a bare repository with a seeded default branch and the same commit IDs on every run", async () => {
    expect(await inRemote("rev-parse", "--is-bare-repository")).toBe("true");
    expect(await remote.head("main")).toBe(remote.seed);
    expect(await remote.head("missing")).toBeUndefined();
    const again = await createBareRemote();
    try {
      expect(again.seed).toBe(remote.seed);
      expect(await again.commit("pr-1", { "a.txt": "a\n" }, { from: again.seed })).toBe(
        await remote.commit("pr-1", { "a.txt": "a\n" }, { from: remote.seed }),
      );
    } finally {
      await again.close();
    }
  });

  it("creates and moves branches, adding and removing files", async () => {
    const first = await remote.commit("pr-1", { "src/a.ts": "a\n" }, { from: remote.seed });
    const second = await remote.commit("pr-1", { "src/a.ts": null, "b.md": "b\n" });
    expect(await remote.head("pr-1")).toBe(second);
    expect(await inRemote("rev-parse", `${second}^`)).toBe(first);
    expect(await inRemote("ls-tree", "-r", "--name-only", second)).toBe("README.md\nb.md");
    await expect(remote.commit("nowhere", { x: "x" })).rejects.toThrow(/no commit to start it from/);
    // Nothing a caller passes can reach git as an option.
    await expect(remote.head("--upload-pack=touch pwned")).rejects.toThrow(/not a branch name/);
    await expect(remote.commit("pr-2", { x: "x" }, { from: "--upload-pack=x" })).rejects.toThrow(/not a commit id/);
    await expect(remote.commit("pr-1", { "a\nb": "x" })).rejects.toThrow(/bad path/);
  });

  it("resolves a branch by its exact name, never by a nested branch under it", async () => {
    const x = await remote.commit("feature/x", { "x.txt": "x\n" }, { from: remote.seed });
    const y = await remote.commit("feature/y", { "y.txt": "y\n" }, { from: remote.seed });
    expect(await remote.head("feature")).toBeUndefined();
    expect(await remote.head("feature/x")).toBe(x);
    expect(await remote.head("feature/y")).toBe(y);
    expect(await remote.head("feature/x/deeper")).toBeUndefined();
    await expect(remote.commit("feature", { z: "z" })).rejects.toThrow(/no branch feature/);
    // `from` starts a new branch only; on an existing one it is a test author's mistake.
    await expect(remote.commit("feature/x", { z: "z" }, { from: remote.seed })).rejects.toThrow(/exists/);
    expect(await remote.head("feature/x")).toBe(x);
  });

  it("reports a pull request's branch gone even when a nested branch is left under its name", async () => {
    const gh = await startFakeGitHub();
    try {
      const repo = gh.addRepository("octo", "widgets");
      await openPullRequestOnRemote(gh, remote, repo.id, { branch: "topic" });
      await inRemote("update-ref", "-d", "refs/heads/topic");
      await remote.commit("topic/child", { "c.txt": "c\n" }, { from: remote.seed });
      await expect(syncHead(gh, remote, repo.id, 1)).rejects.toThrow(/is gone/);
    } finally {
      await gh.close();
    }
  });

  it("takes a push with an exact lease and refuses one whose branch moved underneath", async () => {
    const start = await remote.commit("pr-1", { "a.txt": "a\n" }, { from: remote.seed });
    const clone = await remote.clone();
    await inClone(clone, "checkout", "-q", "pr-1");
    await writeFile(join(clone, "a.txt"), "fixed\n");
    await inClone(clone, "commit", "-q", "-am", "fix");
    const candidate = await inClone(clone, "rev-parse", "HEAD");

    // Someone else moves the branch first: the lease on `start` must fail and change nothing.
    const moved = await remote.commit("pr-1", { "other.txt": "o\n" });
    const refused = await inClone(
      clone,
      "push",
      "--porcelain",
      `--force-with-lease=refs/heads/pr-1:${start}`,
      "origin",
      "HEAD:refs/heads/pr-1",
    ).then(
      () => undefined,
      (error: { stdout?: string }) => error,
    );
    expect(refused?.stdout).toMatch(/^!\t\S*refs\/heads\/pr-1\t\[rejected\] \(stale info\)$/m);
    expect(await remote.head("pr-1")).toBe(moved);

    // A lease on what the branch names now succeeds and the remote shows the candidate.
    await inClone(clone, "fetch", "-q", "origin");
    await inClone(clone, "rebase", "-q", "origin/pr-1");
    const rebased = await inClone(clone, "rev-parse", "HEAD");
    expect(rebased).not.toBe(candidate);
    await inClone(clone, "push", "-q", `--force-with-lease=refs/heads/pr-1:${moved}`, "origin", "HEAD:refs/heads/pr-1");
    expect(await remote.head("pr-1")).toBe(rebased);
  });

  it("opens a pull request for a new branch and follows its head after a push", async () => {
    let gh: FakeGitHub | undefined;
    try {
      gh = await startFakeGitHub();
      const repo = gh.addRepository("octo", "widgets");
      const pr = await openPullRequestOnRemote(gh, remote, repo.id, { branch: "feature/x", title: "X" });
      expect(pr).toMatchObject({ number: 1, title: "X", head: { ref: "feature/x", repositoryId: repo.id } });
      expect(pr.head.sha).toBe(await remote.head("feature/x"));
      await expect(openPullRequestOnRemote(gh, remote, repo.id, { branch: "feature/x" })).rejects.toThrow(
        /already exists/,
      );

      const pushed = await remote.commit("feature/x", { "y.txt": "y\n" });
      expect(gh.pullRequest(repo.id, 1).head.sha).toBe(pr.head.sha);
      expect((await syncHead(gh, remote, repo.id, 1)).head.sha).toBe(pushed);
    } finally {
      await gh?.close();
    }
  });
});
