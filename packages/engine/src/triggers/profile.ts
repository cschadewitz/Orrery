/**
 * The feedback execution profile (#449; incubating flag `feedback-triggers`, #1852): select an
 * existing profile and verify it, do not build one. Design: docs/feedback-triggers.md, "Profile
 * digest".
 *
 * V1 accepts exactly one profile class, and refuses anything else with every problem named:
 *
 * - a Linux daemon, `workspace.provider: git-worktree` with `isolateRoots: true`, on Orrery's
 *   own host;
 * - the agent on `driver: codex-app-server` (its `workspace-write` sandbox, no additional
 *   directories), on Orrery's own host, with no MCP servers or catalog capabilities, no secret
 *   references in its environment, no exec gate route and no native tool hook;
 * - an effective permission policy (configured rules, every sidecar, the built-in defaults) in
 *   which nothing allows a command except the binding's own `prepare` and `verify` vectors, each
 *   by one exact allow rule (`feedbackCommandAllowRule`), with no judged rules, no fallthrough
 *   `allow`, no network allow, and no command-word rule (which would make Orrery skip those allow
 *   rules, so the vectors could never run).
 *
 * The digest covers what decides what a run may do: the workflow's id and revision, the agent's
 * process and settings, its effective permission rules, the workspace settings and the vectors.
 * Literal environment values are not in it (only their names), so it is never a digest of a
 * secret. It is recomputed at sealing and before admission; a different digest suspends the
 * binding with `profile-changed`.
 *
 * What this profile is not: a certified execution guard. The Codex app-server driver claims no
 * support tier (docs/agent-support.md). The publisher's gates are the hard boundary.
 */
import { codexCommandLine } from "@orrery/agents";
import {
  LOCAL_HOST_ID,
  sha256,
  type AgentSpec,
  type FeedbackArgv,
  type PermissionPolicy,
  type PermissionRule,
  type WorkspaceProviderConfig,
} from "@orrery/core";
import { canonicalJson } from "../admission-retry.js";

/** Rule kinds an allow may name in the accepted profile: none of them runs a command or reaches the network. */
const SAFE_ALLOW_KINDS: ReadonlySet<string> = new Set(["read", "search", "edit", "delete", "move", "think"]);

/**
 * The one allow rule that lets a command step run `argv`: `kind: execute` and a title pattern
 * that matches exactly the command line Orrery titles that step with, and nothing else.
 */
export function feedbackCommandAllowRule(argv: FeedbackArgv): PermissionRule {
  const line = codexCommandLine(argv).replace(/[.*+?^${}()|[\]\\/]/g, "\\$&");
  return { match: { kind: "execute", titlePattern: `^${line}$` }, decision: "allow" };
}

const sameRule = (a: PermissionRule, b: PermissionRule) => canonicalJson(a) === canonicalJson(b);

export interface FeedbackProfileInput {
  platform: NodeJS.Platform;
  workspace: WorkspaceProviderConfig;
  agentId: string;
  /** The configured agent named `agentId`, if there is one. */
  agent: AgentSpec | undefined;
  /** The workflow's id and revision (`workflowRevision`), if it is configured. */
  workflow: { id: string; revision: string } | undefined;
  /** The agent's effective permission policy, with every sidecar and the built-in defaults. */
  policy: PermissionPolicy;
  prepare?: FeedbackArgv;
  verify: readonly FeedbackArgv[];
}

export type FeedbackProfileResult =
  { ok: true; profileDigest: string } | { ok: false; reason: "profile-unsupported"; problems: string[] };

