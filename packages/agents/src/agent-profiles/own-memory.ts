/**
 * Each agent's own memory under project memory (#1399, experimental flag `project-memory`): which
 * agents have a switch for the memory they keep for themselves between sessions, how Orrery sets
 * it, and on which versions that was observed. The session factory (`packages/cli`'s
 * `makeSessionFactory`) applies it when the flag is on, and only then; the engine records
 * `ownMemoryRecord` on the session's `agent.session.opened` event.
 *
 * Observed on the pinned pairs below with a scripted stand-in for the model
 * (`claude-own-memory-acceptance-1399.test.ts`, `codex-own-memory-acceptance-1399.test.ts`, and
 * for the Claude Agent SDK route `claude-sdk-acceptance-1120.test.ts`):
 *
 * - **Claude Code** (claude-agent-acp 0.109.1, Claude Code 2.1.330) keeps auto memory on by
 *   default, under its config directory per project, and puts that project's `MEMORY.md` in the
 *   first message of every new session. Orrery sets both of its switches in the settings layer it
 *   passes in `session/new` (`_meta.claudeCode.options.settings`, Claude Code's `--settings`):
 *   `autoMemoryEnabled`, and `CLAUDE_CODE_DISABLE_AUTO_MEMORY` in that layer's `env`. The variable
 *   alone is not enough: a user, project or local settings file's `env` replaces the one the
 *   process started with, and a variable set to `0` forces memory on over `autoMemoryEnabled`.
 *   The `--settings` layer outranks those three files and the agent's own environment, so the
 *   switch holds whatever they say, and whatever `claudeCode.settingSources` loads. Managed
 *   (policy) settings outrank it, and are an administrator's to set; Orrery does not read them.
 *   On the Claude Agent SDK route (SDK 0.3.357, Claude Code 2.1.357) Orrery passes the same
 *   settings in the SDK's `settings` option, which is that same `--settings` layer (#1585).
 * - **Codex** (codex-acp 2.18.0, Codex 0.180.0) ships its memories feature off; on, it puts the
 *   memory summary under its home (`memories_v2/memory_summary.md`) in every session's
 *   instructions. Orrery sets `features.memories` in the adapter's `CODEX_CONFIG`, which outranks
 *   `config.toml`. The adapter reads that variable once, when it starts, before it says who it
 *   is, so Orrery adds it to every agent it starts with project memory on; no other agent reads
 *   it. When the variable cannot be read and merged (it is a secret reference, is not a JSON
 *   object, or the agent runs on another host and does not set it itself, so what that host's
 *   own environment holds is unknown), Orrery leaves it as it is and records no switch.
 *
 * Instruction files (`CLAUDE.md`, `AGENTS.md`) are not touched: both agents read them either
 * way, as far as their own settings let them (`claudeCode.settingSources` without `project`
 * leaves CLAUDE.md out, as before). Agents Orrery has no switch for start as they always do, and
 * the record says their own memory is assumed on. Other versions of the two get the same
 * switch, recorded as outside the acceptance pairs.
 *
 * The record says what Orrery sent, never that it took effect: Orrery does not watch the agent's
 * own memory during a session, and something it does not read (Claude Code's managed policy
 * settings) can overrule the switch. So a switch sent is recorded with effect `unknown`.
 */
import { isSecretRef, type AgentOwnMemoryMode, type AgentOwnMemoryRecord, type AgentSpec } from "@orrery/core";
import type { OpenSessionOptions } from "../acp-session.js";
import { withClaudeCodeOptions } from "../claude-code-options.js";
import { CLAUDE_ADAPTER_NAMES, CODEX_ADAPTER_NAMES } from "../native-tool-hook-session.js";

type SessionMeta = NonNullable<OpenSessionOptions["sessionMeta"]>;
type AgentInfo = { name: string; version: string };

/**
 * The adapter versions the acceptance probes ran the switches on, by the adapter's
 * `initialize` name: historical evidence for those versions, not a check of any one session.
 */
export const OWN_MEMORY_ACCEPTANCE_PAIRS: readonly { adapter: string; version: string; runtime: string }[] = [
  { adapter: "@agentclientprotocol/claude-agent-acp", version: "0.109.1", runtime: "Claude Code 2.1.330" },
  { adapter: "@agentclientprotocol/codex-acp", version: "2.18.0", runtime: "Codex 0.180.0" },
  // The Claude Agent SDK route (#1585): the SDK stands where the ACP route has its adapter.
  { adapter: "@anthropic-ai/claude-agent-sdk", version: "0.3.357", runtime: "Claude Code 2.1.357" },
];

/** The Claude Code settings that set its auto memory to `mode`, for the `--settings` layer. */
export function claudeOwnMemorySettings(mode: AgentOwnMemoryMode): Record<string, unknown> {
  return {
    autoMemoryEnabled: mode === "on",
    env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: mode === "on" ? "0" : "1" },
  };
}

