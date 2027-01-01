/**
 * Experiments whose trials each have a checkout of their own: from which commit, and which variant is the better one,
 * which only such an experiment can tell.
 */
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { needsLinux } from "../systems.mjs";
import { credentialsOf } from "./wire-auth.mjs";
import { at, evalsOf, withSuites } from "./wire-evals.mjs";

export const about = "evals in git worktrees: the commit that each trial begins from, and the better variant";
export const env = everyFeature;

const target = { workflow: "evals-note" };
const ended = { id: "ended", type: "outcome" };
const good = { id: "good", type: "text", artifact: "note", contains: "good" };
const variants = [{ id: "plain" }, { id: "second", overrides: { roles: { builder: "second" } } }];
const varies = ["a", "b", "c", "d"].map((id) => ({ id, vars: { play: "varies" } }));
const SUITES = {
  better: { target, repeats: 2, variants, cases: varies, graders: [good] },
  worse: { target, repeats: 2, variants: variants.toReversed(), cases: varies, graders: [good] },
  alike: { target, repeats: 2, variants, cases: [at("good"), at("poor"), at("nothing")], graders: [good] },
  looks: {
    ...{ target, repeats: 2, graders: [ended] },
    cases: [
      { id: "main", vars: { play: "looks" } },
      { id: "feature", vars: { play: "looks" }, gitRef: "refs/heads/feature" },
      { id: "tagged", vars: { play: "looks" }, gitRef: "refs/tags/v1" },
    ],
  },
  "not-allowed": { target, cases: [at("good", { gitRef: "refs/heads/other" })], graders: [ended] },
  "not-there": { target, cases: [at("good", { gitRef: "refs/heads/gone" })], graders: [ended] },
};

export function prepare(workspace) {
  needsLinux("a trial has a checkout of its own on Linux alone");
  const repo = join(workspace, "project");
  const who = ["AUTHOR", "COMMITTER"].flatMap((role) => [
    [`GIT_${role}_NAME`, "Compare"],
    [`GIT_${role}_EMAIL`, "compare@example.com"],
    [`GIT_${role}_DATE`, "2026-01-01T00:00:00Z"],
  ]);
  const env = { PATH: process.env.PATH, HOME: workspace, GIT_CONFIG_NOSYSTEM: "1", ...Object.fromEntries(who) };
  const git = (...args) => execFileSync("git", args, { cwd: repo, env });
  const commit = (file) => {
    writeFileSync(join(repo, file), `This is ${file}.\n`);
    git("add", ".");
    git("commit", "--quiet", "-m", `Add ${file}`);
  };
  mkdirSync(repo);
  git("init", "--quiet", "--initial-branch=main");
  commit("README.md");
  git("tag", "v1");
  for (const branch of ["feature", "other"]) {
    git("checkout", "--quiet", "-b", branch, "main");
    commit(`${branch}.md`);
  }
  git("checkout", "--quiet", "main");
  commit("main.md");
  git("clone", "--quiet", "--bare", ".", "../origin.git");
  git("remote", "add", "origin", join(workspace, "origin.git"));
  withSuites(workspace, SUITES, (config) => {
    config.workspace = {
      ...{ provider: "git-worktree", repo, worktreeRoot: join(workspace, "worktrees"), isolateRoots: true },
      allowedRefs: ["refs/heads/feature", "refs/heads/gone", "refs/tags/v1"],
    };
  });
}

export async function run(daemon) {
  const { token } = await credentialsOf(daemon, env).issue("ada", { preset: "owner" });
  const ada = evalsOf(daemon, token);
  await ada.call("suites.list");
  for (const suiteId of ["not-allowed", "not-there"]) await ada.call("plan", { suiteId });
  for (const suiteId of ["looks", "alike", "worse", "better"]) {
    const { id } = await ada.begin(suiteId);
    await ada.over(id);
    const trials = await ada.story(id);
    for (const { runId } of trials.slice(0, 6)) {
      await daemon.call("runs.get", { runId });
      const { result } = await daemon.call("artifacts.list", { runId });
      for (const { id: artifactId } of result?.artifacts ?? [])
        await daemon.call("artifacts.get", { runId, artifactId });
    }
  }
}
