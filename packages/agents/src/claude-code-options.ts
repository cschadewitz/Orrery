/**
 * Claude Code settings isolation and command sandbox on the ACP route (#1134).
 *
 * The Claude ACP adapter starts Claude Code with every filesystem settings source (`user`,
 * `project`, `local`), so a checkout's `.claude/settings.json` can add hooks, MCP servers,
 * environment and allow rules that Orrery did not choose. The adapter forwards the serializable
 * Agent SDK options it finds in `session/new`'s `_meta.claudeCode.options` and spreads them
 * after its own defaults (claude-agent-acp 0.109.1, `dist/v1/acp-agent.js`, the
 * `...userProvidedOptions` spread after `settingSources: ["user", "project", "local"]`), so an
 * agent's `claudeCode` config can narrow both without the SDK driver:
 *
 * - `settingSources` chooses which of the three Claude Code loads. Settings Orrery passes itself
 *   (its hook, the sandbox below) are in the `--settings` layer and apply regardless.
 * - `sandbox: on` runs Claude Code's Bash commands in its OS sandbox, refusing the session at
 *   startup when the sandbox cannot start, and never letting a command out of it. A sandboxed
 *   command is still asked about: `autoAllowBashIfSandboxed` stays off, so the sandbox adds a
 *   boundary and never takes a permission decision away from Orrery. It requires
 *   `settingSources: []`: Claude Code merges sandbox lists across settings layers (a user
 *   file's `sandbox.filesystem.allowWrite`, or `Edit(...)` allow rules, widen the sandbox Orrery
 *   asked for; observed on adapter 0.109.1 / Claude Code 2.1.330), so with any file source
 *   loaded the sandbox Orrery asked for is not the one that runs.
 *
 * The adapter's own settings reader still reads every source for the few decisions it makes
 * before starting Claude Code (the initial permission mode among them), so a narrowed
 * `settingSources` also turns off the bypass mode the checkout could otherwise start the
 * session in (`allowDangerouslySkipPermissions: false`).
 */
import { accessSync, constants as fsConstants, statSync } from "node:fs";
import { delimiter, join } from "node:path";
import { OrreryError, type ClaudeSandboxRules } from "@orrery/core";
import { CLAUDE_ADAPTER_NAMES } from "./native-tool-hook-session.js";
import { protectedPathFor, type ProtectedPaths } from "./permissions.js";
import type { OpenSessionOptions } from "./acp-session.js";

type SessionMeta = NonNullable<OpenSessionOptions["sessionMeta"]>;

export type ClaudeSettingSource = "user" | "project" | "local";

/** An agent's `claudeCode` config (`AgentSpecSchema`). */
export interface ClaudeCodeConfig {
  readonly settingSources?: readonly ClaudeSettingSource[] | undefined;
  /** `on`, or the sandbox's rules for this agent, which turn it on (#1136, SDK route only). */
  readonly sandbox?: "on" | "off" | ClaudeSandboxRules | undefined;
}

/** Whether the config turns Claude Code's command sandbox on. */
export function claudeSandboxRequested(config: ClaudeCodeConfig | undefined): boolean {
  return config?.sandbox !== undefined && config.sandbox !== "off";
}

/** The agent's own sandbox rules (#1136), when it gives any beyond `sandbox: on`. */
function sandboxRules(config: ClaudeCodeConfig | undefined): ClaudeSandboxRules | undefined {
  return typeof config?.sandbox === "object" ? config.sandbox : undefined;
}

/** Whether the config asks for anything; nothing asked sends nothing, as before #1134. */
export function claudeCodeOptionsRequested(config: ClaudeCodeConfig | undefined): boolean {
  return config?.settingSources !== undefined || claudeSandboxRequested(config);
}

/**
 * Claude Code's `sandbox` settings for `sandbox: on`. Orrery's no-access paths are kept from
 * sandboxed commands entirely, and its read-only paths, the whole store included, from their
 * writes; the sandbox already keeps writes inside the session's directories. The store's agent
 * areas (`work/`, `program/`) are not opened to sandboxed commands: Claude Code's sandbox lets a
 * deny win over an allow beneath it, so an exception would not hold, and widening the deny to
 * fit would open the rest of the store. Claude's file tools (Write, Edit) are not sandboxed and
 * still reach those areas through Orrery's permission checks, which refuse the rest of the store.
 *
 * `strictNetwork` (the Claude Agent SDK route, #1136) refuses every host off the allowlist with
 * nobody asked. Left out, as on the ACP route, the network settings are Claude Code's own,
 * unchanged since #1134.
 */
