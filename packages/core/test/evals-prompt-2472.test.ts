// Testing one prompt template by itself (#2472): the workflow made for it, and what its cases leave out.
import { describe, expect, it } from "vitest";
import {
  EVAL_LIMITS,
  EvalCaseSchema,
  evalCaseFromRun,
  evalCaseVars,
  OrreryEventSchema,
  evalPromptWorkflow,
  parseEvalSuite,
  TemplateRegistry,
  unlistedWorkflowId,
  unlistedWorkflowKind,
  validateEvalSuite,
  validateWorkflow,
  type EvalSuite,
} from "@orrery/core";

const templates = (body: string, more: Record<string, string> = {}): TemplateRegistry => {
  const registry = new TemplateRegistry();
  registry.registerSource(`---\nid: review\nname: Review\nproduces: review\n---\n${body}`);
  for (const [id, text] of Object.entries(more)) registry.registerSource(`---\nid: ${id}\n---\n${text}`);
  return registry;
};
const suite = (vars: unknown = {}, more = ""): EvalSuite =>
  parseEvalSuite(`
id: s
target: { template: review, agent: { role: reviewer } }
cases: [{ id: a, vars: ${JSON.stringify(vars)} }]
graders: [{ id: made, type: text, artifact: review, contains: x }]
${more}`);
const check = (body: string, vars?: unknown, more?: string, others?: Record<string, string>) =>
  validateEvalSuite(suite(vars, more), { templates: templates(body, others), hasAgent: () => true });
const paths = (body: string, vars?: unknown) => check(body, vars).errors.map((e) => e.path);

describe("the workflow a prompt is tested through", () => {
  const target = { template: "review", agent: { role: "reviewer" } };

  it("is one agent step that uses the template and makes what the template says", () => {
    const made = evalPromptWorkflow(target, suite(), templates("Hi"));
    expect(validateWorkflow(made, { hasTemplate: () => true })).toMatchObject({ ok: true, errors: [] });
    expect(Object.values(made.nodes).filter((n) => n.type === "agent")).toMatchObject([
      { ...target, produces: [{ kind: "review", path: ".orrery/evals/review.md" }] },
    ]);
  });

  it("calls the result `result` when the template does not name a kind", () => {
    const made = evalPromptWorkflow({ ...target, template: "bare" }, suite(), templates("Hi", { bare: "Hi" }));
    expect(made.nodes["prompt"]).toMatchObject({ produces: [{ kind: "result" }] });
  });

  it("has an id of its own for each content, and the same one every time", () => {
    const id = (agent: string) =>
      evalPromptWorkflow({ template: "review", agent: { role: agent } }, suite(), templates("Hi")).id;
    expect(id("a")).toBe(id("a"));
    expect(id("a")).not.toBe(id("b"));
    expect(unlistedWorkflowKind(id("a"))).toBe("eval-prompt");
  });

  it("is told apart from a workflow whose id only looks like one", () => {
    expect(unlistedWorkflowKind(unlistedWorkflowId("eval-prompt", "x"))).toBe("eval-prompt");
    for (const id of ["orrery-eval-prompt", "orrery-eval-prompt-mine", "my-orrery-eval-prompt", "eval-prompt"])
      expect(unlistedWorkflowKind(id)).toBeUndefined();
  });
});

