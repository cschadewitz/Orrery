/**
 * Which configurations a job of the memory benchmark runs (#1392; tools/benchmarks/memory/plan.js):
 * a configuration runs only when every agent of it has a proxy and a price, and every other
 * one is NOT RUN by name, with the reason.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

import { loadDefinitions } from "../benchmarks/memory/definitions.js";
import { loadGate } from "../benchmarks/memory/gate.js";
import { plan, render } from "../benchmarks/memory/plan.js";

const program = fileURLToPath(new URL("../benchmarks/memory/plan.js", import.meta.url));
const scratch = mkdtempSync(join(tmpdir(), "orca-memory-plan-"));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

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

describe("memory benchmark: the plan of a job", () => {
  it("runs every configuration the gate names when each provider has a proxy and each model a price", () => {
    const made = planned(["anthropic", "openai"]);
    expect(made.run).toEqual(["claude-code", "codex", "mixed-handoff"]);
    expect(made.notRun).toEqual([]);
    expect(made.providers).toEqual(["anthropic", "openai"]);
    // The suite: every task of a kind the gate names, and no task that is only a probe of the path.
    expect(made.tasks).toHaveLength(12);
    expect(made.tasks).toContain("preference-changelog");
    for (const task of ["smoke", "probe-instruction-file", "probe-own-memory"]) expect(made.tasks).not.toContain(task);
    expect(made.tasks).toEqual([...made.tasks].sort());
    expect(made.arms).toEqual(["no-memory", "agent-memory"]);
    expect(made.seeds).toEqual([1, 2, 3]);
    expect(render(made)).toBe(
      "Runs: claude-code, codex, mixed-handoff (12 tasks, arms no-memory, agent-memory, seeds 1, 2, 3).",
    );
  });

  it("does not run a configuration an agent of which has no proxy, and says which provider has none", () => {
    const made = planned(["anthropic"]);
    expect(made.run).toEqual(["claude-code"]);
    // The proxies the run is given are the ones its configurations' agents are answered by.
    expect(made.providers).toEqual(["anthropic"]);
    expect(planned([]).providers).toEqual([]);
    expect(planned(["anthropic", "openai"], pricesFor("claude-code")).providers).toEqual(["anthropic"]);
    const openai = "no proxy was started for openai, which its agent codex is answered by";
    expect(whyNot(made)).toEqual({ codex: openai, "mixed-handoff": openai });
    expect(render(made).split("\n")).toEqual([
      "Runs: claude-code (12 tasks, arms no-memory, agent-memory, seeds 1, 2, 3).",
      `NOT RUN: codex: ${openai}.`,
      `NOT RUN: mixed-handoff: ${openai}.`,
    ]);
    expect(planned(["openai"]).run).toEqual(["codex"]);
    // With no key at all the whole job runs nothing, and says so of each configuration.
    const none = planned([]);
    expect(none.run).toEqual([]);
    expect(Object.keys(whyNot(none))).toEqual(["claude-code", "codex", "mixed-handoff"]);
    expect(whyNot(none)["mixed-handoff"]).toBe(
      "no proxy was started for anthropic, which its agent claude-code is answered by; " + openai,
    );
    expect(render(none).split("\n")[0]).toBe("NOT RUN: no configuration of the benchmark can be run in this job.");
  });

  it("does not run a configuration an agent of which asks for a model that has no price", () => {
    const made = planned(["anthropic", "openai"], pricesFor("claude-code"));
    expect(made.run).toEqual(["claude-code"]);
    const unpriced = `the price file has no openai model ${model("codex")}, which its agent codex asks for`;
    expect(whyNot(made)).toEqual({ codex: unpriced, "mixed-handoff": unpriced });
    // A price for another model of the provider is not a price for the one the agent asks for.
    expect(planned(["anthropic"], { anthropic: { "another-model": {} } }).run).toEqual([]);
    expect(planned(["anthropic"], {}).run).toEqual([]);
  });

  it("does not run what the gate names and nothing defines, or what no provider answers", () => {
    const named = { ...gate, configurations: { mustPass: ["claude-code", "gone"], noRegression: ["stand-in"] } };
    const made = plan({ definitions, prices: pricesFor("claude-code"), gate: named, providers: ["anthropic"] });
    expect(made.run).toEqual(["claude-code"]);
    expect(whyNot(made)).toEqual({
      gone: "the gate names it and no configuration of that name is defined",
      "stand-in": "its agent stand-in is answered by no provider (stand-in)",
    });
    expect(() => planned(["anthropic", "elsewhere"])).toThrow('no proxy can be started for "elsewhere"');
  });

  it("plans this checkout from the command line, and reads no key for it", () => {
    const run = (args, env = {}) =>
      spawnSync(process.execPath, [program, ...args], { encoding: "utf8", env: { PATH: process.env.PATH, ...env } });
    // Today the price file has one Anthropic model and no OpenAI model.
    const both = run(["--providers", "anthropic,openai"]);
    expect(both.status).toBe(0);
    expect(JSON.parse(both.stdout)).toMatchObject({
      run: ["claude-code"],
      notRun: [{ configuration: "codex" }, { configuration: "mixed-handoff" }],
    });
    expect(JSON.parse(run(["--providers", ""]).stdout).run).toEqual([]);
    // With a proxy for every provider the plan is the same today, and its providers are the
    // ones a key could be used for at all: a job starts no proxy for another.
    const every = run(["--every-provider"]);
    expect(every.status).toBe(0);
    expect(JSON.parse(every.stdout)).toEqual(JSON.parse(both.stdout));
    expect(JSON.parse(every.stdout).providers).toEqual(["anthropic"]);
    // A key in the environment is not a proxy: the plan is of what it is told was started.
    const keyed = {
      ORCA_MEMORY_BENCH_ANTHROPIC_API_KEY: "a-key-in-a-test",
      ORCA_MEMORY_BENCH_OPENAI_API_KEY: "another",
    };
    expect(JSON.parse(run(["--providers", ""], keyed).stdout).run).toEqual([]);

    const out = join(scratch, "plan.json");
    const written = run(["--providers", "anthropic", "--out", out]);
    expect(written.status).toBe(0);
    expect(written.stdout.split("\n")[0]).toBe(
      "Runs: claude-code (12 tasks, arms no-memory, agent-memory, seeds 1, 2, 3).",
    );
    expect(JSON.parse(readFileSync(out, "utf8")).run).toEqual(["claude-code"]);
    // It does not write over a file, and is called with a list of names or not at all.
    const again = run(["--providers", "anthropic", "--out", out]);
    expect([again.status, again.stderr]).toEqual([1, "the plan was not written: EEXIST\n"]);
    for (const args of [
      [],
      ["--providers", "Anthropic"],
      ["--providers", "a b"],
      ["--providers", "anthropic", "--more"],
      ["--providers", "anthropic", "--every-provider"],
    ])
      expect(run(args).status).toBe(2);
    expect(run(["--providers", "elsewhere"]).stderr).toContain('no proxy can be started for "elsewhere"');
  });
});
