/** Work items in a workspace that is a git repository itself: each has its branch, in the one checkout there is. */
import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { begin, hello, launch, stage } from "./runs-nodes.mjs";
import { family } from "./runs-loops.mjs";
import { branches, freeItems, PLAYBOOK, repository, WORKFLOWS } from "./runs-worktrees.mjs";

export const about = "branches of work items in a plain local checkout, clean and with changes of somebody";

export function prepare(workspace) {
  repository(workspace);
  stage(workspace, {
    workflows: WORKFLOWS,
    playbook: PLAYBOOK,
    edit(config) {
      config.workspace = { provider: "local", root: join(dirname(workspace), "repo") };
    },
  });
}

export async function run(daemon) {
  await hello(daemon);
  const repo = join(dirname(daemon.workspace), "repo");
  const items = await freeItems(daemon);
  const go = async (these) => {
    await family(daemon, await begin(daemon, "items", { items: these }));
    branches(daemon);
    const head = execFileSync("git", ["symbolic-ref", "HEAD"], { cwd: repo, encoding: "utf8" });
    daemon.record("the branch that is checked out", head.trim());
  };
  await go(items.slice(0, 1));
  // Somebody was at work there, which no run may take along to another branch.
  writeFileSync(join(repo, "file.txt"), "Changed by hand.\n");
  await go(items.slice(1));
  await launch(daemon, "runs.admit", { workflowId: "rooted", vars: {}, gitRef: "refs/heads/main" });
}
