// The memory benchmark's scheduled workflow, as a file (#1392, step 5): where a secret is
// named, and what holds around that one place. It reads the workflow, the three local actions
// its job is made of, and the job that takes the same path on a pull request without a key.
// It runs none of them: what they do is shown by the jobs themselves.
import { spawnSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { SCHEDULED_ARTIFACT } from "../benchmarks/memory/history.js";
import { PROVIDERS } from "../benchmarks/memory/provider-proxy.js";
import { SCHEDULED_EVENTS, SCHEDULED_REF, SCHEDULED_WORKFLOW } from "../benchmarks/memory/qualify.js";

const { parse } = createRequire(new URL("../../packages/cli/package.json", import.meta.url))("yaml");
const text = (path) => readFileSync(resolve(path), "utf8");

const ACTIONS = ["prepare", "run", "finish"].map((name) => `.github/actions/memory-benchmark-${name}/action.yml`);
const PULL_REQUEST_WORKFLOW = ".github/workflows/memory-benchmark-agents.yml";
const KEYED_STEP = "Start a proxy for each provider whose key is set";
const KEY_NAMES = Object.values(PROVIDERS).map((provider) => provider.keyEnv);

const workflow = parse(text(SCHEDULED_WORKFLOW));
const job = workflow.jobs.benchmark;
const stepUsing = (action) => job.steps.find((step) => step.uses === `./.github/actions/memory-benchmark-${action}`);
const indexOf = (step) => job.steps.indexOf(step);

/** A file without its comments: what GitHub reads of it. */
const read = (path) =>
  text(path)
    .split("\n")
    .filter((line) => !line.trimStart().startsWith("#"))
    .join("\n");

describe("the memory benchmark's scheduled workflow", () => {
  it("is one job, started on a schedule or by hand, on main only and on a GitHub-hosted runner", () => {
    expect(Object.keys(workflow.on).sort()).toEqual([...SCHEDULED_EVENTS].sort());
    expect(workflow.permissions).toEqual({ contents: "read" });
    expect(Object.keys(workflow.jobs)).toEqual(["benchmark"]);
    expect(job.if).toBe(`github.ref == '${SCHEDULED_REF}'`);
    expect(job.environment).toBe("memory-benchmark");
    expect(job["runs-on"]).toBe("ubuntu-24.04");
    expect(job.permissions).toBeUndefined();
    expect(job.steps[0].run).toContain('"${RUNNER_ENVIRONMENT:-}" == "github-hosted"');
    expect(workflow.concurrency).toEqual({ group: "memory-benchmark", "cancel-in-progress": false });
  });

  it("names a secret in one step, which names the two keys and no other secret", () => {
    const naming = job.steps.filter((step) => JSON.stringify(step).includes("secrets."));
    expect(naming.map((step) => step.name)).toEqual([KEYED_STEP]);
    const [keyed] = naming;
    const named = [...JSON.stringify(keyed).matchAll(/secrets\.([A-Za-z0-9_]+)/g)].map((match) => match[1]);
    expect(named.sort()).toEqual([...KEY_NAMES].sort());
    for (const name of KEY_NAMES) expect(keyed.env[name]).toBe(`\${{ secrets.${name} }}`);
    expect(keyed.uses).toBeUndefined();
    // Outside its steps the workflow names none either: no job-wide or workflow-wide `env`.
    expect(workflow.env).toBeUndefined();
    expect(job.env).toBeUndefined();
    const withoutSteps = JSON.stringify({ ...workflow, jobs: { benchmark: { ...job, steps: [] } } });
    expect(withoutSteps).not.toContain("secrets");
    expect(read(SCHEDULED_WORKFLOW)).not.toMatch(/secrets\s*:\s*inherit|toJSON\(\s*secrets|secrets\[/i);
  });

  it("starts a proxy with its own key and without the other's, and keeps nothing a proxy prints", () => {
    const keyed = job.steps.find((step) => step.name === KEYED_STEP);
    expect(keyed.run).toContain('env --unset="$other" nohup node tools/benchmarks/memory/provider-proxy.js');
    expect(keyed.run).toContain("> /dev/null 2>&1 < /dev/null &");
    // A key is in the step's environment and is tested for being set. It is not an argument,
    // is not printed and is not written anywhere: its value is expanded once, in that test.
    for (const name of KEY_NAMES) expect(keyed.run).not.toContain(`$${name}`);
    for (const name of KEY_NAMES) expect(keyed.run).not.toContain(`\${${name}`);
    expect(keyed.run.match(/\$\{!own[^}]*\}/g)).toEqual(["${!own:-}"]);
    expect(keyed.run).not.toMatch(/--(upstream|host|url)\b/);
    expect(keyed.run).not.toContain("set -x");
    // No proxy without a spend ceiling, and the ceiling is a variable, not a secret.
    expect(keyed.env.CEILING_MICRO_USD).toBe("${{ vars.ORCA_MEMORY_BENCH_CEILING_MICRO_USD }}");
    expect(keyed.run).toContain('if [[ "$CEILING_MICRO_USD" =~ ^[1-9][0-9]{0,11}$ ]]; then');
    // No proxy for a provider no configuration could be run with, which is asked of the
    // committed files in a step that is given no secret, before this one.
    const could = job.steps.find((step) => step.id === "could");
    expect(could.env).toBeUndefined();
    expect(could.run).toContain("plan.js --every-provider");
    expect(indexOf(could)).toBeLessThan(indexOf(keyed));
    expect(keyed.env.COULD).toBe("${{ steps.could.outputs.providers }}");
    expect(Object.keys(keyed.env).sort()).toEqual(["CEILING_MICRO_USD", "COULD", ...KEY_NAMES].sort());
    expect(keyed.run).toContain('if [[ " $COULD " != *" $provider "* ]]; then');
  });

  it("shows the boundary and the grading before a proxy is started, and stops the proxies whatever came of the run", () => {
    const keyed = job.steps.find((step) => step.name === KEYED_STEP);
    const audit = job.steps.find((step) => step.run?.includes("install-agents.js --audit"));
    expect(indexOf(audit)).toBeGreaterThan(-1);
    expect(indexOf(audit)).toBeLessThan(indexOf(stepUsing("prepare")));
    expect(indexOf(stepUsing("prepare"))).toBeLessThan(indexOf(keyed));
    expect(indexOf(keyed)).toBeLessThan(indexOf(stepUsing("run")));
    expect(indexOf(stepUsing("run"))).toBeLessThan(indexOf(stepUsing("finish")));
    // Nothing before the proxies goes on after a failure: a check that fails ends the job.
    for (const step of job.steps.slice(0, indexOf(keyed) + 1)) {
      expect(step.if).toBeUndefined();
      expect(step["continue-on-error"]).toBeUndefined();
    }
    expect(stepUsing("run").if).toBe("steps.plan.outputs.configurations != ''");
    expect(stepUsing("finish").if).toBe("always()");
    // A run that is cut off is cut off by its own limit, so that the steps after it run.
    expect(stepUsing("run")["timeout-minutes"]).toBeLessThan(job["timeout-minutes"]);
  });

  it("runs what the plan says, which is told the providers' names and nothing of a key", () => {
    const planned = job.steps.find((step) => step.id === "plan");
    expect(planned.env).toBeUndefined();
    expect(planned.run).toContain('plan.js --providers "$(cat "$RUNNER_TEMP/proxies/started")"');
    expect(stepUsing("run").with).toEqual({
      tasks: "${{ steps.plan.outputs.tasks }}",
      configurations: "${{ steps.plan.outputs.configurations }}",
      arms: "${{ steps.plan.outputs.arms }}",
      seeds: "${{ steps.plan.outputs.seeds }}",
      providers: "${{ steps.plan.outputs.providers }}",
    });
  });

  it("keeps the job's files as the artifact the gate's history reads", () => {
    const upload = job.steps.find((step) => step.uses?.startsWith("actions/upload-artifact@"));
    expect(upload.if).toBe("always()");
    expect(upload.with.name).toBe(SCHEDULED_ARTIFACT);
    const kept = upload.with.path.trim().split("\n");
    expect(kept).toContain("${{ runner.temp }}/evidence");
    expect(kept).toContain("${{ runner.temp }}/qualified.json");
    // The proxies' directory holds their sockets and what they were started with; only the
    // states the finishing steps copied into `evidence/` are kept.
    expect(kept.some((path) => path.includes("proxies"))).toBe(false);
  });
});

describe("what the scheduled job shares with a pull request", () => {
  it.each(ACTIONS)("%s names no secret and no key, and is steps of commands only", (path) => {
    const action = parse(text(path));
    expect(action.runs.using).toBe("composite");
    for (const step of action.runs.steps) {
      expect(step.uses).toBeUndefined();
      expect(typeof step.run).toBe("string");
    }
    expect(read(path)).not.toContain("secrets");
    for (const name of KEY_NAMES) expect(read(path)).not.toContain(name);
  });

  it("is the same three actions in the pull request's job, which has no environment and names no secret", () => {
    const pullRequest = parse(text(PULL_REQUEST_WORKFLOW));
    const asScheduled = pullRequest.jobs["as-scheduled"];
    const used = (steps) => steps.map((step) => step.uses).filter((uses) => uses?.startsWith("./.github/actions/"));
    expect(used(asScheduled.steps)).toEqual(used(job.steps));
    expect(used(job.steps)).toEqual(ACTIONS.map((path) => `./${path.replace("/action.yml", "")}`));
    for (const each of Object.values(pullRequest.jobs)) expect(each.environment).toBeUndefined();
    expect(read(PULL_REQUEST_WORKFLOW)).not.toContain("secrets");
    for (const name of KEY_NAMES) expect(read(PULL_REQUEST_WORKFLOW)).not.toContain(name);
  });

  it("has no script, in any workflow or action of the benchmark, that the shell cannot read", () => {
    const workflows = readdirSync(resolve(".github/workflows"))
      .filter((name) => name.startsWith("memory-benchmark"))
      .map((name) => `.github/workflows/${name}`);
    expect(workflows).toContain(SCHEDULED_WORKFLOW);
    expect(workflows).toContain(PULL_REQUEST_WORKFLOW);
    let scripts = 0;
    for (const path of [...workflows, ...ACTIONS]) {
      const file = parse(text(path));
      const steps = file.jobs ? Object.values(file.jobs).flatMap((each) => each.steps) : file.runs.steps;
      for (const step of steps) {
        if (typeof step.run !== "string") continue;
        // An expression is put in by GitHub before the shell reads the script.
        const script = step.run.replace(/\$\{\{[^}]*\}\}/g, "expression");
        const read = spawnSync("bash", ["-n"], { input: script, encoding: "utf8" });
        expect([read.status, read.stderr], `${path}: ${step.name ?? step.run.split("\n")[0]}`).toEqual([0, ""]);
        scripts += 1;
      }
    }
    expect(scripts).toBeGreaterThan(30);
  });

  it("is the only workflow that names the environment or either key", () => {
    const others = readdirSync(resolve(".github/workflows"))
      .map((name) => `.github/workflows/${name}`)
      .filter((path) => path !== SCHEDULED_WORKFLOW);
    expect(others.length).toBeGreaterThan(0);
    for (const path of others) {
      expect(read(path), path).not.toMatch(/environment:\s*["']?memory-benchmark\b/);
      expect(read(path), path).not.toMatch(/name:\s*["']?memory-benchmark["']?\s*$/m);
      for (const name of KEY_NAMES) expect(read(path), path).not.toContain(name);
    }
    expect(read(SCHEDULED_WORKFLOW).match(/environment:/g)).toHaveLength(1);
  });
});
