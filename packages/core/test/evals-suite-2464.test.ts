// Eval suites (#2464): the file format, what is checked, the trials planned, and what a trial counts as.
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  EvalEventSchema,
  evalSuiteRevision,
  evalTrialVerdict,
  ExperimentIdSchema,
  loadEvalSuites,
  newId,
  OrreryError,
  parseEvalSuite,
  parseWorkflow,
  planEvalTrials,
  validateEvalSuite,
  type EvalSuite,
  type EvalValidationContext,
} from "../src/index.js";

const EXAMPLE = `
id: review-finds-bugs
name: Review finds planted bugs
target: { workflow: quick-review }
cases:
  - id: missing-null-check
    vars: { diff: "- if (x) y()" }
    graders:
      - { id: finds-it, type: text, artifact: review, contains: "null" }
  - id: clean-change
    vars: { diff: "+ // a comment" }
variants:
  - { id: baseline }
  - { id: strict, overrides: { templatePack: strict } }
  - { id: haiku, overrides: { model: claude-haiku-5-5 } }
repeats: 5
graders:
  - { id: finished, type: outcome }
  - { id: verdict, type: field, artifact: review, field: verdict, equals: changes-requested }
answers: { ship-gate: approve }
limits: { concurrency: 2, trialTimeoutMs: 900000, maxCostUsd: 10 }
`;

const WORKFLOW = parseWorkflow(`
id: quick-review
name: Quick review
start: start
inputSchema:
  fields:
    diff: { type: string, required: true }
    token: { type: string, sensitive: true }
    key: { type: secret }
nodes:
  start: { type: start }
  review:
    type: agent
    agent: { role: reviewer }
    prompt: "Review {{ vars.diff }}"
    produces: [{ kind: review, path: review.md }]
  ship-gate: { type: gate, question: "Ship it?" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: review }
  - { from: review, to: ship-gate }
  - { from: ship-gate, to: done }
`);

const context: EvalValidationContext = {
  workflow: (id, version) =>
    id === "quick-review" && (version === undefined || version === "1") ? WORKFLOW : undefined,
  hasTemplatePack: (pack) => pack === "strict",
  hasTemplate: (id) => id === "sdlc/review",
  hasAgent: (selector) => typeof selector === "object" && "id" in selector && selector.id === "claude",
};

const suite = (change: (s: EvalSuite) => void = () => {}): EvalSuite => {
  const s = parseEvalSuite(EXAMPLE);
  change(s);
  return s;
};
const issuesOf = (text: string): { path: string; message: string }[] => {
  try {
    parseEvalSuite(text);
  } catch (e) {
    expect(e).toBeInstanceOf(OrreryError);
    expect((e as OrreryError).code).toBe("EVAL_INVALID");
    return (e as OrreryError).details?.issues as { path: string; message: string }[];
  }
  throw new Error("the suite was accepted");
};

