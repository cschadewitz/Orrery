/**
 * Grading one finished trial (#2471): what its run made, read back from the store, given to the
 * built-in checks (#2467) and to the suite's judges (#2468).
 *
 * A judge is sent only the artifacts its grader names. What allows even those to leave is the person
 * who started the suite that names them; taking protected values out is a second line, never that
 * permission. No more than `JUDGES` are asked at once for one experiment.
 */
import {
  EVAL_GIVEN_NODE,
  evalGradersFor,
  evalPromptResult,
  gradeWithBuiltInChecks,
  gradeWithEvalJudge,
  newestEvalArtifacts,
  unlistedWorkflowKind,
  type Artifact,
  type EvalArtifact,
  type EvalGrade,
  type EvalJudgeAsk,
  type EvalSuite,
  type RunState,
} from "@orrery/core";
import { protectedNeedles, redactExecutionValue } from "@orrery/store";
import type { Orchestrator } from "../orchestrator.js";
import type { GradeTrial } from "./runner.js";
import { runTree } from "./trial-runs.js";

/** Judges asked at once: each is an agent process of its own. */
const JUDGES = 2;

export interface EvalGradingOptions {
  orchestrator: Orchestrator;
  suite: EvalSuite;
  ask: EvalJudgeAsk;
  /** Awaited right before each question is sent. A throw keeps it from being sent and fails the grading. */
  beforeSend?: () => Promise<void>;
}

/**
 * `cancel` stops judges. What they had cost is still recorded, on a grade that says nothing was decided.
 * `stop` stops them too, and then there are no grades unless every judge had already answered.
 */
export function evalGrading({ orchestrator, suite, ask, beforeSend }: EvalGradingOptions): GradeTrial {
  const slots = limiter(JUDGES);
  return async (trial, { cancel, stop }) => {
    const signal = stop ? AbortSignal.any([cancel, stop]) : cancel;
    const c = suite.cases.find((one) => one.id === trial.plan.caseId)!;
    const graders = evalGradersFor(suite, c);
    const state = await orchestrator.getState(trial.runId!);
    const tree = await runTree(orchestrator, state);
    const secrets = await protectedIn(orchestrator, tree);
    const artifacts = await artifactsOf(orchestrator, tree);
    // Nothing is decided and no judge is asked. The trial can be graded again.
    if (!artifacts)
      return graders.map(({ id }) => ({
        graderId: id,
        verdict: "ungraded",
        reason: "The workflow of this trial could not be read, so its result cannot be told from what the case gave.",
      }));
    const grades = new Map<string, EvalGrade>();

    const checked = await gradeWithBuiltInChecks(graders, {
      case: c,
      state,
      outcome: trial.outcome,
      artifacts,
      durationMs: trial.durationMs,
      usage: trial.usage,
      redact: (text) => (secrets.length ? redactExecutionValue(text, secrets) : text),
    });
    for (const grade of checked) grades.set(grade.graderId, grade);

    const shown = artifacts.map(({ name, kind, version, createdAt, content }) => ({
      name,
      kind,
      version,
      createdAt,
      ...(content !== undefined && !content.includes("\0") ? { text: content } : {}),
    }));
    let unasked = false;
    await Promise.all(
      graders.map(async (grader) => {
        if (grader.type !== "judge") return;
        const material = { case: c, artifacts: shown, secrets: protectedNeedles(secrets) };
        const outcome = await slots(() =>
          gradeWithEvalJudge(grader, material, ask, { signal, ...(beforeSend ? { beforeSend } : {}) }),
        );
        if (!("grade" in outcome) && !cancel.aborted) return void (unasked = true);
        grades.set(
          grader.id,
          "grade" in outcome
            ? outcome.grade
            : {
                graderId: grader.id,
                verdict: "ungraded",
                reason: "Grading was stopped before the judge answered.",
                ...(outcome.judge ? { judge: outcome.judge } : {}),
              },
        );
      }),
    );
    if (unasked) return undefined;
    // In the suite's order, whatever answered first.
    return graders.map((grader) => grades.get(grader.id)!);
  };
}

/** What the tree's runs treat as protected, as their launch records have it. */
async function protectedIn(orchestrator: Orchestrator, tree: readonly RunState[]): Promise<unknown[]> {
  const secrets: unknown[] = [];
  for (const { run } of tree) secrets.push(...((await orchestrator.stores.execution.getInputs(run.id))?.secrets ?? []));
  return secrets;
}

/**
 * What a run made. When a case gives a prompt an artifact of the name it is to produce (#2472), that
 * one is left out: a prompt that made nothing must not be graded on what it was given. Undefined when
 * the workflow that says which name that is cannot be read: then nothing here can be told apart.
 */
async function madeBy(orchestrator: Orchestrator, { run, artifacts }: RunState): Promise<Artifact[] | undefined> {
  const all = Object.values(artifacts);
  const given = all.filter((a) => a.producedBy.nodeId === "given");
  if (!given.length || unlistedWorkflowKind(run.workflowId) !== "eval-prompt") return all;
  const definition = await orchestrator.stores.workflows
    .get(run.workflowId, run.workflowVersion)
    .catch(() => undefined);
  // A person's own workflow under such an id may have a step of that name.
  if (definition && definition.nodes["given"]?.type !== EVAL_GIVEN_NODE) return all;
  const result = definition && evalPromptResult(definition);
  return result === undefined ? undefined : all.filter((a) => a.name !== result || !given.includes(a));
}

/**
 * Every artifact of the tree; the newest of each name with its body, unless that cannot be read.
 * Undefined when what one of its runs made cannot be told.
 */
async function artifactsOf(orchestrator: Orchestrator, tree: readonly RunState[]): Promise<EvalArtifact[] | undefined> {
  const all: Artifact[] = [];
  for (const state of tree) {
    const made = await madeBy(orchestrator, state);
    if (!made) return undefined;
    all.push(...made);
  }
  return Promise.all(
    [...newestEvalArtifacts(all).values()].map(async (artifact) => {
      const content = await orchestrator.stores.artifacts.content(artifact.id).catch(() => undefined);
      return { ...artifact, ...(content !== undefined ? { content } : {}) };
    }),
  );
}

function limiter(most: number): <T>(work: () => Promise<T>) => Promise<T> {
  let running = 0;
  const waiting: (() => void)[] = [];
  return async (work) => {
    if (running >= most) await new Promise<void>((resolve) => waiting.push(resolve));
    else running++;
    try {
      return await work();
    } finally {
      // Handed on, not given up, so nobody slips in between.
      const next = waiting.shift();
      if (next) next();
      else running--;
    }
  };
}
