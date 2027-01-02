/**
 * Which configurations a job of the memory benchmark runs (#1392; tools/benchmarks/memory/plan.js):
 * a configuration runs only when every agent of it has a proxy and a price, and every other
 * one is NOT RUN by name, with the reason. And what a step is told of a plan's file: nothing
 * of the file, and a list only where the file is the plan this checkout makes, of this job.
 *
 * Nothing here needs `jq`, root or a network: the plans are made from the definitions of this
 * checkout and from price files that are made up.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

import { ARMS } from "../benchmarks/memory/arms.js";
import { loadDefinitions } from "../benchmarks/memory/definitions.js";
import { loadGate } from "../benchmarks/memory/gate.js";
import {
  main,
  plan,
  PLAN_BYTES,
  PLANNED_ARMS,
  planOf,
  render,
  SAID,
  BASELINES_TASKS,
  SMOKE_ARMS,
  SMOKE_TASKS,
  USAGE,
} from "../benchmarks/memory/plan.js";

const program = fileURLToPath(new URL("../benchmarks/memory/plan.js", import.meta.url));
const scratch = mkdtempSync(join(tmpdir(), "orrery-memory-plan-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));
let files = 0;
/** A name in the scratch directory that no file has yet. */
const fresh = () => join(scratch, `file-${++files}.json`);
/** A file in the scratch directory that holds `content`, as JSON or as the text it is. */
const fileOf = (content) => {
  const file = fresh();
  writeFileSync(file, typeof content === "string" ? content : JSON.stringify(content));
  return file;
};

const definitions = loadDefinitions();
const gate = loadGate();
const model = (agent) => definitions.agents.get(agent).model;
/** A price file with a price for the model of each of `agents`. */
const pricesFor = (...agents) => {
  const prices = { anthropic: {}, openai: {} };
  for (const agent of agents) prices[definitions.agents.get(agent).provider][model(agent)] = {};
  return prices;
};
const planned = (providers, prices = pricesFor("claude-code", "codex")) =>
  plan({ definitions, prices, gate, providers });
const whyNot = (made) => Object.fromEntries(made.notRun.map(({ configuration, why }) => [configuration, why]));

/** A checkout in which the model of each of `agents` has a price. */
const checkoutWith =
  (...agents) =>
  () => ({ definitions, prices: pricesFor(...agents), gate });
const priced = checkoutWith("claude-code", "codex");
/** The program, of a checkout in which both agents' models have a price. */
const asked = (argv, checkout = priced) => main(argv, { checkout });

const JOB = {
  repository: "an-owner/a-repository",
  workflow: "an-owner/a-repository/.github/workflows/memory-benchmark.yml@refs/heads/main",
  runId: "1001",
  runAttempt: "1",
  sha: "0123456789abcdef0123456789abcdef01234567",
  ref: "refs/heads/main",
  event: "schedule",
};
const OPENAI = "no proxy was started for openai, which its agent codex is answered by";
const SUITE = "12 tasks, arms no-memory, agent-memory, orrery-memory, both, seeds 1, 2, 3";

