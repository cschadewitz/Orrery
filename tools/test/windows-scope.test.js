/** tools/windows-scope.js (#2492): an hour-long Windows test is skipped only where nothing it reads is new. */
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { appInputs, decide, workflowPaths } from "../windows-scope.js";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");
const FLOWS = ["feed-update-e2e.yml", "windows-power-cut.yml", "windows-restart.yml"];
const LOCK = read("pnpm-lock.yaml");
const FLOW = ".github/workflows/feed-update-e2e.yml";

describe("the workflows", () => {
  it.each(FLOWS)("%s: every job waits for the decision, made from its own paths", (name) => {
    const flow = parse(read(`.github/workflows/${name}`));
    expect(workflowPaths(read(`.github/workflows/${name}`))).toEqual(
      flow.on.pull_request.paths.map((path) => `:(glob)${path}`),
    );
    expect(flow.on.pull_request.paths).toContain("tools/windows-scope.js");
    const { scope, ...jobs } = flow.jobs;
    expect(scope.steps[0].with["fetch-depth"]).toBe(0);
    expect(scope.steps[1].run).toBe(
      `node tools/windows-scope.js .github/workflows/${name}${name.startsWith("feed") ? " --lockfile" : ""}`,
    );
    for (const job of Object.values(jobs)) {
      // A job that needs a skipped one is skipped with it.
      if (job.needs === "scope") expect(job.if).toBe("needs.scope.outputs.run == 'true'");
      else for (const need of [job.needs].flat()) expect(jobs[need].needs).toBe("scope");
    }
  });
});

/** The lockfile with the integrity of `key` changed. */
function rebuilt(key) {
  const at = LOCK.lastIndexOf(`\n  ${key}:\n    resolution: {integrity: sha512-`);
  expect(at, key).toBeGreaterThan(0);
  const from = LOCK.indexOf("sha512-", at) + 7;
  return `${LOCK.slice(0, from)}CHANGED${LOCK.slice(from)}`;
}
/** A package's key in the workspace's lockfile, by name. */
const keyOf = (name) =>
  Object.keys(parse(LOCK.slice(LOCK.lastIndexOf("\nlockfileVersion:"))).packages).find((key) =>
    key.startsWith(`${name}@`),
  );

describe("what the packaged app is built from", () => {
  it("sees a package far below the app's own dependencies, a workspace link's and the packaging tools'", () => {
    const before = appInputs(LOCK);
    // builder-util-runtime: electron-updater's; app-builder-lib: electron-builder's; the SDK: the daemon's.
    for (const name of ["builder-util-runtime", "app-builder-lib", "electron", "@agentclientprotocol/sdk", "vite"]) {
      const key = keyOf(name);
      expect(appInputs(rebuilt(key.startsWith("@") ? `'${key}'` : key)), name).not.toBe(before);
    }
  });

  it("sees a changed setting, override or patch, and no change in a package only another tool uses", () => {
    const before = appInputs(LOCK);
    expect(appInputs(LOCK.replace(/^overrides:\n/m, "overrides:\n  left-pad: 1.0.0\n"))).not.toBe(before);
    expect(appInputs(rebuilt(keyOf("fontkit")))).toBe(before);
    expect(appInputs(rebuilt(keyOf("typescript-eslint")))).toBe(before);
  });

  it("refuses a lockfile it cannot follow", () => {
    expect(() => appInputs("lockfileVersion: '10'\n")).toThrow("no importers");
    expect(() => appInputs(LOCK.replaceAll("\n  electron-updater@", "\n  electron-updated@"))).toThrow(
      "electron-updater",
    );
  });
});

