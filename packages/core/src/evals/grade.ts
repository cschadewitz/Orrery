/**
 * The built-in graders (#2467): checks that need no model, cost nothing and give the same answer
 * every time. The judge (#2468) is separate.
 *
 * What cannot be read is never a pass:
 *
 * | What | Grade |
 * | --- | --- |
 * | The run did not make the artifact, or the artifact has no such field | `fail` |
 * | The artifact exists but its body cannot be read | `ungraded` |
 * | The run's outcome, turns, duration or all of its cost was not recorded | `ungraded` |
 * | A pattern ran out of time, or cannot be used | `ungraded` |
 * | An expression failed, or was true after reading an artifact the run did not make | `ungraded` |
 *
 * The last row does not apply to an artifact the expression itself tests with `exists`, `empty`,
 * `default` or `in`: its author has said what absence means. A missing field reads as empty in an
 * expression, as it does in a workflow. A grader with several conditions fails when any of them
 * does, whatever the others could not tell.
 */
import { isOrreryError, OrreryError } from "../errors.js";
import { latestStepForNode } from "../events/reduce.js";
import type { Expr } from "../expr/ast.js";
import { BUILTIN_FUNCTIONS, coerceWorkflowString, evaluateCondition, parseExpression } from "../expr/index.js";
import type { Artifact } from "../model/artifact.js";
import {
  EVAL_LIMITS,
  type EvalCase,
  type EvalGrade,
  type EvalGrader,
  type EvalTrialOutcome,
  type EvalUsage,
} from "../model/evals.js";
import type { RunState } from "../model/run.js";
import { artifactFieldGet } from "../util/path-get.js";
import { findEvalArtifact, newestEvalArtifacts } from "./artifacts.js";
import { EVAL_PATTERN_TIMEOUT_MS, PatternError, PatternTester } from "./pattern.js";

export type BuiltInEvalGrader = Exclude<EvalGrader, { type: "judge" }>;

/** An artifact with its body. No `content` means the body could not be read. */
export type EvalArtifact = Artifact & { content?: string | undefined };

/** A finished trial, as the graders read it. */
export interface GradableTrial {
  case: Pick<EvalCase, "id" | "vars" | "expected">;
  state: RunState;
  /** How the run ended, as the journal records it for the trial, so a grade and the record agree. */
  outcome: EvalTrialOutcome | undefined;
  /** Every artifact the finished run can see, its child runs' included. Older versions may be among them. */
  artifacts: readonly EvalArtifact[];
  durationMs?: number | undefined;
  usage?: EvalUsage | undefined;
  /** `text` without the run's protected values. Everything a grade says goes through it. */
  redact: (text: string) => string;
}

type Verdict = EvalGrade["verdict"];
interface Finding {
  verdict: Verdict;
  reason: string;
}
const pass = (reason: string): Finding => ({ verdict: "pass", reason });
const fail = (reason: string): Finding => ({ verdict: "fail", reason });
const ungraded = (reason: string): Finding => ({ verdict: "ungraded", reason });

/** Any failure decides; then anything that could not be told; only then is it a pass. */
function together(findings: readonly Finding[]): Finding {
  for (const verdict of ["fail", "ungraded"] as const) {
    const found = findings.filter((f) => f.verdict === verdict);
    if (found.length) return { verdict, reason: found.map((f) => f.reason).join("; ") };
  }
  return pass(findings.map((f) => f.reason).join("; "));
}

const cut = (text: string, max: number): string => {
  const chars = [...text];
  return chars.length > max ? `${chars.slice(0, max - 1).join("")}…` : text;
};

/** The longest piece of a value that is quoted in a reason. */
const QUOTED = 80;

/** A value as a reason shows it. Redacted whole, before it is cut: half a protected value is still one. */
function quote(value: unknown, redact: GradableTrial["redact"]): string {
  if (value !== null && typeof value === "object") return Array.isArray(value) ? "a list" : "an object";
  const shown = cut(redact(coerceWorkflowString(value)), QUOTED);
  return typeof value === "string" ? `"${shown}"` : shown;
}

/** One line within the limit, with nothing protected in it. */
function oneLine(reason: string, redact: GradableTrial["redact"]): string {
  const line = redact(reason)
    .replace(/[\p{Cc}\s]+/gu, " ")
    .trim();
  // `EVAL_LIMITS.reasonChars` counts UTF-16 units, and `cut` counts whole characters.
  let kept = cut(line, EVAL_LIMITS.reasonChars);
  while (kept.length > EVAL_LIMITS.reasonChars) kept = cut(kept, [...kept].length - 1);
  return kept || "no reason was given";
}