describe("memory benchmark: the plan of a job", () => {
  it("runs every configuration the gate names when each provider has a proxy and each model a price", () => {
    const made = planned(["anthropic", "openai"]);
    expect(Object.keys(made)).toEqual(["started", "run", "notRun", "providers", "tasks", "arms", "seeds"]);
    expect(made.run).toEqual(["claude-code", "codex", "mixed-handoff"]);
    expect(made.notRun).toEqual([]);
    expect(made.started).toEqual(["anthropic", "openai"]);
    expect(made.providers).toEqual(["anthropic", "openai"]);
    // The suite: every task of a kind the gate names, and no task that is only a probe of the path.
    expect(made.tasks).toHaveLength(12);
    expect(made.tasks).toContain("preference-changelog");
    for (const task of ["smoke", "probe-instruction-file", "probe-own-memory"]) expect(made.tasks).not.toContain(task);
    expect(made.tasks).toEqual([...made.tasks].sort());
    expect(made.arms).toEqual(["no-memory", "agent-memory", "orrery-memory", "both"]);
    // Every arm that is planned is one the harness has.
    expect(made.arms).toBe(PLANNED_ARMS);
    for (const arm of PLANNED_ARMS) expect(ARMS.has(arm)).toBe(true);
    expect(made.seeds).toEqual([1, 2, 3]);
    expect(render(made)).toBe(`Runs: claude-code, codex, mixed-handoff (${SUITE}).`);
    // The order they were named in is not the plan's: a plan lists providers in one order.
    expect(planned(["openai", "anthropic"])).toEqual(made);
    // And tasks by name, whatever order the definitions were read in.
    const backwards = { ...definitions, tasks: new Map([...definitions.tasks].reverse()) };
    expect([...backwards.tasks.keys()]).not.toEqual([...definitions.tasks.keys()]);
    expect(
      plan({ definitions: backwards, prices: pricesFor("claude-code", "codex"), gate, providers: ["openai"] }).tasks,
    ).toEqual(made.tasks);
  });

  it("does not run a configuration an agent of which has no proxy, and says which provider has none", () => {
    const made = planned(["anthropic"]);
    expect(made.run).toEqual(["claude-code"]);
    expect(made.started).toEqual(["anthropic"]);
    // The proxies the run is given are the ones its configurations' agents are answered by.
    expect(made.providers).toEqual(["anthropic"]);
    expect(planned([]).providers).toEqual([]);
    const unused = planned(["anthropic", "openai"], pricesFor("claude-code"));
    expect([unused.started, unused.providers]).toEqual([["anthropic", "openai"], ["anthropic"]]);
    expect(whyNot(made)).toEqual({ codex: OPENAI, "mixed-handoff": OPENAI });
    expect(render(made).split("\n")).toEqual([
      `Runs: claude-code (${SUITE}).`,
      `NOT RUN: codex: ${OPENAI}.`,
      `NOT RUN: mixed-handoff: ${OPENAI}.`,
    ]);
    expect(planned(["openai"]).run).toEqual(["codex"]);
    // With no key at all the whole job runs nothing, and says so of each configuration.
    const none = planned([]);
    expect([none.started, none.run]).toEqual([[], []]);
    expect(Object.keys(whyNot(none))).toEqual(["claude-code", "codex", "mixed-handoff"]);
    expect(whyNot(none)["mixed-handoff"]).toBe(
      `no proxy was started for anthropic, which its agent claude-code is answered by; ${OPENAI}`,
    );
    expect(render(none).split("\n")[0]).toBe("NOT RUN: no configuration of the benchmark can be run in this job.");
  });

  it("does not run a configuration an agent of which asks for a model that has no price", () => {
    const made = planned(["anthropic", "openai"], pricesFor("claude-code"));
    expect(made.run).toEqual(["claude-code"]);
    const unpriced = `the price file has no openai model ${model("codex")}, which its agent codex asks for`;
    expect(whyNot(made)).toEqual({ codex: unpriced, "mixed-handoff": unpriced });
    // Where there is neither a price nor a proxy, the price is the reason: no proxy is started
    // for a provider nothing could be run with.
    expect(whyNot(planned(["anthropic"], pricesFor("claude-code")))).toEqual({
      codex: unpriced,
      "mixed-handoff": unpriced,
    });
    expect(whyNot(planned([], pricesFor("claude-code")))["mixed-handoff"]).toBe(
      `no proxy was started for anthropic, which its agent claude-code is answered by; ${unpriced}`,
    );
    // A price for another model of the provider is not a price for the one the agent asks for,
    // and neither is a price file that holds no prices of the provider, or none at all.
    for (const prices of [
      { anthropic: { "another-model": {} } },
      {},
      { anthropic: null },
      { anthropic: [model("claude-code")] },
      { anthropic: model("claude-code") },
      null,
      [],
      "prices",
    ])
      expect(planned(["anthropic"], prices).run).toEqual([]);
    // A price is one the price file holds itself, under the model's name.
    const named = (name) => ({
      ...definitions,
      agents: new Map([
        ...definitions.agents,
        ["claude-code", { ...definitions.agents.get("claude-code"), model: name }],
      ]),
    });
    for (const name of ["toString", "constructor", "__proto__"]) {
      const asks = { definitions: named(name), gate, providers: ["anthropic"] };
      expect(plan({ ...asks, prices: { anthropic: {} } }).run).toEqual([]);
      expect(plan({ ...asks, prices: JSON.parse(`{"anthropic": {"${name}": {}}}`) }).run).toEqual(["claude-code"]);
    }
  });

  it("does not run what the gate names and nothing defines, or what no provider answers", () => {
    const named = { ...gate, configurations: { mustPass: ["claude-code", "gone"], noRegression: ["stand-in"] } };
    const made = plan({ definitions, prices: pricesFor("claude-code"), gate: named, providers: ["anthropic"] });
    expect(made.run).toEqual(["claude-code"]);
    expect(whyNot(made)).toEqual({
      gone: "the gate names it and no configuration of that name is defined",
      "stand-in": "its agent stand-in is answered by no provider (stand-in)",
    });
    // An agent that has two roles of a configuration is one agent, and is said once.
    const twice = {
      ...definitions,
      configurations: new Map([["twice", { roles: { "bench-worker": "codex", "bench-reviewer": "codex" } }]]),
    };
    const both = { ...gate, configurations: { mustPass: ["twice"], noRegression: [] } };
    const args = { definitions: twice, prices: pricesFor("codex"), gate: both };
    expect(plan({ ...args, providers: [] }).notRun).toEqual([{ configuration: "twice", why: OPENAI }]);
    expect(plan({ ...args, providers: ["openai"] })).toMatchObject({ run: ["twice"], providers: ["openai"] });
    // A proxy is started for a provider, once: anything else it is told was started is no plan.
    for (const providers of [
      ["anthropic", "elsewhere"],
      ["anthropic", "anthropic"],
      ["toString"],
      [1],
      [null],
      "anthropic",
      undefined,
      null,
    ])
      expect(() => planned(providers)).toThrow("a proxy can be started for a provider, once, and for nothing else");
  });
});