/** Check `input` against the accepted profile class, and digest it when it is one. */
export function checkFeedbackProfile(input: FeedbackProfileInput): FeedbackProfileResult {
  const problems: string[] = [];
  const { workspace, agent, policy } = input;
  if (input.platform !== "linux") problems.push(`the daemon runs on ${input.platform}, not Linux`);
  if (workspace.provider !== "git-worktree")
    problems.push(`workspace.provider is ${workspace.provider}, not git-worktree`);
  else if (workspace.isolateRoots !== true) problems.push("workspace.isolateRoots is not true");
  if (workspace.hostId !== LOCAL_HOST_ID)
    problems.push(`the workspace is on host ${workspace.hostId}, not Orrery's own`);
  if (!input.workflow) problems.push("the workflow is not configured");

  if (!agent) problems.push(`no configured agent has id ${input.agentId}`);
  else {
    if (agent.type !== "acp" || agent.driver !== "codex-app-server")
      problems.push(`agent ${agent.id} is not on driver: codex-app-server`);
    if (agent.hostId !== LOCAL_HOST_ID)
      problems.push(`agent ${agent.id} runs on host ${agent.hostId}, not Orrery's own`);
    if (agent.mcpServers.length > 0) problems.push(`agent ${agent.id} has MCP servers`);
    if (agent.capabilities !== undefined) problems.push(`agent ${agent.id} has catalog capabilities`);
    const secretEnv = Object.entries(agent.env)
      .filter(([, value]) => typeof value !== "string")
      .map(([name]) => name);
    if (secretEnv.length) problems.push(`agent ${agent.id} reads secrets into ${secretEnv.sort().join(", ")}`);
    if (agent.codexExecGate !== undefined && agent.codexExecGate !== "off")
      problems.push(`agent ${agent.id} is on the exec gate route`);
    if (agent.nativeToolHook !== undefined && agent.nativeToolHook !== "off")
      problems.push(`agent ${agent.id} has a native tool hook`);
  }

  const vectors = [...(input.prepare ? [input.prepare] : []), ...input.verify];
  const own = vectors.map(feedbackCommandAllowRule);
  if (policy.default === "allow") problems.push("the permission policy allows by default");
  if (policy.commandsRestricted) problems.push("a permission file could not be read");
  if (policy.judged?.length) problems.push("the agent has judged permission rules");
  for (const rule of policy.rules) {
    if (rule.match.command !== undefined) {
      problems.push("the agent has command-word rules, under which no allow rule lets a command step run");
      break;
    }
  }
  for (const rule of policy.rules) {
    if (rule.decision !== "allow") continue;
    if (own.some((mine) => sameRule(mine, rule))) continue;
    const kind = rule.match.kind;
    if (kind === undefined || !SAFE_ALLOW_KINDS.has(kind))
      problems.push(
        `a permission rule allows ${kind ?? "any kind of call"}${rule.match.titlePattern ? ` titled ${rule.match.titlePattern}` : ""}`,
      );
  }
  for (const [index, rule] of own.entries())
    if (!policy.rules.some((r) => sameRule(r, rule)))
      problems.push(`no config rule allows the command ${codexCommandLine(vectors[index]!)}`);

  if (problems.length || !agent || !input.workflow) return { ok: false, reason: "profile-unsupported", problems };
  const digested = {
    workflow: input.workflow,
    agent: {
      id: agent.id,
      type: agent.type,
      driver: agent.driver,
      command: agent.command,
      args: agent.args,
      envNames: Object.keys(agent.env).sort(),
      hostId: agent.hostId,
      sessionMode: agent.sessionMode,
      codexExecGate: agent.codexExecGate ?? "off",
      nativeToolHook: agent.nativeToolHook ?? "off",
    },
    permissions: { default: policy.default, rules: policy.rules },
    workspace,
    prepare: input.prepare ?? null,
    verify: input.verify,
  };
  return { ok: true, profileDigest: `sha256:${sha256(canonicalJson(digested))}` };
}

/**
 * Whether `binding` may still be admitted under the profile as it reads now: the same digest
 * admits, whatever else changed in the configuration; anything else suspends the binding with
 * `profile-changed` until `orrery triggers enroll --update` accepts the new one.
 */
export function feedbackProfileCurrent(
  binding: { profileDigest: string },
  now: FeedbackProfileResult,
): { ok: true } | { ok: false; reason: "profile-changed" } {
  return now.ok && now.profileDigest === binding.profileDigest
    ? { ok: true }
    : { ok: false, reason: "profile-changed" };
}
