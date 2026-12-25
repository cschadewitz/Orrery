/**
 * `orrery eval ...` - check a workspace's eval suites and see what one would run (#2473). The commands
 * for experiments are in eval-run.ts.
 * Incubating: behind the `evals` flag (ADR 0017).
 *
 *   eval list [--json]                  the suites in evals/, and the files there that are not one
 *   eval validate [<suite>...] [--json] check suites against this workspace; every one by default
 *   eval plan <suite> [--json]          the trials an experiment would run, in order
 *
 * A suite is named by its id or by its file. None of these needs a daemon, launches a trial or an
 * agent, or itself writes to the workspace or its store. That is why the configuration is loaded
 * without adopting a store from before the rename to Orrery, which moves a directory.
 *
 * That is not "runs no code". `validate` and `plan` load the configuration's plugins, as `orrery
 * validate` does, because a plugin may register the workflow, template or agent a suite names. A
 * plugin is JavaScript the workspace already trusts and can do whatever this process can, so
 * neither command is for inspecting a workspace nobody trusts. `list` reads only the configuration
 * and the suite files, and loads no plugin.
 */
import { basename, extname, relative, resolve } from "node:path";
import { AgentRegistry } from "@orrery/agents";
import {
  consoleLogger,
  EVAL_LIMITS,
  evalSuiteRevision,
  evalTrialCount,
  EVALS_FLAG,
  featureEnabled,
  loadEvalSuites,
  loadTemplates,
  loadWorkflows,
  OrreryError,
  passRateDifferenceInterval,
  planEvalTrials,
  validateEvalSuite,
  type AgentSelector,
  type EvalGrader,
  type EvalSuite,
  type TemplateRegistry,
  type WorkflowRegistry,
  type EvalSuiteFile,
  type EvalTarget,
  type EvalValidationContext,
  type OrreryConfig,
  type ValidationIssue,
  type WorkflowDefinition,
} from "@orrery/core";
import { builtinExecutors, PlanService } from "@orrery/engine";
import { FileWorkflowVersionStore, memoryStores } from "@orrery/store";
import { loadConfig, loadPlugins, releaseAssets } from "../bootstrap.js";
import type { CommandContext } from "./index.js";
import { EXPERIMENT_COMMANDS, type EvalRunDeps } from "./eval-run.js";
import { inertJson, inertLine } from "./ui.js";

export const EVAL_HELP =
  "eval <list|validate|plan|run|show|resume|cancel|grade|case> ...  Evals (incubating, flag evals): run a suite of cases against several versions of a workflow and compare them.";

export const EVAL_USAGE = `Incubating: needs ORRERY_INCUBATING=evals. Every command takes --json.

  eval list                      the suites in evals/ beside the configuration file
  eval validate [<suite>...]     check suites, all of them by default, against this workspace
  eval plan <suite>              the trials an experiment would run, in order; launches none
  eval run <suite> [--yes] [--min-pass-rate <0-1>] [--not-worse]
                                 show what will run and be sent, ask, then run it and report
  eval show [<experiment>] [--min-pass-rate <0-1>] [--not-worse]
                                 one experiment's report, as Markdown; or every experiment
  eval resume <experiment>       go on with one that Orrery stopped in the middle of
  eval cancel <experiment>       end one; if another process runs it, that one stops it
  eval grade <experiment> [<trial>...] [--yes]
                                 grade finished trials again, without running them again
  eval case <run> [--suite <suite>]
                                 print a finished run as a case to add to a suite

Name a suite by its id or its path. Trials are real runs: they use your agents and cost money.
A suite's cost limit starts no more trials once that much is reported. It is not a cap on the bill:
what is already under way goes on, agents report only estimates, or nothing, and a judge's call
that is cut off may be charged and made again.
run asks before it starts; without a terminal it needs --yes. Ctrl-C cancels the experiment.
run and grade say which judges' agents are sent what before anything is sent. Only the person who
started an experiment can resume, cancel or grade it.

list, validate, plan and show launch no trial or agent, and Orrery itself changes no file.
validate and plan do run code: they load the plugins your configuration names, as orrery validate
does, because a plugin may add the workflows, templates or agents a suite uses. Use them only in a
workspace you trust. A role in a plan is the agent your configuration gives it now; run looks it up
again. Neither can tell whether an agent accepts a model's name.

--min-pass-rate and --not-worse judge every variant but the baseline, or the only one there is.
--min-pass-rate compares the rate seen, out of all planned trials. A trial with no pass or fail
(ungraded, needs a person, never ran) could have gone either way: if that decides it, the answer is
"not clear". --not-worse asks the report whether a variant is worse than the baseline.
Exit, for run, resume and show:
  0  done, and what you asked for holds (without those options: the experiment is complete)
  1  the suite is invalid, you said no, or the command could not run
  2  a pass rate is too low, or a variant is worse
  4  not clear: the trials cannot tell
  5  incomplete: cancelled, stopped, still running or over its cost limit
show without those options exits 0 whatever the experiment's state.
`;