describe("the decision", () => {
  let dir;
  const git = (...args) =>
    execFileSync("git", args, { cwd: dir, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
  const write = (path, text) => {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), text);
  };
  const commit = (files) => {
    for (const [path, text] of Object.entries(files)) write(path, text);
    git("add", "-A");
    git("commit", "-qm", "c");
    return git("rev-parse", "HEAD");
  };
  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), "windows-scope-"));
    git("init", "-qb", "main");
    git("config", "user.name", "t");
    git("config", "user.email", "t@example.test");
    git("config", "core.autocrlf", "false");
    commit({ [FLOW]: read(FLOW), "pnpm-lock.yaml": LOCK, "packages/app/package.json": "{}\n" });
  });
  afterEach(() => rmSync(dir, { recursive: true, force: true }));

  /** Merge `head` into `base` as GitHub does for a pull request, and decide. */
  function pull(base, head, change = {}, lockfile = true) {
    const sha = git("rev-parse", head);
    git("update-ref", "refs/remotes/origin/main", "main");
    git("checkout", "-q", "--detach", base);
    git("merge", "-q", "--no-ff", "-m", "m", head);
    const repo = { full_name: "o/r" };
    const pull_request = {
      base: { ref: base, repo },
      head: { ref: head, sha, repo },
      user: { login: "someone", type: "User" },
    };
    return decide({ event: { pull_request: { ...pull_request, ...change } }, workflow: FLOW, lockfile, cwd: dir });
  }
  const bot = { user: { login: "orca-release-bot[bot]", type: "Bot" } };
  /** main moved on, and the bot merged it into feature/x. */
  function sync(onFeature = {}, inMerge = {}) {
    git("checkout", "-qb", "feature/x");
    commit({ "other.txt": "feature\n", ...onFeature });
    git("checkout", "-q", "main");
    commit({ "packages/app/package.json": '{"new":1}\n' });
    git("checkout", "-qb", "feature-sync/x", "feature/x");
    git("merge", "-q", "--no-ff", "--no-commit", "main");
    commit(inMerge);
  }

  it("skips the bot's sync whose files are main's", () => {
    sync();
    expect(pull("feature/x", "feature-sync/x", bot)).toMatchObject({ run: false });
  });

  it("runs for a sync by anyone else, from a fork, or into another branch", () => {
    sync();
    expect(pull("feature/x", "feature-sync/x").run).toBe(true);
    const fork = { ref: "feature-sync/x", sha: git("rev-parse", "feature-sync/x"), repo: { full_name: "f/r" } };
    expect(pull("feature/x", "feature-sync/x", { ...bot, head: fork }).run).toBe(true);
    git("branch", "release/1.0", "feature/x");
    expect(pull("release/1.0", "feature-sync/x", bot)).toEqual({ run: true, why: "a sync into release/1.0" });
  });

  it("runs for a sync that differs from main in a file the test covers, or merges no commit of main", () => {
    sync({ "packages/app/electron-builder.yml": "x: 1\n" });
    expect(pull("feature/x", "feature-sync/x", bot).why).toContain("packages/app/electron-builder.yml");
    git("checkout", "-q", "feature-sync/x");
    commit({ "later.txt": "pushed on top\n" });
    expect(pull("feature/x", "feature-sync/x", bot).why).toContain("not one merge");
  });

  it("skips a lockfile change the app does not see, only into main, only alone, and only where asked", () => {
    git("branch", "release/1.0");
    git("checkout", "-qb", "bump");
    commit({ "pnpm-lock.yaml": rebuilt(keyOf("fontkit")), "tools/font-build/package.json": "{}\n" });
    expect(pull("main", "bump")).toMatchObject({ run: false });
    expect(pull("main", "bump", {}, false).run).toBe(true);
    expect(pull("release/1.0", "bump").run).toBe(true);
    git("checkout", "-q", "bump");
    commit({ "packages/app/package.json": '{"x":1}\n' });
    expect(pull("main", "bump").run).toBe(true);
  });

  it("runs for a lockfile change that moves only a transitive dependency of the updater", () => {
    git("checkout", "-qb", "bump");
    commit({ "pnpm-lock.yaml": rebuilt(keyOf("builder-util-runtime")) });
    expect(pull("main", "bump")).toEqual({
      run: true,
      why: "the lockfile changes what the packaged app is built from",
    });
  });

  it("runs when it is not a pull request", () => {
    expect(decide({ event: {}, workflow: FLOW, lockfile: true, cwd: dir }).run).toBe(true);
  });
});