/** Grade with every built-in check, in order. A `judge` among `graders` is left out: it is not one. */
export async function gradeWithBuiltInChecks(
  graders: readonly EvalGrader[],
  trial: GradableTrial,
  options: { patternTimeoutMs?: number } = {},
): Promise<EvalGrade[]> {
  const patterns = new PatternTester(options.patternTimeoutMs ?? EVAL_PATTERN_TIMEOUT_MS);
  const grades: EvalGrade[] = [];
  try {
    for (const grader of graders) {
      if (grader.type === "judge") continue;
      let grade: EvalGrade;
      try {
        const { verdict, reason } = await check(grader, trial, patterns);
        grade = { graderId: grader.id, verdict, reason: oneLine(reason, trial.redact) };
      } catch {
        // The error may quote what the run made, so it is not repeated.
        grade = { graderId: grader.id, verdict: "ungraded", reason: "the check itself failed" };
      }
      grades.push(grade);
    }
  } finally {
    await patterns.close();
  }
  return grades;
}

async function check(grader: BuiltInEvalGrader, trial: GradableTrial, patterns: PatternTester): Promise<Finding> {
  switch (grader.type) {
    case "outcome":
      return checkOutcome(grader, trial);
    case "field":
      return checkField(grader, trial);
    case "text":
      return checkText(grader, trial, patterns);
    case "expression":
      return checkExpression(grader, trial, patterns);
    case "usage":
      return checkUsage(grader, trial);
  }
}

type Of<T extends EvalGrader["type"]> = Extract<EvalGrader, { type: T }>;

function checkOutcome(grader: Of<"outcome">, { outcome }: GradableTrial): Finding {
  if (outcome === undefined) return ungraded("the run has no recorded outcome");
  return outcome === grader.expect
    ? pass(`the run ended in ${outcome}`)
    : fail(`the run ended in ${outcome}, not ${grader.expect}`);
}

const notMade = (name: string) => fail(`the run made no artifact called "${name}"`);

/** Equal as a decision compares a field with its options: as text, so front matter's `3` is `"3"`. */
const same = (value: unknown, wanted: unknown): boolean =>
  value === wanted ||
  (value !== null &&
    wanted !== null &&
    typeof value !== "object" &&
    coerceWorkflowString(value) === coerceWorkflowString(wanted));

const asNumber = (value: unknown): number | undefined => {
  const n = typeof value === "string" && value.trim() ? Number(value) : value;
  return typeof n === "number" && Number.isFinite(n) ? n : undefined;
};

function checkField(grader: Of<"field">, trial: GradableTrial): Finding {
  const artifact = findEvalArtifact(trial.artifacts, grader.artifact);
  if (!artifact) return notMade(grader.artifact);
  const value = artifactFieldGet(artifact.data, grader.field);
  if (value === undefined) return fail(`"${grader.artifact}" has no field "${grader.field}"`);
  const say = (v: unknown) => quote(v, trial.redact);
  const is = `${grader.field} is ${say(value)}`;

  if (grader.equals !== undefined)
    return same(value, grader.equals) ? pass(is) : fail(`${is}, not ${say(grader.equals)}`);
  if (grader.oneOf)
    return grader.oneOf.some((wanted) => same(value, wanted))
      ? pass(is)
      : fail(`${is}, not one of ${grader.oneOf.map(say).join(", ")}`);
  const n = asNumber(value);
  if (n === undefined) return fail(`${is}, which is not a number`);
  if (grader.min !== undefined && n < grader.min) return fail(`${is}, below ${grader.min}`);
  if (grader.max !== undefined && n > grader.max) return fail(`${is}, above ${grader.max}`);
  return pass(is);
}

const PATTERN_PROBLEMS: Record<PatternError["problem"], string> = {
  "timed-out": "a pattern took too long",
  invalid: "a pattern is not a regular expression",
  failed: "a pattern could not be tried",
};

