/**
 * What would stop a daemon from starting with a configuration that has not been saved yet (#2603).
 *
 * A change that waits for a restart is not activated here, so nothing checked the workflows and templates it would
 * start with, and a feature turned off under a workflow that uses it left a daemon that could not start. This makes the
 * checks a start makes (`bootstrap`, then `ConfigurationGenerations.initialize`), with the opt-ins the configuration
 * itself has, and changes nothing. No plugin is run: with plugins, what one could register is not judged.
 *
 * It also names what a daemon would start with and never get done (#2688).
 *
 * The messages carry ids and paths only. A parser's own words can hold bytes of the file.
 */
import { readFile } from "node:fs/promises";
import { relative } from "node:path";
import { AgentRegistry } from "@orrery/agents";
import {
  daemonHooks,
  expandPatterns,
  experimentalOptIns,
  featureEnabled,
  hookLoadIssues,
  HOOKS_FLAG_OFF_MESSAGE,
  OrreryError,
  parsePromptTemplate,
  parseWorkflow,
  PEER_COLLABORATION_FLAG,
  releaseAssets,
  START_PROBLEM,
  TemplateRegistry,
  validateWorkflow,
  withProcessOptIns,
  WorkflowRegistry,
  workflowHooks,
  type NodeDef,
  type NodeValidation,
  type OrreryConfig,
} from "@orrery/core";
import { capabilityChecker } from "./capabilities.js";
import { collaborationChecker } from "./peers/collaboration.js";

export interface StartProblem {
  path: string;
  message: string;
}
export interface StartInputs {
  configDir: string;
  keplerTaskDir?: string | undefined;
  /** What is wrong with the configured remotes, one line each; asked for one remote at a time. */
  validateRemotes?: (config: Pick<OrreryConfig, "remotes">) => readonly string[];
  /** Checks a `custom:*` node as a daemon without plugins would. */
  validateCustomNode?: (node: NodeDef) => NodeValidation | undefined;
}

/** How the message starts when nothing could run the consolidation that the configuration turns on. */
const NO_LEARNING_WORKFLOW =
  "Learning from finished requests runs a workflow that the configuration lists under workflows, and";
const problem = (path: string, reason: string): StartProblem => ({ path, message: `${START_PROBLEM}${reason}` });

/** The first reason a daemon could not start with `config`; undefined when the checks find none. */
export async function configurationStartProblem(
  config: OrreryConfig,
  inputs: StartInputs,
): Promise<StartProblem | undefined> {
  const optIns = experimentalOptIns(config);
  const { configDir } = inputs;
  const templates = new TemplateRegistry();
  const workflows = new WorkflowRegistry();
  let assets: Awaited<ReturnType<typeof releaseAssets>>;
  try {
    assets = await releaseAssets(config);
  } catch {
    return problem("workflows", "its workflow and template folders name a release this daemon does not have.");
  }
  for (const kind of ["templates", "workflows"] as const) {
    const named = kind === "templates" ? "prompt template" : "workflow";
    for (const file of await expandPatterns(assets[kind], configDir)) {
      const name = relative(configDir, file);
      let text: string;
      try {
        text = await readFile(file, "utf8");
      } catch {
        return problem(kind, `the ${named} file ${name} cannot be read.`);
      }
      try {
        if (kind === "templates") templates.register(parsePromptTemplate(text, file));
        else withProcessOptIns(optIns, () => workflows.register(parseWorkflow(text, file)));
      } catch (error) {
        return problem(
          kind,
          hooksOff(error)
            ? `the workflow file ${name} has hooks, and the hooks feature is off.`
            : `the ${named} file ${name} is not valid.`,
        );
      }
    }
  }

  const plugins = config.plugins.length > 0;
  let agents: AgentRegistry;
  try {
    agents = AgentRegistry.fromConfig(config, { configDir });
  } catch {
    return problem("agents", "its hosts, agents and roles do not fit together.");
  }
  for (const definition of workflows.list()) {
    const { result, peersOff } = withProcessOptIns(optIns, () => ({
      result: validateWorkflow(definition, {
        checkCollaboration: collaborationChecker(config.collaboration),
        ...(plugins
          ? {}
          : {
              hasTemplate: (id) => templates.has(id),
              hasWorkflow: (id) => workflows.has(id),
              hasAgent: (selector) => agents.canResolve(selector),
              checkCapabilities: capabilityChecker(agents),
              ...(inputs.validateCustomNode ? { validateCustomNode: inputs.validateCustomNode } : {}),
            }),
      }),
      peersOff: !featureEnabled(PEER_COLLABORATION_FLAG),
    }));
    const [first] = result.errors;
    if (first)
      return problem(
        `workflows.${definition.id}`,
        peersOff && first.path.endsWith(".collaboration")
          ? `workflow '${definition.id}' uses peer collaboration, and the ${PEER_COLLABORATION_FLAG} feature is off (${first.path}).`
          : `workflow '${definition.id}' is not valid with it (${first.path}).`,
      );
  }
  for (const remote of config.remotes) {
    const refused = withProcessOptIns(optIns, () => ({
      any: (inputs.validateRemotes?.({ remotes: [remote] }) ?? []).length > 0,
      tailnetOff: remote.tailnet !== undefined && !featureEnabled("tailnet-hosts"),
    }));
    if (refused.any)
      return problem(
        "remotes",
        refused.tailnetOff
          ? `the remote '${remote.id}' is reached over a tailnet, and the tailnet-hosts feature is off.`
          : `the remote '${remote.id}' is not valid.`,
      );
  }
  const learning = config.memory?.consolidate;
  if (
    !plugins &&
    learning?.enabled &&
    !workflows.has(learning.workflow) &&
    withProcessOptIns(optIns, () => featureEnabled("project-memory"))
  )
    return {
      path: "memory.consolidate.workflow",
      message: `${NO_LEARNING_WORKFLOW} '${learning.workflow}' is not one of them. Orrery's own is memory-consolidate.yaml; docs/PROJECT-MEMORY.md says how to add it.`,
    };
  if (daemonHooks(config).length || workflows.list().some((definition) => workflowHooks(definition).length)) {
    const [issue] = await hookLoadIssues({
      config,
      workflows: workflows.list(),
      configDir,
      keplerTaskDir: inputs.keplerTaskDir,
    });
    if (issue) return problem(issue.path, `a hook cannot be used (${issue.path}): ${issue.message}`);
  }
  return undefined;
}

function hooksOff(error: unknown): boolean {
  const issues = error instanceof OrreryError ? error.details?.["issues"] : undefined;
  return (
    Array.isArray(issues) &&
    issues.some((issue: unknown) => (issue as { message?: unknown } | null)?.message === HOOKS_FLAG_OFF_MESSAGE)
  );
}
