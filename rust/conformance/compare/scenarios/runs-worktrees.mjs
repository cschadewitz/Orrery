/** Runs that each get a checkout of their own: of the base branch, of a ref by name, and of a work item's branch. */
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { OWN_CHECKOUTS } from "../systems.mjs";
import { begin, graph, hello, launch, line, rest, stage, story } from "./runs-nodes.mjs";

export const about = "git worktrees for root runs, named refs and work items, and refs that cannot be had";

/** Beside the workspace, so that git's own files, which hold the time and place of others, are not compared. */
const places = (workspace) => {
  const at = dirname(workspace);
  return { repo: join(at, "repo"), origin: join(at, "origin.git"), trees: join(at, "trees") };
};
const when = "2026-01-02T03:04:05Z";
const git = (cwd, ...args) =>
  execFileSync("git", ["-c", "user.name=Compare", "-c", "user.email=compare@example.invalid", ...args], {
    cwd,
    encoding: "utf8",
    env: { ...process.env, GIT_AUTHOR_DATE: when, GIT_COMMITTER_DATE: when, GIT_CONFIG_GLOBAL: "/dev/null" },
  }).trim();

/** A repository with three branches and a tag, and the remote it came from. */
export function repository(workspace) {
  const { repo, origin } = places(workspace);
  mkdirSync(repo);
  git(repo, "init", "--quiet", "--initial-branch", "main");
  const commit = (text) => {
    writeFileSync(join(repo, "file.txt"), `${text}\n`);
    git(repo, "add", "file.txt");
    git(repo, "commit", "--quiet", "--message", text);
  };
  commit("The first.");
  git(repo, "tag", "--annotate", "v1", "--message", "The first one.");
  for (const branch of ["release/one", "private"]) {
    git(repo, "switch", "--quiet", "--create", branch, "main");
    commit(`On ${branch}.`);
  }
  git(repo, "switch", "--quiet", "main");
  git(repo, "clone", "--quiet", "--bare", ".", origin);
  git(repo, "remote", "add", "origin", origin);
  // The remote alone has the newer release.
  git(repo, "switch", "--quiet", "release/one");
  commit("Later on release/one.");
  git(repo, "push", "--quiet", "origin", "release/one");
  git(repo, "reset", "--quiet", "--hard", "HEAD~1");
  git(repo, "switch", "--quiet", "main");
}

/** What the runs left in the repository. Git sorts by name, and a run's name is random: here they go by their number. */
export function branches({ workspace, record }, runs = []) {
  const { repo } = places(workspace);
  const listed = (separator, ...args) =>
    runs
      .reduce((text, runId, index) => text.replaceAll(runId, `run ${index + 1}`), git(repo, ...args))
      .split(separator)
      .sort();
  record("the worktrees", listed("\n\n", "worktree", "list", "--porcelain"));
  record("the refs", listed("\n", "for-each-ref", "--format=%(refname) %(objectname)"));
}

export const WORKFLOWS = [
  line("rooted", {
    write: {
      type: "agent",
      agent: { role: "builder" },
      prompt: "Write in {{ workspace.cwd }}.",
      produces: [{ kind: "rooted", path: "out/rooted.md" }],
    },
    below: { type: "subworkflow", workflow: "inner" },
    ask: { type: "gate", question: "Is it on {{ workspace.branch }}?" },
    done: { type: "end" },
  }),
  line("inner", { look: { type: "set", vars: { cwd: "=workspace.cwd" } }, done: { type: "end" } }),
  // Both items are in one repository, each on its own branch.
  line("items", {
    each: {
      type: "parallel",
      concurrency: 1,
      forEach: {
        items: "vars.items",
        itemVar: "item",
        key: "item.slug",
        workItemId: "item.id",
        body: { graph: graph({ look: { type: "set", vars: { branch: "=workspace.branch" } }, done: { type: "end" } }) },
      },
    },
    done: { type: "end" },
  }),
];
export const PLAYBOOK = { kinds: { rooted: [{ body: "Written here." }] } };

export function prepare(workspace) {
  repository(workspace);
  const { repo, trees } = places(workspace);
  stage(workspace, {
    workflows: WORKFLOWS,
    playbook: PLAYBOOK,
    edit(config) {
      config.workspace = {
        provider: "git-worktree",
        repo,
        worktreeRoot: trees,
        isolateRoots: true,
        allowedRefs: ["refs/heads/main", "refs/heads/release/*", "refs/tags/v1", "refs/tags/v2"],
      };
    },
  });
}

/** Two of the demo's items, taken from the run that had them, which is over. */
export async function freeItems({ must }) {
  const [{ id: planId }] = (await must("plans.list", {})).plans;
  const items = (await must("items.list", { planId })).items.slice(0, 2);
  for (const { id } of items) await must("claims.release", { workItemId: id });
  return items.map(({ id, slug }) => ({ id, slug }));
}

export async function run(daemon) {
  const { call } = daemon;
  const { workspace } = daemon;
  await hello(daemon);
  if (!OWN_CHECKOUTS) {
    for (const more of [{}, { gitRef: "refs/heads/release/one" }])
      await launch(daemon, "runs.admit", { workflowId: "rooted", vars: {}, ...more });
    return;
  }
  const runs = [];
  const admit = async (more) => {
    const { result } = await launch(daemon, "runs.admit", { workflowId: "rooted", vars: {}, ...more });
    if (result?.runId) await rest(daemon, result.runId);
    if (result?.runId) runs.push(result.runId);
    return result?.runId;
  };
  const finish = async (runId) => {
    const { result } = await call("inputs.list", { runId });
    await call("inputs.answer", { requestId: result?.inputs[0]?.id ?? "none", optionId: "approve" });
    await story(daemon, runId, { artifacts: true });
  };

  // Two runs at one time, each in its own checkout.
  const [first, second] = [await admit(), await admit()];
  branches(daemon, runs);
  await finish(second);
  await finish(first);

  const { origin } = places(workspace);
  const object = git(origin, "rev-parse", "refs/heads/release/one");
  for (const more of [
    { gitRef: "refs/heads/private" },
    { gitRef: "main" },
    { gitRef: "refs/heads/release/../main" },
    { gitRef: "refs/heads/release/none" },
    { gitRef: "refs/tags/v2" },
    { gitRef: "refs/heads/release/one", expectedGitRefObject: git(origin, "rev-parse", "main") },
    { gitRef: "refs/heads/release/one", expectedGitRefObject: object.slice(0, 7) },
    { expectedGitRefObject: object },
    { gitRef: "refs/heads/release/one", workflowId: "none" },
  ])
    await launch(daemon, "runs.admit", { workflowId: "rooted", vars: {}, ...more });
  // As the remote has it, which is further than the local branch.
  await finish(await admit({ gitRef: "refs/heads/release/one", expectedGitRefObject: object }));
  const tagged = await admit({ gitRef: "refs/tags/v1" });
  await call("runs.cancel", { runId: tagged, reason: "Not that one." });
  await story(daemon, tagged);

  const items = await freeItems(daemon);
  runs.push(await begin(daemon, "items", { items }));
  await story(daemon, runs.at(-1));
  branches(daemon, runs);
}