describe("the suite format", () => {
  it("reads the example, and it is valid against its workspace", () => {
    const result = validateEvalSuite(suite(), context);
    expect(result).toEqual({ ok: true, errors: [], warnings: [] });
  });

  it("fills in what a short suite leaves out", () => {
    const s = parseEvalSuite("{ id: a, target: { workflow: w }, cases: [{ id: one }] }");
    expect(s).toMatchObject({
      variants: [{ id: "baseline" }],
      repeats: 3,
      workspace: "isolated",
      limits: { maxTrials: 200, concurrency: 1, trialTimeoutMs: 1_800_000 },
    });
    expect(s.limits.maxCostUsd).toBeUndefined();
  });

  it.each([
    ["an unknown key", "repeats: 5", "repeat: 5", "", /repeat/],
    ["an id with a dot", "id: clean-change", "id: clean.change", "cases.1.id", /lower-case/],
    ["two targets", "{ workflow: quick-review }", "{ workflow: a, template: b }", "target", /template/],
    ["no target", "{ workflow: quick-review }", "{}", "target", /a target is/],
    ["a field check with two ways", "field: verdict,", "field: verdict, min: 1,", "graders.1", /exactly one/],
    ["a text check with none", ', contains: "null"', "", "cases.0.graders.0", /at least one/],
    ["an unknown grader", "type: outcome", "type: vibes", "graders.0.type", /./],
    ["too many repeats", "repeats: 5", "repeats: 5000", "repeats", /./],
    ["an unknown override", "{ templatePack: strict }", "{ template: strict }", "variants.1.overrides", /template/],
  ])("refuses %s, by path", (_name, from, to, path, message) => {
    expect(EXAMPLE).toContain(from);
    const issues = issuesOf(EXAMPLE.replace(from, to));
    expect(issues.find((i) => i.path === path && message.test(i.message))).toBeDefined();
  });

  it("refuses text that is not YAML, and a file that is too large", () => {
    expect(issuesOf("cases: [")).toHaveLength(1);
    expect(issuesOf(`# ${"x".repeat(4 * 1024 * 1024)}`)[0]!.message).toMatch(/at most/);
  });

  it.each([
    ["suite.yaml", 'id: a\ncases:\n  - vars: { token: "t0p-s3cret }\n'],
    ["suite.yaml", "id: a\nvars: *t0p-s3cret\n"],
    ["suite.yaml", "id: a\nid: b # t0p-s3cret\n"],
    ["suite.json", '{ "id": "a",\n  "token": t0p-s3cret }'],
  ])("says where %s broke and never quotes it", (name, text) => {
    let caught: unknown;
    try {
      parseEvalSuite(text, name);
    } catch (e) {
      caught = e;
    }
    expect(caught).toBeInstanceOf(OrreryError);
    const error = caught as OrreryError;
    expect(error.cause).toBeUndefined();
    expect(`${error.stack} ${JSON.stringify(error.toJSON())}`).not.toMatch(/t0p|s3cret/);
    expect((error.details?.issues as { message: string }[])[0]!.message).toMatch(/^the text cannot be read/);
  });

  it("gives the line and column of a fault", () => {
    expect(issuesOf("id: a\ncases: ]\n")[0]!.message).toBe("the text cannot be read at line 2, column 8");
  });

  it("gives one revision to one content, whatever its comments and key order", () => {
    const a = parseEvalSuite(
      "{ id: a, repeats: 2, target: { workflow: w }, cases: [{ id: one, vars: { x: 1, y: 2 } }] }",
    );
    const b = parseEvalSuite(
      "# hi\ncases: [{ vars: { y: 2, x: 1 }, id: one }]\ntarget: { workflow: w }\nid: a\nrepeats: 2\n",
    );
    expect(evalSuiteRevision(a)).toBe(evalSuiteRevision(b));
    expect(evalSuiteRevision({ ...a, repeats: 3 })).not.toBe(evalSuiteRevision(a));
  });
});