describe("the values a case has to give", () => {
  it.each([
    ["a value", "{{ vars.diff }}", {}, ["cases.0.vars.diff"]],
    ["a field of one", "{{ vars.pr.title }}", { pr: {} }, ["cases.0.vars.pr.title"]],
    ["a list to go over", "{{#each vars.files as f}}{{ f }}{{/each}}", {}, ["cases.0.vars.files"]],
    ["a field of a list's item", "{{#each vars.files as f}}{{ f.path }}{{/each}}", { files: [{}] }, ["cases.0.vars"]],
    ["an argument", "{{ join(vars.names, ', ') }}", {}, ["cases.0.vars.names"]],
    ["a value behind a branch that is taken", "{{#if vars.a}}{{ vars.b }}{{/if}}", { a: 1 }, ["cases.0.vars.b"]],
    ["a fallback that is missing too", "{{ default(vars.a, vars.b) }}", {}, ["cases.0.vars.b"]],
    ["a work item", "{{ workItem.title }}", {}, ["cases.0.vars.workItem.title"]],
    [
      "a branch only the run decides",
      "{{#if run.parent}}{{ vars.a }}{{else}}{{ vars.b }}{{/if}}",
      {},
      ["cases.0.vars.a", "cases.0.vars.b"],
    ],
    [
      "one the run decides with the case",
      "{{#if vars.on && step.attempt > 1}}{{ vars.a }}{{/if}}",
      { on: 1 },
      ["cases.0.vars.a"],
    ],
    ["one the run decides inside a value", "{{ workspace.branch == 'x' ? vars.a : 'b' }}", {}, ["cases.0.vars.a"]],
    [
      "one for when the run has nothing",
      "{{ run.parent || vars.a }}{{ default(memory, vars.b) }}",
      {},
      ["cases.0.vars.a", "cases.0.vars.b"],
    ],
    [
      "one inside a list the run has",
      "{{#each deliverables as d, i}}{{#if i}}{{ vars.a }}{{/if}}{{ d.path }}{{/each}}",
      {},
      ["cases.0.vars.a"],
    ],
    ["one the run chooses", "{{ vars.by[workspace.branch] }}", { by: { branch: "x" } }, ["cases.0.vars.by.?"]],
    ["the same value read twice", "{{ vars.diff }}{{ vars.diff }}", {}, ["cases.0.vars.diff"]],
  ])("reports %s", (_name, body, vars, expected) => {
    expect(paths(body, vars)).toEqual(expected);
  });

  it.each([
    ["one that is there", "{{ vars.diff }}", { diff: "x" }],
    ["one that is null on purpose", "{{ vars.diff }}", { diff: null }],
    ["one asked about in a condition", "{{#if vars.a}}{{ vars.a.b }}{{else}}none{{/if}}", {}],
    ["one with a fallback", "{{ vars.a || 'none' }}{{ default(vars.b, 'none') }}", {}],
    ["one that is compared", "{{ vars.a == 'x' ? 'yes' : 'no' }}", {}],
    ["what a run supplies", "{{ workspace.cwd }}{{ run.id }}{{ memory }}{{ now }}", {}],
    [
      "a branch the case rules out",
      "{{#if run.parent && vars.on}}{{ vars.a }}{{/if}}{{ (vars.on && now) ? vars.a : 'b' }}",
      { on: false },
    ],
    [
      "a case's own value called what a run's is",
      "{{#each vars.xs as run}}{{#if run.a}}{{ vars.a }}{{/if}}{{/each}}",
      { xs: [{ a: 0 }] },
    ],
    ["an empty list", "{{#each vars.files as f}}{{ f.path }}{{/each}}", { files: [] }],
  ])("accepts %s", (_name, body, vars) => {
    expect(paths(body, vars)).toEqual([]);
  });

  it("names the value and the template, and never a value", () => {
    const { errors } = check("{{ vars.diff }} {{ vars.note }}", { note: "private words" });
    expect(errors).toEqual([
      { path: "cases.0.vars.diff", message: 'is missing, and the prompt template "review" reads it' },
    ]);
  });

  it("says once what no case can give", () => {
    const { errors } = check("{{ choice }}{{ request.title }}");
    expect(errors.map((e) => [e.path, /"([^"]+)", which/.exec(e.message)?.[1]])).toEqual([
      ["target.template", "choice"],
      ["target.template", "request.title"],
    ]);
  });

  it("looks in partials and in every variant's pack", () => {
    const { errors } = check(
      "{{> part }}",
      {},
      "variants: [{ id: a }, { id: b, overrides: { templatePack: strict } }]",
      {
        part: "{{ vars.one }}",
        "strict/review": "{{ vars.two }}",
      },
    );
    expect(errors.map((e) => e.path)).toEqual(["cases.0.vars.one", "cases.0.vars.two"]);
    expect(errors[1]!.message).toContain('"strict/review"');
  });

  it("stops at the bounds a preview has, and quotes nothing", () => {
    const { errors } = check("{{ vars.big }}", { big: "private".repeat(40_000) });
    expect(errors.map((e) => e.path)).toEqual(["cases.0"]);
    expect(errors[0]!.message).toMatch(/output bound exceeded$/);
    const each = "{{#each vars.xs as a}}{{#each vars.xs as b}}.{{/each}}{{/each}}";
    expect(check(each, { xs: Array.from({ length: 1_000 }, () => 1) }).errors[0]!.message).toMatch(/operation bound/);
  });

  it("refuses a template that cannot be rendered", () => {
    expect(check("{{> nowhere }}").errors).toEqual([
      { path: "cases.0", message: expect.stringContaining("partial 'nowhere' not found") as string },
    ]);
  });

  it("holds a work item to what a run accepts, in every case once one gives it", () => {
    const item = { slug: "one", title: "One", description: "Do it" };
    expect(paths("{{ workItem.title }}", { workItem: item })).toEqual([]);
    expect(paths("{{ workItem.title }}", { workItem: { title: "One" } })).toEqual(["cases.0.vars.workItem"]);
    const two = suite({ workItem: item });
    two.cases.push({ ...two.cases[0]!, id: "b", vars: {} });
    expect(validateEvalSuite(two, { templates: templates("Hi") }).errors.map((e) => e.path)).toEqual([
      "cases.1.vars.workItem",
    ]);
  });
});