export function claudeSandboxSettings(
  protectedPaths: ProtectedPaths | undefined,
  rules?: ClaudeSandboxRules,
  strictNetwork = false,
): Record<string, unknown> {
  const noAccess = [...(protectedPaths?.noAccess ?? [])];
  const readOnly = [...(protectedPaths?.readOnly ?? [])];
  const allowWrite = [...(rules?.writePaths ?? [])];
  const net = rules?.network;
  // On the SDK route a host off the allowlist is refused, never asked about (#1136 review):
  // Claude Code keeps a host a person allowed for the rest of its session, past any later change
  // to Orrery's policy, so interactive host grants are held until their lifecycle is decided (#1150).
  const network = {
    ...(net?.allowedDomains?.length ? { allowedDomains: [...net.allowedDomains] } : {}),
    ...(strictNetwork ? { strictAllowlist: true } : {}),
    ...(net?.allowUnixSockets?.length ? { allowUnixSockets: [...net.allowUnixSockets] } : {}),
  };
  return {
    enabled: true,
    failIfUnavailable: true,
    autoAllowBashIfSandboxed: false,
    allowUnsandboxedCommands: false,
    ...(noAccess.length || readOnly.length || allowWrite.length
      ? {
          filesystem: {
            ...(allowWrite.length ? { allowWrite } : {}),
            ...(noAccess.length ? { denyRead: noAccess } : {}),
            ...(noAccess.length || readOnly.length ? { denyWrite: [...readOnly, ...noAccess] } : {}),
          },
        }
      : {}),
    ...(Object.keys(network).length ? { network } : {}),
  };
}

/**
 * Why an agent's sandbox `writePaths` (#1136) cannot be opened to sandboxed commands, or
 * undefined when they can. A path that is, lies inside or holds one of Orrery's protected paths
 * is refused, compared as the file system resolves both (links followed, by path component),
 * and one that cannot be resolved counts as protected. The store's agent areas are no
 * exception here: the sandbox keeps the whole store from writes, so a path there would not be
 * writable anyway. On an SSH host (#1130) the paths are on another machine, where Orrery cannot
 * check them, so any is refused.
 */
export function claudeSandboxWritePathsProblem(
  rules: ClaudeSandboxRules | undefined,
  protectedPaths: ProtectedPaths | undefined,
  remote: boolean,
): string | undefined {
  const paths = rules?.writePaths ?? [];
  if (paths.length === 0) return undefined;
  if (remote)
    return "sandbox writePaths are refused on an SSH host: they name paths on that machine, which Orrery cannot check against its protected paths";
  const guards = protectedPaths ? { ...protectedPaths, agentAreas: [] } : undefined;
  for (const path of paths) {
    // Both what the path leads to and the entry it names: a link to the store is the store.
    const hit = protectedPathFor(path, "remove", guards) ?? protectedPathFor(path, "write", guards);
    if (hit !== undefined)
      return `sandbox writePaths ${path} is, lies inside or holds Orrery's protected path ${hit}; sandboxed commands may never write there`;
  }
  return undefined;
}

/**
 * Whether Claude Code's command sandbox can start on this machine, as far as Orrery can tell
 * before starting it (#1136): on Linux it runs commands in bubblewrap (`bwrap`) and its network
 * proxy needs `socat`, both looked up on the `PATH` Claude Code is given; on macOS it uses the
 * system's `sandbox-exec`; on any other platform the Claude Agent SDK route does not run. A yes
 * is not the whole answer (bubblewrap may still be refused user namespaces): Claude Code is told
 * to refuse the session when the sandbox cannot start (`failIfUnavailable`), so a sandbox that
 * was asked for never goes missing silently.
 */
