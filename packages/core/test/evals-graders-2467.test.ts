// The built-in graders (#2467): each with a pass, a fail and a cannot-tell, bounded patterns, and safe reasons.
import { describe, expect, it } from "vitest";
import {
  EvalGradeSchema,
  EvalGraderSchema,
  findEvalArtifact,
  gradeWithBuiltInChecks,
  type EvalArtifact,
  type EvalUsage,
  type GradableTrial,
  type RunState,
} from "../src/index.js";
import type { PatternLimits } from "../src/evals/pattern.js";

const AT = "2026-12-25T00:00:00.000Z";

const artifact = (name: string, more: Partial<EvalArtifact> = {}): EvalArtifact => ({
  id: `art_${name}_${more.version ?? 1}`,
  kind: "review",
  name,
  mediaType: "text/markdown",
  contentHash: "x",
  size: 1,
  version: 1,
  producedBy: { runId: "run_1", stepRunId: "step_1", nodeId: "review" },
  parents: [],
  data: {},
  createdAt: AT,
  content: "",
  ...more,
});

const review = artifact("review", {
  content: "Line 3: a NULL dereference.\nPlease fix.",
  data: {
    verdict: "changes-requested",
    score: 7,
    words: "12",
    nested: { risk: "high" },
    "a.b": "exact",
    none: null,
    list: [1],
  },
});

const state = (): RunState => ({
  run: {
    id: "run_1",
    workflowId: "quick-review",
    workflowVersion: "1",
    status: "completed",
    outcome: "success",
    workspace: { cwd: "/w" } as RunState["run"]["workspace"],
    vars: { diff: "d" },
    createdAt: AT,
  },
  steps: {
    step_1: {
      id: "step_1",
      runId: "run_1",
      nodeId: "review",
      nodeType: "agent",
      attempt: 1,
      status: "completed",
    } as RunState["steps"][string],
  },
  stepOrder: ["step_1"],
  artifacts: {},
  humanInputs: {},
  lastSeq: 1,
});

const usage = (more: Partial<EvalUsage> = {}): EvalUsage => ({
  turns: 3,
  costs: [{ currency: "USD", amount: 0.5 }],
  costComplete: true,
  ...more,
});

const trial = (more: Partial<GradableTrial> = {}): GradableTrial => ({
  case: { id: "one", vars: { diff: "d" }, expected: { verdict: "changes-requested" } },
  state: state(),
  outcome: "success",
  artifacts: [review],
  durationMs: 1_000,
  usage: usage(),
  redact: (text) => text,
  ...more,
});

const grade = async (
  grader: Record<string, unknown>,
  more: Partial<GradableTrial> = {},
  patterns?: Partial<PatternLimits>,
) => {
  const [result] = await gradeWithBuiltInChecks(
    [EvalGraderSchema.parse({ id: "g", ...grader })],
    trial(more),
    patterns ? { patterns } : {},
  );
  return EvalGradeSchema.parse(result);
};
const verdict = async (...args: Parameters<typeof grade>) => (await grade(...args)).verdict;

const unreadable = { artifacts: [{ ...review, content: undefined }] };

describe("outcome", () => {
  const outcome = { type: "outcome" };
  it("passes on the outcome it expects and fails on another", async () => {
    expect(await grade(outcome)).toEqual({ graderId: "g", verdict: "pass", reason: "the run ended in success" });
    const failed = { outcome: "failure" as const };
    expect(await grade(outcome, failed)).toMatchObject({
      verdict: "fail",
      reason: "the run ended in failure, not success",
    });
    expect(await verdict({ ...outcome, expect: "failure" }, failed)).toBe("pass");
  });
  it("cannot tell without a recorded outcome", async () => {
    expect(await verdict(outcome, { outcome: undefined })).toBe("ungraded");
  });
});

