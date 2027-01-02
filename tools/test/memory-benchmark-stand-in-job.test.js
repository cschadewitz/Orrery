/**
 * The job that takes a scheduled run's way with a stand-in provider (#1392;
 * .github/workflows/memory-benchmark-stand-in.yml), held to what its header says of it by its
 * own text: it names no secret, the canary is in one step, the questions are asked of the
 * files the two programs were given and in the order that makes them mean something, and
 * every file it keeps that names a job is asked whether it names this one. No agent, proxy or
 * sandbox is started here: the job itself runs on a hosted runner. The steps that ask the
 * plan's program are run here as they are written, with `bash`, on files this test makes: on
 * Linux, which is where the job runs and where CI runs this file.
 */
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import { STAND_IN_CANARY_ENV } from "../benchmarks/memory/provider-proxy.js";
import { ARTIFACT } from "../benchmarks/memory/qualify.js";
import { EVIDENCE_FILES, PROXY_FILES } from "../benchmarks/memory/report.js";
import { STANDS_IN_FOR } from "../benchmarks/memory/stand-in/provider.js";
import { agree } from "../benchmarks/memory/stand-in/agree.js";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "../..");
const workflow = readFileSync(join(repo, ".github/workflows/memory-benchmark-stand-in.yml"), "utf8");
const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-stand-in-job-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

/** The named steps, in the job's order: `[name, text]`, with the lines a backslash continues joined. */
const steps = workflow
  .split(/^ {6}- name: /m)
  .slice(1)
  .map((step) => [step.slice(0, step.indexOf("\n")), step.replace(/ ?\\\n\s*/g, " ")]);
