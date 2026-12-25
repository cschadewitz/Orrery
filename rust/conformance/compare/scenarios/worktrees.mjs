/** Runs in checkouts of their own, sessions that a run keeps, secrets, and a failed run tried again. */
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { OWN_CHECKOUTS } from "../systems.mjs";

export const about =
  "git worktrees, one session for a run, secrets and private inputs, recovery, the command line beside it";
export const env = { COMPARE_TOKEN: "a-token-of-the-environment" };

const start = { type: "start" };
const end = { type: "end", outcome: "success" };
/** Steps in a line, so that events have one possible order. */
const line = (nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  return {
    start: "start",
    nodes: { start, ...nodes, end },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
};
const workflow = (id, graph, more = {}) => ({ id, name: `Worktrees ${id}`, version: "1", ...graph, ...more });
const written = (kind, more = {}) => ({
  type: "agent",
  agent: { role: "builder" },
  prompt: `Write ${kind}.`,
  produces: [{ kind, name: kind, path: `notes/${kind}.md` }],
  ...more,
});

const WORKFLOWS = [
  workflow("one-session", line({ first: written("first-note"), second: written("second-note") })),
  workflow(
    "private",
    line({
      tells: written("private-note", { prompt: "Write about {{ vars.topic }} with {{ vars.phrase }}." }),
      uses: written("secret-note", { secretEnv: { COMPARE_SECRET: "token" } }),
      keeps: { type: "set", vars: { copy: "=vars.phrase", plain: "=vars.topic" } },
    }),
    {
      vars: { topic: "gulls" },
      inputSchema: {
        unknown: "reject",
        fields: {
          topic: { type: "string", minLength: 3 },
          phrase: { type: "string", required: true, sensitive: true },
          token: { type: "secret", default: "compare-token" },
        },
      },
    },
  ),
  workflow(
    "again",
    line({
      sure: written("sure-note"),
      each: {
        type: "loop",
        mode: "forEach",
        items: "['a', 'b']",
        body: { graph: line({ note: { type: "set", vars: { note: "=item" } } }) },
      },
      shaky: written("shaky-note", { completion: { maxFollowUps: 0 }, inputs: [{ name: "sure-note" }] }),
    }),
  ),
  workflow("asks", line({ ask: { type: "gate", question: "Go on?" }, note: written("asked-note") })),
];

const PLAYBOOK = {
  "private-note": [{ extract: "with (.+)\\.", body: "It said {extract}." }],
  "secret-note": [{ body: "The token is {env:COMPARE_SECRET}, and the agent's own is {env:COMPARE_AGENT}." }],
  "shaky-note": [{ skip: true }, { body: "This time." }],
};

export function prepare(workspace) {
  const repo = join(workspace, "project");
  const git = (cwd, ...args) =>
    execFileSync("git", args, {
      cwd,
      env: {
        PATH: process.env.PATH,
        HOME: workspace,
        GIT_CONFIG_NOSYSTEM: "1",
        ...Object.fromEntries(
          ["AUTHOR", "COMMITTER"].flatMap((who) => [
            [`GIT_${who}_NAME`, "Compare"],
            [`GIT_${who}_EMAIL`, "compare@example.com"],
            [`GIT_${who}_DATE`, "2026-01-01T00:00:00Z"],
          ]),
        ),
      },
    });
  mkdirSync(repo);
  git(repo, "init", "--quiet", "--initial-branch=main");
  writeFileSync(join(repo, "README.md"), "# A project\n");
  git(repo, "add", ".");
  git(repo, "commit", "--quiet", "-m", "Begin");
  git(workspace, "clone", "--quiet", "--bare", "project", "origin.git");
  git(repo, "remote", "add", "origin", join(workspace, "origin.git"));
  git(repo, "checkout", "--quiet", "-b", "feature");
  writeFileSync(join(repo, "feature.md"), "A feature.\n");
  git(repo, "add", ".");
  git(repo, "commit", "--quiet", "-m", "A feature");
  git(repo, "push", "--quiet", "origin", "feature");
  git(repo, "checkout", "--quiet", "main");

  const files = WORKFLOWS.map((definition) => {
    const file = join(workspace, `worktrees-${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  const changed = readFileSync(config, "utf8")
    .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
    .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n")
    .replace(/^ {4}env: \{\}\n/m, "    env:\n      COMPARE_AGENT: { secret: compare-token }\n")
    .replace("sessionMode: per-step", "sessionMode: per-run")
    .replace(
      /^workspace:\n(?: {2}.*\n)+/m,
      `workspace:\n  provider: git-worktree\n  repo: ${repo}\n  worktreeRoot: ${join(workspace, "worktrees")}\n` +
        `  isolateRoots: ${OWN_CHECKOUTS}\n  allowedRefs: [refs/heads/feature]\n`,
    );
  writeFileSync(config, `${changed}secrets:\n  compare-token: { host: local, provider: env, name: COMPARE_TOKEN }\n`);
  const playbook = join(workspace, "demo-playbook.yaml");
  const kinds = Object.entries(PLAYBOOK).map(([kind, entries]) => `  ${kind}: ${JSON.stringify(entries)}\n`);
  writeFileSync(playbook, readFileSync(playbook, "utf8").replace(/^kinds:\n/m, `kinds:\n${kinds.join("")}`));
}

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function session({ start: serve, cli }) {
  const daemon = await serve();
  const { call, until } = daemon;
  const begin = async (workflowId, more = {}) =>
    (await call("runs.admit", { workflowId, vars: {}, idempotencyKey: `worktrees-${workflowId}`, ...more })).result
      ?.runId;
  const story = async (runId) => {
    // The answer to its start says why there is none.
    if (!runId) return;
    await until("runs.get", { runId }, settled);
    await call("runs.events", { runId });
    const listed = await call("artifacts.list", { runId });
    for (const { id: artifactId } of listed.result.artifacts) await call("artifacts.get", { runId, artifactId });
  };

  await call("secrets.list", {});
  await call("secrets.check", {});
  await story(await begin("one-session"));
  await begin("private", { vars: { topic: "no", phrase: "short", extra: 1 } });
  await story(await begin("private", { vars: { phrase: "a phrase nobody may read" }, idempotencyKey: "private" }));

  // A branch, one that may not be named, and an object that the branch does not name.
  await story(await begin("one-session", { gitRef: "refs/heads/feature", idempotencyKey: "feature" }));
  await begin("one-session", { gitRef: "refs/heads/main", idempotencyKey: "main" });
  await begin("one-session", {
    gitRef: "refs/heads/feature",
    expectedGitRefObject: "0".repeat(40),
    idempotencyKey: "moved",
  });

  const failed = await begin("again");
  await story(failed);
  const { assessment } = (await call("runs.recovery", { runId: failed })).result;
  await call("runs.recover", { runId: failed, idempotencyKey: "too early" });
  // What the failed step may have done is for a person to look at first.
  const uncertain = assessment.options
    .flatMap((option) => option.runsAgain)
    .find(({ effect }) => effect === "uncertain");
  const reviewed = { runId: failed, stepRunId: uncertain?.stepRunId };
  await call("runs.reviewEffect", { ...reviewed, decision: "run-again", note: "It wrote nothing." });
  await call("runs.recovery", { runId: failed, checkpoint: "sure" });
  const attempt = (await call("runs.recover", { runId: failed, idempotencyKey: "recover" })).result?.runId;
  await call("runs.recover", { runId: failed, idempotencyKey: "recover" });
  if (attempt) await story(attempt);

  // The TypeScript command line reads what the daemon wrote, and answers for it.
  const asks = await begin("asks");
  const { result } = await until("inputs.list", { runId: asks }, ({ inputs }) => inputs.length > 0);
  await cli(["status", failed]);
  await cli(["recovery", failed]);
  await cli(["leases"]);
  await cli(["answer", result.inputs[0].id, "approve", "--no-resume"]);
  await call("runs.resume", { runId: asks });
  await story(asks);
  await daemon.stop();
}