describe("field", () => {
  const field = (name: string, more: Record<string, unknown>) => ({
    type: "field",
    artifact: "review",
    field: name,
    ...more,
  });

  it.each([
    ["verdict", { equals: "changes-requested" }, "pass"],
    ["verdict", { equals: "approve" }, "fail"],
    ["nested.risk", { equals: "high" }, "pass"],
    ["a.b", { equals: "exact" }, "pass"],
    ["score", { equals: "7" }, "pass"],
    ["none", { equals: null }, "pass"],
    ["none", { equals: "null" }, "fail"],
    ["list", { equals: "1" }, "fail"],
    ["verdict", { oneOf: ["approve", "changes-requested"] }, "pass"],
    ["verdict", { oneOf: ["approve", "reject"] }, "fail"],
    ["score", { min: 7, max: 7 }, "pass"],
    ["score", { min: 8 }, "fail"],
    ["score", { max: 6 }, "fail"],
    ["words", { min: 10 }, "pass"],
    ["verdict", { min: 0 }, "fail"],
    ["list", { min: 0 }, "fail"],
    ["none", { min: 0 }, "fail"],
  ])("%s %j: %s", async (name, more, expected) => {
    expect(await verdict(field(name, more))).toBe(expected);
  });

  it("says what it found", async () => {
    expect((await grade(field("verdict", { equals: "approve" }))).reason).toBe(
      'verdict is "changes-requested", not "approve"',
    );
  });
  it("fails, and never passes, on a field or artifact that is not there", async () => {
    expect(await grade(field("absent", { equals: null }))).toMatchObject({
      verdict: "fail",
      reason: '"review" has no field "absent"',
    });
    expect(await grade(field("verdict", { equals: "approve" }), { artifacts: [] })).toMatchObject({
      verdict: "fail",
      reason: 'the run made no artifact called "review"',
    });
  });
  it("cannot tell when the artifact's data cannot be reached", async () => {
    const broken = { ...review };
    Object.defineProperty(broken, "data", {
      get: () => {
        throw new Error("secret detail");
      },
    });
    expect(await grade(field("verdict", { equals: "x" }), { artifacts: [broken] })).toMatchObject({
      verdict: "ungraded",
      reason: "the check itself failed",
    });
  });
});

describe("text", () => {
  const text = (more: Record<string, unknown>) => ({ type: "text", artifact: "review", ...more });

  it.each([
    [{ contains: "dereference" }, "pass"],
    [{ contains: "null" }, "fail"],
    [{ contains: "null", ignoreCase: true }, "pass"],
    [{ contains: ["Line 3", "missing"] }, "fail"],
    [{ notContains: "looks good" }, "pass"],
    [{ notContains: ["looks good", "Please"] }, "fail"],
    [{ matches: "Line \\d+:" }, "pass"],
    [{ matches: "^Please" }, "fail"],
    [{ matches: "null d", ignoreCase: true }, "pass"],
    [{ contains: "Line", notContains: "ok", matches: "fix\\.$" }, "pass"],
    [{ contains: "Line", matches: "nope" }, "fail"],
    [{ matches: "(" }, "ungraded"],
    [{ contains: "missing", matches: "(" }, "fail"],
  ])("%j: %s", async (more, expected) => {
    expect(await verdict(text(more))).toBe(expected);
  });

  it("fails when the artifact was not made, even for text that should be absent", async () => {
    expect(await verdict(text({ notContains: "x" }), { artifacts: [] })).toBe("fail");
  });
  it("cannot tell when the body cannot be read", async () => {
    expect(await verdict(text({ notContains: "x" }), unreadable)).toBe("ungraded");
  });
});

describe("a slow pattern", () => {
  const slow = { artifacts: [artifact("review", { content: `${"a".repeat(200_000)}!` })] };
  const SLOW = "^(a+)+$";

  it("is stopped, leaves the process free, and does not spoil the next grader", async () => {
    let ticks = 0;
    const timer = setInterval(() => ticks++, 10);
    const grades = await gradeWithBuiltInChecks(
      [
        { id: "slow", type: "text", artifact: "review", matches: SLOW },
        { id: "slow-expression", type: "expression", when: `artifacts.review.content matches '${SLOW}'` },
        { id: "quick", type: "text", artifact: "review", matches: "!$" },
      ].map((g) => EvalGraderSchema.parse(g)),
      trial(slow),
      { patterns: { timeoutMs: 300 } },
    );
    clearInterval(timer);
    expect(grades.map((g) => g.verdict)).toEqual(["ungraded", "ungraded", "pass"]);
    expect(grades[0]!.reason).toBe("matching patterns took too long");
    expect(ticks).toBeGreaterThan(5);
  });
});