describe("checking a suite", () => {
  it.each<[string, (s: EvalSuite) => void, string, RegExp]>([
    ["a repeated case", (s) => void (s.cases[1]!.id = "missing-null-check"), "cases.1.id", /twice/],
    ["a repeated variant", (s) => void (s.variants[2]!.id = "strict"), "variants.2.id", /twice/],
    [
      "a case grader named like the suite's",
      (s) => void (s.cases[0]!.graders[0]!.id = "verdict"),
      "cases.0.graders.0.id",
      /twice/,
    ],
    ["more trials than allowed", (s) => void (s.limits.maxTrials = 29), "limits.maxTrials", /plans 30 trials/],
    ["a shared workspace run in parallel", (s) => void (s.workspace = "shared"), "limits.concurrency", /one at a time/],
    [
      "a case nothing decides",
      (s) => s.graders.forEach((g) => (g.required = false)),
      "cases.1.graders",
      /required grader/,
    ],
    ["an unknown workflow", (s) => void (s.target = { workflow: "nope" }), "target.workflow", /"nope"/],
    [
      "an unknown version",
      (s) => void (s.target = { workflow: "quick-review", version: "9" }),
      "target.workflow",
      /version "9"/,
    ],
    [
      "an unknown variant workflow",
      (s) => void (s.variants[1]!.workflow = { id: "nope" }),
      "variants.1.workflow",
      /"nope"/,
    ],
    [
      "an unknown pack",
      (s) => void (s.variants[1]!.overrides = { templatePack: "lax" }),
      "variants.1.overrides.templatePack",
      /"lax"/,
    ],
    [
      "an unknown agent for a role",
      (s) => void (s.variants[1]!.overrides = { roles: { reviewer: "x" } }),
      "variants.1.overrides.roles.reviewer",
      /"x"/,
    ],
    [
      "a model for an agent nobody has",
      (s) => void (s.variants[1]!.overrides = { model: { claude: "any-model", x: "any-model" } }),
      "variants.1.overrides.model.x",
      /no agent is called "x"/,
    ],
    [
      "a model with no name",
      (s) => void (s.variants[1]!.overrides = { model: { claude: "" } }),
      "variants.1.overrides.model.claude",
      /is needed/,
    ],
    [
      "an item workflow nobody has",
      (s) => void (s.variants[1]!.overrides = { itemWorkflow: "nope" }),
      "variants.1.overrides.itemWorkflow",
      /no workflow is called "nope"/,
    ],
    ["a missing input", (s) => void (s.cases[0]!.vars = {}), "cases.0.vars.diff", /required/],
    ["an input of the wrong type", (s) => void (s.cases[0]!.vars = { diff: 3 }), "cases.0.vars.diff", /./],
    ["a protected value", (s) => void (s.cases[0]!.vars.token = "t0p"), "cases.0.vars.token", /protected/],
    ["an answer to no question", (s) => void (s.answers = { review: "approve" }), "answers.review", /asks a person/],
    [
      "an answer that is not offered",
      (s) => void (s.answers = { "ship-gate": "maybe" }),
      "answers.ship-gate",
      /"maybe"/,
    ],
    [
      "a bad pattern",
      (s) => void Object.assign(s.cases[0]!.graders[0]!, { matches: "(" }),
      "cases.0.graders.0.matches",
      /regular/,
    ],
    [
      "a bad expression",
      (s) => void (s.graders[0] = { id: "e", type: "expression", when: "1 +", required: true }),
      "graders.0.when",
      /./,
    ],
    [
      "a judge nobody can be",
      (s) =>
        void (s.graders[0] = {
          id: "j",
          type: "judge",
          agent: "x",
          rubric: "r",
          artifacts: ["review"],
          required: true,
        }),
      "graders.0.agent",
      /no agent/,
    ],
  ])("reports %s, by path", (_name, change, path, message) => {
    const { ok, errors } = validateEvalSuite(suite(change), context);
    expect(ok).toBe(false);
    expect(errors.map((e) => e.path)).toContain(path);
    expect(errors.find((e) => e.path === path)!.message).toMatch(message);
  });

  it("never repeats a protected value, and allows the id of a secret", () => {
    const { errors } = validateEvalSuite(
      suite((s) => void Object.assign(s.cases[0]!.vars, { token: "t0p", key: "npm" })),
      context,
    );
    expect(errors.map((e) => e.path)).toEqual(["cases.0.vars.token"]);
    expect(JSON.stringify(errors)).not.toContain("t0p");
  });

  it("names a missing target once, not once a variant", () => {
    const { errors } = validateEvalSuite(
      suite((s) => void (s.target = { workflow: "nope" })),
      context,
    );
    expect(errors).toHaveLength(1);
  });

  describe("an answer several questions would get", () => {
    const gate = (options: string) => `{ type: gate, question: "?", options: [${options}] }`;
    const workflow = (id: string, outer: string, inner?: string) =>
      parseWorkflow(`
id: ${id}
name: ${id}
start: start
nodes:
  start: { type: start }
  ship: ${gate(outer)}
${
  inner === undefined
    ? "  more: { type: set, vars: {} }"
    : `  more: { type: loop, mode: until, condition: "true", body: { graph: { start: s, nodes: { s: { type: start }, ship: ${gate(inner)}, e: { type: end } }, edges: [{ from: s, to: ship }, { from: ship, to: e }] } } }`
}
  done: { type: end }
edges: [{ from: start, to: ship }, { from: ship, to: more }, { from: more, to: done }]
`);
    const check = (answer: string, a: ReturnType<typeof workflow>, b = a, perCase = false) => {
      const s = parseEvalSuite(`
id: s
target: { workflow: a }
cases: [{ id: one, answers: { ${perCase ? `ship: "${answer}"` : ""} } }]
variants: [{ id: old }, { id: new, workflow: { id: b } }]
graders: [{ id: done, type: outcome }]
answers: { ${perCase ? "" : `ship: "${answer}"`} }
`);
      return validateEvalSuite(s, { workflow: (id) => (id === "a" ? a : b) }).errors;
    };

    it("must be an option of the question in every variant", () => {
      const [a, b] = [workflow("a", "go, stop"), workflow("b", "go, wait")];
      expect(check("go", a, b)).toEqual([]);
      expect(check("stop", a, b)).toEqual([
        { path: "answers.ship", message: '"stop" is an option of only some of the 2 questions called "ship"' },
      ]);
      expect(check("wait", a, b, true).map((e) => e.path)).toEqual(["cases.0.answers.ship"]);
    });

    it("must be an option of a nested question with the same id", () => {
      const nested = workflow("a", "go, stop", "go, wait");
      expect(check("go", nested)).toEqual([]);
      expect(check("stop", nested)).toHaveLength(1);
      expect(check("wait", nested)).toHaveLength(1);
    });
  });

  it("warns about what may be meant: twins, an unanswered gate, an artifact no step makes", () => {
    const s = suite((x) => {
      x.variants[1]!.overrides = undefined;
      x.answers = {};
      Object.assign(x.graders[1]!, { artifact: "reveiw" });
    });
    const { ok, warnings } = validateEvalSuite(s, context);
    expect(ok).toBe(true);
    expect(warnings.map((w) => w.path)).toEqual(["variants.1", "graders.1", "cases.0.answers", "cases.1.answers"]);
  });

  it("checks a prompt target's template and agent, and refuses a workflow variant of it", () => {
    const s = suite((x) => {
      x.target = { template: "nope", agent: { role: "nobody" } };
      x.variants[1] = { id: "strict", workflow: { id: "quick-review" } };
    });
    expect(validateEvalSuite(s, context).errors.map((e) => e.path)).toEqual([
      "target.template",
      "target.agent",
      "variants.1.workflow",
    ]);
  });

  it("checks what it can with no workspace at hand", () => {
    expect(validateEvalSuite(suite((s) => void (s.target = { workflow: "anything" }))).ok).toBe(true);
  });
});