/** A suite file as this command reports it: `file` is relative to the configuration's directory. */
interface Checked {
  file: string;
  suite?: EvalSuite;
  /** The suite's judges, once it has no errors. */
  judges?: PlannedJudge[];
  errors: ValidationIssue[];
  warnings: ValidationIssue[];
}

/** What is wrong with a file that holds no suite, as issues. */
export function fileIssues(error: OrreryError): ValidationIssue[] {
  const issues = error.details?.issues;
  return Array.isArray(issues) && issues.length
    ? (issues as ValidationIssue[])
    : [{ path: "", message: error.message }];
}

const stemOf = (file: string): string => basename(file, extname(file));

/** The files `name` means: a path, or a suite's id. Two files with one id are both meant, and both invalid. */
export function named(ctx: CommandContext, found: EvalSuiteFile[], name: string): EvalSuiteFile[] {
  const path = resolve(ctx.cwd, name);
  const byPath = found.filter((f) => resolve(f.file) === path);
  const matches = byPath.length ? byPath : found.filter((f) => stemOf(f.file) === name);
  if (!matches.length)
    throw new OrreryError("EVAL_INVALID", `no suite in evals/ is called '${inertLine(name, 200)}'`, {
      known: found.map((f) => stemOf(f.file)),
    });
  return matches;
}

/** Every workflow version a suite names. Only these are looked up in the store. */
function versionsNamed(suites: readonly EvalSuite[]): { id: string; version: string }[] {
  return suites.flatMap((suite) => [
    ...("workflow" in suite.target && suite.target.version !== undefined
      ? [{ id: suite.target.workflow, version: suite.target.version }]
      : []),
    ...suite.variants.flatMap(({ workflow }) =>
      workflow?.version === undefined ? [] : [{ id: workflow.id, version: workflow.version }],
    ),
  ]);
}

interface WorkspaceContext extends EvalValidationContext {
  /** The agent a selector means here, by the configuration's own roles. A judge ignores a variant's. */
  agentId: (selector: AgentSelector) => string;
}

/** What loaded definitions offer a suite: the same ones a launch finds. */
export async function contextFrom(
  { templates, workflows, agents }: { templates: TemplateRegistry; workflows: WorkflowRegistry; agents: AgentRegistry },
  storeDir: string,
  suites: readonly EvalSuite[],
): Promise<WorkspaceContext> {
  // A launch finds a named version among those earlier runs kept, then in the workspace's files.
  const kept = new FileWorkflowVersionStore(storeDir);
  const versions = new Map<string, WorkflowDefinition>();
  for (const { id, version } of versionsNamed(suites)) {
    const definition = await kept.get(id, version);
    if (definition) versions.set(JSON.stringify([id, version]), definition);
  }
  return {
    workflow: (id, version) => {
      const live = workflows.has(id) ? workflows.get(id) : undefined;
      if (version === undefined) return live;
      return versions.get(JSON.stringify([id, version])) ?? (live?.version === version ? live : undefined);
    },
    hasTemplate: (id) => templates.has(id),
    hasTemplatePack: (pack) => templates.packOverrides(pack).length > 0,
    hasAgent: (selector) => agents.canResolve(selector),
    agentId: (selector) => agents.resolve(selector).agent.id,
  };
}