async function checkText(grader: Of<"text">, trial: GradableTrial, patterns: PatternTester): Promise<Finding> {
  const artifact = findEvalArtifact(trial.artifacts, grader.artifact);
  if (!artifact) return notMade(grader.artifact);
  const { content } = artifact;
  if (content === undefined) return ungraded(`the text of "${grader.artifact}" could not be read`);

  const fold = (text: string) => (grader.ignoreCase ? text.toLowerCase() : text);
  const text = fold(content);
  const list = (wanted: string | string[] | undefined) => (wanted === undefined ? [] : [wanted].flat());
  const say = (v: string) => quote(v, trial.redact);
  const findings: Finding[] = [
    ...list(grader.contains).map((wanted) =>
      text.includes(fold(wanted)) ? pass(`it contains ${say(wanted)}`) : fail(`it does not contain ${say(wanted)}`),
    ),
    ...list(grader.notContains).map((unwanted) =>
      text.includes(fold(unwanted))
        ? fail(`it contains ${say(unwanted)}`)
        : pass(`it does not contain ${say(unwanted)}`),
    ),
  ];
  // Nothing a pattern could say would change a fail, so it is not tried.
  if (grader.matches !== undefined && !findings.some((f) => f.verdict === "fail"))
    try {
      const matched = await patterns.test(grader.matches, content, grader.ignoreCase ? "i" : "");
      findings.push(matched ? pass("it matches the pattern") : fail("it does not match the pattern"));
    } catch (e) {
      if (!(e instanceof PatternError)) throw e;
      findings.push(ungraded(PATTERN_PROBLEMS[e.problem]));
    }
  return together(findings);
}

function checkUsage(grader: Of<"usage">, { usage, durationMs }: GradableTrial): Finding {
  const findings: Finding[] = [];
  const limit = (what: string, used: number | undefined, max: number, unit: string) =>
    findings.push(
      used === undefined
        ? ungraded(`${what} was not recorded`)
        : used <= max
          ? pass(`${what} was ${used}${unit}`)
          : fail(`${what} was ${used}${unit}, over ${max}${unit}`),
    );
  if (grader.maxTurns !== undefined) limit("the number of turns", usage?.turns, grader.maxTurns, "");
  if (grader.maxDurationMs !== undefined) limit("the time taken", durationMs, grader.maxDurationMs, " ms");
  if (grader.maxCostUsd !== undefined) findings.push(checkCost(grader.maxCostUsd, usage));
  return together(findings);
}

function checkCost(max: number, usage: EvalUsage | undefined): Finding {
  const spent = (usage?.costs ?? []).filter((c) => c.amount > 0);
  const usd = spent.filter((c) => c.currency.toUpperCase() === "USD").reduce((sum, c) => sum + c.amount, 0);
  const amount = `$${Number(usd.toFixed(6))}`;
  // More than the limit is more than the limit, whatever else went unreported.
  if (usd > max) return fail(`the reported cost was ${amount}, over $${max}`);
  if (!usage?.costComplete || (usage.costs.length === 0 && usage.turns !== 0))
    return ungraded("not every agent reported its cost");
  if (spent.some((c) => c.currency.toUpperCase() !== "USD")) return ungraded("some of the cost is not in US dollars");
  return pass(`the reported cost was ${amount}`);
}

// -------------------------------------------------------------- expression

/** Longest list `range()` makes here: the number may come from what an agent wrote. */
const RANGE_LIMIT = 100_000;

const FUNCTIONS = {
  range: (n: unknown): unknown => {
    if (Number(n) > RANGE_LIMIT) throw new OrreryError("EXPRESSION_EVAL", `range() goes to ${RANGE_LIMIT} at most`);
    return BUILTIN_FUNCTIONS.range!(n);
  },
};

/** Thrown out of an evaluation that needs a pattern tried, which only the worker may do. */
class PatternWanted extends Error {
  constructor(
    readonly pattern: string,
    readonly text: string,
  ) {
    super("pattern wanted");
  }
}

class BodyUnreadable extends Error {}

const ARTIFACT_ROOTS = new Set(["artifacts", "artifactsByKind"]);

/** `artifacts.x` or `artifacts['x']` as a key, or undefined for any other expression. */
function artifactKey(e: Expr): string | undefined {
  if (e.t !== "member" && e.t !== "index") return undefined;
  if (e.obj.t !== "ident" || !ARTIFACT_ROOTS.has(e.obj.name)) return undefined;
  if (e.t === "member") return `${e.obj.name}.${e.prop}`;
  return e.idx.t === "lit" ? `${e.obj.name}.${String(e.idx.v)}` : undefined;
}