/**
 * `CODEX_CONFIG` with Codex's memories feature set to `mode`, the rest of `base` kept as it is;
 * undefined when `base` is not a JSON object, or its `features` is not one.
 */
export function codexOwnMemoryConfig(base: string | undefined, mode: AgentOwnMemoryMode): string | undefined {
  let config: Record<string, unknown> = {};
  if (base !== undefined && base !== "") {
    let parsed: unknown;
    try {
      parsed = JSON.parse(base);
    } catch {
      return undefined;
    }
    if (!isObject(parsed)) return undefined;
    config = parsed;
  }
  const features = config["features"] ?? {};
  if (!isObject(features)) return undefined;
  return JSON.stringify({ ...config, features: { ...features, memories: mode === "on" } });
}

function isObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

/**
 * The name the Claude Agent SDK route records for itself: there is no adapter, so the SDK
 * Orrery runs Claude Code through stands in its place, with its pinned version. That route sets
 * the same `--settings` switch, in the SDK's `settings` option (#1585).
 */
export const CLAUDE_SDK_PACKAGE = "@anthropic-ai/claude-agent-sdk";

/** What `ownMemoryLaunch` hands the session factory. */
export interface OwnMemoryLaunch {
  /** Variables to lay over the session's own overrides when the agent starts. */
  readonly env: Readonly<Record<string, string>>;
  /** Wraps the session's `sessionMeta` (or none) so it sets Claude Code's switch. */
  sessionMeta(inner: SessionMeta | undefined): SessionMeta;
  /** What was done, once the session is open; before that, as if the agent said nothing. */
  record(): AgentOwnMemoryRecord;
}

/**
 * Sets an ACP agent's own memory to `mode` (the agent's `ownMemory`, `off` when unset) for one
 * session. `env` is what the session's overrides already hold; `daemonEnv` is the daemon's own
 * environment, which the agent inherits on the daemon's own host (`local`) and not on another.
 */
export function ownMemoryLaunch(opts: {
  agent: Pick<AgentSpec, "env">;
  mode: AgentOwnMemoryMode;
  local: boolean;
  env?: Readonly<Record<string, string>> | undefined;
  daemonEnv?: Readonly<Record<string, string | undefined>> | undefined;
}): OwnMemoryLaunch {
  const { mode } = opts;
  const own = opts.agent.env["CODEX_CONFIG"];
  // The variable the agent will start with, as far as Orrery can tell: the session's override,
  // else the agent's own literal value, else (on the daemon's host only) the daemon's.
  const base: { known: boolean; value?: string | undefined } =
    opts.env?.["CODEX_CONFIG"] !== undefined
      ? { known: true, value: opts.env["CODEX_CONFIG"] }
      : isSecretRef(own)
        ? { known: false }
        : typeof own === "string"
          ? { known: true, value: own }
          : opts.local
            ? { known: true, value: opts.daemonEnv?.["CODEX_CONFIG"] }
            : { known: false };
  const codexConfig = base.known ? codexOwnMemoryConfig(base.value, mode) : undefined;
  let agentInfo: AgentInfo | undefined;
  return {
    env: codexConfig === undefined ? {} : { CODEX_CONFIG: codexConfig },
    sessionMeta: (inner) => async (info, ext, agentPid, signal) => {
      agentInfo = info;
      const meta = inner ? await inner(info, ext, agentPid, signal) : undefined;
      if (info === undefined || !CLAUDE_ADAPTER_NAMES.includes(info.name)) return meta;
      return withClaudeCodeOptions(meta, { settings: claudeOwnMemorySettings(mode) });
    },
    record: () => ownMemoryRecord(mode, agentInfo, codexConfig !== undefined),
  };
}

/** The record for a session whose agent said `agentInfo` at `initialize`. */
export function ownMemoryRecord(
  mode: AgentOwnMemoryMode,
  agentInfo: AgentInfo | undefined,
  codexConfigSet: boolean,
): AgentOwnMemoryRecord {
  const info = agentInfo ? { agentInfo: { name: agentInfo.name, version: agentInfo.version } } : {};
  const set = (sw: "claude-code-settings" | "codex-config"): AgentOwnMemoryRecord => ({
    asked: mode,
    switch: sw,
    sent: mode,
    effect: "unknown",
    acceptanceCoveredAdapter: OWN_MEMORY_ACCEPTANCE_PAIRS.some(
      (o) => o.adapter === agentInfo?.name && o.version === agentInfo.version,
    ),
    ...info,
  });
  if (
    agentInfo !== undefined &&
    (CLAUDE_ADAPTER_NAMES.includes(agentInfo.name) || agentInfo.name === CLAUDE_SDK_PACKAGE)
  )
    return set("claude-code-settings");
  if (agentInfo !== undefined && CODEX_ADAPTER_NAMES.includes(agentInfo.name) && codexConfigSet)
    return set("codex-config");
  return { asked: mode, switch: "none", effect: "assumed-on", acceptanceCoveredAdapter: false, ...info };
}
