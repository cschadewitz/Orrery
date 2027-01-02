// @vitest-environment node
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, matchesGlob } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { FEATURES } from "../../packages/core/src/features.ts";
import {
  EXPECTED,
  missing,
  pullRequests,
  report,
  ROUND,
  rounds,
  stateOf,
  STEPS,
  watch,
  withState,
} from "../rust-round.js";

const { parse } = createRequire(new URL("../../packages/core/package.json", import.meta.url))("yaml");
const workflow = parse(readFileSync(new URL("../../.github/workflows/rust-daemon.yml", import.meta.url), "utf8"));
const reminder = parse(
  readFileSync(new URL("../../.github/workflows/rust-round-reminder.yml", import.meta.url), "utf8"),
);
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

  it("has a warning on a pull request of its own that does not compare, and no failure", () => {
    // Answers what the step asks for: the commit's message, or the files of the pull request.
    writeFileSync(
      join(dir, "gh"),
      `#!/bin/sh\ncase "$*" in */files*) cat "${dir}/files" ;; *) cat "${dir}/message" ;; esac\n`,
    );
    chmodSync(join(dir, "gh"), 0o755);
    const say = (message, ...files) => {
      writeFileSync(join(dir, "message"), message);
      writeFileSync(join(dir, "files"), files.join("\n"));
      const env = { PATH: `${dir}:${process.env.PATH}`, GITHUB_REPOSITORY: "o/r", HEAD: "abc", NUMBER: "5" };
      return execFileSync("bash", ["-c", reminder.jobs.remind.steps[0].run], { encoding: "utf8", env });
    };
    const warning = "::warning title=Not compared::";
    const typescript = "packages/core/src/strict-permission.ts";
    expect(say("Change a thing", "rust/crates/orrery-auth/src/lib.rs")).toContain(warning);
    expect(say("Change a thing", typescript)).toContain(warning);
    // The line starts nothing for TypeScript alone, so it neither silences the warning nor is offered there.
    expect(say("Change a thing\n\nSystems: all", typescript)).toContain(warning);
    expect(say("Change a thing\n\nSystems: all", typescript)).not.toContain("Systems: all");
    for (const path of workflow.on.pull_request.paths) {
      const file = path.replace("**", "crates/orrery-auth/src/lib.rs");
      expect(say("Change a thing\n\nSystems: all", typescript, file), path).not.toContain("::warning");
    }
  });

  it("is what the report expects of a full round, job for job", () => {
    const { build, scenarios, suites } = choose({ schedule: WEEKLY });
    const { jobs } = workflow;
    const systems = (matrix) => (matrix.os ?? matrix.include.map(({ os }) => os)).map((os) => ({ os }));
    const matrix = {
      build: build.map((os) => ({ os })),
      scenarios,
      suites,
      crates: systems(jobs.crates.strategy.matrix),
      desktop: systems(jobs.desktop.strategy.matrix),
    };
    const names = Object.entries(jobs)
      .filter(([id]) => !["report", "watch"].includes(id))
      .flatMap(([id, { name }]) =>
        (matrix[id] ?? [{}]).map((of) => name.replace(/\$\{\{ matrix\.(\w+) \}\}/g, (_, key) => of[key])),
      );
    expect(EXPECTED.toSorted()).toEqual(names.toSorted());
    for (const [name, step] of Object.entries(STEPS))
      expect(
        Object.values(jobs)
          .find((job) => job.name === name)
          .steps.map((one) => one.name),
      ).toContain(step);
  });

  it("may leave the comparison out of pull requests only while the daemon is incubating and in no release", () => {
    const incubating = FEATURES.find(({ name }) => name === "rust-daemon")?.stage === "incubating";
    const at = new URL("../../.github/workflows/", import.meta.url);
    const carries = readdirSync(at).filter(
      (file) => file !== "rust-daemon.yml" && readFileSync(new URL(file, at), "utf8").includes("--rust-daemon"),
    );
    const compares = choose({ message: "Change a thing" }).full;
    expect(
      compares || (incubating && carries.length === 0),
      "compare on every pull request again: rust/README.md",
    ).toBe(true);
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

  it("reminds for the source of either daemon, in places that are there", () => {
    const { paths } = reminder.on.pull_request;
    const places = paths.map((path) => path.replace(/^!/, "").split("*")[0]);
    for (const place of places) expect(existsSync(new URL(`../../${place}`, import.meta.url)), place).toBe(true);
    // As GitHub reads it: the last line that fits a file decides.
    const reminds = (file) =>
      paths.reduce((is, path) => (matchesGlob(file, path.replace(/^!/, "")) ? !path.startsWith("!") : is), false);
    for (const file of [
      "packages/core/src/strict-permission.ts",
      "packages/core/src/events/a.ts",
      "packages/agents/src/permissions.ts",
      "packages/store/src/a/b.ts",
      "packages/cli/src/bootstrap.ts",
      "packages/cli/src/plugin-host/lifecycle.ts",
      "packages/cli/src/plugin-host/hosts.ts",
      ...["auth", "config", "core", "daemon", "memory", "model", "plan"].map(
        (n) => `rust/crates/orrery-${n}/src/lib.rs`,
      ),
    ])
      expect(reminds(file), file).toBe(true);
    for (const file of [
      "rust/port-map/engine.toml",
      "rust/crates/orrery-testkit/src/lib.rs",
      "rust/crates/orrery-auth/tests/a.rs",
      "packages/store/test/a.test.ts",
      "packages/app/src/main.ts",
      "packages/cli/src/commands/run.ts",
      "docs/a.md",
    ])
      expect(reminds(file), file).toBe(false);
  });

  it("lets one job at a time read and write the issue, and keeps those that wait", () => {
    const one = { group: "rust-round-issue", "cancel-in-progress": false, queue: "max" };
    expect([jobs.report.concurrency, jobs.watch.concurrency]).toEqual([one, one]);
    // Only the jobs that write wait for each other, not the rounds.
    expect(Object.keys(jobs).filter((name) => jobs[name].concurrency)).toEqual(["report", "watch"]);
  });

  it("gives each full round a group of its own, so that none is dropped while it waits", () => {
    const { group, "cancel-in-progress": cancel } = workflow.concurrency;
    expect(cancel).toBe(true);
    expect(group.replaceAll(/\s+/g, " ")).toBe(
      "${{ github.event_name == 'pull_request' && format('rust-daemon-{0}', github.ref) " +
        "|| github.event.schedule == '11 6 * * 1-6' && 'rust-daemon-nightly' " +
        "|| format('rust-daemon-full-{0}', github.run_id) }}",
    );
    expect(jobs.watch.if).toContain("github.event.schedule == '11 6 * * 1-6'");
  });

  it("reports on every other job, on main only, and only the two that report may write issues", () => {
    expect(jobs.report.needs.toSorted()).toEqual(
      Object.keys(jobs)
        .filter((name) => !["report", "watch"].includes(name))
        .toSorted(),
    );
    expect(jobs.report.if).toContain("always() && github.ref == 'refs/heads/main'");
    expect(jobs.report.if).toContain(
      `github.event_name == 'workflow_dispatch' || github.event.schedule == '${WEEKLY}'`,
    );
    expect(workflow.permissions).toEqual({ contents: "read" });
    expect(Object.keys(jobs).filter((name) => jobs[name].permissions)).toEqual(["report", "watch"]);
  });
});