describe("memory benchmark: the plan of a baseline comparison", () => {
  const made = plan({
    definitions,
    prices: pricesFor("claude-code", "codex"),
    gate,
    providers: ["anthropic", "openai"],
    baselines: true,
  });

  it("runs the two baselines on the whole suite, one seed, and says which kind it is", () => {
    expect(Object.keys(made)).toEqual(["started", "baselines", "run", "notRun", "providers", "tasks", "arms", "seeds"]);
    expect([made.baselines, made.run, made.providers]).toEqual([true, ["claude-code"], ["anthropic"]]);
    const ONLY = "a baseline comparison runs claude-code only";
    expect(whyNot(made)).toEqual({ codex: ONLY, "mixed-handoff": ONLY });
    // Every task the schedule runs, so a task that joins the suite has to join the comparison.
    expect(made.tasks).toEqual(BASELINES_TASKS);
    expect([...made.tasks].sort()).toEqual(planned(["anthropic"]).tasks);
    expect(made.arms).toEqual(["no-memory", "agent-memory"]);
    expect(made.seeds).toEqual([1]);
    expect(render(made)).toMatch(
      /^Baseline comparison, which never counts toward the gate\. Runs: claude-code \(12 tasks, arms no-memory, agent-memory, seeds 1\)\./,
    );
  });

  it("is a choice of its own, and leaves the smoke and the schedule's plan as they are", () => {
    const out = fresh();
    expect(asked(["--providers", "anthropic", "--baselines", "--job", fileOf(JOB), "--out", out]).status).toBe(0);
    const written = JSON.parse(readFileSync(out, "utf8"));
    const say = (of, what) => asked(["--of", of, "--job", fileOf(JOB), "--say", what]);
    expect(say(out, "arms").out).toBe("no-memory,agent-memory\n");
    expect(say(out, "tasks").out).toBe(`${BASELINES_TASKS.join(",")}\n`);
    // With neither word the plan is the schedule's: four arms, three seeds.
    const full = planned(["anthropic"]);
    expect([full.smoke, full.baselines, full.arms.length, full.seeds]).toEqual([undefined, undefined, 4, [1, 2, 3]]);
    // One kind or the other, asked for or written down.
    expect(asked(["--providers", "anthropic", "--smoke", "--baselines", "--out", fresh()]).status).toBe(2);
    expect(() => plan({ definitions, prices: pricesFor(), gate, providers: [], smoke: true, baselines: true })).toThrow(
      "not both",
    );
    expect(say(fileOf({ ...written, smoke: true }), "run").err).toBe("the plan says it is two kinds of run at once\n");
    expect(say(fileOf({ ...written, baselines: "true" }), "run").err).toBe(
      "the plan does not say whether it is a baseline comparison in the way this program writes it\n",
    );
  });
});

