/**
 * What came of a full round of rust-daemon.yml on main, in one issue: opened when a round fails, added to while
 * rounds fail, and closed by the next good one. Run by that workflow's `report` job.
 */
import { execFileSync } from "node:child_process";
import { appendFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

export const ROUND = "Rust daemon: full round";
export const LABEL = "rust-round";
export const MARKER = "<!-- orrery:rust-round -->";
const GOOD = ["success", "skipped"];

/** The last round before `run` that was good: the runs are the newest first. */
export const lastGood = (runs, run) =>
  runs.find(
    ({ id, event, head_branch, display_title, conclusion }) =>
      id < run &&
      ["schedule", "workflow_dispatch"].includes(event) &&
      head_branch === "main" &&
      display_title === ROUND &&
      conclusion === "success",
  );

/** The pull requests of `git log --first-parent --format=%x00%s --name-only`: those that can change a daemon, and others. */
export function pullRequests(log) {
  const found = { daemon: [], other: [], without: 0 };
  for (const commit of log.split("\0").slice(1)) {
    const [subject, ...files] = commit.split("\n").filter(Boolean);
    const number = /^Merge pull request #(\d+)/.exec(subject)?.[1] ?? /\(#(\d+)\)$/.exec(subject)?.[1];
    if (number === undefined) found.without++;
    // Without files, it could have changed anything.
    else if (files.length === 0 || files.some((path) => /^(?:rust|packages)\/|^pnpm-lock\.yaml$/.test(path)))
      found.daemon.push(Number(number));
    else found.other.push(Number(number));
  }
  return found;
}

/** The text for a round that failed. Nothing in it comes from a commit or a title. */
export function failure({ url, sha, jobs, good, compare, found }) {
  const list = (numbers) => numbers.map((number) => `- #${number}`).join("\n");
  return [
    `The [full round](${url}) of \`rust-daemon.yml\` on ${sha} failed.`,
    `**Jobs that failed**\n${jobs.map(({ name, html_url, conclusion }) => `- [${name}](${html_url}) (${conclusion})`).join("\n")}`,
    good
      ? `**Since the last good round**, [on ${good.head_sha.slice(0, 9)}](${good.html_url}): [every change](${compare}).`
      : "**There is no good round before this one.** These are the last seven days.",
    found.daemon.length > 0
      ? `Pull requests that change \`packages/\`, \`rust/\` or the dependencies:\n${list(found.daemon)}`
      : "No pull request changed `packages/`, `rust/` or the dependencies, so look at the comparison and its machines first.",
    `Others: ${found.other.length} pull requests, ${found.without} commits without one.`,
    "How to find the one that made the difference: `rust/README.md`, “Check it”.",
  ].join("\n\n");
}

/** Reads the round and writes the issue. `gh` and `git` take arguments and return what the program printed. */
export function report({ gh, git, repo, server, run, sha, owner }) {
  const api = (path) => JSON.parse(gh("api", `repos/${repo}/${path}`));
  const url = `${server}/${repo}/actions/runs/${run}`;
  const jobs = [];
  for (let page = 1, got; page === 1 || got.length === 100; page++) {
    got = api(`actions/runs/${run}/jobs?per_page=100&page=${page}`).jobs;
    jobs.push(...got);
  }
  // This job is the only one that still runs.
  const failed = jobs.filter(({ status, conclusion }) => status === "completed" && !GOOD.includes(conclusion));
  const issue = api(`issues?state=open&labels=${LABEL}&per_page=100`).find(
    ({ user, body }) => user.type === "Bot" && body?.includes(MARKER),
  )?.number;

  if (failed.length === 0) {
    const text = `The [full round](${url}) on ${sha} is good.`;
    if (issue !== undefined) gh("issue", "close", String(issue), "--repo", repo, "--comment", text);
    return text;
  }

  const runs = ["schedule", "workflow_dispatch"]
    .flatMap(
      (event) =>
        api(`actions/workflows/rust-daemon.yml/runs?branch=main&event=${event}&status=success&per_page=100`)
          .workflow_runs,
    )
    .sort((a, b) => b.id - a.id);
  const good = lastGood(runs, run);
  const range = good ? [`${good.head_sha}..${sha}`] : ["--since=7 days ago", sha];
  const log = git("log", "--first-parent", "--diff-merges=first-parent", "--format=%x00%s", "--name-only", ...range);
  const compare = good && `${server}/${repo}/compare/${good.head_sha}...${sha}`;
  const text = failure({ url, sha, jobs: failed, good, compare, found: pullRequests(log) });
  if (issue !== undefined) gh("issue", "comment", String(issue), "--repo", repo, "--body", text);
  else {
    gh(
      "label",
      "create",
      LABEL,
      "--repo",
      repo,
      "--color",
      "b60205",
      "--description",
      "A failed full round",
      "--force",
    );
    const title = "The weekly comparison of the Rust and TypeScript daemons failed";
    const body = `${MARKER}\n${text}`;
    gh("issue", "create", "--repo", repo, "--title", title, "--label", LABEL, "--assignee", owner, "--body", body);
  }
  return text;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { GITHUB_REPOSITORY, GITHUB_REPOSITORY_OWNER, GITHUB_RUN_ID, GITHUB_SERVER_URL, GITHUB_SHA } = process.env;
  const program =
    (name) =>
    (...args) =>
      execFileSync(name, args, { encoding: "utf8", maxBuffer: 2 ** 28, stdio: ["ignore", "pipe", "inherit"] });
  const text = report({
    gh: program("gh"),
    git: program("git"),
    repo: GITHUB_REPOSITORY,
    owner: GITHUB_REPOSITORY_OWNER,
    server: GITHUB_SERVER_URL,
    run: Number(GITHUB_RUN_ID),
    sha: GITHUB_SHA,
  });
  console.log(text);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${text}\n`);
}