// Main, from the oldest commit to the newest.
const [A, B, C] = ["a", "b", "c"].map((letter) => letter.repeat(40));
const line = [A, B, C];
const log = [
  "Change a daemon (#11)\n\npackages/daemon/src/a.ts\n",
  "Merge pull request #12: several\n\nrust/crates/a.rs\ndocs/a.md\n",
  "Words @everyone (#13)\n\ndocs/b.md\n",
  "Pushed by itself\n\npackages/a\n",
]
  .map((commit) => `\0${commit}`)
  .join("");
const DAY = 24 * 3_600_000;
const NOW = Date.parse("2027-02-10T06:00:00Z");
const round = (id, head_sha, more) => ({
  id,
  head_sha,
  event: "schedule",
  head_branch: "main",
  display_title: ROUND,
  conclusion: "success",
  created_at: new Date(NOW - DAY).toISOString(),
  html_url: `https://x/${id}`,
  ...more,
});
const passed = () =>
  EXPECTED.map((name) => ({
    name,
    conclusion: "success",
    html_url: "https://x/job",
    steps: STEPS[name] ? [{ name: STEPS[name], conclusion: "success" }] : [],
  }));
// What GitHub lists beside them: the report itself, and the nightly job that a full round skips.
const own = { name: workflow.jobs.report.name, conclusion: null };
const skipped = { name: workflow.jobs.watch.name, conclusion: "skipped" };
const but = (name, change) => passed().map((job) => (job.name === name ? { ...job, ...change } : job));