describe("memory benchmark: the plan of a smoke run", () => {
  it("runs Orrery's two arms on one task that tells memory and one leak probe, one seed, and says it is a smoke", () => {
    const made = plan({
      definitions,
      prices: pricesFor("claude-code", "codex"),
      gate,
      providers: ["anthropic"],
      smoke: true,
    });
    expect(Object.keys(made)).toEqual(["started", "smoke", "run", "notRun", "providers", "tasks", "arms", "seeds"]);
    expect(made.smoke).toBe(true);
    // Claude's configuration only: every other is NOT RUN for that, whatever proxies were started.
    const full = planned(["anthropic"]);
    expect({ run: made.run, providers: made.providers }).toEqual({ run: full.run, providers: full.providers });
    const SMOKE_ONLY = "a smoke run runs claude-code only";
    expect(whyNot(made)).toEqual({ codex: SMOKE_ONLY, "mixed-handoff": SMOKE_ONLY });
    const both = plan({
      definitions,
      prices: pricesFor("claude-code", "codex"),
      gate,
      providers: ["anthropic", "openai"],
      smoke: true,
    });
    expect([both.run, both.providers, whyNot(both)]).toEqual([
      ["claude-code"],
      ["anthropic"],
      { codex: SMOKE_ONLY, "mixed-handoff": SMOKE_ONLY },
    ]);
    // And no proxy for Claude, no smoke.
    expect(plan({ definitions, prices: pricesFor("claude-code"), gate, providers: [], smoke: true }).run).toEqual([]);
    expect(made.tasks).toEqual(["leak-other-person", "preference-changelog"]);
    for (const task of SMOKE_TASKS) expect(full.tasks).toContain(task);
    expect(made.arms).toEqual(["orrery-memory", "both"]);
    for (const arm of SMOKE_ARMS) expect(ARMS.has(arm)).toBe(true);
    expect(made.seeds).toEqual([1]);
    // A smoke task that is not in the suite is not run.
    const fewer = {
      ...definitions,
      tasks: new Map([...definitions.tasks].filter(([id]) => id !== "leak-other-person")),
    };
    expect(
      plan({ definitions: fewer, prices: pricesFor("claude-code"), gate, providers: ["anthropic"], smoke: true }).tasks,
    ).toEqual(["preference-changelog"]);
    expect(render(made)).toBe(
      "Smoke run, which never counts toward the gate. Runs: claude-code (2 tasks, arms orrery-memory, both, seeds 1).\n" +
        "NOT RUN: codex: a smoke run runs claude-code only.\nNOT RUN: mixed-handoff: a smoke run runs claude-code only.",
    );
  });

  it("writes a smoke plan when asked, and says its lists only of a file that is that plan", () => {
    const out = fresh();
    expect(asked(["--providers", "anthropic", "--smoke", "--job", fileOf(JOB), "--out", out]).status).toBe(0);
    const written = JSON.parse(readFileSync(out, "utf8"));
    const made = plan({
      definitions,
      prices: pricesFor("claude-code", "codex"),
      gate,
      providers: ["anthropic"],
      smoke: true,
    });
    expect(written).toEqual({ job: JOB, ...made });
    const say = (of, what) => asked(["--of", of, "--job", fileOf(JOB), "--say", what]);
    expect(say(out, "arms").out).toBe("orrery-memory,both\n");
    expect(say(out, "tasks").out).toBe("leak-other-person,preference-changelog\n");
    expect(say(out, "seeds").out).toBe("1\n");
    // The smoke's lists with a scheduled plan's word, or the other way round, are no plan.
    const NOT_THE_PLAN =
      "the plan is not the one this checkout makes of the providers it says a proxy was started for\n";
    const { smoke: _smoke, ...unsaid } = written;
    expect(say(fileOf(unsaid), "run")).toEqual({ status: 1, out: "", err: NOT_THE_PLAN });
    const full = { job: JOB, ...planned(["anthropic"]) };
    const [started, ...rest] = Object.entries(full).filter(([field]) => field !== "job");
    const claimed = { job: JOB, ...Object.fromEntries([started, ["smoke", true], ...rest]) };
    expect(say(fileOf(claimed), "run")).toEqual({ status: 1, out: "", err: NOT_THE_PLAN });
    // A smoke is said in one way only.
    for (const smoke of [false, "true", 1, null])
      expect(say(fileOf({ ...written, smoke }), "run")).toEqual({
        status: 1,
        out: "",
        err: "the plan does not say whether it is a smoke run in the way this program writes it\n",
      });
    // Only with --providers and --out.
    expect(asked(["--every-provider", "--smoke"]).status).toBe(2);
    expect(asked(["--of", out, "--smoke", "--say", "run"]).status).toBe(2);
  });
});