describe("many ordinary patterns", () => {
  const times = (n: number) => ({
    type: "expression",
    when: Array.from({ length: n }, () => "artifacts.review.content matches 'x$'").join("&&"),
  });
  const content = (length: number) => ({ artifacts: [artifact("review", { content: "x".repeat(length) })] });

  it("may be tried up to the limit, and not past it", async () => {
    expect(await verdict(times(20), content(10), { tests: 20 })).toBe("pass");
    expect(await grade(times(21), content(10), { tests: 20 })).toMatchObject({
      verdict: "ungraded",
      reason: "it needs more pattern matching than one check may do",
    });
  });
  it("share one allowance of text", async () => {
    expect(await verdict(times(10), content(1_000), { chars: 10_100 })).toBe("pass");
    expect(await verdict(times(11), content(1_000), { chars: 10_100 })).toBe("ungraded");
  });
  it("share one allowance of time, though none is slow", async () => {
    const lazy = content(5_000_000);
    const many = { ...times(80), when: times(80).when.replaceAll("x$", "y").replaceAll("&&", "||") };
    expect(await grade(many, lazy, { totalMs: 100, chars: Infinity })).toMatchObject({
      verdict: "ungraded",
      reason: "matching patterns took too long",
    });
  });
  it("leave the next grader its own allowance", async () => {
    const graders = [times(3), times(2)].map((g, i) => EvalGraderSchema.parse({ id: `g${i}`, ...g }));
    const grades = await gradeWithBuiltInChecks(graders, trial(content(10)), { patterns: { tests: 2 } });
    expect(grades.map((g) => g.verdict)).toEqual(["ungraded", "pass"]);
  });
});

describe("expression", () => {
  const when = (source: string) => ({ type: "expression", when: source });

  it.each([
    ["artifacts.review.data.verdict == case.expected.verdict", "pass"],
    ["artifacts.review.data.verdict == 'approve'", "fail"],
    ["artifactsByKind.review.data.score > 5 && steps.review.status == 'completed'", "pass"],
    ["run.outcome == 'success' && vars.diff == case.vars.diff && case.id == 'one'", "pass"],
    ["artifacts.review.content matches 'NULL' && !(artifacts.review.content matches 'approve')", "pass"],
    ["artifacts.review.content matches '('", "ungraded"],
    ["nothing(", "ungraded"],
    ["nothing(1)", "ungraded"],
    ["len(range(1000000000)) > 0", "ungraded"],
    // An artifact the run did not make: a pass has to say that it knew.
    ["artifacts.report.data.verdict != 'bad'", "ungraded"],
    ["artifactsByKind.report.data.verdict != 'bad'", "ungraded"],
    ["artifacts.report.data.verdict == 'good'", "fail"],
    ["!exists(artifacts.report)", "pass"],
    ["!exists(artifacts['report'].data.verdict)", "pass"],
    ["!('report' in artifacts)", "pass"],
    ["exists(artifacts.report) ? artifacts.report.data.ok : true", "pass"],
    ["default(artifacts.report.data.verdict, 'none') == 'none'", "pass"],
    ["artifacts.review.data.score == 7 || artifacts.report.data.ok", "pass"],
    // Only a check that ran counts, and only for the artifact it was about.
    ["(true || exists(artifacts.report)) && artifacts.report.data.verdict != 'bad'", "ungraded"],
    ["(true || 'report' in artifacts) && artifacts.report.data.verdict != 'bad'", "ungraded"],
    ["!exists(artifacts.other) && artifacts.report.data.verdict != 'bad'", "ungraded"],
    ["!exists(artifacts.report) && artifacts.report.data.verdict != 'bad'", "pass"],
    // The answers to patterns are kept in the order they were asked for.
    ["artifacts.review.content matches 'nope' || artifacts.review.content matches 'NULL'", "pass"],
    ["artifacts.review.content matches 'NULL' && artifacts.review.content matches 'nope'", "fail"],
  ])("%s: %s", async (source, expected) => {
    expect(await verdict(when(source))).toBe(expected);
  });

  it("cannot tell when it reads a body that cannot be read, and only then", async () => {
    expect(await verdict(when("artifacts.review.content != 'x'"), unreadable)).toBe("ungraded");
    expect(await verdict(when("artifacts.review.data.score == 7"), unreadable)).toBe("pass");
  });
});