/** Stands in for GitHub, with issues that last from one round to the next. */
function github(issues = []) {
  const wrote = [];
  const state = { jobs: [], runs: [], issues, asked: [] };
  const option = (args, name) => args[args.indexOf(name) + 1];
  const gh = (...args) => {
    const [what, how, id] = args;
    if (what === "api") {
      const page = Number(/&page=(\d+)/.exec(how)?.[1] ?? 1);
      const part = (all) => all.slice((page - 1) * 100, page * 100);
      if (how.includes("/jobs?")) return (state.asked.push(how), JSON.stringify({ jobs: part(state.jobs) }));
      if (how.includes("/issues?")) return JSON.stringify(part(state.issues));
      return JSON.stringify({ workflow_runs: state.runs.filter(({ event }) => how.includes(`event=${event}&`)) });
    }
    wrote.push(`${what} ${how}`);
    if (what !== "issue") return "";
    if (how === "create") state.issues.push({ number: 7, user: { type: "Bot" }, body: option(args, "--body") });
    if (how === "edit") state.issues.find(({ number }) => String(number) === id).body = option(args, "--body");
    if (how === "close") state.issues = state.issues.filter(({ number }) => String(number) !== id);
    return "";
  };
  const git = (...args) => {
    if (args[0] !== "merge-base")
      return (state.asked.push(args), args.includes("--diff-filter=A") ? `${NOW / 1000 - 60}\n` : log);
    if (line.indexOf(args[2]) > line.indexOf(args[3])) throw new Error("not an ancestor");
    return "";
  };
  const context = { gh, git, repo: "o/r", server: "https://github.com", owner: "o", now: NOW };
  const play = (run, sha, jobs, attempt = 1) => {
    state.jobs = jobs;
    return report({ ...context, run, attempt, sha });
  };
  return { state, wrote, play, look: (sha, now = NOW) => watch({ ...context, sha, now }) };
}

describe("a full round", () => {
  it("is good only with every job there once and passed, and the comparison of the real agents", () => {
    expect(missing([...passed(), own, skipped])).toEqual([]);
    for (const conclusion of ["success", "failure", null])
      expect(missing([...passed(), own, { ...skipped, conclusion }])).toHaveLength(1);
    expect(missing([...passed(), own, skipped, { name: "another", conclusion: "skipped" }])).toHaveLength(1);
    for (const name of EXPECTED) {
      expect(missing(passed().filter((job) => job.name !== name))).toEqual([{ name, conclusion: "not in the run" }]);
      for (const conclusion of ["skipped", "cancelled", "failure", "timed_out", null])
        expect(missing(but(name, { conclusion }))).toHaveLength(1);
    }
    expect(missing([...passed(), passed()[0]])).toHaveLength(1);
    expect(missing([...passed(), { name: "a new job", conclusion: "failure" }])).toHaveLength(1);
    for (const steps of [[], undefined, [{ name: STEPS["the real agents"], conclusion: "skipped" }]])
      expect(missing(but("the real agents", { steps }))).toHaveLength(1);
  });

  it("is found by its name and event, on main, the newest first", () => {
    const others = [
      round(8, A, { display_title: "Rust daemon: nightly" }),
      round(7, A, { event: "pull_request" }),
      round(6, A, { head_branch: "x" }),
    ];
    expect(rounds([round(4, A), ...others, round(5, B)]).map(({ id }) => id)).toEqual([5, 4]);
  });
});