/** Everything this workspace offers a suite, loaded as a launch loads it, with nothing started. */
async function workspaceContext(
  ctx: CommandContext,
  config: OrreryConfig,
  configDir: string,
  suites: readonly EvalSuite[],
): Promise<WorkspaceContext> {
  const assets = await releaseAssets(config);
  const templates = await loadTemplates(assets.templates, configDir);
  const workflows = await loadWorkflows(assets.workflows, configDir);
  const agents = AgentRegistry.fromConfig(config, { configDir });
  await loadPlugins(
    config,
    configDir,
    {
      executors: builtinExecutors(),
      templates,
      workflows,
      agents,
      // Nothing runs, so what a plugin registers against is in memory.
      plan: new PlanService({ stores: memoryStores() }),
      setHumanInput() {},
      setWorkspaceProvider() {},
    },
    consoleLogger((ctx.flags["log-level"] as never) ?? "warn"),
  );
  return contextFrom({ templates, workflows, agents }, resolve(configDir, config.storeDir), suites);
}

async function check(
  ctx: CommandContext,
  config: OrreryConfig,
  configDir: string,
  files: readonly EvalSuiteFile[],
): Promise<Checked[]> {
  const suites = files.flatMap((f) => ("suite" in f ? [f.suite] : []));
  // With no readable suite there is nothing to check against the workspace, so it is not loaded.
  const context = suites.length ? await workspaceContext(ctx, config, configDir, suites) : undefined;
  return files.map((f) => {
    const file = relative(configDir, f.file);
    if (!("suite" in f)) return { file, errors: fileIssues(f.error), warnings: [] };
    const { errors, warnings } = validateEvalSuite(f.suite, context);
    const judges = context && !errors.length ? { judges: judgesOf(f.suite, context.agentId) } : {};
    return { file, suite: f.suite, errors, warnings, ...judges };
  });
}

export function printIssues(ctx: CommandContext, { errors, warnings }: Pick<Checked, "errors" | "warnings">): void {
  const line = (level: string, issue: ValidationIssue) =>
    ctx.out(`     ${level} ${issue.path ? `${inertLine(issue.path)}: ` : ""}${inertLine(issue.message)}`);
  for (const issue of errors) line("error  ", issue);
  for (const issue of warnings) line("warning", issue);
}

export const heading = (c: Checked): string =>
  `${c.errors.length ? "FAIL" : "OK  "} ${c.suite?.id ?? inertLine(stemOf(c.file), 80)} (${inertLine(c.file)})`;

const targetText = (target: EvalTarget): string =>
  "workflow" in target
    ? `workflow ${inertLine(target.workflow, 80)}${target.version === undefined ? "" : ` version ${inertLine(target.version, 80)}`}`
    : `template ${inertLine(target.template, 80)}`;

export const counted = (n: number, noun: string): string => `${n} ${noun}${n === 1 ? "" : "s"}`;

/** `3 cases x 2 variants x 5 repeats = 30 trials`. */
export const trialsText = (suite: EvalSuite): string =>
  `${counted(suite.cases.length, "case")} x ${counted(suite.variants.length, "variant")} x ${counted(suite.repeats, "repeat")} = ${counted(evalTrialCount(suite), "trial")}`;

function durationText(ms: number): string {
  const parts = [
    [Math.floor(ms / 3_600_000), "h"],
    [Math.floor(ms / 60_000) % 60, "m"],
    [(ms % 60_000) / 1000, "s"],
  ] as const;
  return parts
    .filter(([n]) => n > 0)
    .map(([n, unit]) => `${n}${unit}`)
    .join(" ");
}

/** A judge of this suite, and what it will be sent. `caseId` when only that case's trials meet it. */
export interface PlannedJudge {
  graderId: string;
  caseId?: string;
  /** As the suite names it. */
  agent: AgentSelector;
  /** The agent that is in the configuration as it is now. An experiment resolves it again when it starts. */
  agentId: string;
  /** The model it is configured with, where that was looked up. */
  model?: string;
  artifacts: string[];
  /** What it is sent besides those artifacts. */
  alsoSent: typeof JUDGE_ALSO_SENT;
}

/** What every judge is asked with (#2468), besides the artifacts its grader names. */
const JUDGE_ALSO_SENT = ["rubric", "case.id", "case.description", "case.vars", "case.expected"] as const;

