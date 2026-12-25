/** tools/windows-scope.js (#2492): the update test is skipped only for a lockfile change the app does not see. */
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { appInputs, decide } from "../windows-scope.js";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");
const LOCK = read("pnpm-lock.yaml");

it("decides for every job of the update test", () => {
  const { scope, ...jobs } = parse(read(".github/workflows/feed-update-e2e.yml")).jobs;
  expect(scope.steps[0].with["fetch-depth"]).toBe(2);
  expect(scope.steps[1].run).toBe("node tools/windows-scope.js");
  for (const job of Object.values(jobs)) {
    expect(job.needs).toBe("scope");
    expect(job.if).toBe("needs.scope.outputs.run == 'true'");
  }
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
    const before = appInputs(LOCK).text;
    // builder-util-runtime: electron-updater's; app-builder-lib: electron-builder's; the SDK: the daemon's.
    for (const name of ["builder-util-runtime", "app-builder-lib", "electron", "@agentclientprotocol/sdk", "vite"]) {
      const key = keyOf(name);
      expect(appInputs(rebuilt(key.startsWith("@") ? `'${key}'` : key)).text, name).not.toBe(before);
    }
  });

  it("sees a changed setting, override or patch, and no change in a package only another tool uses", () => {
    const before = appInputs(LOCK).text;
    expect(appInputs(LOCK.replace(/^overrides:\n/m, "overrides:\n  left-pad: 1.0.0\n")).text).not.toBe(before);
    expect(appInputs(rebuilt(keyOf("fontkit"))).text).toBe(before);
    expect(appInputs(rebuilt(keyOf("typescript-eslint"))).text).toBe(before);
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
  const commit = (files) => {
    for (const [path, text] of Object.entries(files)) {
      mkdirSync(dirname(join(dir, path)), { recursive: true });
      writeFileSync(join(dir, path), text);
    }
    git("add", "-A");
    git("commit", "-qm", "c");
  };
  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), "windows-scope-"));
    git("init", "-qb", "main");
    git("config", "user.name", "t");
    git("config", "user.email", "t@example.test");
    git("config", "core.autocrlf", "false");
    commit({ "pnpm-lock.yaml": LOCK });
    git("checkout", "-qb", "bump");
  });
  afterEach(() => rmSync(dir, { recursive: true, force: true }));

  /** Commit `files`, merge them into main as GitHub does for a pull request, and decide. */
  function pull(files, base = "main") {
    commit(files);
    git("checkout", "-q", "--detach", "main");
    git("merge", "-q", "--no-ff", "-m", "m", "bump");
    return decide({ event: { pull_request: { base: { ref: base } } }, cwd: dir });
  }
  const unseen = { "pnpm-lock.yaml": rebuilt(keyOf("fontkit")), "tools/font-build/package.json": "{}\n" };

  it("skips a lockfile change the app does not see, with the manifest that asked for it", () => {
    expect(pull(unseen)).toMatchObject({ run: false });
  });

  it("runs into any branch but main", () => {
    expect(pull(unseen, "release/1.0")).toEqual({ run: true, why: "into release/1.0" });
  });

  it.each([
    "packages/daemon/src/server.ts",
    "packages/app/package.json",
    "package.json",
    "tools/font-build/build-fonts.js",
    "tools/unlisted/package.json",
  ])("runs when %s changed too, whether or not the workflow's paths name it", (path) => {
    expect(pull({ ...unseen, [path]: "{}\n" })).toEqual({ run: true, why: `more than the lockfile changed: ${path}` });
  });

  it("runs for a lockfile change that moves only a transitive dependency of the updater", () => {
    expect(pull({ "pnpm-lock.yaml": rebuilt(keyOf("builder-util-runtime")) })).toEqual({
      run: true,
      why: "the lockfile changes what the packaged app is built from",
    });
  });

  it("runs without a lockfile change, and when it is not a pull request", () => {
    expect(pull({ "tools/font-build/package.json": "{}\n" }).run).toBe(true);
    expect(decide({ event: {}, cwd: dir }).run).toBe(true);
  });
});