export function claudeSandboxAvailability(
  platform: NodeJS.Platform,
  pathVariable: string | undefined,
): { available: true } | { available: false; reason: string } {
  if (platform === "linux") {
    const missing = ["bwrap", "socat"].filter((name) => !onPath(name, pathVariable));
    return missing.length === 0
      ? { available: true }
      : {
          available: false,
          reason: `Claude Code's sandbox on Linux needs ${missing.join(" and ")} on the PATH it runs with (install bubblewrap and socat)`,
        };
  }
  if (platform === "darwin")
    return executable("/usr/bin/sandbox-exec")
      ? { available: true }
      : { available: false, reason: "Claude Code's sandbox on macOS needs /usr/bin/sandbox-exec, which is missing" };
  return { available: false, reason: `Orrery does not run Claude Code's sandbox on ${platform}` };
}

function onPath(name: string, pathVariable: string | undefined): boolean {
  return (pathVariable ?? "").split(delimiter).some((dir) => dir !== "" && executable(join(dir, name)));
}

function executable(file: string): boolean {
  try {
    accessSync(file, fsConstants.X_OK);
    return statSync(file).isFile();
  } catch {
    return false;
  }
}

/** Why a `claudeCode` config cannot be enforced as written, or undefined when it can. */
export function claudeCodeConfigProblem(config: ClaudeCodeConfig | undefined): string | undefined {
  if (claudeSandboxRequested(config) && (config?.settingSources === undefined || config.settingSources.length > 0))
    return (
      "sandbox: on needs settingSources: [], because Claude Code merges sandbox exceptions from every " +
      "settings file it loads (a user file's allowWrite or Edit allow rules widen it)"
    );
  return undefined;
}

/**
 * The `_meta.claudeCode.options` for an agent's `claudeCode` config, or undefined when it asks
 * for nothing.
 */
export function claudeCodeOptions(
  config: ClaudeCodeConfig | undefined,
  protectedPaths: ProtectedPaths | undefined,
): Record<string, unknown> | undefined {
  if (!claudeCodeOptionsRequested(config)) return undefined;
  const problem = claudeCodeConfigProblem(config);
  if (problem) throw new OrreryError("CONFIG_INVALID", `claudeCode: ${problem}`);
  // Per-agent rules are the SDK route's (#1136): a network ask has to reach Orrery's policy, which
  // is observed there and not through the adapter.
  if (sandboxRules(config))
    throw new OrreryError(
      "CONFIG_INVALID",
      "claudeCode: sandbox rules (writePaths, network) need driver: claude-agent-sdk; on the Claude ACP adapter use sandbox: on",
    );
  const sources = config?.settingSources;
  const narrowed = sources !== undefined && !(sources.includes("project") && sources.includes("local"));
  return {
    ...(sources !== undefined ? { settingSources: [...sources] } : {}),
    ...(narrowed ? { allowDangerouslySkipPermissions: false } : {}),
    ...(claudeSandboxRequested(config) ? { settings: { sandbox: claudeSandboxSettings(protectedPaths) } } : {}),
  };
}

/**
 * Adds `options` to a session `_meta` that may already carry Orrery's hook settings. Each
 * settings key is set once: a clash means two parts of Orrery disagree, and the session is
 * refused rather than one of them dropped.
 */
export function withClaudeCodeOptions(
  meta: Record<string, unknown> | undefined,
  options: Record<string, unknown>,
): Record<string, unknown> {
  const claudeCode = (meta?.["claudeCode"] ?? {}) as Record<string, unknown>;
  const current = (claudeCode["options"] ?? {}) as Record<string, unknown>;
  const merged: Record<string, unknown> = { ...current };
  for (const [key, value] of Object.entries(options)) {
    if (key === "settings") continue;
    if (key in current) throw new Error(`claudeCode option ${key} is set twice`);
    merged[key] = value;
  }
  if (options["settings"] !== undefined) {
    const settings = { ...((current["settings"] ?? {}) as Record<string, unknown>) };
    for (const [key, value] of Object.entries(options["settings"] as Record<string, unknown>)) {
      if (key in settings) throw new Error(`claudeCode setting ${key} is set twice`);
      settings[key] = value;
    }
    merged["settings"] = settings;
  }
  return { ...(meta ?? {}), claudeCode: { ...claudeCode, options: merged } };
}