describe("memory benchmark: the plan's program", () => {
  it("says which providers a key could be used for at all, and reads no key for it", () => {
    expect(asked(["--every-provider"])).toEqual({ status: 0, out: "anthropic,openai\n", err: "" });
    expect(asked(["--every-provider"], checkoutWith("codex")).out).toBe("openai\n");
    expect(asked(["--every-provider"], checkoutWith())).toEqual({ status: 0, out: "\n", err: "" });

    // Of this checkout, from the command line. The price file has the model each of
    // the gate's agents asks for. A key in the environment changes nothing: it is not read.
    const run = (args, env = {}) =>
      spawnSync(process.execPath, [program, ...args], { encoding: "utf8", env: { PATH: process.env.PATH, ...env } });
    const every = run(["--every-provider"]);
    expect([every.status, every.stdout, every.stderr]).toEqual([0, "anthropic,openai\n", ""]);
    const keyed = run(["--every-provider"], {
      ORRERY_MEMORY_BENCH_ANTHROPIC_API_KEY: "a-key-in-a-test",
      ORRERY_MEMORY_BENCH_OPENAI_API_KEY: "another",
    });
    expect([keyed.status, keyed.stdout, keyed.stderr]).toEqual([0, "anthropic,openai\n", ""]);
    const out = fresh();
    const written = run(["--providers", "", "--out", out], {
      ORRERY_MEMORY_BENCH_ANTHROPIC_API_KEY: "a-key-in-a-test",
    });
    expect([written.status, written.stderr]).toEqual([0, ""]);
    expect(written.stdout.split("\n")[0]).toBe("NOT RUN: no configuration of the benchmark can be run in this job.");
    expect(JSON.parse(readFileSync(out, "utf8"))).toMatchObject({ started: [], run: [], providers: [] });
    // What is not its usage ends with 2 there too, and what it cannot do with 1.
    const unusable = run(["--providers", "anthropic"]);
    expect([unusable.status, unusable.stdout, unusable.stderr]).toEqual([2, "", USAGE]);
    const over = run(["--providers", "anthropic", "--out", out]);
    expect([over.status, over.stdout, over.stderr]).toEqual([1, "", "the plan was not written (EEXIST)\n"]);
  });

  it("writes the plan of the providers it is told of, with the job where it is given one, and over no file", () => {
    const out = fresh();
    const written = asked(["--providers", "anthropic", "--out", out]);
    expect(written).toEqual({
      status: 0,
      out: `Runs: claude-code (${SUITE}).\nNOT RUN: codex: ${OPENAI}.\nNOT RUN: mixed-handoff: ${OPENAI}.\n`,
      err: "",
    });
    const text = readFileSync(out, "utf8");
    expect(JSON.parse(text)).toEqual(planned(["anthropic"]));
    expect(text).toBe(`${JSON.stringify(planned(["anthropic"]), null, 2)}\n`);
    // It does not write over a file, and the file is as it was.
    expect(asked(["--providers", "openai", "--out", out])).toEqual({
      status: 1,
      out: "",
      err: "the plan was not written (EEXIST)\n",
    });
    expect(readFileSync(out, "utf8")).toBe(text);
    expect(asked(["--providers", "openai", "--out", join(scratch, "no-directory", "plan.json")]).err).toBe(
      "the plan was not written (ENOENT)\n",
    );
    // Of what stopped it, a code of a fixed list is said, and of any other that it is another.
    expect(asked(["--providers", "openai", "--out", join(scratch, "a-name\0with-a-zero")])).toEqual({
      status: 1,
      out: "",
      err: "the plan was not written (OTHER)\n",
    });

    // With the job's file the plan names the job, first, and is the same plan otherwise.
    const ofJob = fresh();
    expect(asked(["--providers", "openai,anthropic", "--job", fileOf(JOB), "--out", ofJob]).status).toBe(0);
    const named = JSON.parse(readFileSync(ofJob, "utf8"));
    expect(Object.keys(named)[0]).toBe("job");
    expect(named).toEqual({ job: JOB, ...planned(["anthropic", "openai"]) });
    // A job's file that names no job is no job's file: nothing is written.
    for (const job of [fileOf({ ...JOB, sha: "main" }), fileOf("not JSON"), join(scratch, "no-such-file")]) {
      const refused = fresh();
      expect(asked(["--providers", "anthropic", "--job", job, "--out", refused])).toEqual({
        status: 1,
        out: "",
        err: "the job's file does not name a job\n",
      });
      expect(() => readFileSync(refused)).toThrow();
    }
  });

  it("is called as its usage says or not at all, and makes no file otherwise", () => {
    const out = fresh();
    const planFile = fileOf(planned(["anthropic"]));
    for (const argv of [
      [],
      ["--every-provider", "--out", out],
      ["--every-provider", "--job", fileOf(JOB)],
      ["--every-provider", "--say", "providers"],
      ["--every-provider", "--providers", "anthropic", "--out", out],
      ["--every-provider", "--of", planFile, "--say", "run"],
      ["--providers", "anthropic"],
      ["--providers", "anthropic", "--out", out, "--say", "run"],
      ["--providers", "anthropic", "--out", out, "--of", planFile],
      ["--providers", "anthropic", "--out", out, "--more"],
      ["--providers", "anthropic", "--out", out, "extra"],
      ["--providers", "--out", out],
      ["--out", out],
      // A list of providers' names, each once.
      ["--providers", "Anthropic", "--out", out],
      ["--providers", "anthropic openai", "--out", out],
      ["--providers", "anthropic,", "--out", out],
      ["--providers", "anthropic,anthropic", "--out", out],
      ["--providers", "anthropic,elsewhere", "--out", out],
      ["--providers", "toString", "--out", out],
      ["--of", planFile],
      ["--say", "run"],
      ["--of", planFile, "--say", "notRun"],
      ["--of", planFile, "--say", "started"],
      ["--of", planFile, "--say", "job"],
      ["--of", planFile, "--say", "toString"],
      ["--of", planFile, "--say", ""],
      ["--of", planFile, "--say", "run", "--out", out],
      ["--of", planFile, "--say", "run", "--providers", "anthropic"],
    ])
      expect([argv, asked(argv)]).toEqual([argv, { status: 2, out: "", err: USAGE }]);
    expect(() => readFileSync(out)).toThrow();
    expect(USAGE).toContain("--say <run|providers|tasks|arms|seeds>");
  });

  it("says a list of a plan's file only where the file is the plan this checkout makes", () => {
    const made = planned(["anthropic"]);
    const file = fileOf(made);
    const say = (of, what = "run", more = []) => asked(["--of", of, ...more, "--say", what]);
    expect(SAID).toEqual(["run", "providers", "tasks", "arms", "seeds"]);
    for (const what of SAID) expect(say(file, what)).toEqual({ status: 0, out: `${made[what].join(",")}\n`, err: "" });
    expect(say(file, "arms").out).toBe("no-memory,agent-memory,orrery-memory,both\n");
    expect(say(file, "seeds").out).toBe("1,2,3\n");
    // A plan that runs nothing is a plan, and its list is an empty line.
    expect(say(fileOf(planned([])))).toEqual({ status: 0, out: "\n", err: "" });
    // As the program wrote it.
    const written = fresh();
    expect(asked(["--providers", "anthropic,openai", "--out", written]).status).toBe(0);
    expect(say(written).out).toBe("claude-code,codex,mixed-handoff\n");

    // Anything else is no plan, and no list of it is said.
    const NOT_THE_PLAN =
      "the plan is not the one this checkout makes of the providers it says a proxy was started for\n";
    const reordered = Object.fromEntries(Object.entries(made).reverse());
    expect(reordered).toEqual(made);
    for (const [content, why] of [
      // What it runs is the checkout's to say, not the file's.
      [{ ...made, run: ["claude-code", "codex"] }, NOT_THE_PLAN],
      [{ ...made, run: ["codex"] }, NOT_THE_PLAN],
      [{ ...made, run: ["claude-code; echo said"] }, NOT_THE_PLAN],
      [{ ...made, run: "claude-code" }, NOT_THE_PLAN],
      [{ ...made, notRun: [] }, NOT_THE_PLAN],
      [{ ...made, providers: ["anthropic", "openai"] }, NOT_THE_PLAN],
      [{ ...made, tasks: ["smoke"] }, NOT_THE_PLAN],
      [{ ...made, tasks: made.tasks.slice(1) }, NOT_THE_PLAN],
      [{ ...made, arms: ["agent-memory"] }, NOT_THE_PLAN],
      [{ ...made, seeds: [1] }, NOT_THE_PLAN],
      [{ ...made, seeds: ["1", "2", "3"] }, NOT_THE_PLAN],
      // A plan of other providers than it says were started.
      [{ ...made, started: ["anthropic", "openai"] }, NOT_THE_PLAN],
      [{ ...planned(["anthropic", "openai"]), started: ["anthropic"] }, NOT_THE_PLAN],
      // The whole of it: every field, in its order, and no other.
      [{ ...made, more: true }, NOT_THE_PLAN],
      [Object.fromEntries(Object.entries(made).filter(([field]) => field !== "seeds")), NOT_THE_PLAN],
      [reordered, NOT_THE_PLAN],
      [`{"__proto__": {}, ${JSON.stringify(made).slice(1)}`, NOT_THE_PLAN],
      // Which providers a proxy was started for, each a provider's name and once.
      ...[
        undefined,
        null,
        "anthropic",
        ["elsewhere"],
        ["anthropic", "anthropic"],
        ["toString"],
        [["anthropic"]],
        { 0: "anthropic", length: 1 },
      ].map((started) => [{ ...made, started }, "the plan does not say which providers a proxy was started for\n"]),
      // A file that holds no plan at all.
      ...[null, [], [made], "a plan", 7, true].map((content) => [
        JSON.stringify(content),
        "the file does not hold a plan\n",
      ]),
      ["", "the file could not be read as a plan (it is not JSON)\n"],
      [JSON.stringify(made).slice(0, -1), "the file could not be read as a plan (it is not JSON)\n"],
      [`${JSON.stringify(made)}${" ".repeat(PLAN_BYTES)}`, "the file could not be read as a plan (FAILED)\n"],
    ]) {
      const refused = say(fileOf(content));
      expect([content, refused]).toEqual([content, { status: 1, out: "", err: why }]);
    }
    // A file as large as is read is read.
    const padded = JSON.stringify(made);
    expect(say(fileOf(`${padded}${" ".repeat(PLAN_BYTES - padded.length)}`)).status).toBe(0);
    // A name that is no file of its own is not read: a link to a plan, a directory, nothing.
    const link = fresh();
    symlinkSync(file, link);
    expect(say(link)).toEqual({ status: 1, out: "", err: "the file could not be read as a plan (ELOOP)\n" });
    expect(say(scratch).err).toBe("the file could not be read as a plan (EINVAL)\n");
    expect(say(join(scratch, "no-such-file")).err).toBe("the file could not be read as a plan (ENOENT)\n");
    expect(say(join(scratch, "a-name\0with-a-zero")).err).toBe("the file could not be read as a plan (OTHER)\n");
  });

  it("says a list of a plan only where the plan is of the job it is asked for", () => {
    const made = planned(["anthropic"]);
    const job = fileOf(JOB);
    const say = (content, more = ["--job", job]) => asked(["--of", fileOf(content), ...more, "--say", "run"]);
    const NOT_OF_JOB = "the plan is not of this job\n";
    expect(say({ job: JOB, ...made })).toEqual({ status: 0, out: "claude-code\n", err: "" });
    // Where the job is in the file is not asked: the plan beside it is.
    expect(say({ ...made, job: JOB }).status).toBe(0);
    // Another job's plan, a plan of no job, and what is no job.
    for (const named of [
      ...Object.keys(JOB).map((field) => ({ ...JOB, [field]: field === "sha" ? JOB.sha.replace("0", "f") : "9" })),
      { ...JOB, runAttempt: "2" },
      { ...JOB, more: "a-field" },
      Object.fromEntries(Object.entries(JOB).filter(([field]) => field !== "event")),
      null,
      "a job",
      [JOB],
      {},
    ])
      expect([named, say({ job: named, ...made })]).toEqual([named, { status: 1, out: "", err: NOT_OF_JOB }]);
    expect(say(made)).toEqual({ status: 1, out: "", err: NOT_OF_JOB });
    // Asked for no job, a plan that names one is not the plan asked for, and one that names none is.
    expect(say({ job: JOB, ...made }, [])).toEqual({ status: 1, out: "", err: NOT_OF_JOB });
    expect(say({ ...made, job: undefined }, []).status).toBe(0);
    expect(say({ ...made, job: null }, [])).toEqual({ status: 1, out: "", err: NOT_OF_JOB });
    // Each thing wrong is said, and nothing of the file with it.
    expect(say({ job: { ...JOB, runId: "7" }, ...made, run: ["a-name-in-the-file"] })).toEqual({
      status: 1,
      out: "",
      err: `${NOT_OF_JOB}the plan is not the one this checkout makes of the providers it says a proxy was started for\n`,
    });
    expect(say({ job: { ...JOB, runId: "7" }, ...made, started: ["a-name-in-the-file"] }).err).toBe(
      `${NOT_OF_JOB}the plan does not say which providers a proxy was started for\n`,
    );
    // The job's file has to name a job before anything is said of a plan.
    expect(say({ job: JOB, ...made }, ["--job", fileOf({ ...JOB, event: "Schedule!" })])).toEqual({
      status: 1,
      out: "",
      err: "the job's file does not name a job\n",
    });
    // The function behind it, of a plan and a job that are objects already.
    expect(planOf({ job: JOB, ...made }, { job: JOB, checkout: priced() })).toEqual({ problems: [], made });
    expect(planOf({ job: JOB, ...made, seeds: [] }, { job: JOB, checkout: priced() }).made).toBeUndefined();
    expect(planOf({ ...made }, { job: JOB, checkout: priced() }).made).toBeUndefined();
  });

  it("prints nothing of an error where this checkout could not be read", () => {
    const failing = () => {
      throw Object.assign(new Error("/a/path/in/an/error: what a file held"), { code: "ENOENT" });
    };
    const said = {
      status: 1,
      out: "",
      err: "the definitions, the price file or the gate file of this checkout could not be read\n",
    };
    const out = fresh();
    expect(asked(["--every-provider"], failing)).toEqual(said);
    expect(asked(["--providers", "anthropic", "--out", out], failing)).toEqual(said);
    expect(asked(["--of", fileOf(planned(["anthropic"])), "--say", "run"], failing)).toEqual(said);
    expect(() => readFileSync(out)).toThrow();
    // And nothing of one it did not expect: a checkout that is read and is none.
    for (const checkout of [() => ({}), () => null, () => ({ definitions, prices: {}, gate: {} })])
      expect(asked(["--every-provider"], checkout)).toEqual({
        status: 1,
        out: "",
        err: "plan.js ended on an error, which it does not print.\n",
      });
  });
});
