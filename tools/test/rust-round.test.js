// @vitest-environment node
import { execFileSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { LABEL, lastGood, MARKER, pullRequests, report, ROUND } from "../rust-round.js";

const { parse } = createRequire(new URL("../../packages/core/package.json", import.meta.url))("yaml");
const workflow = parse(readFileSync(new URL("../../.github/workflows/rust-daemon.yml", import.meta.url), "utf8"));
const WEEKLY = "11 6 * * 0";

let dir;
beforeEach(() => (dir = mkdtempSync(join(tmpdir(), "rust-round-"))));
afterEach(() => rmSync(dir, { recursive: true, force: true }));

describe.skipIf(process.platform === "win32")("which jobs a run has", () => {
  /** What the workflow's own step gives, with a `gh` that answers with the newest commit's message. */
  const choose = ({ message, schedule = "" }) => {
    writeFileSync(join(dir, "gh"), `#!/bin/sh\ncat "${dir}/message"\n`);
    chmodSync(join(dir, "gh"), 0o755);
    writeFileSync(join(dir, "message"), message ?? "");
    writeFileSync(join(dir, "output"), "");
    execFileSync("bash", ["-c", workflow.jobs.systems.steps[0].run], {
      env: {
        PATH: `${dir}:${process.env.PATH}`,
        GITHUB_OUTPUT: join(dir, "output"),
        GITHUB_REPOSITORY: "o/r",
        HEAD: message === undefined ? "" : "abc",
        SCHEDULE: schedule,
      },
    });
    const lines = readFileSync(join(dir, "output"), "utf8").trim().split("\n");
    return Object.fromEntries(
      lines.map((line) => [line.slice(0, line.indexOf("=")), JSON.parse(line.slice(line.indexOf("=") + 1))]),
    );
  };
  const count = (shares) =>
    Object.fromEntries(Object.entries(Object.groupBy(shares, ({ os }) => os)).map(([os, of]) => [os, of.length]));

  it.each([
    ["a pull request", { message: "Change a thing\n\nNot `Systems: all`." }],
    ["the nightly run", { schedule: "11 6 * * 1-6" }],
  ])("is the program and the suites on Linux for %s", (_, event) => {
    const chosen = choose(event);
    expect(chosen).toMatchObject({ build: ["ubuntu-24.04"], scenarios: [], full: false });
    expect(count(chosen.suites)).toEqual({ "ubuntu-24.04": 4 });
  });

  it.each([
    ["the weekly run", { schedule: WEEKLY }],
    ["a run started by hand", {}],
    ["a pull request that asks for it", { message: "Change a thing\n\nSystems: all\n" }],
  ])("is everything on all systems for %s", (_, event) => {
    const chosen = choose(event);
    expect(chosen).toMatchObject({ build: ["ubuntu-24.04", "windows-2025", "macos-15"], full: true });
    expect(count(chosen.scenarios)).toEqual({ "ubuntu-24.04": 8, "windows-2025": 10, "macos-15": 4 });
    expect(count(chosen.suites)).toEqual({ "ubuntu-24.04": 4, "windows-2025": 4, "macos-15": 2 });
  });
});

describe("the workflow", () => {
  const { jobs } = workflow;

  it("compares in a full round only, and always runs the faster checks", () => {
    const full = "needs.systems.outputs.full == 'true'";
    for (const name of ["scenarios", "handover", "desktop"]) expect(jobs[name].if, name).toContain(full);
    const compares = jobs.agents.steps.find(({ name }) => name === "Both daemons side by side");
    expect(compares.if).toContain(full);
    for (const name of ["crates", "agents", "recorded", "build", "suites"])
      expect(jobs[name].if ?? "", name).not.toContain("full");
  });

  it("names the weekly run and those started by hand as the report looks for them", () => {
    expect(workflow.on.schedule.map(({ cron }) => cron)).toEqual(["11 6 * * 1-6", WEEKLY]);
    expect(workflow["run-name"]).toContain(`github.event.schedule == '${WEEKLY}') && '${ROUND}'`);
  });

  it("reports on every other job, on main only, and alone may write issues", () => {
    expect(jobs.report.needs.toSorted()).toEqual(
      Object.keys(jobs)
        .filter((name) => name !== "report")
        .toSorted(),
    );
    expect(jobs.report.if).toContain("always() && github.ref == 'refs/heads/main'");
    expect(jobs.report.if).toContain(
      `github.event_name == 'workflow_dispatch' || github.event.schedule == '${WEEKLY}'`,
    );
    expect(workflow.permissions).toEqual({ contents: "read" });
    expect(Object.keys(jobs).filter((name) => jobs[name].permissions)).toEqual(["report"]);
  });
});

describe("the report", () => {
  const good = {
    id: 5,
    event: "schedule",
    head_branch: "main",
    display_title: ROUND,
    conclusion: "success",
    head_sha: "a".repeat(40),
    html_url: "https://x/5",
  };
  const job = (name, conclusion, status = "completed") => ({ name, conclusion, status, html_url: `https://x/${name}` });
  const log = [
    "Change a daemon (#11)\n\npackages/daemon/src/a.ts\n",
    "Merge pull request #12: several\n\nrust/crates/a.rs\ndocs/a.md\n",
    "Words @everyone (#13)\n\ndocs/b.md\n",
    "Pushed by itself\n\npackages/a\n",
  ]
    .map((commit) => `\0${commit}`)
    .join("");

  /** Runs the report on answers of GitHub, and returns its text and what it had written. */
  const run = ({ jobs, runs = [good], issues = [] }) => {
    const wrote = [];
    const asked = [];
    const gh = (...args) => {
      if (args[0] !== "api") return wrote.push(args) && "";
      const path = args[1];
      if (path.includes("/jobs?")) {
        const page = Number(/&page=(\d+)/.exec(path)[1]);
        return JSON.stringify({ jobs: jobs.slice((page - 1) * 100, page * 100) });
      }
      if (path.includes("/issues?")) return JSON.stringify(issues);
      return JSON.stringify({ workflow_runs: runs.filter(({ event }) => path.includes(`event=${event}&`)) });
    };
    const git = (...args) => asked.push(args) && log;
    const text = report({
      gh,
      git,
      repo: "o/r",
      server: "https://github.com",
      run: 9,
      sha: "b".repeat(40),
      owner: "o",
    });
    return { text, wrote, asked };
  };
  const managed = { number: 7, user: { type: "Bot" }, body: `${MARKER}\nold` };

  it("finds the last good full round on main", () => {
    const others = [
      { ...good, id: 10 },
      { ...good, id: 9 },
      { ...good, id: 8, display_title: "Rust daemon: nightly" },
      { ...good, id: 7, event: "pull_request" },
      { ...good, id: 6, conclusion: "failure" },
      { ...good, id: 6, head_branch: "other" },
    ];
    expect(lastGood([...others, good, { ...good, id: 4 }], 9)).toBe(good);
    expect(lastGood(others, 9)).toBeUndefined();
  });

  it("sorts the pull requests by whether they can change a daemon", () => {
    expect(pullRequests(log)).toEqual({ daemon: [11, 12], other: [13], without: 1 });
    expect(pullRequests("")).toEqual({ daemon: [], other: [], without: 0 });
  });

  it("opens an issue with the jobs that failed and the pull requests since, and nothing that others wrote", () => {
    const many = Array.from({ length: 100 }, (_, n) => job(`fine ${n}`, "success"));
    const jobs = [
      ...many,
      job("bad", "failure"),
      job("slow", "timed_out"),
      job("left out", "skipped"),
      job("this", null, "in_progress"),
    ];
    const { text, wrote, asked } = run({ jobs });
    expect(asked[0].at(-1)).toBe(`${good.head_sha}..${"b".repeat(40)}`);
    expect(wrote.map(([what, how]) => `${what} ${how}`)).toEqual(["label create", "issue create"]);
    expect(wrote[1]).toEqual(expect.arrayContaining([LABEL, "--assignee", "o", `${MARKER}\n${text}`]));
    expect(text).toContain("- [bad](https://x/bad) (failure)\n- [slow](https://x/slow) (timed_out)\n\n");
    expect(text).toContain(`compare/${good.head_sha}...${"b".repeat(40)}`);
    expect(text).toContain("- #11\n- #12\n\n");
    expect(text).not.toMatch(/everyone|#13|fine|left out/);
  });

  it("adds to its open issue, and only to its own", () => {
    const jobs = [job("bad", "cancelled")];
    const foreign = { ...managed, number: 3, user: { type: "User" } };
    expect(run({ jobs, issues: [foreign, managed] }).wrote[0].slice(0, 3)).toEqual(["issue", "comment", "7"]);
    expect(
      run({ jobs, issues: [foreign] })
        .wrote.at(-1)
        .slice(0, 2),
    ).toEqual(["issue", "create"]);
  });

  it("closes its issue after a good round, and is silent without one", () => {
    const jobs = [job("fine", "success"), job("this", null, "in_progress")];
    expect(run({ jobs, issues: [managed] }).wrote).toEqual([expect.arrayContaining(["issue", "close", "7"])]);
    expect(run({ jobs }).wrote).toEqual([]);
  });

  it("names the last week when no round was good before", () => {
    const { text, asked } = run({ jobs: [job("bad", "failure")], runs: [] });
    expect(asked[0]).toContain("--since=7 days ago");
    expect(text).toContain("no good round before this one");
  });
});