/**
 * Wraps a session's `sessionMeta` (or none) so an agent's `claudeCode` config reaches Claude
 * Code. Once the agent has said at `initialize` who it is, a config for an agent that is not
 * the Claude ACP adapter refuses the session: a sandbox Orrery was asked for and could not
 * install is not dropped silently.
 */
export function claudeCodeSessionMeta(
  agentId: string,
  config: ClaudeCodeConfig | undefined,
  protectedPaths: ProtectedPaths | undefined,
  inner?: SessionMeta,
): SessionMeta | undefined {
  const options = claudeCodeOptions(config, protectedPaths);
  if (options === undefined) return inner;
  return async (agentInfo, ext, agentPid, signal) => {
    if (!agentInfo || !CLAUDE_ADAPTER_NAMES.includes(agentInfo.name))
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${agentId} has claudeCode settings, which apply only to the Claude ACP adapter, and the agent ` +
          `${agentInfo ? `says it is ${agentInfo.name}` : "did not say at initialize which adapter it is"}. ` +
          `Orrery refuses the session rather than run it without them; remove claudeCode to run it as it is.`,
        { agentId, ...(agentInfo ? { adapter: agentInfo.name } : {}) },
      );
    const meta = inner ? await inner(agentInfo, ext, agentPid, signal) : undefined;
    return withClaudeCodeOptions(meta, options);
  };
}

/**
 * The Agent SDK options for an agent's `claudeCode` config on the Claude Agent SDK route
 * (#1126, #1134). That route starts Claude Code itself, so the options go straight to `query()`
 * rather than through an adapter's `_meta`.
 *
 * - `settingSources` left out is `[]` there, not all three as on the ACP route: the SDK route
 *   has never loaded a settings file (#1120), and a config that says nothing does not widen it.
 *   Listing sources loads them. Orrery's decision still governs each tool call Claude asks for:
 *   Orrery's in-process hook sees every call first, denies what its policy denies and sends what
 *   its policy asks about to Orrery's ask, whatever a loaded allow rule, hook or `defaultMode`
 *   says; MCP servers they name stay out (`strictMcpConfig`); and the permission mode stays
 *   `default`, with bypass mode off. It does not govern what a loaded file runs itself: its
 *   hooks are programs Claude Code runs for every call, one Orrery then denies included, unseen
 *   and unsandboxed by Orrery, so a file is to be listed only when it is trusted. A loaded deny
 *   rule or hook can also refuse a call Orrery would allow, and managed (administrator) settings,
 *   never one of the three, load regardless and take precedence over everything else.
 * - `sandbox: on` is Claude Code's `sandbox` option, the same settings as on the ACP route. On an
 *   SSH host (#1130) it runs on that machine's Claude Code while Orrery's protected paths name
 *   paths on Orrery's machine, so there it is unverified beyond the sandbox starting.
 * - `sandbox` given as rules (#1136) is `sandbox: on` with the agent's own write paths and
 *   network allowlist added (`claudeSandboxSettings`); write paths that touch Orrery's protected
 *   paths, or any on an SSH host, refuse the session.
 * - A host off the allowlist is refused unasked (a strict allowlist), unless `hostAsks`: the
 *   session's judge or a person may grant hosts for the Claude session (#1150, `host-grants.ts`),
 *   so Claude Code asks about them.
 */
export function claudeSdkSettingOptions(
  config: ClaudeCodeConfig | undefined,
  protectedPaths: ProtectedPaths | undefined,
  where: { remote?: boolean; hostAsks?: boolean } = {},
): { settingSources: ClaudeSettingSource[]; sandbox?: Record<string, unknown> } {
  const problem =
    claudeCodeConfigProblem(config) ??
    claudeSandboxWritePathsProblem(sandboxRules(config), protectedPaths, where.remote === true);
  if (problem) throw new OrreryError("CONFIG_INVALID", `claudeCode: ${problem}`);
  return {
    settingSources: [...(config?.settingSources ?? [])],
    ...(claudeSandboxRequested(config)
      ? { sandbox: claudeSandboxSettings(protectedPaths, sandboxRules(config), where.hostAsks !== true) }
      : {}),
  };
}