describe("a prompt's variants and graders", () => {
  it("warns of a variant that changes nothing", () => {
    const { errors, warnings } = check(
      "Hi",
      {},
      "variants: [{ id: a }, { id: b, overrides: { templatePack: other, roles: { builder: x } } }]",
      { plan: "p", "other/plan": "q" },
    );
    expect(errors).toEqual([]);
    expect(warnings.map((w) => w.path)).toEqual([
      "variants.1.overrides.templatePack",
      "variants.1.overrides.roles.builder",
    ]);
  });

  it("refuses a pack whose template makes something else, and takes one that does not say", () => {
    const packed = (produces: string) => {
      const registry = templates("Hi");
      registry.registerSource(`---\nid: strict/review\n${produces}\n---\nHello`);
      const s = suite({}, "variants: [{ id: a }, { id: b, overrides: { templatePack: strict } }]");
      return validateEvalSuite(s, { templates: registry }).errors;
    };
    expect(packed("produces: plan")).toEqual([
      {
        path: "variants.1.overrides.templatePack",
        message: 'its template "strict/review" produces "plan", but the trials of "review" make "review"',
      },
    ]);
    expect(packed("produces: review")).toEqual([]);
    expect(packed("name: Strict")).toEqual([]);
  });

  it("warns of a grader that reads an artifact the prompt does not make, and refuses an answer", () => {
    const s = suite();
    s.graders[0] = { ...s.graders[0]!, artifact: "plan" } as EvalSuite["graders"][number];
    s.answers = { ok: "go" };
    const { errors, warnings } = validateEvalSuite(s, { templates: templates("Hi") });
    expect(warnings.map((w) => w.path)).toEqual(["graders.0"]);
    expect(errors.map((e) => e.path)).toEqual(["answers.ok"]);
  });

  it("finds an unknown template and pack in the templates themselves", () => {
    const s = suite({}, "variants: [{ id: a, overrides: { templatePack: none } }]");
    s.target = { template: "nope", agent: { role: "reviewer" } };
    expect(validateEvalSuite(s, { templates: templates("Hi") }).errors.map((e) => e.path)).toEqual([
      "target.template",
      "variants.0.overrides.templatePack",
    ]);
  });
});