describe("planning trials", () => {
  it("plans each case, variant and repeat once, the same way every time", () => {
    const plan = planEvalTrials(suite());
    expect(plan).toHaveLength(2 * 3 * 5);
    expect(new Set(plan.map((t) => t.trialId)).size).toBe(plan.length);
    expect(planEvalTrials(suite())).toEqual(plan);
    expect(plan[0]).toEqual({
      trialId: "missing-null-check.baseline.1",
      caseId: "missing-null-check",
      variantId: "baseline",
      repeat: 1,
    });
  });

  it("finishes a repeat of everything before the next, and rotates who goes first", () => {
    const plan = planEvalTrials(suite());
    expect(plan.map((t) => t.repeat)).toEqual([...plan.map((t) => t.repeat)].sort((a, b) => a - b));
    const first = plan.filter((_, i) => i % 3 === 0).map((t) => t.variantId);
    expect(new Set(first)).toEqual(new Set(["baseline", "strict", "haiku"]));
  });
});

describe("what a trial counts as", () => {
  const graders = [
    { id: "a", type: "field", required: true },
    { id: "b", type: "text", required: true },
    { id: "note", type: "text", required: false },
  ] as const;
  const finished = { status: "finished", outcome: "success" } as const;
  const grades = (a?: string, b?: string, note = "pass") =>
    Object.entries({ a, b, note })
      .filter(([, v]) => v !== undefined)
      .map(([graderId, verdict]) => ({ graderId, verdict: verdict as "pass" | "fail" | "ungraded" }));

  it.each([
    ["passes when every required grader passed", grades("pass", "pass", "fail"), "pass"],
    ["fails when one failed, whatever another could not tell", grades("ungraded", "fail"), "fail"],
    ["is ungraded when one could not tell", grades("pass", "ungraded"), "ungraded"],
    ["is ungraded when a grade is missing", grades("pass"), "ungraded"],
  ] as const)("a finished trial %s", (_name, given, verdict) => {
    expect(evalTrialVerdict(finished, graders, given)).toBe(verdict);
  });

  it("does not pass a trial nothing was asked to decide", () => {
    expect(evalTrialVerdict(finished, [graders[2]], grades())).toBe("ungraded");
  });

  it.each(["failure", "cancelled"] as const)("fails a run that ended in %s, though every grader passed", (outcome) => {
    expect(evalTrialVerdict({ status: "finished", outcome }, graders, grades("pass", "pass"))).toBe("fail");
    // A grader that only takes a note does not say what was expected.
    const noted = [...graders, { id: "o", type: "outcome", required: false }] as const;
    expect(evalTrialVerdict({ status: "finished", outcome }, noted, grades("pass", "pass"))).toBe("fail");
  });

  it("fails a finished trial that does not say how it ended", () => {
    expect(evalTrialVerdict({ status: "finished" }, graders, grades("pass", "pass"))).toBe("fail");
  });

  it("lets a required outcome grader expect a failure", () => {
    const expecting = [...graders, { id: "o", type: "outcome", required: true }] as const;
    const ended = { status: "finished", outcome: "failure" } as const;
    const all = (o: "pass" | "fail") => [...grades("pass", "pass"), { graderId: "o", verdict: o }];
    expect(evalTrialVerdict(ended, expecting, all("pass"))).toBe("pass");
    expect(evalTrialVerdict(ended, expecting, all("fail"))).toBe("fail");
    expect(evalTrialVerdict(ended, expecting, grades("pass", "pass"))).toBe("ungraded");
  });

  it("never reads another status as a pass, even with passing grades", () => {
    const passing = grades("pass", "pass");
    expect(evalTrialVerdict({}, graders, passing)).toBeUndefined();
    expect(evalTrialVerdict({ status: "timed-out" }, graders, passing)).toBe("fail");
    expect(evalTrialVerdict({ status: "needs-person" }, graders, passing)).toBe("needs-person");
    for (const status of ["not-run", "cancelled", "unknown"] as const)
      expect(evalTrialVerdict({ status }, graders, passing)).toBe("not-run");
  });
});