describe("the report", () => {
  it("sorts the pull requests by whether they can change a daemon", () => {
    expect(pullRequests(log)).toEqual({ daemon: [11, 12], other: [13], without: 1 });
    expect(pullRequests("")).toEqual({ daemon: [], other: [], without: 0 });
  });

  it("opens an issue with what did not pass and the pull requests since, and nothing that others wrote", () => {
    const { state, wrote, play } = github();
    state.runs = [round(3, C), round(2, A), round(1, A)];
    const jobs = but("crates (macos-15)", { conclusion: "failure" }).filter(
      ({ name }) => !name.startsWith("one daemon"),
    );
    const { good, text } = play(
      9,
      B,
      [...Array.from({ length: 100 }, () => ({ name: own.name, conclusion: null })), ...jobs],
      2,
    );
    expect(good).toBe(false);
    expect(state.asked[0]).toContain("actions/runs/9/attempts/2/jobs");
    // The round of C is good, but C is not in B.
    expect(state.asked.at(-1).at(-1)).toBe(`${A}..${B}`);
    expect(wrote).toEqual(["label create", "issue create"]);
    expect(state.issues[0].body).toBe(withState({ failed: B, seen: ["9.2"] }, text));
    expect(text).toContain(
      "- one daemon goes on where the other stopped (not in the run)\n- [crates (macos-15)](https://x/job) (failure)\n\n",
    );
    expect(text).toContain("- #11\n- #12\n\n");
    expect(text).not.toMatch(/everyone|#13/);
  });

  it("closes the issue only for a complete round that has the newest failed commit in it", () => {
    const { state, wrote, play } = github();
    const bad = but("crates (macos-15)", { conclusion: "failure" });
    play(1, A, bad);
    play(3, C, bad);
    // An older round that fails once more does not hide the newer one.
    play(2, B, bad);
    expect(stateOf(state.issues[0].body)).toEqual({ failed: C, seen: ["1.1", "3.1", "2.1"] });
    // Started again, the older ones pass: that says nothing about C.
    expect(play(2, B, passed(), 2).text).toContain("#7 stays open: this round did not test");
    expect(play(5, C, passed().slice(1)).good).toBe(false);
    expect(state.issues).toHaveLength(1);
    expect(play(3, C, [...passed(), own, skipped], 2)).toMatchObject({ good: true });
    expect(state.issues).toEqual([]);
    expect(wrote.filter((what) => what === "issue create")).toHaveLength(1);
    expect(wrote.at(-1)).toBe("issue close");
  });

  it("writes each attempt once", () => {
    const { wrote, play } = github();
    const bad = but("crates (macos-15)", { conclusion: "cancelled" });
    for (let time = 0; time < 2; time++) play(1, A, bad);
    expect(wrote).toEqual(["label create", "issue create"]);
    play(1, A, bad, 2);
    expect(wrote.slice(2)).toEqual(["issue comment", "issue edit"]);
  });

  it("leaves alone an issue of somebody else, and one that no longer says what failed", () => {
    const body = withState({ failed: A, seen: [] }, "");
    const foreign = github([{ number: 3, user: { type: "User" }, body }]);
    foreign.play(1, B, passed());
    const unclear = github([{ number: 4, user: { type: "Bot" }, body: body.replace(A, "gone") }]);
    expect(unclear.play(1, B, passed()).text).toContain("#4 stays open: it does not say which commit failed");
    expect([...foreign.wrote, ...unclear.wrote]).toEqual([]);
  });

  it("names the last week when no round was good before", () => {
    const { state, play } = github();
    state.runs = [round(1, A, { conclusion: "failure" })];
    expect(play(2, B, []).text).toContain("no good round before this one");
    expect(state.asked.at(-1)).toContain("--since=7 days ago");
  });
});

describe("the nightly look for a round", () => {
  it("says once when none came to its end for eight days, also when one was cancelled or is running", () => {
    const { state, wrote, look } = github();
    const old = { created_at: new Date(NOW - 9 * DAY).toISOString() };
    state.runs = [round(4, C, { conclusion: null }), round(3, C, { conclusion: "cancelled" }), round(2, A, old)];
    expect(look(C)).toMatchObject({ good: false, text: expect.stringContaining("The last one was [on 2027-02-01]") });
    look(C);
    expect(wrote).toEqual(["label create", "issue create"]);
    expect(stateOf(state.issues[0].body).failed).toBe(C);
  });

  it("is content with a round that failed, which has its own report, and with the days before the first", () => {
    const { state, wrote, look } = github();
    expect(look(C).good).toBe(true);
    expect(look(C, NOW + 9 * DAY).text).toContain("There was none.");
    state.runs = [round(2, A, { conclusion: "failure" })];
    expect(look(C).good).toBe(true);
    expect(wrote).toEqual(["label create", "issue create"]);
  });
});