/** Every judge grader. Starting the experiment is what allows all of this to go to that agent's model. */
export function judgesOf(suite: EvalSuite, agentId: (selector: AgentSelector) => string): PlannedJudge[] {
  const judges = (graders: readonly EvalGrader[], caseId?: string): PlannedJudge[] =>
    graders.flatMap((g) =>
      g.type === "judge"
        ? [
            {
              graderId: g.id,
              ...(caseId === undefined ? {} : { caseId }),
              agent: g.agent,
              agentId: agentId(g.agent),
              artifacts: g.artifacts,
              alsoSent: JUDGE_ALSO_SENT,
            },
          ]
        : [],
    );
  return [...judges(suite.graders), ...suite.cases.flatMap((c) => judges(c.graders, c.id))];
}

const agentText = ({ agent, agentId }: PlannedJudge): string =>
  `${inertLine(agentId, 80)}${typeof agent === "object" && "role" in agent ? ` (role ${inertLine(agent.role, 80)}, as configured now)` : ""}`;

function list(ctx: CommandContext, configDir: string, found: readonly EvalSuiteFile[]): void {
  if (ctx.flags.json === true) {
    const suites = found.map((f) => {
      const file = relative(configDir, f.file);
      if (!("suite" in f)) return { file, errors: fileIssues(f.error) };
      const { id, name, target, cases, variants, repeats } = f.suite;
      return {
        file,
        id,
        ...(name === undefined ? {} : { name }),
        revision: evalSuiteRevision(f.suite),
        target,
        cases: cases.length,
        variants: variants.map((v) => v.id),
        repeats,
        trials: evalTrialCount(f.suite),
      };
    });
    ctx.out(inertJson({ suites }));
    return;
  }
  if (!found.length) ctx.out("no eval suites in evals/");
  for (const f of found)
    if ("suite" in f)
      ctx.out(
        `${f.suite.id}  ${targetText(f.suite.target)}  ${trialsText(f.suite)}${f.suite.name === undefined ? "" : `  ${inertLine(f.suite.name, 120)}`}`,
      );
    else {
      ctx.out(`FAIL ${inertLine(relative(configDir, f.file))}`);
      printIssues(ctx, { errors: fileIssues(f.error), warnings: [] });
    }
}

/**
 * How many repeats the suite needs before the report could call any variant better, when it has fewer:
 * even the clearest result, where one variant always passes and the other never does, could then be
 * chance. Undefined when it has enough, or when no variant would be called better anyway.
 */
export function repeatsNeeded({ cases, variants, repeats, workspace }: EvalSuite): number | undefined {
  const comparisons = variants.length - 1;
  if (!comparisons || workspace === "shared") return undefined;
  const enough = (trials: number) =>
    passRateDifferenceInterval(
      cases.map(() => ({ passes: trials, trials, basePasses: 0, baseTrials: trials })),
      comparisons,
    ).low > 0;
  let needed = repeats;
  while (!enough(needed) && needed < EVAL_LIMITS.repeats) needed++;
  return needed === repeats ? undefined : needed;
}

/** What a person is shown before an experiment, by `plan` and by `run`: all but the trials themselves. */
export function printSummary(
  ctx: CommandContext,
  suite: EvalSuite,
  judges: PlannedJudge[],
  warnings: ValidationIssue[],
): void {
  const { limits } = suite;
  ctx.out(`${suite.id}${suite.name === undefined ? "" : `  ${inertLine(suite.name, 120)}`}`);
  ctx.out(`  target     ${targetText(suite.target)}`);
  ctx.out(`  variants   ${suite.variants.map((v, i) => (i ? v.id : `${v.id} (baseline)`)).join(", ")}`);
  ctx.out(`  trials     ${trialsText(suite)}`);
  ctx.out(
    `  workspace  ${suite.workspace === "shared" ? "shared: trials run in the workspace itself, one at a time" : "isolated: each trial has its own checkout"}`,
  );
  ctx.out(
    `  limits     ${limits.concurrency} at once, ${durationText(limits.trialTimeoutMs)} a trial, ${limits.maxCostUsd === undefined ? "no cost limit" : `no new trial once $${limits.maxCostUsd} is reported`}`,
  );
  for (const j of judges)
    ctx.out(
      `  judge      ${j.graderId}${j.caseId === undefined ? "" : ` (case ${j.caseId})`}: agent ${agentText(j)}${j.model === undefined ? "" : `, model ${inertLine(j.model, 80)},`} is sent each trial's ${j.artifacts.map((a) => inertLine(a, 200)).join(", ")}`,
    );
  if (judges.length) {
    ctx.out(
      "             each judge is also sent its rubric and the case: its description, inputs and expected result",
    );
    ctx.out(
      "  note       a judge's call that is cut off, by a stop or by another process taking over, may be charged and made again, so the reported cost is not a cap on the bill",
    );
  }
  if (suite.workspace === "shared" && suite.variants.length > 1)
    ctx.out(
      "  note       results will be counts and rates only: in a shared workspace no variant is called better or worse",
    );
  const needed = repeatsNeeded(suite);
  if (needed !== undefined)
    ctx.out(
      `  note       too few trials to call any variant better or worse, however clear the result: that takes at least ${needed} repeats with ${counted(suite.cases.length, "case")}`,
    );
  printIssues(ctx, { errors: [], warnings });
}