/** The artifacts an expression asks after by name, so its author has said what their absence means. */
function artifactsAskedAfter(root: Expr): Set<string> {
  const asked = new Set<string>();
  const visit = (e: Expr, asking: boolean): void => {
    const key = artifactKey(e);
    if (key !== undefined && asking) asked.add(key);
    switch (e.t) {
      case "member":
        return visit(e.obj, asking);
      case "index":
        visit(e.obj, asking);
        return visit(e.idx, false);
      case "call":
        return e.args.forEach((arg, i) => visit(arg, i === 0 && ["exists", "empty", "default"].includes(e.fn)));
      case "unary":
        return visit(e.x, false);
      case "bin":
        if (e.op === "in" && e.l.t === "lit" && e.r.t === "ident" && ARTIFACT_ROOTS.has(e.r.name))
          asked.add(`${e.r.name}.${String(e.l.v)}`);
        visit(e.l, false);
        return visit(e.r, false);
      case "cond":
        visit(e.c, false);
        visit(e.a, false);
        return visit(e.b, false);
      case "list":
        return e.items.forEach((item) => visit(item, false));
      case "lit":
      case "ident":
        return;
    }
  };
  visit(root, false);
  return asked;
}

function expressionContext(trial: GradableTrial, onMissing: (key: string) => void): Record<string, unknown> {
  const { state } = trial;
  const view = (a: EvalArtifact): EvalArtifact =>
    a.content !== undefined
      ? a
      : Object.defineProperty({ ...a }, "content", {
          enumerable: true,
          get: () => {
            throw new BodyUnreadable();
          },
        });
  const watched = (root: string, held: Map<string, EvalArtifact>) =>
    new Proxy(Object.assign(Object.create(null) as Record<string, EvalArtifact>, Object.fromEntries(held)), {
      get: (target, key) => {
        if (typeof key === "string" && !(key in target)) onMissing(`${root}.${key}`);
        return Reflect.get(target, key) as unknown;
      },
    });
  const byName = new Map([...newestEvalArtifacts(trial.artifacts)].map(([name, a]) => [name, view(a)]));
  const byKind = new Map<string, EvalArtifact>();
  for (const a of byName.values()) {
    const held = byKind.get(a.kind);
    if (!held || held.createdAt < a.createdAt) byKind.set(a.kind, a);
  }
  const nodes = new Set(Object.values(state.steps).map((s) => s.nodeId));
  return {
    run: state.run,
    vars: state.run.vars,
    artifacts: watched("artifacts", byName),
    artifactsByKind: watched("artifactsByKind", byKind),
    steps: Object.fromEntries([...nodes].map((id) => [id, latestStepForNode(state, id)])),
    case: { id: trial.case.id, vars: trial.case.vars, expected: trial.case.expected },
  };
}

async function checkExpression(
  grader: Of<"expression">,
  trial: GradableTrial,
  patterns: PatternTester,
): Promise<Finding> {
  const missing = new Set<string>();
  const context = expressionContext(trial, (key) => missing.add(key));
  const answers = new Map<string, boolean>();
  const question = (text: string, pattern: string) => `${pattern.length} ${pattern}${text}`;
  const matches = (text: string, pattern: string): boolean => {
    const answer = answers.get(question(text, pattern));
    if (answer === undefined) throw new PatternWanted(pattern, text);
    return answer;
  };
  try {
    const asked = artifactsAskedAfter(parseExpression(grader.when));
    // Evaluating changes nothing, so an evaluation that needs a pattern stops, and starts again
    // with the answer. Each round answers one more `matches`, so there are no more rounds than those.
    for (;;)
      try {
        missing.clear();
        if (!evaluateCondition(grader.when, context, { functions: FUNCTIONS, matches }))
          return fail(`it is not true that ${grader.when}`);
        const unread = [...missing].filter((key) => !asked.has(key));
        return unread.length
          ? ungraded(`the run did not make ${unread.join(", ")}; use exists() if that is expected`)
          : pass(`it is true that ${grader.when}`);
      } catch (e) {
        if (!(e instanceof PatternWanted)) throw e;
        answers.set(question(e.text, e.pattern), await patterns.test(e.pattern, e.text));
      }
  } catch (e) {
    if (e instanceof PatternError) return ungraded(PATTERN_PROBLEMS[e.problem]);
    if (e instanceof BodyUnreadable) return ungraded("the text of an artifact it reads could not be read");
    if (isOrreryError(e)) return ungraded(`the expression failed: ${e.message}`);
    return ungraded("the expression failed");
  }
}
