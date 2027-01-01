/**
 * What is wrong with a suite (#2464), beyond its format: ids that clash, names that name nothing, and
 * inputs a launch would refuse. Every problem is reported with its path; nothing is thrown.
 *
 * What the workspace holds comes in through the context. A question the context cannot answer is
 * skipped, so a suite can be checked with no workspace at hand.
 */
import { OrreryError } from "../errors.js";
import { parseExpression } from "../expr/index.js";
import type { EvalGrader, EvalSuite, EvalVariant } from "../model/evals.js";
import type { AgentSelector } from "../model/agent.js";
import { sensitiveInputNames, type SubworkflowRef, type WorkflowDefinition } from "../model/workflow.js";
import { validateWorkflowInputs } from "../workflow/inputs.js";
import type { ValidationIssue, ValidationResult } from "../workflow/validate.js";
import { evalAnswersFor, evalTrialCount } from "./plan.js";
import { evalGivenNames, evalPromptIssues, evalPromptWorkflow, type EvalTemplates } from "./prompt.js";

export interface EvalValidationContext {
  /** The definition a launch of this id would run; at `version` when one is named. */
  workflow?: (id: string, version?: string) => WorkflowDefinition | undefined;
  hasTemplate?: (id: string) => boolean;
  hasTemplatePack?: (pack: string) => boolean;
  /**
   * The prompt templates themselves. A suite that tests one needs them to be checked fully: which
   * values its cases leave out, and what its result is called. They answer the two questions above
   * when those are not given.
   */
  templates?: EvalTemplates;
  hasAgent?: (selector: AgentSelector) => boolean;
}

/** What a workflow offers a suite: the questions it may ask a person, and the artifacts it says it makes. */
export interface EvalOffers {
  /**
   * Question node id to the option ids of each question with that id, one set for each: a nested
   * graph may use an id again, and an answer goes to all of them.
   */
  questions: Map<string, Set<string>[]>;
  artifacts: Set<string>;
  /** Some of its work is in another workflow or a plugin, so what it makes is not all listed here. */
  partial: boolean;
}

export function evalOffersOf(definition: WorkflowDefinition): EvalOffers {
  const offers: EvalOffers = { questions: new Map(), artifacts: new Set(), partial: false };
  const nested = (ref: SubworkflowRef | undefined): void => {
    if (!ref) return;
    if ("graph" in ref) walk(ref.graph.nodes);
    else offers.partial = true;
  };
  const walk = (nodes: WorkflowDefinition["nodes"]): void => {
    for (const [id, node] of Object.entries(nodes)) {
      if (node.type === "gate" || (node.type === "decision" && node.source.kind === "human")) {
        // Asking for changes takes a written correction, so it cannot be a fixed answer.
        const options = node.options.map((option) => option.id).filter((o) => o !== node.revision?.actionId);
        offers.questions.set(id, [...(offers.questions.get(id) ?? []), new Set(options)]);
      }
      if (node.type === "agent") {
        for (const spec of node.produces ?? []) offers.artifacts.add(spec.kind).add(spec.name ?? spec.kind);
        if (node.output) offers.artifacts.add(node.output.kind).add(node.output.name ?? id);
        if (node.command) offers.artifacts.add(node.command.kind ?? "command").add(node.command.name ?? id);
        if (node.review) offers.partial = true;
      } else if (node.type === "decision" && node.source.kind === "agent" && node.source.produces) {
        offers.artifacts.add(node.source.produces.kind).add(node.source.produces.name ?? node.source.produces.kind);
      } else if (node.type === "loop") nested(node.body);
      else if (node.type === "parallel") {
        for (const branch of Object.values(node.branches ?? {})) nested(branch);
        nested(node.forEach?.body);
        if (node.forEach?.workflow) offers.partial = true;
      } else if (node.type === "subworkflow" || node.type.startsWith("custom:")) offers.partial = true;
    }
  };
  walk(definition.nodes);
  return offers;
}

const answersTo = (selector: AgentSelector, role: string): boolean =>
  typeof selector === "string" ? selector === role : "role" in selector && selector.role === role;

/** The inputs a case gives a value that a suite, being a plain file, may not hold. A secret's id is no such value. */
export const evalProtectedVars = (definition: WorkflowDefinition, vars: Record<string, unknown>): string[] =>
  sensitiveInputNames(definition.inputSchema).filter(
    (name) => Object.hasOwn(vars, name) && definition.inputSchema?.fields[name]?.type !== "secret",
  );

const artifactsRead = (grader: EvalGrader): string[] =>
  grader.type === "judge" ? grader.artifacts : "artifact" in grader ? [grader.artifact] : [];