const names = steps.map(([name]) => name);
const step = (name) => {
  const found = steps.filter(([each]) => each === name);
  expect([name, found.length]).toEqual([name, 1]);
  return found[0][1];
};
/** A step's script as the runner hands it to `bash`: the lines under `run: |`, as written. */
const script = (name) => {
  const found = workflow.split(/^ {6}- name: /m).filter((each) => each.startsWith(`${name}\n`));
  expect([name, found.length]).toEqual([name, 1]);
  const lines = found[0].split("\n");
  const from = lines.indexOf("        run: |");
  expect([name, from > 0]).toEqual([name, true]);
  const body = lines.slice(from + 1);
  const end = body.findIndex((line) => line !== "" && !line.startsWith("          "));
  return (end === -1 ? body : body.slice(0, end)).map((line) => line.slice(10)).join("\n");
};
/** A step's commands, without what the text says about them. */
const commands = (text) =>
  text
    .split("\n")
    .filter((line) => !/^\s*#/.test(line))
    .join("\n");

const INSTALL = "Install the pinned agents outside the workspace, from the committed lock";
const AUDIT = "Ask the registry what is known against the agents' locked packages";
const COULD = "Which providers a proxy could be started for";
const START = "Start a stand-in provider, and a stand-in proxy in front of it";
const PLAN = "Which configurations run, and which are NOT RUN";
const PLAN_CONTROL = "Control, a plan asked as the plan of no job hands over no list";
const RUN = "Run the benchmark with a real agent answered through the proxy";
const CONTROL = "Control, nothing is shown of states that are not the last";
const STOP = "Stop the proxy, and then the provider";
const AGREE = "The stand-in provider's counts agree with the proxy's";
const QUALIFY = "Qualify the report from the job's files";
const AGAIN = "Make the qualified report again from an archive of the job's files";
const NAMES = "Every report of this job names it";

const PROXY_STATE = `"$RUNNER_TEMP/${PROXY_FILES[STANDS_IN_FOR]}"`;
const PROVIDER_STATE = '"$RUNNER_TEMP/provider.json"';
const JOB_FILE = '"$RUNNER_TEMP/job.json"';
const ASKED = `node tools/benchmarks/memory/stand-in/agree.js --job ${JOB_FILE} --proxy ${PROXY_STATE} --provider ${PROVIDER_STATE}`;

/** A test that runs a step's script as the runner runs it, with `bash`. */
const linux = it.runIf(process.platform === "linux");

describe("memory benchmark: the job that takes a scheduled run's way with a stand-in provider", () => {
  it("names no secret, has no environment, and runs with no more than a read of the contents", () => {
    const text = commands(workflow);
    expect(text).not.toMatch(/secrets\s*\./);
    expect(text).not.toMatch(/\$\{\{\s*secrets/);
    expect(text).not.toMatch(/^\s*environment:/m);
    expect(text).not.toMatch(/github\.token|GITHUB_TOKEN|_API_KEY/);
    expect([...text.matchAll(/^permissions:\n((?: {2}.*\n)+)/gm)].map((match) => match[1])).toEqual([
      "  contents: read\n",
    ]);
    expect(text).not.toMatch(/^ {4}permissions:/m);
    // A pull request starts it, a person, or the days before the scheduled job's: no event that
    // runs with a base's secrets.
    const on = text.match(/^on:\n((?: {2}.*\n)+)/m)?.[1] ?? "";
    expect([...on.matchAll(/^ {2}([a-z_]+):/gm)].map((match) => match[1])).toEqual([
      "pull_request",
      "schedule",
      "workflow_dispatch",
    ]);
    // The scheduled job is the first of a month's. This one asks twice in the days before it
    // what would stop that one, while there is time to put it right.
    expect(on.match(/cron: "([^"]*)"/g)).toEqual(['cron: "17 9 22,28 * *"']);
    expect(text).not.toMatch(/pull_request_target|workflow_run/);
    // Every action is pinned to a commit, and the checkout keeps no credential.
    for (const [, uses] of text.matchAll(/^\s+- uses: (\S+)/gm))
      expect(uses).toMatch(/^[a-z-]+\/[a-z-]+@[0-9a-f]{40}$/);
    expect(text).toMatch(/^ {10}persist-credentials: false$/m);
  });

  it("has the canary in one step, which hands it to the two programs and to nothing else", () => {
    const withCanary = steps.filter(([, text]) => commands(text).includes("CANARY")).map(([name]) => name);
    expect(withCanary).toEqual([START]);
    const start = commands(step(START));
    // Made there, of the shape a stand-in proxy takes, and exported to what the step starts.
    expect(start).toMatch(
      new RegExp(
        `^ {10}${STAND_IN_CANARY_ENV}="orrery-canary-\\$\\(openssl rand -hex 16\\)"\\n {10}export ${STAND_IN_CANARY_ENV}$`,
        "m",
      ),
    );
    // It is named in those two lines only: it is not an argument, is not printed and is not
    // written where a later step or a file would have it.
    expect(start.split("\n").filter((line) => line.includes("CANARY"))).toHaveLength(2);
    expect(start).not.toMatch(/GITHUB_ENV|GITHUB_OUTPUT|GITHUB_STATE|set -x|\benv\b|printenv/);
    // The two programs, each given the job's file and a state file of its own, the proxy with
    // the provider's address for a host. What either prints stays in the proxies' directory.
    const programs = start.split("\n").filter((line) => /^ {10}nohup node /.test(line));
    expect(programs).toEqual([
      `          nohup node tools/benchmarks/memory/stand-in/provider.js --address-file "$d/address" --state-file ${PROVIDER_STATE} --job ${JOB_FILE} > "$d/provider.log" 2>&1 < /dev/null &`,
      `          nohup node tools/benchmarks/memory/provider-proxy.js --provider ${STANDS_IN_FOR} --prices tools/benchmarks/memory/prices.json --ceiling-micro-usd 50000000 --socket "$d/${STANDS_IN_FOR}.sock" --state-file ${PROXY_STATE} --stand-in-host "$(< "$d/address")" --job ${JOB_FILE} > "$d/proxy.log" 2>&1 < /dev/null &`,
    ]);
    // The directory the socket is in is this account's alone.
    expect(start).toMatch(/^ {10}d="\$RUNNER_TEMP\/proxies"\n {10}mkdir -m 700 "\$d"$/m);
    // Nothing of that directory is kept: no log, no address and no socket.
    expect(workflow).not.toMatch(/runner\.temp \}\}\/proxies/);
    for (const [name, text] of steps)
      expect([name, /(provider|proxy)\.log/.test(commands(text)) && name !== START]).toEqual([name, false]);
  });

  it("gives the run the proxy's socket and state, and no key", () => {
    const run = commands(step(RUN));
    expect(run).toContain(
      ` --proxy "${STANDS_IN_FOR}=$d/${STANDS_IN_FOR}.sock,$RUNNER_TEMP/${PROXY_FILES[STANDS_IN_FOR]}" `,
    );
    expect(run).toMatch(/^ {10}d="\$RUNNER_TEMP\/proxies"$/m);
    // A real agent, in the sandbox, with the work as an account of its own. Which
    // configuration and which arms is the plan's to say (below).
    expect(run).toContain(' --task smoke,preference-changelog --configuration "$configurations" --arm "$arms" ');
    expect(run).toContain(" --sandbox '{state}' --sandbox-account orrery-bench --work-account orrery-work ");
    // The time the scheduled job gives the command to start runs in, so that the command is
    // asked with the option here as it is there.
    expect(run.match(/ --stop-after-minutes \S+ --request-timeout-ms \S+ /g)).toEqual([
      " --stop-after-minutes 265 --request-timeout-ms 300000 ",
    ]);
    expect(run.match(/--(?:stop-after-minutes|request-timeout-ms)/g)).toHaveLength(2);
    expect(run).toContain(' --agents "$ORRERY_MEMORY_BENCH_AGENTS" ');
  });

  it("asks the registry about the agents' packages before any of them is installed, and ends as the program does", () => {
    // The program's own status is the step's: nothing is piped, caught or carried on from.
    expect(step(AUDIT).split("\n").slice(0, 3)).toEqual([
      AUDIT,
      "        shell: bash",
      "        run: node tools/benchmarks/memory/audit-agents.js",
    ]);
    expect(step(AUDIT)).not.toMatch(/^ {8}(if|continue-on-error|env):/m);
    const asking = steps.filter(([, text]) => commands(text).includes("audit-agents.js")).map(([name]) => name);
    expect(asking).toEqual([AUDIT]);
    // Before the lock's packages are installed, and so before anything is started.
    expect(names.indexOf(AUDIT)).toBeLessThan(names.indexOf(INSTALL));
    expect(names.indexOf(INSTALL)).toBeLessThan(names.indexOf(START));
  });

  linux("is told by the plan's program what it runs, and is handed no list of a plan that is not this job's", () => {
    // The plan is written once, after the proxy is started, for the one provider it stands
    // in for, and names the job.
    expect(commands(step(PLAN))).toContain(
      `          node tools/benchmarks/memory/plan.js --providers ${STANDS_IN_FOR} --job ${JOB_FILE} --out "$RUNNER_TEMP/plan.json" | tee "$RUNNER_TEMP/plan.txt"\n`,
    );
    expect(commands(step(PLAN))).toMatch(/^ {10}set -euo pipefail$/m);
    // The run asks for three of the plan's lists, each of the plan and the job's file, and
    // nothing else reads the plan: no line of `jq`, and no step's output.
    const run = commands(step(RUN));
    expect(run).toContain(
      `          said() { node tools/benchmarks/memory/plan.js --of "$RUNNER_TEMP/plan.json" --job ${JOB_FILE} --say "$1"; }\n` +
        '          configurations="$(said run)"\n          arms="$(said arms)"\n          providers="$(said providers)"\n',
    );
    for (const [name, text] of steps) {
      const reads = /\$RUNNER_TEMP\/plan\.json/.test(commands(text));
      expect([name, reads]).toEqual([name, [PLAN, PLAN_CONTROL, RUN].includes(name)]);
      if (reads) expect([name, /\bjq\b[^\n]*plan\.json/.test(commands(text))]).toEqual([name, false]);
    }
    expect(commands(workflow)).not.toMatch(/GITHUB_OUTPUT|steps\.[a-z_-]+\.outputs/);

    // The steps, run as they are written, on a job's file and the plan this checkout makes
    // of it. `RUNNER_TEMP` is a directory of this test.
    const job = {
      repository: "someone/Some.Repo",
      workflow: "someone/Some.Repo/.github/workflows/memory-benchmark-stand-in.yml@refs/pull/7/merge",
      runId: "46654791303",
      runAttempt: "1",
      sha: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
      ref: "refs/pull/7/merge",
      event: "pull_request",
    };
    let made = 0;
    const runner = (planned) => {
      const temp = join(scratch, `runner-${made++}`);
      mkdirSync(temp);
      writeFileSync(join(temp, "job.json"), JSON.stringify(job));
      // `inPlace` is a shell script that is found where a step asks for `node`.
      const bash = (text, inPlace) => {
        let path = process.env.PATH;
        if (inPlace !== undefined) {
          const dir = join(temp, `in-place-${made++}`);
          mkdirSync(dir);
          writeFileSync(join(dir, "node"), `#!/bin/sh\n${inPlace}\n`, { mode: 0o755 });
          path = `${dir}:${path}`;
        }
        return spawnSync("bash", ["-c", text], {
          cwd: repo,
          encoding: "utf8",
          env: { PATH: path, RUNNER_TEMP: temp },
        });
      };
      if (planned) expect(bash(script(PLAN)).status).toBe(0);
      return { temp, bash };
    };
    // What the run step does before it starts anything: up to the line that starts the run.
    const handed = script(RUN);
    const before = handed.slice(0, handed.indexOf("ran=0\n"));
    expect(before).toContain('providers="$(said providers)"');
    const lists = `${before}echo "handed: $configurations / $arms / $providers"\n`;

    // The plan of this job, whole: the lists are handed over, and the control says no.
    const good = runner(true);
    expect(readFileSync(join(good.temp, "plan.txt"), "utf8")).toMatch(/^Runs: claude-code \(/);
    const said = good.bash(lists);
    expect([said.status, said.stdout]).toEqual([
      0,
      "handed: claude-code / no-memory,agent-memory,orrery-memory,both / anthropic\n",
    ]);
    const control = good.bash(script(PLAN_CONTROL));
    expect([control.status, control.stdout, control.stderr]).toEqual([
      0,
      "control: asked as the plan of no job, the plan of this job hands over no list\n",
      "",
    ]);

    // A plan that is not this job's, one that is another plan, and none: the step ends at
    // the first list, with the program's sentence and nothing handed over.
    const ends = (change, sentence) => {
      const { temp, bash } = runner(true);
      change(join(temp, "plan.json"), temp);
      const ended = bash(lists);
      expect([ended.status, ended.stdout, ended.stderr]).toEqual([1, "", `${sentence}\n`]);
    };
    const rewrite = (change) => (file) =>
      writeFileSync(file, JSON.stringify(change(JSON.parse(readFileSync(file, "utf8")))));
    ends(
      rewrite((plan) => ({ ...plan, job: { ...plan.job, runAttempt: "2" } })),
      "the plan is not of this job",
    );
    ends(
      rewrite((plan) => ({ ...plan, run: [...plan.run, "codex"] })),
      "the plan is not the one this checkout makes of the providers it says a proxy was started for",
    );
    ends(
      rewrite((plan) => ({ ...plan, arms: [] })),
      "the plan is not the one this checkout makes of the providers it says a proxy was started for",
    );
    ends((file) => writeFileSync(file, ""), "the file could not be read as a plan (it is not JSON)");
    // A plan of no proxy is this checkout's plan and of this job, and runs nothing: the step
    // ends at its own question, before anything is started.
    const none = runner(false);
    expect(none.bash(script(PLAN).replace(`--providers ${STANDS_IN_FOR} `, '--providers "" ')).status).toBe(0);
    const nothing = none.bash(lists);
    expect([nothing.status, nothing.stdout, nothing.stderr]).toEqual([
      1,
      "the plan's run is not answered by anthropic alone, which is the one provider this job has a proxy for\n",
      "",
    ]);

    // The control fails where the program would hand a list over to anyone: of a plan that
    // names no job, asked as the plan of no job, a list is said.
    const open = runner(false);
    expect(open.bash(script(PLAN).replace(` --job ${JOB_FILE}`, "")).status).toBe(0);
    const failed = open.bash(script(PLAN_CONTROL));
    expect([failed.status, failed.stdout]).toEqual([
      1,
      "the control ended with 0: a plan of this job was not refused as the plan of none\n",
    ]);
    // And where it is refused for another reason.
    const other = runner(true);
    writeFileSync(join(other.temp, "plan.json"), "{}");
    expect(other.bash(script(PLAN_CONTROL)).stdout).toBe(
      "the control was refused for another reason than that the plan is not of the job asked for\n",
    );
    // And where a list is printed beside a refusal, which the program does not do: a script
    // in its place does.
    const both = runner(true).bash(
      script(PLAN_CONTROL),
      'echo claude-code; echo "the plan is not of this job" >&2; exit 1',
    );
    expect([both.status, both.stdout]).toEqual([1, "the control printed a list\n"]);
    // And where it says the same and ends with another status than a refusal's.
    const ended = runner(true).bash(script(PLAN_CONTROL), 'echo "the plan is not of this job" >&2; exit 2');
    expect([ended.status, ended.stdout]).toEqual([
      1,
      "the control ended with 2: a plan of this job was not refused as the plan of none\n",
    ]);

    // Before the proxy is started: which providers a proxy could be started for, asked of
    // this checkout, which has to name the one this job's proxy stands in for.
    const could = runner(false).bash(script(COULD));
    expect([could.status, could.stdout]).toEqual([0, `a proxy could be started for: ${STANDS_IN_FOR},openai\n`]);
    // Where the program names another provider, or none, the step ends before a proxy is started.
    for (const [says, shown] of [
      ["openai", "openai"],
      [`not-${STANDS_IN_FOR},openai`, `not-${STANDS_IN_FOR},openai`],
      ["", "no provider"],
    ]) {
      const not = runner(false).bash(script(COULD), `echo "${says}"`);
      expect([says, not.status, not.stdout]).toEqual([
        says,
        1,
        `a proxy could be started for: ${shown}\nno configuration could be run with ${STANDS_IN_FOR}, which this job's proxy stands in for\n`,
      ]);
    }
    const among = runner(false).bash(script(COULD), `echo "openai,${STANDS_IN_FOR}"`);
    expect([among.status, among.stdout]).toEqual([0, `a proxy could be started for: openai,${STANDS_IN_FOR}\n`]);
    const unanswered = runner(false).bash(script(COULD), "exit 1");
    expect([unanswered.status, unanswered.stdout]).toEqual([1, ""]);
    expect(names.indexOf(COULD)).toBeLessThan(names.indexOf(START));
  });

  it("asks whether the counts agree twice: of states that are not the last, and of the last", () => {
    // The order that makes each answer mean something.
    const order = [AUDIT, INSTALL, COULD, START, PLAN, PLAN_CONTROL, RUN, CONTROL, STOP, AGREE, QUALIFY, AGAIN, NAMES];
    expect(names.filter((name) => order.includes(name))).toEqual(order);
    const asking = steps.filter(([, text]) => commands(text).includes("agree.js")).map(([name]) => name);
    expect(asking).toEqual([CONTROL, AGREE]);

    // The control: the same question of the same files, which has to end with 1 and say that
    // neither state is its last, and that alone.
    const control = commands(step(CONTROL));
    expect(control).toContain(`          ${ASKED} > "$RUNNER_TEMP/proxies/control.txt" || said=$?\n`);
    expect(control).toMatch(/^ {10}\[\[ "\$said" -eq 1 \]\] \|\| \{ .*; exit 1; \}$/m);
    const expected = control.match(/^ {10}expected=(.+)$/m)?.[1];
    expect(expected).toMatch(/^"[^"$`\\]+"(\$'\\n'"[^"$`\\]+")*$/);
    const lines = expected.split("$'\\n'").map((quoted) => quoted.slice(1, -1));
    expect(control).toMatch(
      /^ {10}\[\[ "\$\(< "\$RUNNER_TEMP\/proxies\/control\.txt"\)" == "\$expected" \]\] \\?\s*\|\| \{ .*; exit 1; \}$/m,
    );
    // Those lines are what the program says of two states that are right in all but that.
    const job = {
      repository: "someone/Some.Repo",
      workflow: "someone/Some.Repo/.github/workflows/memory-benchmark-stand-in.yml@refs/pull/7/merge",
      runId: "46654791303",
      runAttempt: "1",
      sha: "985cbf4e5d6c7b8a9f0e1d2c3b4a5968778695a4",
      ref: "refs/pull/7/merge",
      event: "pull_request",
    };
    const states = (closed) => {
      const files = {
        jobFile: join(scratch, `job-${closed}.json`),
        proxyFile: join(scratch, `proxy-${closed}.json`),
        providerFile: join(scratch, `provider-${closed}.json`),
      };
      writeFileSync(files.jobFile, JSON.stringify(job));
      writeFileSync(
        files.proxyFile,
        JSON.stringify({
          provider: STANDS_IN_FOR,
          standIn: true,
          job,
          stopped: null,
          closed,
          waiting: 0,
          reservedMicroUsd: 0,
          forwarded: 3,
        }),
      );
      writeFileSync(
        files.providerFile,
        JSON.stringify({
          job,
          closed,
          keys: { canary: 3, other: 0, none: 0 },
          calls: { "/v1/messages": 3, "/v1/messages/count_tokens": 0 },
          broken: 0,
          notFound: 0,
        }),
      );
      return files;
    };
    expect(agree(states(false))).toEqual({ agree: false, lines });
    expect(agree(states(true)).agree).toBe(true);

    // The stop is made however the run ended, the proxy before the provider, and the proxy is
    // given longer than it waits for its calls.
    expect(step(STOP)).toMatch(/^Stop the proxy, and then the provider\n {8}if: always\(\)$/m);
    expect(commands(step(STOP))).toMatch(/^ {10}for each in "proxy 400" "provider 100"; do$/m);

    // The question itself: the command's own status ends the step where it is not shown.
    const question = commands(step(AGREE));
    expect(question).toMatch(/^ {10}set -euo pipefail$/m);
    expect(question).toContain(`          ${ASKED} | tee "$RUNNER_TEMP/agree.txt"\n`);
    expect(step(AGREE)).not.toMatch(/^ {8}(if|continue-on-error):/m);
  });

  it("qualifies its report from the files it made, the proxy's state among them, and requires the counts", () => {
    const qualify = commands(step(QUALIFY));
    const copied = [...qualify.matchAll(/^ {10}cp "\$RUNNER_TEMP\/(\S+)" "\$e\/(\S+)"$/gm)].map(([, from, to]) => [
      from,
      to,
    ]);
    // Every file of a job's evidence but the other provider's proxy, each from the file a step above wrote.
    expect(copied).toEqual([
      ["job.json", EVIDENCE_FILES.job],
      ["boundary.json", EVIDENCE_FILES.boundary],
      ["grading.json", EVIDENCE_FILES.grading],
      ["run.json", EVIDENCE_FILES.outside],
      ["install.json", EVIDENCE_FILES.install],
      ["run-report.json", EVIDENCE_FILES.report],
      [PROXY_FILES[STANDS_IN_FOR], PROXY_FILES[STANDS_IN_FOR]],
    ]);
    expect(qualify).toMatch(/^ {10}set -euo pipefail$/m);
    expect(qualify).toContain(
      '          node tools/benchmarks/memory/qualify.js --of-another-job "$RUNNER_TEMP/qualified.json" --counts-compared\n',
    );
    // Made again from an archive laid out as the artifact is.
    const again = commands(step(AGAIN));
    expect(again).toContain(
      `          (cd "$RUNNER_TEMP" && zip -q -X "$again/artifact.zip" ${ARTIFACT.qualified} ${ARTIFACT.evidence}*.json)\n`,
    );
    expect(again).toMatch(
      /^ {10}node tools\/benchmarks\/memory\/qualify\.js --again "\$again\/artifact\.zip" > \/dev\/null$/m,
    );
  });

  it("asks every file it keeps that names a job, and keeps every file it asks", () => {
    const kept = [...workflow.matchAll(/^ {12}\$\{\{ runner\.temp \}\}\/(\S+)$/gm)].map((match) => match[1]);
    const asked =
      commands(step(NAMES))
        .match(/^ {10}for report in ([a-z -]+); do$/m)?.[1]
        .split(" ") ?? [];
    expect(kept.length).toBeGreaterThan(0);
    expect(new Set(kept).size).toBe(kept.length);
    expect(new Set(asked).size).toBe(asked.length);
    expect(kept.filter((name) => name.endsWith(".json") && name !== "job.json").sort()).toEqual(
      asked.map((name) => `${name}.json`).sort(),
    );
    expect(kept).toContain("job.json");
    // The two states and the plan are among them.
    expect(asked).toContain("plan");
    expect(asked).toContain("provider");
    expect(asked).toContain(PROXY_FILES[STANDS_IN_FOR].replace(/\.json$/, ""));
    // Everything else that is kept is what a command printed, the copies qualify.js was given,
    // or what a program said of the files.
    expect(kept.filter((name) => !name.endsWith(".json")).filter((name) => !name.endsWith("-output.txt"))).toEqual([
      "plan.txt",
      "agree.txt",
      "evidence",
      "qualified.txt",
    ]);
    expect(kept).toContain(ARTIFACT.qualified);
    expect(kept).toContain(ARTIFACT.evidence.replace(/\/$/, ""));

    // Each is written by one program, and that one is given the job's file.
    const programs = steps
      .flatMap(([, text]) => commands(text).split("\n"))
      .flatMap((command) => command.replaceAll('"$report"', '"$RUNNER_TEMP/boundary.json"').split(" -- "));
    for (const name of asked) {
      const writes = new RegExp(` --(report|out|output|record|state-file) "\\$RUNNER_TEMP/${name}\\.json"`);
      const writing = programs.filter((program) => writes.test(program));
      expect([name, writing.length]).toEqual([name, 1]);
      expect([name, writing[0].includes(name === "qualified" ? ' --evidence "$e"' : ` --job ${JOB_FILE}`)]).toEqual([
        name,
        true,
      ]);
    }
  });
});