describe("the files in evals/", () => {
  let dir: string;
  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-evals-"));
    await mkdir(join(dir, "evals"));
  });
  afterEach(() => rm(dir, { recursive: true, force: true }));
  const write = (name: string, text: string) => writeFile(join(dir, "evals", name), text);

  it("reads the good ones and says what is wrong with the rest", async () => {
    await write("review-finds-bugs.yaml", EXAMPLE);
    await write("broken.yaml", "cases: [");
    await write("other-name.yaml", EXAMPLE);
    await write("notes.md", "not a suite");
    const found = await loadEvalSuites(dir);
    expect(found.map((f) => ("suite" in f ? f.suite.id : f.error.code))).toEqual([
      "EVAL_INVALID",
      "EVAL_INVALID",
      "review-finds-bugs",
    ]);
  });

  it("refuses both of two files with one id", async () => {
    await write("review-finds-bugs.yaml", EXAMPLE);
    await write("review-finds-bugs.yml", EXAMPLE);
    const found = await loadEvalSuites(dir);
    expect(found).toHaveLength(2);
    expect(found.every((f) => "error" in f)).toBe(true);
  });

  it("finds none where there is no directory", async () => {
    await rm(join(dir, "evals"), { recursive: true });
    expect(await loadEvalSuites(dir)).toEqual([]);
  });
});

describe("the journal's events", () => {
  const experimentId = newId("exp");
  const at = "2026-12-25T00:00:00.000Z";

  it("takes an id as newId mints it", () => {
    expect(ExperimentIdSchema.safeParse(experimentId).success).toBe(true);
    expect(ExperimentIdSchema.safeParse(experimentId.toLowerCase()).success).toBe(false);
  });

  it("round-trips a created experiment through JSON unchanged", () => {
    const s = suite();
    const event = {
      v: 1,
      experimentId,
      seq: 0,
      at,
      type: "experiment.created",
      suite: s,
      pins: {
        suiteRevision: evalSuiteRevision(s),
        workflows: { baseline: { id: "quick-review", version: "1", revision: `sha256:${"0".repeat(64)}` } },
      },
      trials: planEvalTrials(s),
    };
    expect(JSON.parse(JSON.stringify(EvalEventSchema.parse(event)))).toEqual(JSON.parse(JSON.stringify(event)));
  });

  it("says how a finished trial's run ended, and only a finished one's", () => {
    const event = { v: 1, experimentId, seq: 2, at, type: "trial.finished", trialId: "a.b.1", attempt: 1 };
    const ok = (more: object) => EvalEventSchema.safeParse({ ...event, ...more }).success;
    expect(ok({ status: "finished", outcome: "failure" })).toBe(true);
    expect(ok({ status: "finished" })).toBe(false);
    expect(ok({ status: "timed-out" })).toBe(true);
    expect(ok({ status: "timed-out", outcome: "success" })).toBe(false);
  });

  it("refuses a grade whose reason is more than a line, and a third attempt", () => {
    const graded = { v: 1, experimentId, seq: 3, at, type: "trial.graded", trialId: "a.b.1", attempt: 1, round: 1 };
    const grade = { graderId: "a", verdict: "pass", reason: "because" };
    expect(EvalEventSchema.safeParse({ ...graded, grades: [grade] }).success).toBe(true);
    expect(EvalEventSchema.safeParse({ ...graded, grades: [{ ...grade, reason: "a\nb" }] }).success).toBe(false);
    expect(EvalEventSchema.safeParse({ ...graded, attempt: 3, grades: [grade] }).success).toBe(false);
  });
});