function printPlan(ctx: CommandContext, suite: EvalSuite, judges: PlannedJudge[], warnings: ValidationIssue[]): void {
  printSummary(ctx, suite, judges, warnings);
  ctx.out("");
  const trials = planEvalTrials(suite);
  const width = String(trials.length).length;
  trials.forEach((t, i) => ctx.out(`  ${String(i + 1).padStart(width)}  ${t.trialId}`));
  ctx.out("");
  ctx.out("no trial was started");
}

export async function evalCommand(ctx: CommandContext, deps: EvalRunDeps = {}): Promise<number> {
  if (!featureEnabled(EVALS_FLAG))
    throw new OrreryError(
      "NOT_SUPPORTED",
      "evals are off: they are incubating; set ORRERY_INCUBATING=evals to try them",
    );
  const [sub = "list", ...names] = ctx.positionals;
  const experiments = EXPERIMENT_COMMANDS[sub];
  if (experiments) return experiments(ctx, names, deps);
  if (!["list", "validate", "plan"].includes(sub))
    throw new OrreryError("CONFIG_INVALID", `unknown eval command '${inertLine(sub, 40)}'; see orrery eval --help`);
  if (sub === "list" && names.length) throw new OrreryError("CONFIG_INVALID", "eval list takes no arguments");
  if (sub === "plan" && names.length !== 1)
    throw new OrreryError("CONFIG_INVALID", "eval plan needs one suite: its id or its file");

  const { config, configDir: dir } = await loadConfig(ctx.cwd, ctx.configPath, { adoptStoreDir: false });
  const configDir = resolve(dir);
  const found = await loadEvalSuites(configDir);
  if (sub === "list") {
    list(ctx, configDir, found);
    return 0;
  }

  const chosen = names.length ? [...new Set(names.flatMap((name) => named(ctx, found, name)))] : found;
  const checked = await check(ctx, config, configDir, chosen);
  const ok = checked.every((c) => !c.errors.length);
  const json = ctx.flags.json === true;

  if (sub === "validate") {
    if (json)
      ctx.out(
        inertJson({
          ok,
          suites: checked.map(({ file, suite, errors, warnings }) => ({
            file,
            ...(suite ? { id: suite.id, revision: evalSuiteRevision(suite) } : {}),
            ok: !errors.length,
            errors,
            warnings,
          })),
        }),
      );
    else if (!checked.length) ctx.out("no eval suites in evals/");
    else
      for (const c of checked) {
        ctx.out(heading(c));
        printIssues(ctx, c);
      }
    return ok ? 0 : 1;
  }

  const { suite } = checked[0]!;
  if (!ok || !suite) {
    // An invalid suite has no plan: an experiment would refuse it before the first trial.
    if (json)
      ctx.out(
        inertJson({
          ok: false,
          suites: checked.map(({ file, errors, warnings }) => ({ file, errors, warnings })),
        }),
      );
    else
      for (const c of checked) {
        ctx.out(heading(c));
        printIssues(ctx, c);
      }
    return 1;
  }
  const { warnings, file, judges = [] } = checked[0]!;
  if (json)
    ctx.out(
      inertJson({
        ok: true,
        file,
        id: suite.id,
        revision: evalSuiteRevision(suite),
        target: suite.target,
        baseline: suite.variants[0]!.id,
        workspace: suite.workspace,
        limits: suite.limits,
        // Only when the suite has fewer than a comparison takes.
        repeatsNeeded: repeatsNeeded(suite),
        judges,
        warnings,
        trials: planEvalTrials(suite),
      }),
    );
  else printPlan(ctx, suite, judges, warnings);
  return 0;
}
