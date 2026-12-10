/**
 * The execution profile check `orrery triggers enroll` runs (#449; incubating flag
 * `feedback-triggers`, #1852), against this workspace's config: `checkFeedbackProfile` over the
 * configured agent, workflow, workspace and the agent's effective permission policy (config,
 * every sidecar, defaults).
 *
 * Enrollment writes the one explicit allow rule each `prepare` and `verify` vector needs into the
 * agent's `permissions.rules` in the config, once, so that the command steps run without a
 * person and nothing else is allowed. It does so only when the profile would be accepted with
 * them, under the config writer's lock (`<file>.lock`, the one `config.set` takes) and only if the
 * file is still the revision it was read at (`CONFIG_STALE` otherwise). YAML is edited as a
 * document, so comments and layout stay as they were. Rules already present are not repeated.
 */
import { createHash, randomUUID } from "node:crypto";
import { open, readFile, rename, rm, stat } from "node:fs/promises";
import { dirname } from "node:path";
import { isMap, isSeq, parse as parseYaml, parseDocument, type YAMLMap } from "yaml";
import { loadEffectivePermissionPolicy, permissionPolicyPaths } from "@orrery/agents";
import {
  loadWorkflows,
  OrreryError,
  parseOrreryConfig,
  type FeedbackArgv,
  type OrreryConfig,
  type PermissionRule,
} from "@orrery/core";
import {
  canonicalJson,
  checkFeedbackProfile,
  feedbackCommandAllowRule,
  workflowRevision,
  type FeedbackProfileCheck,
  type FeedbackProfileInput,
} from "@orrery/engine";
import { CONFIG_FILE_LOCK, withFileLock } from "@orrery/store";
import { loadConfig, releaseAssets } from "./bootstrap.js";

type Vectors = { prepare?: FeedbackArgv; verify: readonly FeedbackArgv[] };

const sameRule = (a: PermissionRule, b: unknown) => canonicalJson(a) === canonicalJson(b);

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
    ? await loadEffectivePermissionPolicy(agent, permissionPolicyPaths(configDir))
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

function refused(problems: readonly string[]): OrreryError {
  return new OrreryError(
    "CONFIG_INVALID",
    `the execution profile is not the one feedback triggers accept (profile-unsupported): ${problems.join("; ")}`,
    { reason: "profile-unsupported", problems: [...problems] },
  );
}

/** Add `rules` to agent `agentId`'s `permissions.rules` in the config text, keeping everything else. */
export function addAgentRules(file: string, text: string, agentId: string, rules: readonly PermissionRule[]): string {
  if (file.endsWith(".json")) {
    const raw = JSON.parse(text) as { agents?: { id?: unknown; permissions?: { rules?: unknown[] } }[] };
    const agent = raw.agents?.find((a) => a.id === agentId);
    if (!agent) throw new OrreryError("CONFIG_INVALID", `${file} lists no agent ${agentId} to add the rules to`);
    agent.permissions ??= {};
    agent.permissions.rules = [...(agent.permissions.rules ?? []), ...rules];
    return JSON.stringify(raw, null, 2) + "\n";
  }
  const doc = parseDocument(text);
  if (doc.errors.length) throw new OrreryError("CONFIG_INVALID", `${file}: ${doc.errors[0]!.message}`);
  const agents = doc.get("agents");
  const item = isSeq(agents)
    ? (agents.items.find((node) => isMap(node) && node.get("id") === agentId) as YAMLMap | undefined)
    : undefined;
  if (!item) throw new OrreryError("CONFIG_INVALID", `${file} lists no agent ${agentId} to add the rules to`);
  if (!item.has("permissions")) item.set("permissions", doc.createNode({ rules: [] }));
  const permissions = item.get("permissions");
  if (!isMap(permissions))
    throw new OrreryError("CONFIG_INVALID", `${file}: agent ${agentId}'s permissions is not a map`);
  if (!permissions.has("rules")) permissions.set("rules", doc.createNode([]));
  const list = permissions.get("rules");
  if (!isSeq(list))
    throw new OrreryError("CONFIG_INVALID", `${file}: agent ${agentId}'s permission rules are not a list`);
  for (const rule of rules) list.add(doc.createNode(rule));
  return doc.toString();
}

async function writeRules(file: string, revision: string, agentId: string, rules: readonly PermissionRule[]) {
  await withFileLock(
    `${file}.lock`,
    async () => {
      const saved = await readFile(file, "utf8");
      if (createHash("sha256").update(saved, "utf8").digest("hex") !== revision)
        throw new OrreryError("CONFIG_STALE", `${file} changed while enrolling; nothing was written. Enroll again.`);
      const text = addAgentRules(file, saved, agentId, rules);
      // The result must still be a valid config.
      parseOrreryConfig(file.endsWith(".json") ? JSON.parse(text) : parseYaml(text));
      const mode = (await stat(file)).mode & 0o777;
      const tmp = `${file}.${randomUUID()}.tmp`;
      try {
        const handle = await open(tmp, "wx", mode);
        try {
          await handle.writeFile(text, "utf8");
          await handle.sync();
        } finally {
          await handle.close();
        }
        await rename(tmp, file);
      } catch (error) {
        await rm(tmp, { force: true });
        throw error;
      }
      if (process.platform !== "win32") {
        const dir = await open(dirname(file), "r");
        try {
          await dir.sync();
        } finally {
          await dir.close();
        }
      }
    },
    CONFIG_FILE_LOCK,
  );
}

/**
 * The profile check for a workspace: writes the vectors' allow rules when the profile would be
 * accepted with them, then checks and digests the profile as the config now reads.
 */
export function workspaceProfileCheck(
  cwd: string,
  configPath: string | undefined,
  platform: NodeJS.Platform = process.platform,
): FeedbackProfileCheck {
  return async (request) => {
    const before = await loadConfig(cwd, configPath);
    const input = await profileInput(before.config, before.configDir, request, platform);
    const vectors = [...(request.prepare ? [request.prepare] : []), ...request.verify];
    const missing = vectors
      .map(feedbackCommandAllowRule)
      .filter((rule, i, all) => all.findIndex((r) => sameRule(r, rule)) === i)
      .filter((rule) => !input.policy.rules.some((r) => sameRule(rule, r)));
    if (missing.length) {
      // Would the profile be accepted with them? Otherwise write nothing.
      const would = checkFeedbackProfile({
        ...input,
        policy: { ...input.policy, rules: [...missing, ...input.policy.rules] },
      });
      if (!would.ok) throw refused(would.problems);
      if (!before.configFile)
        throw new OrreryError("CONFIG_INVALID", "there is no config file to write the command allow rules into");
      const text = await readFile(before.configFile, "utf8");
      await writeRules(
        before.configFile,
        createHash("sha256").update(text, "utf8").digest("hex"),
        request.agentId,
        missing,
      );
    }
    const after = await loadConfig(cwd, configPath);
    const result = checkFeedbackProfile(await profileInput(after.config, after.configDir, request, platform));
    if (!result.ok) throw refused(result.problems);
    return { profileDigest: result.profileDigest };
  };
}
