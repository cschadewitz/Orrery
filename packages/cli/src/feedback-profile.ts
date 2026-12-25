/**
 * The execution profile check `orrery triggers enroll` runs (#449; experimental flag
 * `feedback-triggers`, #1852), against this workspace's config: `checkFeedbackProfile` over the
 * configured agent, workflow, workspace and the agent's effective permission policy (config,
 * every sidecar, defaults).
 *
 * It reads only. It writes no permission rule: the binding's `prepare` and `verify` vectors run
 * on a grant scoped to the one trigger execution (`feedbackTrustedCommand` in @orrery/engine),
 * never on a standing rule in the agent's shared policy.
 */
import { loadEffectivePermissionPolicy, permissionPolicyPath } from "@orrery/agents";
import { loadWorkflows, OrreryError, type FeedbackArgv, type OrreryConfig } from "@orrery/core";
import {
  checkFeedbackProfile,
  workflowRevision,
  type FeedbackProfileCheck,
  type FeedbackProfileInput,
} from "@orrery/engine";
import { loadConfig, releaseAssets } from "./bootstrap.js";

type Vectors = { prepare?: FeedbackArgv; verify: readonly FeedbackArgv[] };

async function profileInput(
  config: OrreryConfig,
  configDir: string,
  request: { workflowId: string; agentId: string } & Vectors,
  platform: NodeJS.Platform,
): Promise<FeedbackProfileInput> {
  const agent = config.agents.find((a) => a.id === request.agentId);
  const assets = await releaseAssets(config);
  const workflows = await loadWorkflows(assets.workflows, configDir);
  const definition = workflows.list().find((w) => w.id === request.workflowId);
  const policy = agent
    ? await loadEffectivePermissionPolicy(agent, [permissionPolicyPath(configDir)])
    : { default: "ask" as const, rules: [] };
  return {
    platform,
    workspace: config.workspace,
    agentId: request.agentId,
    agent,
    workflow: definition ? { id: definition.id, revision: workflowRevision(definition) } : undefined,
    policy,
    ...(request.prepare ? { prepare: request.prepare } : {}),
    verify: request.verify,
  };
}

/**
 * Where the workflow and its template come from when the config does not name them (#2325): a
 * managed server ships them under `${ORRERY_RELEASE}`, the desktop package beside the app.
 */
const WORKFLOW_HINT =
  "the workflow is not configured (add the shipped workflows/address-feedback.yaml and " +
  "templates/feedback/address.md to the config's workflows: and templates:; a managed server " +
  "ships them under ${ORRERY_RELEASE}, the Linux desktop package under " +
  '/opt/Orrery/resources/starters; see docs/feedback-triggers.md, "Setting up a host")';

function refused(problems: readonly string[]): OrreryError {
  problems = problems.map((p) => (p === "the workflow is not configured" ? WORKFLOW_HINT : p));
  return new OrreryError(
    "CONFIG_INVALID",
    `the execution profile is not the one feedback triggers accept (profile-unsupported): ${problems.join("; ")}`,
    { reason: "profile-unsupported", problems: [...problems] },
  );
}

/** The profile check for a workspace: checks and digests the profile as the config reads now. */
export function workspaceProfileCheck(
  cwd: string,
  configPath: string | undefined,
  platform: NodeJS.Platform = process.platform,
): FeedbackProfileCheck {
  return async (request) => {
    const { config, configDir } = await loadConfig(cwd, configPath);
    const result = checkFeedbackProfile(await profileInput(config, configDir, request, platform));
    if (!result.ok) throw refused(result.problems);
    return { profileDigest: result.profileDigest };
  };
}
