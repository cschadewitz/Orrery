/** `orrery eval list|validate|plan` (#2473): what each prints and exits with, and that none launches an agent or itself writes. */
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { parseWorkflow } from "@orrery/core";
import { FileWorkflowVersionStore } from "@orrery/store";
import { evalCommand } from "../src/commands/eval.js";

let dir: string;

const workflow = (version: string, gate = "") => `id: review
name: Review
version: "${version}"
start: begin
nodes:
  begin: { type: start }
  look:
    type: agent
    agent: { role: reviewer }
    prompt: Review it.
    produces: [{ kind: review, path: review.md }]
${gate}  done: { type: end, outcome: success }
edges:
  - { from: begin, to: look }
  - { from: look, to: ${gate ? "ok" : "done"} }
${gate ? "  - { from: ok, to: done }\n" : ""}`;

const SUITE = `id: finds-bugs
name: Finds planted bugs
target: { workflow: review }
cases: [{ id: one }, { id: two }]
variants: [{ id: baseline }, { id: other, overrides: { roles: { reviewer: second } } }]
repeats: 2
graders: [{ id: finished, type: outcome }]
limits: { concurrency: 2, trialTimeoutMs: 5400000, maxCostUsd: 10 }
`;

const put = (file: string, text: string) => writeFile(join(dir, file), text, "utf8");

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "evals");
  dir = await mkdtemp(join(tmpdir(), "orrery-eval-cli-"));
  await mkdir(join(dir, "evals"));
  // Starting either agent leaves a file behind.
  const agent = (id: string) => `  - id: ${id}
    hostId: local
    roles: [reviewer]
    command: ${JSON.stringify(process.execPath)}
    args: ["-e", "require('fs').writeFileSync(process.argv[1], '')", ${JSON.stringify(join(dir, "started"))}]
`;
  await put(
    "orrery.config.yaml",
    `version: 1\nworkflows: [workflow.yaml]\ntemplates: []\nhosts: [{ id: local, type: local }]\nagents:\n${agent("first")}${agent("second")}`,
  );
  await put("workflow.yaml", workflow("1"));
  await put("evals/finds-bugs.yaml", SUITE);
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

async function run(positionals: string[], flags: Record<string, boolean> = {}) {
  const out: string[] = [];
  const code = await evalCommand({ cwd: dir, flags, positionals, out: (l) => out.push(l), err: () => {} });
  return { code, text: out.join("\n") };
}
const json = async (...positionals: string[]) => {
  const { code, text } = await run(positionals, { json: true });
  return { code, value: JSON.parse(text) };
};

async function contents(): Promise<Record<string, string>> {
  const files: Record<string, string> = {};
  for (const entry of await readdir(dir, { recursive: true, withFileTypes: true })) {
    const path = join(entry.parentPath, entry.name);
    files[path] = entry.isFile() ? await readFile(path, "utf8") : "directory";
  }
  return files;
}