export function validateEvalSuite(suite: EvalSuite, context: EvalValidationContext = {}): ValidationResult {
  const { templates } = context;
  const ctx: EvalValidationContext = {
    ...(templates
      ? { hasTemplate: (id) => templates.has(id), hasTemplatePack: (pack) => templates.packs().includes(pack) }
      : {}),
    ...context,
  };
  const errors: ValidationIssue[] = [];
  const warnings: ValidationIssue[] = [];
  const error = (path: string, message: string) => void errors.push({ path, message });
  const warn = (path: string, message: string) => void warnings.push({ path, message });

  const unique = (items: readonly { id: string }[], path: string, taken: ReadonlySet<string> = new Set()) => {
    const seen = new Set(taken);
    items.forEach(({ id }, i) => {
      if (seen.has(id)) error(`${path}.${i}.id`, `"${id}" is used twice`);
      seen.add(id);
    });
  };
  unique(suite.cases, "cases");
  unique(suite.variants, "variants");
  unique(suite.graders, "graders");
  const suiteGraders = new Set(suite.graders.map((g) => g.id));
  suite.cases.forEach((c, i) => unique(c.graders, `cases.${i}.graders`, suiteGraders));

  const planned = evalTrialCount(suite);
  if (planned > suite.limits.maxTrials)
    error(
      "limits.maxTrials",
      `the suite plans ${planned} trials (${suite.cases.length} cases x ${suite.variants.length} variants x ` +
        `${suite.repeats} repeats), more than ${suite.limits.maxTrials}`,
    );
  if (suite.workspace === "shared" && suite.limits.concurrency > 1)
    error("limits.concurrency", "trials in a shared workspace run one at a time: set it to 1");

  suite.cases.forEach((c, i) => {
    if (![...suite.graders, ...c.graders].some((g) => g.required))
      error(`cases.${i}.graders`, `nothing decides whether "${c.id}" passes: it needs a required grader`);
    if (c.gitRef && suite.workspace === "shared")
      error(`cases.${i}.gitRef`, "a shared workspace cannot be moved to another branch or tag");
  });

  // -------------------------------------------------------------- variants
  const template = "template" in suite.target ? suite.target : undefined;
  if (template) {
    if (ctx.hasTemplate && !ctx.hasTemplate(template.template))
      error("target.template", `no prompt template is called "${template.template}"`);
    if (ctx.hasAgent && !ctx.hasAgent(template.agent)) error("target.agent", "no agent answers to this");
  }
  if (!template)
    suite.cases.forEach((c, i) => {
      if (c.artifacts) error(`cases.${i}.artifacts`, "only a case that tests a prompt template gives artifacts");
    });
  const definitions = new Map<string, { definition: WorkflowDefinition; offers: EvalOffers }>();
  if (template && templates?.has(template.template)) {
    const definition = evalPromptWorkflow(template, suite, templates);
    // It is all here, and a grader may also read what the cases give.
    const offers = { ...evalOffersOf(definition), partial: false };
    for (const name of evalGivenNames(suite)) offers.artifacts.add(name);
    definitions.set("template", { definition, offers });
    errors.push(...evalPromptIssues(template, suite, templates));
  }
  const missing = new Set<string>();
  const definitionOf = (variant: EvalVariant, path: string) => {
    const own = variant.workflow;
    const wanted =
      own ?? ("workflow" in suite.target ? { id: suite.target.workflow, version: suite.target.version } : undefined);
    if (!wanted || !ctx.workflow) return undefined;
    const key = JSON.stringify([wanted.id, wanted.version ?? null]);
    const known = definitions.get(key);
    if (known) return known;
    const definition = ctx.workflow(wanted.id, wanted.version);
    if (!definition) {
      // The target is every such variant's problem: said once, where it is written.
      if (!missing.has(key))
        error(
          own ? path : "target.workflow",
          `no workflow is called "${wanted.id}"${wanted.version === undefined ? "" : ` at version "${wanted.version}"`}`,
        );
      missing.add(key);
      return undefined;
    }
    const entry = { definition, offers: evalOffersOf(definition) };
    definitions.set(key, entry);
    return entry;
  };

  const same = new Map<string, string>();
  suite.variants.forEach((variant, i) => {
    const path = `variants.${i}`;
    if (variant.workflow && template) error(`${path}.workflow`, "a prompt template is the target, not a workflow");
    else definitionOf(variant, `${path}.workflow`);
    const pack = variant.overrides?.templatePack;
    if (pack !== undefined && ctx.hasTemplatePack && !ctx.hasTemplatePack(pack))
      error(`${path}.overrides.templatePack`, `no template pack is called "${pack}"`);
    else if (
      pack !== undefined &&
      template &&
      templates?.has(template.template) &&
      !templates.has(`${pack}/${template.template}`)
    )
      warn(`${path}.overrides.templatePack`, `changes nothing: "${pack}" has no "${template.template}" of its own`);
    for (const [role, agent] of Object.entries(variant.overrides?.roles ?? {}))
      if (ctx.hasAgent && !ctx.hasAgent({ id: agent }))
        error(`${path}.overrides.roles.${role}`, `no agent is called "${agent}"`);
      else if (template && !answersTo(template.agent, role))
        warn(`${path}.overrides.roles.${role}`, "changes nothing: the target's agent is not this role");
    // Keyed by agent. Only an agent knows which models it takes, so a model's own name is not checked.
    const model = variant.overrides?.model;
    if (model === "") error(`${path}.overrides.model`, "is needed");
    for (const [agent, name] of Object.entries(typeof model === "object" ? model : {})) {
      if (name === "") error(`${path}.overrides.model.${agent}`, "is needed");
      if (ctx.hasAgent && !ctx.hasAgent({ id: agent }))
        error(`${path}.overrides.model.${agent}`, `no agent is called "${agent}"`);
    }
    const item = variant.overrides?.itemWorkflow;
    if (item !== undefined && ctx.workflow && !ctx.workflow(item))
      error(`${path}.overrides.itemWorkflow`, `no workflow is called "${item}"`);
    const what = JSON.stringify([variant.workflow ?? null, variant.overrides ?? {}]);
    const twin = same.get(what);
    // Allowed: two identical variants show how much results vary by themselves.
    if (twin !== undefined) warn(path, `"${variant.id}" is the same as "${twin}"`);
    else same.set(what, variant.id);
  });

  // --------------------------------------------------------------- graders
  const produced = [...definitions.values()].map((d) => d.offers);
  const canTell = produced.length > 0 && produced.every((o) => !o.partial);
  const checkGrader = (grader: EvalGrader, path: string) => {
    if (grader.type === "text" && grader.matches !== undefined)
      try {
        new RegExp(grader.matches);
      } catch {
        error(`${path}.matches`, "is not a regular expression");
      }
    if (grader.type === "expression")
      try {
        parseExpression(grader.when);
      } catch (e) {
        error(`${path}.when`, e instanceof OrreryError ? e.message : "is not an expression");
      }
    if (grader.type === "judge" && ctx.hasAgent && !ctx.hasAgent(grader.agent))
      error(`${path}.agent`, "no agent answers to this");
    if (canTell)
      for (const name of artifactsRead(grader))
        if (!produced.some((o) => o.artifacts.has(name)))
          warn(path, `no step of the workflow says it makes an artifact called "${name}"`);
  };
  suite.graders.forEach((g, i) => checkGrader(g, `graders.${i}`));
  suite.cases.forEach((c, i) => c.graders.forEach((g, j) => checkGrader(g, `cases.${i}.graders.${j}`)));

  // --------------------------------------------------- answers and inputs
  const checkAnswers = (answers: Record<string, string>, path: string) => {
    if (!produced.length) return;
    for (const [node, option] of Object.entries(answers)) {
      const asking = produced.filter((o) => o.questions.has(node));
      if (!asking.length) {
        const message = `no step called "${node}" asks a person`;
        if (canTell) error(`${path}.${node}`, message);
        else warn(`${path}.${node}`, `${message} in this workflow itself`);
      } else {
        // Every variant's, and every nested one's: which of them a trial meets is not known here.
        const questions = asking.flatMap((o) => o.questions.get(node)!);
        const lacking = questions.filter((options) => !options.has(option)).length;
        if (lacking === questions.length) error(`${path}.${node}`, `"${option}" is not one of its options`);
        else if (lacking)
          error(
            `${path}.${node}`,
            `"${option}" is an option of only some of the ${questions.length} questions called "${node}"`,
          );
      }
    }
  };
  checkAnswers(suite.answers, "answers");
  suite.cases.forEach((c, i) => {
    checkAnswers(c.answers, `cases.${i}.answers`);
    const said = new Set<string>();
    for (const { definition, offers } of definitions.values()) {
      const add = (list: "error" | "warn", path: string, message: string) => {
        // Two versions of one workflow usually have the same problem with the same case.
        if (said.has(`${path} ${message}`)) return;
        said.add(`${path} ${message}`);
        (list === "error" ? error : warn)(path, message);
      };
      const { validation } = validateWorkflowInputs(definition, c.vars);
      for (const issue of validation.errors) add("error", `cases.${i}.${issue.path}`, issue.message);
      for (const issue of validation.warnings) add("warn", `cases.${i}.${issue.path}`, issue.message);
      // A suite is a plain file and its journal keeps a copy, so neither may hold a protected value.
      for (const name of evalProtectedVars(definition, c.vars))
        add("error", `cases.${i}.vars.${name}`, "is a protected input, so its value cannot be written in a suite");
      const answers = evalAnswersFor(suite, c);
      for (const node of offers.questions.keys())
        if (!Object.hasOwn(answers, node))
          add("warn", `cases.${i}.answers`, `a trial that reaches "${node}" stops there: it has no answer`);
    }
  });

  return { ok: errors.length === 0, errors, warnings };
}