describe("usage", () => {
  const limits = (more: Record<string, unknown>) => ({ type: "usage", ...more });

  it.each([
    [{ maxTurns: 3 }, {}, "pass"],
    [{ maxTurns: 2 }, {}, "fail"],
    [{ maxTurns: 3 }, { usage: undefined }, "ungraded"],
    [{ maxDurationMs: 1_000 }, {}, "pass"],
    [{ maxDurationMs: 999 }, {}, "fail"],
    [{ maxDurationMs: 999 }, { durationMs: undefined }, "ungraded"],
    [{ maxCostUsd: 0.5 }, {}, "pass"],
    [{ maxCostUsd: 0.4 }, {}, "fail"],
    [{ maxCostUsd: 1 }, { usage: undefined }, "ungraded"],
    [{ maxCostUsd: 1 }, { usage: usage({ costComplete: false }) }, "ungraded"],
    [{ maxCostUsd: 0.4 }, { usage: usage({ costComplete: false }) }, "fail"],
    [{ maxCostUsd: 1 }, { usage: usage({ costs: [] }) }, "ungraded"],
    [{ maxCostUsd: 1 }, { usage: usage({ costs: [], turns: 0 }) }, "pass"],
    [{ maxCostUsd: 1 }, { usage: usage({ costs: [{ currency: "EUR", amount: 0.1 }] }) }, "ungraded"],
    [{ maxTurns: 2, maxCostUsd: 1 }, { usage: usage({ costComplete: false }) }, "fail"],
    [{ maxTurns: 3, maxCostUsd: 1 }, { usage: usage({ costComplete: false }) }, "ungraded"],
  ])("%j with %j: %s", async (more, given, expected) => {
    expect(await verdict(limits(more), given)).toBe(expected);
  });
});

describe("a reason", () => {
  const SECRET = "hunter2-hunter2";
  const redact = (text: string) => text.replaceAll(SECRET, "[REDACTED]");
  const holding = (value: string) => ({
    redact,
    artifacts: [artifact("review", { content: value, data: { v: value } })],
  });

  it("never holds a protected value, whole or cut", async () => {
    // Long enough before it that a cut made first would keep half of the value and hide it from redaction.
    for (const lead of ["", "x".repeat(70), "x".repeat(490)]) {
      const given = holding(`${lead}${SECRET}`);
      for (const grader of [
        { type: "field", artifact: "review", field: "v", equals: "other" },
        { type: "field", artifact: "review", field: "v", oneOf: [`${lead}${SECRET}`] },
        { type: "field", artifact: "review", field: "v", min: 1 },
        { type: "text", artifact: "review", contains: `${lead}${SECRET}` },
        { type: "text", artifact: "review", notContains: `${lead}${SECRET}` },
        { type: "expression", when: `artifacts.review.data.v == '${lead}${SECRET}'` },
        { type: "expression", when: `artifacts.review.data.v matches '(${lead}${SECRET}'` },
      ])
        expect((await grade(grader, given)).reason).not.toContain("hunter2");
    }
  });

  it("is one bounded line whatever was written", async () => {
    const { reason } = await grade(
      {
        type: "field",
        artifact: "review",
        field: "v",
        oneOf: Array.from({ length: 50 }, (_, i) => `${i}😀`.repeat(60)),
      },
      holding("a\nb\u0000\u001b[31m\u2028"),
    );
    expect(reason).toMatch(/^\P{Cc}+$/u);
    expect(reason.length).toBeLessThanOrEqual(500);
    expect(Buffer.from(reason).toString()).toBe(reason);
  });

  it("survives a redactor that fails, by saying nothing", async () => {
    const broken = () => {
      throw new Error(SECRET);
    };
    expect(await grade({ type: "outcome" }, { redact: broken })).toMatchObject({
      verdict: "ungraded",
      reason: "the check itself failed",
    });
  });
});

describe("which artifact", () => {
  it("is the newest of that name, then the latest of that kind", () => {
    const later = "2026-12-25T01:00:00.000Z";
    const all = [
      artifact("spec", { version: 2, kind: "spec" }),
      artifact("spec", { version: 1, kind: "spec", createdAt: later }),
      artifact("first", { kind: "notes" }),
      artifact("second", { kind: "notes", createdAt: later }),
      artifact("notes-old", { kind: "first" }),
    ];
    expect(findEvalArtifact(all, "spec")!.version).toBe(2);
    expect(findEvalArtifact(all, "notes")!.name).toBe("second");
    expect(findEvalArtifact(all, "first")!.kind).toBe("notes");
    expect(findEvalArtifact(all, "absent")).toBeUndefined();
  });
});

it("grades in order and leaves a judge to the judge", async () => {
  const graders = [
    { id: "a", type: "outcome" },
    { id: "j", type: "judge", agent: { role: "judge" }, rubric: "good", artifacts: ["review"] },
    { id: "b", type: "text", artifact: "review", contains: "Line" },
  ].map((g) => EvalGraderSchema.parse(g));
  expect((await gradeWithBuiltInChecks(graders, trial())).map((g) => g.graderId)).toEqual(["a", "b"]);
});