describe("orrery eval", () => {
  it("lists suites with their trials, and says which file is not one", async () => {
    await put("evals/broken.yaml", "id: broken\n");
    const { code, text } = await run(["list"]);
    expect(code).toBe(0);
    expect(text).toContain(
      "finds-bugs  workflow review  2 cases x 2 variants x 2 repeats = 8 trials  Finds planted bugs",
    );
    expect(text).toContain("FAIL evals/broken.yaml");
    expect(text).toMatch(/error {3}target: /);
    const { suites } = (await json("list")).value;
    expect(suites).toEqual([
      expect.objectContaining({ file: "evals/broken.yaml", errors: expect.any(Array) }),
      expect.objectContaining({ id: "finds-bugs", variants: ["baseline", "other"], trials: 8 }),
    ]);
  });

  it("says so when there are none", async () => {
    await rm(join(dir, "evals"), { recursive: true });
    for (const sub of ["list", "validate"])
      expect(await run([sub])).toEqual({ code: 0, text: "no eval suites in evals/" });
  });

  it("validates every suite, or the ones named by id or file", async () => {
    expect(await run(["validate"])).toEqual({ code: 0, text: "OK   finds-bugs (evals/finds-bugs.yaml)" });
    await put("evals/broken.yaml", "id: broken\n");
    expect((await run(["validate"])).code).toBe(1);
    expect((await run(["validate", "broken"])).code).toBe(1);
    expect((await run(["validate", "finds-bugs", "evals/finds-bugs.yaml"])).text.split("\n")).toHaveLength(1);
    await expect(run(["validate", "nope"])).rejects.toMatchObject({
      code: "EVAL_INVALID",
      details: { known: ["broken", "finds-bugs"] },
    });
  });

  it("checks a suite against this workspace's workflows, agents and packs", async () => {
    await put(
      "evals/finds-bugs.yaml",
      SUITE.replace("workflow: review", "workflow: missing").replace(
        "roles: { reviewer: second }",
        "roles: { reviewer: nobody }, templatePack: none",
      ),
    );
    const { code, value } = await json("validate");
    expect(code).toBe(1);
    expect(value.ok).toBe(false);
    expect(value.suites[0].errors.map((e: { path: string }) => e.path).sort()).toEqual([
      "target.workflow",
      "variants.1.overrides.roles.reviewer",
      "variants.1.overrides.templatePack",
    ]);
  });

  it("finds a version an earlier run kept, and refuses one nobody has", async () => {
    const wants = (version: string) =>
      put("evals/finds-bugs.yaml", SUITE.replace("workflow: review", `workflow: review, version: "${version}"`));
    await wants("0");
    expect((await run(["validate"])).code).toBe(1);
    await new FileWorkflowVersionStore(join(dir, ".orrery")).put(parseWorkflow(workflow("0"), "workflow.yaml"));
    expect((await run(["validate"])).code).toBe(0);
    await wants("1");
    expect((await run(["validate"])).code).toBe(0);
  });

  it("plans every trial in the order they start", async () => {
    const { code, text } = await run(["plan", "finds-bugs"]);
    expect(code).toBe(0);
    expect(text).toContain("variants   baseline (baseline), other");
    expect(text).toContain("limits     2 at once, 1h 30m a trial, no new trial once $10 is reported");
    expect(text).toContain("  1  one.baseline.1\n  2  one.other.1\n  3  two.other.1\n");
    expect(text).toMatch(/no trial was started$/);
    const { value } = await json("plan", "evals/finds-bugs.yaml");
    expect(value).toMatchObject({ ok: true, id: "finds-bugs", baseline: "baseline" });
    expect(value.trials).toHaveLength(8);
  });

  it("says when there are too few repeats to call a variant better", async () => {
    const plan = async (cases: number, variants: number, repeats: number, extra = "") => {
      const ids = (n: number) => Array.from({ length: n }, (_, i) => `{ id: x${i} }`).join(", ");
      await put(
        "evals/finds-bugs.yaml",
        `id: finds-bugs\ntarget: { workflow: review }\ncases: [${ids(cases)}]\nvariants: [${ids(variants)}]
repeats: ${repeats}\ngraders: [{ id: finished, type: outcome }]\n${extra}`,
      );
      return (await json("plan", "finds-bugs")).value.repeatsNeeded;
    };
    expect(await plan(1, 2, 3)).toBe(4);
    expect((await run(["plan", "finds-bugs"])).text).toContain("at least 4 repeats with 1 case\n");
    expect(await plan(1, 2, 4)).toBeUndefined();
    expect((await run(["plan", "finds-bugs"])).text).not.toContain("too few trials");
    expect(await plan(1, 3, 4)).toBe(5);
    expect(await plan(10, 2, 1)).toBeUndefined();
    // Nothing is compared: one variant, or a shared workspace.
    expect(await plan(1, 1, 1)).toBeUndefined();
    expect(await plan(1, 2, 1, "workspace: shared\n")).toBeUndefined();
  });

  it("names each judge's agent and what it is sent, and says what a shared workspace costs", async () => {
    const quiet = (await run(["plan", "finds-bugs"])).text;
    expect(quiet).not.toMatch(/judge|counts and rates/);
    const judge = (id: string, agent: string) =>
      `{ id: ${id}, type: judge, agent: ${agent}, rubric: Good?, artifacts: [review] }`;
    await put(
      "evals/finds-bugs.yaml",
      SUITE.replace("{ id: two }", `{ id: two, graders: [${judge("deep", "{ role: reviewer }")}] }`)
        .replace("type: outcome }]", `type: outcome }, ${judge("quality", "{ id: first }")}]`)
        .replace("concurrency: 2", "concurrency: 1")
        .replace("reviewer: second", "reviewer: first")
        .concat("workspace: shared\n"),
    );
    // The configuration's own role mapping decides, whatever a variant's overrides say.
    await put(
      "orrery.config.yaml",
      `${await readFile(join(dir, "orrery.config.yaml"), "utf8")}roles: { reviewer: second }\n`,
    );
    const { code, text } = await run(["plan", "finds-bugs"]);
    expect(code).toBe(0);
    expect(text).toContain("judge      quality: agent first is sent each trial's review\n");
    expect(text).toContain(
      "judge      deep (case two): agent second (role reviewer, as configured now) is sent each trial's review\n",
    );
    expect(text).toContain("also sent its rubric and the case: its description, inputs and expected result");
    expect(text).toContain("results will be counts and rates only");
    const alsoSent = ["rubric", "case.id", "case.description", "case.vars", "case.expected"];
    expect((await json("plan", "finds-bugs")).value.judges).toEqual([
      { graderId: "quality", agent: { id: "first" }, agentId: "first", artifacts: ["review"], alsoSent },
      {
        graderId: "deep",
        caseId: "two",
        agent: { role: "reviewer" },
        agentId: "second",
        artifacts: ["review"],
        alsoSent,
      },
    ]);
  });

  it("shows no plan for an invalid suite, and a warning beside a valid one's", async () => {
    await put("workflow.yaml", workflow("1", "  ok: { type: gate, question: Go? }\n"));
    const warned = await run(["plan", "finds-bugs"]);
    expect(warned.code).toBe(0);
    expect(warned.text).toContain('warning cases.0.answers: a trial that reaches "ok" stops there');
    await put("evals/finds-bugs.yaml", SUITE.replace("concurrency: 2", "maxTrials: 7"));
    const refused = await run(["plan", "finds-bugs"]);
    expect(refused.code).toBe(1);
    expect(refused.text).toMatch(/^FAIL finds-bugs/);
    expect(refused.text).not.toContain("one.baseline.1");
    expect(await json("plan", "finds-bugs")).toMatchObject({ code: 1, value: { ok: false } });
  });

  it("launches no agent and itself writes nothing", async () => {
    // A store from before the rename is moved by commands that open it; these leave it.
    await mkdir(join(dir, ".orca"));
    await put(".orca/marker", "");
    const before = await contents();
    await run(["list"]);
    await run(["validate"]);
    await run(["plan", "finds-bugs"]);
    expect(await contents()).toEqual(before);
  });

  it("runs the configuration's plugins for validate and plan, and never for list", async () => {
    await put(
      "plugin.mjs",
      `import { appendFileSync } from "node:fs";
export default { name: "adds-review", register(api) {
  appendFileSync(${JSON.stringify(join(dir, "registered"))}, "x");
  api.workflows.register(${JSON.stringify(parseWorkflow(workflow("1"), "workflow.yaml"))});
} };
`,
    );
    const config = await readFile(join(dir, "orrery.config.yaml"), "utf8");
    // Only the plugin offers the workflow, so a suite that validates shows it was registered.
    await put(
      "orrery.config.yaml",
      config.replace("workflows: [workflow.yaml]", "workflows: []\nplugins: [./plugin.mjs]"),
    );
    const registered = () => readFile(join(dir, "registered"), "utf8").catch(() => "");
    expect((await run(["list"])).code).toBe(0);
    expect(await registered()).toBe("");
    expect((await run(["validate"])).code).toBe(0);
    expect(await registered()).toBe("x");
    expect((await run(["plan", "finds-bugs"])).code).toBe(0);
    expect(await registered()).toBe("xx");
  });

  it("refuses what it does not know", async () => {
    await expect(run(["status", "finds-bugs"])).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(run(["plan"])).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    await expect(run(["list", "x"])).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("is absent with the flag off, and listed with it on", async () => {
    const table = async (incubating: string) => {
      vi.stubEnv("ORRERY_INCUBATING", incubating);
      vi.resetModules();
      return (await import("../src/commands/index.js")).commands;
    };
    expect(await table("evals")).toHaveProperty("eval");
    expect(await table("")).not.toHaveProperty("eval");
    await expect(run(["list"])).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  });

  it("says what a case leaves out of the prompt template it tests", async () => {
    const config = await readFile(join(dir, "orrery.config.yaml"), "utf8");
    await put("orrery.config.yaml", config.replace("templates: []", "templates: [prompt.md]"));
    await put("prompt.md", "---\nid: ask\nproduces: review\n---\nReview {{ vars.diff }}\n");
    const s = SUITE.replace("target: { workflow: review }", "target: { template: ask, agent: { role: reviewer } }");
    await put("evals/finds-bugs.yaml", s.replace("{ id: one }", "{ id: one, vars: { diff: x } }"));
    const { code, text } = await run(["validate"]);
    expect(code).toBe(1);
    expect(text).toContain('cases.1.vars.diff: is missing, and the prompt template "ask" reads it');
    expect(text).not.toContain("cases.0");
  });
});