describe("the artifacts a case gives", () => {
  const given = (body: string, artifacts?: Record<string, string>) => {
    const s = suite();
    if (artifacts) s.cases[0]!.artifacts = artifacts;
    return validateEvalSuite(s, { templates: templates(body) }).errors.map((e) => e.path);
  };
  it.each([
    ["{{ artifacts.spec.content }}", undefined, ["cases.0.artifacts.spec"]],
    ["{{ inputs.testReport.content }}", { spec: "x" }, ["cases.0.artifacts.testReport"]],
    ["{{ artifactsByKind['test-report'].content }}", { spec: "x" }, ["cases.0.artifacts"]],
    ["{{ artifacts.spec.data.risk }}", { spec: "no front matter" }, ["cases.0.artifacts.spec"]],
    ["{{ artifacts.spec.path }}", { spec: "x" }, ["target.template"]],
    ["Hi", { spec: "---\nrisk: [\n---\nx" }, ["cases.0.artifacts.spec"]],
    ["{{ artifacts.spec.data.risk }}", { spec: "---\nrisk: low\n---\nx" }, []],
    ["{{ inputs.testReport.content }}{{ artifactsByKind['test-report'].content }}", { testReport: "x" }, []],
    ["{{#if artifacts.review}}{{ artifacts.review.content }}{{/if}}", undefined, []],
  ])("%s with %j", (body, artifacts, expected) => {
    expect(given(body, artifacts)).toEqual(expected);
  });

  it("may share the name of what the prompt produces, but not only its kind", () => {
    const s = suite();
    s.graders[0] = { ...s.graders[0]!, artifact: "test-report" } as EvalSuite["graders"][number];
    const registry = new TemplateRegistry();
    registry.registerSource("---\nid: review\nproduces: test-report\n---\nHi");
    const errors = (name: string) => {
      s.cases[0]!.artifacts = { [name]: "x" };
      return validateEvalSuite(s, { templates: registry }).errors.map((e) => e.path);
    };
    expect(errors("test-report")).toEqual([]);
    expect(errors("testReport")).toEqual(["cases.0.artifacts.testReport"]);
  });

  it("are artifacts again in a case made from the trial's run", () => {
    const s = suite({ diff: "x" });
    s.cases[0]!.artifacts = { spec: "Do it", secret: "[REDACTED]" };
    const target = s.target as { template: string; agent: { role: string } };
    const definition = evalPromptWorkflow(target, s, templates("Hi"));
    const at = "2026-12-29T00:00:00.000Z";
    const created = {
      type: "run.created",
      payload: {
        workflowId: definition.id,
        workflowVersion: definition.version,
        workspace: { hostId: "local", cwd: "/w" },
        // A public log has the mark in names too.
        vars: evalCaseVars({ ...s.cases[0]!, artifacts: { ...s.cases[0]!.artifacts, "notes-[REDACTED]": "harmless" } }),
      },
    };
    const events = [created, { type: "run.completed", payload: { outcome: "success" } }].map((e, seq) =>
      OrreryEventSchema.parse({ ...e, id: `evt_${seq}`, runId: "run_01JABCDEFGHJKMNPQRST5M579G", seq, at }),
    );
    const made = evalCaseFromRun({ events, definition, suite: s });
    expect(made.case).toMatchObject({ vars: { diff: "x" }, artifacts: { spec: "Do it" } });
    expect(made.case.vars).toEqual({ diff: "x" });
    expect(made.case.artifacts).toEqual({ spec: "Do it" });
    expect(made.text).not.toContain("harmless");
    expect(made.text).toContain("artifacts:\n    spec: Do it");
    expect(made.missing.map((m) => [m.name, m.why])).toEqual([
      ["artifacts.secret", "redacted"],
      ["artifacts.notes-[REDACTED]", "redacted"],
    ]);
    const again = validateEvalSuite(
      { ...s, cases: [made.case] },
      { templates: templates("{{ artifacts.spec.content }}") },
    );
    expect(again.errors).toEqual([]);
  });

  it("are refused for a workflow, and when there are too many or one is too long", () => {
    const s = suite();
    s.target = { workflow: "w" };
    s.cases[0]!.artifacts = { spec: "x" };
    expect(validateEvalSuite(s).errors.map((e) => e.path)).toEqual(["cases.0.artifacts"]);
    const parse = (artifacts: unknown) => EvalCaseSchema.safeParse({ id: "a", artifacts }).success;
    const many = (n: number) => Object.fromEntries(Array.from({ length: n }, (_, i) => [`a${i}`, "x"]));
    expect(parse(many(EVAL_LIMITS.artifacts))).toBe(true);
    expect(parse(many(EVAL_LIMITS.artifacts + 1))).toBe(false);
    expect(parse({ a: "x".repeat(EVAL_LIMITS.artifactChars + 1) })).toBe(false);
  });

  it("cannot be set through the var they travel in", () => {
    expect(check("Hi", { orreryEvalArtifacts: {} }).errors.map((e) => e.path)).toEqual([
      "cases.0.vars.orreryEvalArtifacts",
    ]);
  });
});
