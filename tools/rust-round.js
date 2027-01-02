/**
 * What came of a full round of rust-daemon.yml on main, in one issue: opened when a round fails or is not complete,
 * added to while that goes on, and closed by a complete good round of a commit that has the failed one in it.
 *
 *   node tools/rust-round.js report   the round of this run, in the workflow's `report` job
 *   node tools/rust-round.js watch    nightly: whether a round was reported at all in the last eight days
 */
import { execFileSync } from "node:child_process";
import { appendFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

export const ROUND = "Rust daemon: full round";
export const LABEL = "rust-round";
const DAYS = 8;

const shares = (job, system, count) => Array.from({ length: count }, (_, n) => `${job} (${system}, ${n + 1}/${count})`);
const on = (job, ...systems) => systems.map((system) => `${job} (${system})`);
/** Every job that a full round has to have, by name. A round with fewer says nothing about what is missing. */
export const EXPECTED = [
  "which systems",
  "types and vectors match the TypeScript",
  "the real agents",
  "one daemon goes on where the other stopped",
  ...on("crates", "ubuntu-24.04", "windows-2025", "macos-15"),
  ...on("build the program", "ubuntu-24.04", "windows-2025", "macos-15"),
  ...on("the desktop app on the Rust daemon", "windows-2025", "macos-15"),
  ...shares("both daemons side by side", "ubuntu-24.04", 8),
  ...shares("both daemons side by side", "windows-2025", 10),
  ...shares("both daemons side by side", "macos-15", 5),
  ...shares("existing suites on the Rust daemon", "ubuntu-24.04", 4),
  ...shares("existing suites on the Rust daemon", "windows-2025", 4),
  ...shares("existing suites on the Rust daemon", "macos-15", 2),
];
/** The steps without which a job passes but shows less than a full round. */
export const STEPS = { "the real agents": "Both daemons side by side" };
/** The job that reads the others, and so has not ended; and the nightly one, which a full round has to skip. */
const OWN = "report the full round";
const WATCH = "there was a full round";

/** What keeps a round from being good: `{ name, conclusion, html_url? }`. Only a job that passed is evidence. */
export function missing(jobs) {
  const wrong = [];
  for (const name of EXPECTED) {
    const found = jobs.filter((job) => job.name === name);
    if (found.length !== 1) wrong.push({ name, conclusion: found.length === 0 ? "not in the run" : "there twice" });
    else if (found[0].conclusion !== "success")
      wrong.push({ ...found[0], conclusion: found[0].conclusion ?? "not finished" });
    else if (STEPS[name] && !found[0].steps?.some((step) => step.name === STEPS[name] && step.conclusion === "success"))
      wrong.push({ ...found[0], conclusion: `without “${STEPS[name]}”` });
  }
  const others = jobs.filter(
    ({ name, conclusion }) =>
      ![...EXPECTED, OWN].includes(name) && conclusion !== (name === WATCH ? "skipped" : "success"),
  );
  return [...wrong, ...others.map((job) => ({ ...job, conclusion: job.conclusion ?? "not finished" }))];
}

/** What the issue remembers: the newest commit that failed, and which rounds are in it already. */
const STATE = /^<!-- orrery:rust-round (\{.*\}) -->$/m;
export const withState = (state, text) => `<!-- orrery:rust-round ${JSON.stringify(state)} -->\n${text}`;
export function stateOf(body) {
  try {
    const { failed, seen } = JSON.parse(STATE.exec(body ?? "")[1]);
    return /^[0-9a-f]{40}$/.test(failed) && Array.isArray(seen) ? { failed, seen } : undefined;
  } catch {
    return undefined;
  }
}

/** The full rounds on main among `runs`, the newest first. */
export const rounds = (runs) =>
  runs
    .filter(
      ({ event, head_branch, display_title }) =>
        ["schedule", "workflow_dispatch"].includes(event) && head_branch === "main" && display_title === ROUND,
    )
    .sort((a, b) => b.id - a.id);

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
    `The [full round](${url}) of \`rust-daemon.yml\` on ${sha} failed or is not complete.`,
    `**Jobs that did not pass**\n${jobs.map(({ name, html_url, conclusion }) => `- ${html_url ? `[${name}](${html_url})` : name} (${conclusion})`).join("\n")}`,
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

/** GitHub and Git as the two commands need them. `gh` and `git` take arguments and return what the program printed. */
function tools({ gh, git, repo, owner }) {
  const api = (path) => JSON.parse(gh("api", `repos/${repo}/${path}`));
  const all = (path, of) => {
    const found = [];
    for (let page = 1, got; page === 1 || got.length === 100; page++) {
      got = of(api(`${path}${path.includes("?") ? "&" : "?"}per_page=100&page=${page}`));
      found.push(...got);
    }
    return found;
  };
  /** Whether `commit` has `older` in it, or is it. */
  const covers = (commit, older) => {
    try {
      git("merge-base", "--is-ancestor", older, commit);
      return true;
    } catch {
      return false;
    }
  };
  const issues = () =>
    all(`issues?state=open&labels=${LABEL}`, (got) => got).filter(
      ({ user, body }) => user.type === "Bot" && body?.includes("<!-- orrery:rust-round "),
    );
  /** Opens the issue or adds to it. `key` is the round: what is there already is not written again. */
  const tell = ({ sha, key, text }) => {
    const [issue] = issues();
    if (issue === undefined) {
      const label = ["--color", "b60205", "--description", "A full round of rust-daemon.yml failed", "--force"];
      gh("label", "create", LABEL, "--repo", repo, ...label);
      const title = "The weekly comparison of the Rust and TypeScript daemons needs a look";
      const body = withState({ failed: sha, seen: [key] }, text);
      gh("issue", "create", "--repo", repo, "--title", title, "--label", LABEL, "--assignee", owner, "--body", body);
      return;
    }
    const state = stateOf(issue.body) ?? { failed: sha, seen: [] };
    if (state.seen.includes(key)) return;
    // An older commit that fails again does not take the place of a newer one.
    const failed = covers(sha, state.failed) ? sha : state.failed;
    const first = issue.body.replace(/^<!-- orrery:rust-round .*\n/, "");
    gh("issue", "comment", String(issue.number), "--repo", repo, "--body", text);
    const body = withState({ failed, seen: [...state.seen, key].slice(-50) }, first);
    gh("issue", "edit", String(issue.number), "--repo", repo, "--body", body);
  };
  const runs = () =>
    rounds(
      ["schedule", "workflow_dispatch"].flatMap(
        (event) => api(`actions/workflows/rust-daemon.yml/runs?branch=main&event=${event}&per_page=100`).workflow_runs,
      ),
    );
  return { all, covers, issues, tell, runs };
}

/** Reads this run's own attempt and writes the issue: `{ good, text }`. */
export function report(context) {
  const { gh, git, repo, server, run, attempt, sha } = context;
  const { all, covers, issues, tell, runs } = tools(context);
  const url = `${server}/${repo}/actions/runs/${run}/attempts/${attempt}`;
  const jobs = missing(all(`actions/runs/${run}/attempts/${attempt}/jobs`, (got) => got.jobs));

  if (jobs.length === 0) {
    const text = `The [full round](${url}) on ${sha} is complete and good.`;
    const notes = issues().map(({ number, body }) => {
      const failed = stateOf(body)?.failed;
      if (failed === undefined) return `#${number} stays open: it does not say which commit failed.`;
      if (!covers(sha, failed)) return `#${number} stays open: this round did not test ${failed}, which failed.`;
      gh("issue", "close", String(number), "--repo", repo, "--comment", text);
      return `#${number} is closed.`;
    });
    return { good: true, text: [text, ...notes].join("\n\n") };
  }

  const good = runs().find(
    ({ id, conclusion, head_sha }) => id !== run && conclusion === "success" && covers(sha, head_sha),
  );
  const range = good ? [`${good.head_sha}..${sha}`] : ["--since=7 days ago", sha];
  const log = git("log", "--first-parent", "--diff-merges=first-parent", "--format=%x00%s", "--name-only", ...range);
  const compare = good && `${server}/${repo}/compare/${good.head_sha}...${sha}`;
  const text = failure({ url, sha, jobs, good, compare, found: pullRequests(log) });
  tell({ sha, key: `${run}.${attempt}`, text });
  return { good: false, text };
}

/** Whether a full round came to its end in the last days: one that never started cannot report itself. */
export function watch(context) {
  const { git, sha, now } = context;
  const { tell, runs } = tools(context);
  const ended = runs().find(({ conclusion }) => ["success", "failure"].includes(conclusion));
  // Before the first round, the days count from the commit that brought this file.
  const since = ended
    ? Date.parse(ended.created_at)
    : Number(git("log", "--diff-filter=A", "--format=%ct", "-1", sha, "--", "tools/rust-round.js").trim()) * 1000;
  if (now - since <= DAYS * 24 * 3_600_000) return { good: true, text: "A full round ended in the last days." };
  const last = ended ? `The last one was [on ${ended.created_at.slice(0, 10)}](${ended.html_url}).` : "There was none.";
  const text = `No full round of \`rust-daemon.yml\` came to its end on main in ${DAYS} days. ${last} Start one by hand: Actions, “Rust daemon”, “Run workflow”.`;
  tell({ sha, key: `missed after ${ended?.id ?? "none"}`, text });
  return { good: false, text };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const command = { report, watch }[process.argv[2]];
  if (!command) throw new Error("usage: node tools/rust-round.js report|watch");
  const { env } = process;
  const program =
    (name) =>
    (...args) =>
      execFileSync(name, args, { encoding: "utf8", maxBuffer: 2 ** 28, stdio: ["ignore", "pipe", "inherit"] });
  const { good, text } = command({
    gh: program("gh"),
    git: program("git"),
    repo: env.GITHUB_REPOSITORY,
    owner: env.GITHUB_REPOSITORY_OWNER,
    server: env.GITHUB_SERVER_URL,
    run: Number(env.GITHUB_RUN_ID),
    attempt: Number(env.GITHUB_RUN_ATTEMPT),
    sha: env.GITHUB_SHA,
    now: Date.now(),
  });
  console.log(text);
  if (env.GITHUB_STEP_SUMMARY) appendFileSync(env.GITHUB_STEP_SUMMARY, `${text}\n`);
  // A round that is not complete must not count as the last good one.
  if (!good) process.exitCode = 1;
}
