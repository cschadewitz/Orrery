/**
 * Testing one prompt template by itself (#2472): the one-step workflow its trials run, and the values
 * a case does not give it.
 *
 * The step is an ordinary agent step that uses the template, so what the agent receives is what any
 * workflow step using it sends. What a grader reads is the step's one deliverable: the artifact kind
 * the template says it `produces`, or `result`.
 */
import { evaluateAst, parseExpression, truthy, type Expr } from "../expr/index.js";
import { describeError, OrreryError } from "../errors.js";
import { ArtifactKindSchema } from "../model/artifact.js";
import type { EvalSuite, EvalTarget } from "../model/evals.js";
import { WorkflowDefinitionSchema, type WorkflowDefinition } from "../model/workflow.js";
import { renderTemplate, type PromptTemplate, type TemplateRegistry } from "../template/index.js";
import { unlistedWorkflowId } from "../workflow/unlisted.js";
import { launchWorkItemProblem } from "../workflow/work-item.js";
import type { ValidationIssue } from "../workflow/validate.js";

export type EvalPromptTarget = Extract<EvalTarget, { template: string }>;
export type EvalTemplates = Pick<TemplateRegistry, "get" | "has" | "packs" | "partials">;

/** The kind of a prompt's result when its template does not name one. */
export const EVAL_PROMPT_RESULT = "result";

const givesWorkItem = (suite: Pick<EvalSuite, "cases">): boolean =>
  suite.cases.some((c) => c.vars["workItem"] !== undefined);

/**
 * The workflow a suite's prompt trials run. The same suite and template make the same definition,
 * under an id nothing lists and nothing but an eval trial may start (`workflow/unlisted.ts`). Every
 * variant runs this one: a pack, a model or a role is chosen by its overrides, as for any run.
 */
export function evalPromptWorkflow(
  target: EvalPromptTarget,
  suite: Pick<EvalSuite, "cases">,
  templates: Pick<TemplateRegistry, "get" | "has">,
): WorkflowDefinition {
  const template = templates.has(target.template) ? templates.get(target.template) : undefined;
  const declared = ArtifactKindSchema.safeParse(template?.produces);
  const kind = declared.success ? declared.data : EVAL_PROMPT_RESULT;
  const definition = WorkflowDefinitionSchema.parse({
    id: "prompt",
    name: `Prompt: ${template?.name ?? target.template}`,
    // A run reads `workItem` from its vars only when its workflow says it takes one.
    ...(givesWorkItem(suite) ? { inputs: { workItem: "The case's work item" } } : {}),
    start: "start",
    nodes: {
      start: { type: "start" },
      prompt: {
        type: "agent",
        agent: target.agent,
        template: target.template,
        produces: [{ kind, path: `.orrery/evals/${kind}.md` }],
      },
      done: { type: "end" },
    },
    edges: [
      { from: "start", to: "prompt" },
      { from: "prompt", to: "done" },
    ],
  });
  return { ...definition, id: unlistedWorkflowId("eval-prompt", JSON.stringify(definition)) };
}

/** What a run supplies by itself. The values stand in for it while a template is checked. */
const FROM_THE_RUN = {
  workspace: { cwd: "/workspace", branch: "branch" },
  run: { id: "run", status: "running" },
  step: { attempt: 1 },
  steps: {},
  now: "1970-01-01T00:00:00.000Z",
  deliverables: [],
  riskMatrix: {},
  memory: "",
};

/**
 * What the suite's cases do not give the template, in any variant's pack. Each case is rendered as
 * its step would be, so a value behind an `{{#if}}` is needed only where that branch is taken. A
 * value that is left out renders as nothing, which is a prompt nobody meant to test.
 */
export function evalPromptIssues(
  target: EvalPromptTarget,
  suite: Pick<EvalSuite, "cases" | "variants">,
  templates: EvalTemplates,
): ValidationIssue[] {
  const issues = new Map<string, ValidationIssue>();
  const add = (path: string, message: string) => void issues.set(`${path} ${message}`, { path, message });
  const used = new Map<string, PromptTemplate>();
  for (const { overrides } of suite.variants) {
    const template = templates.get(target.template, overrides?.templatePack ? { pack: overrides.templatePack } : {});
    used.set(template.id, template);
  }
  const workItems = givesWorkItem(suite);
  suite.cases.forEach(({ vars }, i) => {
    const at = `cases.${i}.vars`;
    if (workItems) {
      const problem =
        vars["workItem"] === undefined
          ? "is missing: when one case gives a work item, all of them must"
          : launchWorkItemProblem(vars["workItem"]);
      if (problem) return add(`${at}.workItem`, problem);
    }
    const context = {
      ...FROM_THE_RUN,
      vars,
      workItem: vars["workItem"],
      iteration: vars["iteration"],
      item: vars["item"],
      index: vars["index"],
      artifacts: {},
      artifactsByKind: {},
      inputs: {},
    };
    for (const template of used.values()) {
      const reads = `the prompt template "${template.id}" reads`;
      const missing = (path: string[], scope: Record<string, unknown>) => {
        const [root, ...rest] = path as [string, ...string[]];
        if (root in FROM_THE_RUN) return;
        const name = path.join(".");
        if (root === "vars" && rest.length) add(`${at}.${rest.join(".")}`, `is missing, and ${reads} it`);
        else if (["workItem", "iteration", "item", "index"].includes(root) && scope[root] === vars[root])
          add(`${at}.${name}`, `is missing, and ${reads} it`);
        // Something an {{#each}} went over: it came from the case, whatever it is called here.
        else if (!(root in context) && scope[root] !== undefined) add(at, `${reads} "${name}", which is missing`);
        else add("target.template", `${reads} "${name}", which a case cannot give`);
      };
      try {
        renderTemplate(template.body, context, {
          partials: templates.partials,
          onExpression: (src, scope, use) =>
            needs(parseExpression(src), scope, use === "condition", (path) => missing(path, scope)),
        });
      } catch (error) {
        // The renderer's own errors name template text only. Any other may quote a value.
        const why = error instanceof OrreryError ? `: ${describeError(error).message}` : "";
        add(`cases.${i}`, `the prompt template "${template.id}" cannot be rendered with it${why}`);
      }
    }
  });
  return [...issues.values()];
}

/** Functions whose first argument may be missing: asking whether it is there is what they are for. */
const ASKS = new Set(["exists", "empty", "bool"]);

/**
 * Report each value `e` reads that is not there. `optional` is a place where missing is an answer:
 * a condition, one side of a comparison, the left of `||`. Only what evaluating it would reach counts.
 * An explicit null is there.
 */
function needs(e: Expr, scope: Record<string, unknown>, optional: boolean, missing: (path: string[]) => void): void {
  const visit = (x: Expr, maybe: boolean) => needs(x, scope, maybe, missing);
  switch (e.t) {
    case "lit":
      return;
    case "ident":
    case "member":
    case "index": {
      const path: string[] = [];
      let root: Expr = e;
      while (root.t === "member" || root.t === "index") {
        if (root.t === "member") path.unshift(root.prop);
        else {
          visit(root.idx, optional);
          const key = evaluateAst(root.idx, scope);
          path.unshift(typeof key === "string" || typeof key === "number" ? String(key) : "?");
        }
        root = root.obj;
      }
      // A path into a function's result or a list: what is missing there is what that was made from.
      if (root.t !== "ident") return visit(root, optional);
      if (!optional && evaluateAst(e, scope) === undefined) missing([root.name, ...path]);
      return;
    }
    case "list":
      return e.items.forEach((x) => visit(x, optional));
    case "call": {
      const [first, fallback] = e.args;
      if (e.fn === "default" && first && fallback) {
        visit(first, true);
        const given = evaluateAst(first, scope);
        if (given === undefined || given === null || given === "") visit(fallback, optional);
        return;
      }
      return e.args.forEach((x, i) => visit(x, i === 0 ? optional || ASKS.has(e.fn) : optional));
    }
    case "unary":
      return visit(e.x, optional || e.op === "!");
    case "cond":
      visit(e.c, true);
      return visit(truthy(evaluateAst(e.c, scope)) ? e.a : e.b, optional);
    case "bin": {
      if (e.op === "&&" || e.op === "||") {
        visit(e.l, true);
        if (truthy(evaluateAst(e.l, scope)) === (e.op === "&&")) visit(e.r, optional);
        return;
      }
      const compares = optional || e.op === "==" || e.op === "!=";
      visit(e.l, compares);
      visit(e.r, compares);
    }
  }
}
