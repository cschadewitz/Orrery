/**
 * The Claude Agent SDK session driver (#1120, tracking #1153).
 *
 * One ORCA session is one streaming-input `query()` of the Claude Agent SDK, which runs the
 * person's own `claude` (already resolved and checked by `claudeSdkPreflight`, #1118) with
 * `--input-format stream-json`. ORCA owns that process: it is spawned here, in its own process
 * group, so closing the session ends Claude and everything it started.
 *
 * - **Turns.** `prompt` sends one user message and settles on the turn's `result` message.
 *   `cancel` (or the prompt's signal or timeout) asks the SDK to `interrupt()`; a turn that
 *   still has not ended `cancelGraceMs` later is failed and the process stopped.
 * - **Updates.** Assistant text and thinking blocks, tool uses, tool results and `TodoWrite`
 *   plans are mapped to the ACP session updates every other ORCA session reports.
 * - **Model and effort.** The models Claude Code lists at `initialize` become a `model` option
 *   (`setModel`), and a model's effort levels an `effort` option (`applyFlagSettings`), so a
 *   run's model selection (#187) reaches Claude.
 * - **Fixed setup.** No settings files unless the agent's `claudeCode.settingSources` lists
 *   some (`claudeSdkSettingOptions`, #1126), with Claude Code's sandbox when it says
 *   `sandbox: on` (#1134); no MCP servers but ORCA's relayed ones, Claude Code's own system
 *   prompt, permission mode `default`.
 * - **Resume (#1121).** Claude Code keeps each session's transcript where it always does (its
 *   own config directory), under the id ORCA chose for it, which is the session's
 *   `acpSessionId`. `resumeSessionId` opens that transcript again (`resume`), with the same
 *   guarantees as the ACP route's `session/load`: when recovery is required a failed or timed-out
 *   resume is refused and no fresh session is opened; otherwise it falls back to a fresh session
 *   and `onSessionContinuity` says so. Only a UUID is passed on: Claude Code would also resume
 *   a session by its title, which ORCA never asks for.
 * - **Live controls (#1144).** `liveControls` switches the model (in a running turn too), the
 *   permission mode (`default` or `plan` only), stops a background task and reconnects or turns
 *   off one of ORCA's MCP servers, and reports what Claude Code says about the session
 *   (`../live-controls.ts`). A model switch is refused while Claude Code's offer to retry a
 *   flagged turn is open or picked (#1135), so the retry stays the one a person was shown.
 * - **Typed results (#1137).** A session opened with `outputSchema` passes it as Claude Code's
 *   `outputFormat`, which Claude Code takes only at start: every turn of that session ends with
 *   an answer of that shape (`TurnResult.finalAnswer`), and a prompt for another shape is refused.
 * - **Tools (#1122).** Every tool call is decided by ORCA's permission policy, its people and
 *   the run's answerer, in a `PreToolUse` hook and in `canUseTool` (`permission-bridge.ts`).
 *   An allow is for one call only: Claude is never told to remember it.
 *
 * Nothing Claude prints reaches an ORCA error: the CLI's output is untrusted, and its stderr is
 * not read at all.
 */
import { randomUUID } from "node:crypto";
import { realpath } from "node:fs/promises";
import type * as acp from "@agentclientprotocol/sdk";
import {
  query,
  type Query,
  type SDKControlInitializeResponse,
  type SDKMessage,
  type SDKRateLimitInfo,
  type SDKUserMessage,
} from "@anthropic-ai/claude-agent-sdk";
import {
  configOptionValues,
  newId,
  OrcaError,
  silentLogger,
  systemClock,
  type AgentOwnMemoryMode,
  type AgentSpec,
  type Clock,
  type HookTelemetryLine,
  type JudgedDecision,
  type Logger,
  type SessionConfigOption,
} from "@orca/core";
import { claudeSandboxAvailability, claudeSandboxRequested, claudeSdkSettingOptions } from "../claude-code-options.js";
import { contextRecoveryFailure, type PermissionInvocation, type SessionContinuity } from "../acp-session.js";
import { redactError, redactingLogger } from "../secrets.js";
import { redactSecretValues } from "@orca/core";
import { CLAUDE_SDK_PACKAGE, claudeOwnMemorySettings, ownMemoryRecord } from "../agent-profiles/own-memory.js";
import { CLAUDE_AGENT_SDK_VERSION } from "./attestation.js";
import type { AgentHost } from "../host.js";
import { createMcpRelay, type McpRelay, type RelayedMcpServer } from "../mcp-relay.js";
import { ORCA_CLIENT_INFO } from "../acp-session.js";
import { checkClaudeSdkMcpServers, claudeSdkMcpServers } from "./mcp-servers.js";
import type { PermissionRuleRecord, ProtectedPaths } from "../permissions.js";
import {
  startupTermination,
  summarizeUpdate,
  withStartupTermination,
  type AgentReportInput,
  type AgentSession,
  type FileCheckpoints,
  type PromptOptions,
  type SessionUpdateEvent,
  type TurnResult,
} from "../session.js";
import {
  CLAUDE_SDK_DEFAULT_EFFORT,
  CLAUDE_SDK_EFFORT_OPTION,
  CLAUDE_SDK_MODEL_OPTION,
  claudeModelChoices,
  claudeSdkConfigOptions,
  effortFits,
  initialModel,
  type ClaudeEffort,
} from "./config-options.js";
import type { ClaudeSdkPreflight } from "./launch.js";
import { claudeSdkPermissionBridge, type ClaudeSdkPermissionBridgeOptions } from "./permission-bridge.js";
import { inProcessHookTelemetry } from "./tool-telemetry.js";
import { claudeSdkAuditHooks } from "./audit-hooks.js";
import { fileEditObserver } from "./file-checkpoints.js";
import {
  CLAUDE_REFUSAL_SETTINGS,
  refusalFallbackNotice,
  type ClaudeSdkFallbackOfferSetting,
} from "./refusal-fallback.js";
import { rateLimitNotice, usageLimitFailure, usageUpdate, type CallSample } from "./usage.js";
import { claudeSdkRemoteCleanupUnconfirmed, type ClaudeSdkRemoteLaunch } from "./remote.js";
import { attestClaudeSdkRuntime, type ClaudeSdkRuntimeAttestation, type ClaudeSdkVerifiedPair } from "./attestation.js";
import {
  LIVE_PERMISSION_MODES,
  type LivePermissionMode,
  type LiveSessionControl,
  type LiveSessionControlOutcome,
  type LiveControlScope,
  type LiveSessionControls,
  type LiveSessionDiagnostics,
  type LiveSettingRestored,
} from "../live-controls.js";
import { liveCommands, liveContextUsage, liveMcpServers, LiveTaskSet } from "./live-controls.js";
import { ownedClaudeProcess } from "./process.js";
import {
  claudeSdkHostOptions,
  claudeSdkSpareIneligible,
  claudeSdkSpareKey,
  type ClaudeSdkHostLevel,
  type ClaudeSdkSpare,
  type ClaudeSdkSparePool,
} from "./prewarm.js";

export interface ClaudeSdkSessionOptions {
  agent: Pick<AgentSpec, "id" | "cancelGraceMs"> & Partial<Pick<AgentSpec, "permissions" | "claudeCode">>;
  hostId: string;
  cwd: string;
  /** What `claudeSdkPreflight` found: the executable to run and the environment to run it with. */
  preflight: Pick<ClaudeSdkPreflight, "executable" | "env"> & Partial<Pick<ClaudeSdkPreflight, "version">>;
  /**
   * Which Claude Code the session runs (#1124), attested from ORCA's own side once it has
   * answered `initialize`. `required`: the session is refused, before any work, unless the
   * image is the one pinned for this SDK and Claude Code version; otherwise a mismatch is only
   * logged. `pairs` replaces the pinned pairs (tests). `onResult` receives the outcome.
   */
  runtimeAttestation?:
    | {
        required?: boolean | undefined;
        pairs?: readonly ClaudeSdkVerifiedPair[] | undefined;
        onResult?: ((result: ClaudeSdkRuntimeAttestation) => void) | undefined;
        /** Replaces how the child is attested (tests). */
        attest?: typeof attestClaudeSdkRuntime | undefined;
      }
    | undefined;
  /**
   * Claude Code on another machine (#1130): how its process is started there and stopped there
   * (over SSH, `claudeSdkSshLaunch`) instead of as ORCA's own child. Its image is not attested
   * (so `runtimeAttestation.required` is refused with it), no call it makes is taken to run
   * inside the workspace (`remoteWorkspace` in the bridge), and the session counts as closed
   * only once the remote stop has run.
   */
  remote?: ClaudeSdkRemoteLaunch | undefined;
  /** ORCA's own files, which no rule opens to a tool call (C4-01). */
  protectedPaths?: ProtectedPaths | undefined;
  /** Permission sidecars layered under the agent's configured rules, read again for every call. */
  permissionFiles?: readonly string[] | undefined;
  /** The run's answerer for a call ORCA's policy asks about; absent, such a call is denied. */
  askPermission?:
    | ((
        req: acp.RequestPermissionRequest,
        invocation?: PermissionInvocation,
        judged?: JudgedDecision,
      ) => Promise<string | undefined>)
    | undefined;
  /**
   * Puts Claude's question (`AskUserQuestion`) to a person (#1135); see the bridge's
   * `askElicitation`. Absent, Claude's questions are refused unasked.
   */
  askElicitation?: ClaudeSdkPermissionBridgeOptions["askElicitation"];
  /**
   * Claude Code's auto memory under project memory (#1399, #1585): set to this in the settings
   * layer ORCA passes (Claude Code's `--settings`), as on the ACP route, and recorded on the
   * session (`ownMemory`). Absent (project memory off), Claude Code starts as it ships.
   */
  ownMemory?: AgentOwnMemoryMode | undefined;
  /**
   * The agent's setting for Claude Code's offers to retry a flagged turn on another model
   * (#1135, `refusal-fallback.ts`). Absent, or off, no offer is taken and a flagged turn ends
   * with the refusal.
   */
  modelFallbackOffer?: ClaudeSdkFallbackOfferSetting | undefined;
  /**
   * A typed step result (#1137): the JSON Schema every turn's final answer must match, given to
   * Claude Code as the query's `outputFormat`. Claude Code takes it only when it starts, so a
   * session has one for its whole life: it reports `structuredOutput` and takes only prompts
   * that ask for this same schema. Absent, it takes only prompts that ask for none.
   */
  outputSchema?: Record<string, unknown> | undefined;
  /**
   * The plain-language rule judge prepared for this session (#701), and its experimental classes
   * (#1146, #1147), as on the ACP route: see the bridge's options. Omitted, no judge is asked.
   */
  judgePermission?: ClaudeSdkPermissionBridgeOptions["judgePermission"];
  judgeKinds?: ClaudeSdkPermissionBridgeOptions["judgeKinds"];
  /** Each permission decision, for the run log. */
  onPermission?:
    ((info: { toolCallId?: string; title: string; decision: string; rule?: PermissionRuleRecord }) => void) | undefined;
  /**
   * Claude Code's file checkpoints (#1139, `claudeCode.fileCheckpoints: on`): Claude Code copies
   * each file before its edit tools change it, a turn's message carries the id its caller chose
   * (`PromptOptions.fileCheckpoint`), and the session offers `fileCheckpoints` to wind back to it.
   */
  fileCheckpoints?: boolean | undefined;
  /** The `acpSessionId` of an earlier session to continue (#1121). Explicit opt-in only. */
  resumeSessionId?: string | undefined;
  /** Refuse to open at all unless `resumeSessionId` is resumed; never fall back to a fresh session. */
  requireContextRecovery?: boolean | undefined;
  /** Whether the session continued an earlier one, told once it is open. */
  onSessionContinuity?: ((state: SessionContinuity) => void) | undefined;
  /** More directories Claude may work in beside `cwd` (Claude Code's `additionalDirectories`). */
  additionalDirectories?: readonly string[] | undefined;
  /**
   * The values the agent's secret references were delivered (`claudeSdkSecrets`, #1126): taken
   * out of everything this session logs or throws. Never logged or shown.
   */
  secretValues?: readonly string[] | undefined;
  /**
   * The agent's MCP servers, their secrets filled in (#1125). ORCA runs each one itself through
   * its MCP relay, on `host`, and Claude is given only an in-process SDK server by that name.
   */
  mcpServers?: readonly RelayedMcpServer[] | undefined;
  /** Where ORCA runs the MCP servers: the session's own host (ORCA's machine). */
  host?: AgentHost | undefined;
  /** Variables of ORCA's environment kept from Claude, and so from its MCP servers. */
  withheldEnv?: readonly string[] | undefined;
  /**
   * `keep`: the in-process hook records one line per decided call (#1123), which the session
   * offers as `hookTelemetry` for the engine to store (`diagnostics.toolCalls`). Off by default.
   */
  toolCallTelemetry?: "off" | "keep" | undefined;
  /**
   * Prewarmed Claude Code processes (#1143, `prewarm.ts`): with `count` above 0 a session that
   * may use one claims a spare from `pool` when one is parked, and the pool is topped up to
   * `count` once the session is open. Absent or 0, every session starts its own process.
   */
  spares?: { pool: ClaudeSdkSparePool; count: number } | undefined;
  /** Aborts the open while it is starting. */
  signal?: AbortSignal | undefined;
  logger?: Logger | undefined;
  clock?: Clock | undefined;
  /** How long `claude` has to answer the SDK's `initialize`. */
  startupTimeoutMs?: number | undefined;
  /** How long a turn has to end after an interrupt. Default: the agent's `cancelGraceMs`. */
  cancelGraceMs?: number | undefined;
  /** How long `claude` has to exit after its input ends before its process group is killed. */
  exitGraceMs?: number | undefined;
}

export const CLAUDE_SDK_STARTUP_TIMEOUT_MS = 30_000;
export const CLAUDE_SDK_EXIT_GRACE_MS = 5_000;
/** How long cleanup waits for the exit after the kill before it gives up observing it. */
const KILL_SETTLE_MS = 1_000;

interface ActiveTurn {
  /** Which turn a permission ask belongs to. */
  id: string;
  /** Aborted when the turn ends or is cancelled: its asks are retired. */
  abort: AbortController;
  started: number;
  resolve: (r: TurnResult) => void;
  reject: (e: Error) => void;
  cancelReason?: string;
  grace?: ReturnType<typeof setTimeout>;
  /** A main-loop call in this turn failed on a rate limit (#1127). */
  rateLimitedCall?: boolean;
  /** Claude Code reported the subscription limit reached during this turn. */
  rejectedInTurn?: boolean;
  /** This turn's last main-loop call, for its usage. */
  lastCall?: CallSample;
  /** The retry on another model a person picked in this turn, not yet reported (#1135). */
  approvedFallback?: { from: string; to: string };
}

/**
 * The refusal on Windows. A session owns Claude and everything it starts through a POSIX process
 * group; Windows has no tested equivalent yet (a job object), so nothing is launched there.
 */
export function claudeSdkPlatformUnsupported(agentId: string): OrcaError {
  return new OrcaError(
    "NOT_SUPPORTED",
    `agent ${agentId} has driver: claude-agent-sdk, which runs only on Linux and macOS for now: ` +
      `on Windows ORCA cannot yet stop everything Claude starts. Leave driver out to run Claude over ACP.`,
    { agentId, platform: process.platform },
  );
}

/** A Claude Code session id: what ORCA gives Claude Code and the only thing it resumes. */
const CLAUDE_SESSION_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/**
 * Open a session that runs Claude through the Claude Agent SDK, continuing one when asked (#1121).
 * With `secretValues` (#1126), as on the ACP route, every error the open or a later call throws
 * and everything the session logs has those values taken out, so a caller can return or write it
 * as it is.
 */
export async function openClaudeSdkSession(options: ClaudeSdkSessionOptions): Promise<AgentSession> {
  const values = [...(options.secretValues ?? [])].filter((v) => v.length > 0);
  if (values.length === 0) return openClaudeSdkContinuing(options);
  const redacted = <T>(work: () => Promise<T>) =>
    work().catch((error: unknown) => {
      throw redactError(error, values);
    });
  const session = await redacted(() =>
    openClaudeSdkContinuing({
      ...options,
      logger: redactingLogger(options.logger ?? silentLogger, () => values),
    }),
  );
  for (const method of ["prompt", "setConfigOption", "cancel", "close"] as const) {
    const original = session[method].bind(session) as (...args: unknown[]) => Promise<unknown>;
    (session as unknown as Record<string, unknown>)[method] = (...args: unknown[]) => redacted(() => original(...args));
  }
  // What the live controls report and refuse has the values taken out too (#1144).
  const live = session.liveControls;
  if (live)
    (session as { liveControls?: LiveSessionControls }).liveControls = {
      kinds: live.kinds,
      diagnostics: () => redacted(async () => redactSecretValues(await live.diagnostics(), values)),
      apply: (control, scope) => redacted(async () => redactSecretValues(await live.apply(control, scope), values)),
      ...(live.checkpoint
        ? {
            checkpoint: () => {
              const taken = live.checkpoint!();
              return { restore: async () => redactSecretValues(await taken.restore(), values) };
            },
          }
        : {}),
    };
  const checkpoints = session.fileCheckpoints;
  if (!checkpoints) return session;
  // A path Claude Code reports can hold a secret value too.
  const clean = (text: string) => redactSecretValues(text, values);
  return Object.assign(session, {
    fileCheckpoints: {
      sessionId: checkpoints.sessionId,
      observe: (listener) => checkpoints.observe(listener),
      preview: (checkpoint) =>
        redacted(() => checkpoints.preview(checkpoint)).then((r) => ({
          ...r,
          files: r.files.map(clean),
          ...(r.error !== undefined ? { error: clean(r.error) } : {}),
        })),
      rewind: (checkpoint) =>
        redacted(() => checkpoints.rewind(checkpoint)).then((r) => ({
          ...r,
          ...(r.error !== undefined ? { error: clean(r.error) } : {}),
        })),
    } satisfies FileCheckpoints,
  });
}

async function openClaudeSdkContinuing(options: ClaudeSdkSessionOptions): Promise<AgentSession> {
  // Checked before anything starts: a config ORCA cannot enforce as written is refused.
  claudeSdkSettingOptions(options.agent.claudeCode, options.protectedPaths, { remote: options.remote !== undefined });
  // A sandbox asked for and unable to start here is refused now, with what is missing (#1136).
  // Claude Code refuses it at startup too (`failIfUnavailable`); on an SSH host only that holds.
  if (claudeSandboxRequested(options.agent.claudeCode) && !options.remote) {
    const sandbox = claudeSandboxAvailability(process.platform, options.preflight.env["PATH"] ?? process.env["PATH"]);
    if (!sandbox.available)
      throw new OrcaError(
        "NOT_SUPPORTED",
        `agent ${options.agent.id} asks for Claude Code's command sandbox, which cannot start here: ${sandbox.reason}. ` +
          `ORCA refuses the session rather than run its commands unsandboxed.`,
        { agentId: options.agent.id, platform: process.platform },
      );
  }
  const resume = options.resumeSessionId?.trim() ? options.resumeSessionId : undefined;
  const required = options.requireContextRecovery === true;
  if (required && !resume) throw contextRecoveryFailure("missing-session-id");
  // The open decides the session and its continuity; only then is the observer told, outside the
  // load and its fallback. An observer that throws fails the open: the session it was told about
  // is closed and its process awaited, and the error is the caller's, never a load failure.
  const opened = async (session: AgentSession, continuity: SessionContinuity): Promise<AgentSession> => {
    try {
      options.onSessionContinuity?.(continuity);
    } catch (error) {
      await session.close().catch(() => undefined);
      throw withStartupTermination(
        error instanceof Error ? error : new OrcaError("INTERNAL", "the session continuity observer failed"),
        session.terminated ?? Promise.resolve(),
      );
    }
    return session;
  };
  if (!resume) return opened(await openClaudeSdkProcess(options, undefined), { mode: "fresh", reason: "new" });
  if (CLAUDE_SESSION_ID.test(resume)) {
    let resumed: AgentSession | undefined;
    try {
      resumed = await openClaudeSdkProcess(options, resume);
    } catch (error) {
      // A cancelled open, or one refused before Claude Code started, is the open's own failure.
      if (error instanceof OrcaError && error.code === "CANCELLED") throw error;
      if (error instanceof OrcaError && error.code === "NOT_SUPPORTED") throw error;
      const exit = startupTermination(error) ?? Promise.resolve();
      if (required) {
        const timedOut = error instanceof OrcaError && error.details?.["startup"] === "timeout";
        throw withStartupTermination(contextRecoveryFailure(timedOut ? "load-timeout" : "load-failed"), exit);
      }
      // One Claude Code at a time: the fresh one starts once the refused one is gone.
      await exit.catch(() => undefined);
    }
    if (resumed) return opened(resumed, { mode: "loaded", reason: "load-supported" });
  } else if (required) throw contextRecoveryFailure("load-failed");
  return opened(await openClaudeSdkProcess(options, undefined), { mode: "fresh", reason: "load-failed" });
}

/** One Claude Code process and its `query()`: a new session, or `resume`'s transcript continued. */
async function openClaudeSdkProcess(
  options: ClaudeSdkSessionOptions,
  resume: string | undefined,
): Promise<AgentSession> {
  const clock = options.clock ?? systemClock;
  const logger = options.logger ?? silentLogger;
  const { executable, env } = options.preflight;
  const cwd = options.cwd;
  const outputSchema = options.outputSchema;
  const openedSchemaKey = schemaKey(outputSchema);
  const cancelGraceMs = options.cancelGraceMs ?? options.agent.cancelGraceMs;
  const exitGraceMs = options.exitGraceMs ?? CLAUDE_SDK_EXIT_GRACE_MS;

  if (process.platform === "win32") throw claudeSdkPlatformUnsupported(options.agent.id);
  const remote = options.remote;
  if (remote && options.runtimeAttestation?.required === true)
    throw new OrcaError(
      "NOT_SUPPORTED",
      `agent ${options.agent.id} has nativeToolHook: experimental, but its Claude Code runs on host ${remote.hostId}, where ORCA cannot attest it.`,
      { agentId: options.agent.id, host: remote.hostId },
    );
  // ORCA reads the files Claude edits to know a restore is safe (#1139): only on its own machine.
  if (remote && options.fileCheckpoints)
    throw new OrcaError(
      "NOT_SUPPORTED",
      `agent ${options.agent.id} has claudeCode.fileCheckpoints: on, but its Claude Code runs on host ${remote.hostId}, where ORCA cannot read the files it edits; leave fileCheckpoints off there.`,
      { agentId: options.agent.id, host: remote.hostId },
    );
  checkClaudeSdkMcpServers(options.agent.id, options.mcpServers ?? []);
  if (options.signal?.aborted)
    throw new OrcaError("CANCELLED", `opening agent ${options.agent.id} was cancelled before it started`);

  // ---- what is fixed at start, and a prewarmed spare that matches it (#1143) -------------------
  const telemetry = options.toolCallTelemetry === "keep" ? inProcessHookTelemetry() : undefined;
  // Read once at start: whether Claude Code is told this session takes retry offers at all.
  const fallbackOfferDeclared = options.modelFallbackOffer
    ? (await options.modelFallbackOffer.state().catch(() => "off" as const)) !== "off"
    : false;
  const host: ClaudeSdkHostLevel = {
    agentId: options.agent.id,
    hostId: options.hostId,
    executable,
    claudeCodeVersion: options.preflight.version,
    env: { ...env },
    settingOptions: claudeSdkSettingOptions(options.agent.claudeCode, options.protectedPaths, {
      remote: remote !== undefined,
    }),
    // A refused turn stays refused (#1135): no switch to another model, and, with no dialog
    // kinds declared, no offer of one either. Claude Code's own memory follows `ownMemory`
    // (`own-memory.ts`).
    settings: {
      ...CLAUDE_REFUSAL_SETTINGS,
      ...(options.ownMemory ? claudeOwnMemorySettings(options.ownMemory) : {}),
    },
    // Declared only with somebody to ask and the agent's setting not off: undeclared, Claude
    // Code ends the turn with the refusal.
    dialogs: options.askElicitation !== undefined && fallbackOfferDeclared,
    // The audit hooks are always registered: their timeline notices are always kept (#1145).
    audit: true,
  };
  const spares = options.spares && options.spares.count > 0 ? options.spares : undefined;
  const spareIneligible = spares
    ? claudeSdkSpareIneligible({
        resume: resume !== undefined,
        remote: remote !== undefined,
        typedResult: options.outputSchema !== undefined,
        fileCheckpoints: options.fileCheckpoints === true,
        mcpServers: options.mcpServers?.length ?? 0,
        secretValues: options.secretValues?.filter((v) => v.length > 0).length ?? 0,
        settingSources: host.settingOptions.settingSources,
      })
    : "prewarm is off";
  if (spares && spareIneligible)
    logger.debug("this Claude Code session starts cold", { agentId: options.agent.id, why: spareIneligible });
  const spare: ClaudeSdkSpare | undefined =
    spares && !spareIneligible ? spares.pool.take(claudeSdkSpareKey(host)) : undefined;

  // ---- the owned process ------------------------------------------------------------------
  // Started here, or the one the spare started; either way the session's own from now on.
  const proc =
    spare?.process ??
    ownedClaudeProcess({
      agentId: options.agent.id,
      executable,
      cwd,
      remote,
      onSdkAbort: () => void stopRemote(),
    });
  const exited = proc.exited;
  const killGroup = (signal: NodeJS.Signals) => proc.killGroup(signal);
  /**
   * On another machine, what this launch started there is stopped there too, over a connection
   * of its own (#1130). A stop that cannot be confirmed is no evidence the process is gone:
   * `terminated` rejects and `close()` throws, with reason `remote-cleanup-unconfirmed`.
   */
  let remoteStopped: Promise<OrcaError | undefined> | undefined;
  const stopRemote = (): Promise<OrcaError | undefined> =>
    (remoteStopped ??= remote
      ? remote.stop().then(
          (r) => {
            if (r.stopped) return undefined;
            logger.warn("ORCA could not confirm that Claude Code stopped on the remote host", {
              agentId: options.agent.id,
              host: remote.hostId,
              reason: r.reason,
            });
            return claudeSdkRemoteCleanupUnconfirmed(options.agent.id, remote.hostId, r.reason ?? "unknown");
          },
          (e: unknown) => claudeSdkRemoteCleanupUnconfirmed(options.agent.id, remote.hostId, errorName(e)),
        )
      : Promise.resolve(undefined));
  // Once the process is gone, anything it started in its group goes too, here and there.
  const terminated: Promise<void> = exited.then(async () => {
    killGroup("SIGKILL");
    const unconfirmed = proc.spawned ? await stopRemote() : undefined;
    if (unconfirmed) throw unconfirmed;
  });
  // Nobody may ever await it (an aborted open); close() reports the same outcome.
  terminated.catch(() => undefined);

  // ---- input, permissions, the query --------------------------------------------------------
  const id = newId("sess", clock.now());
  /**
   * Claude Code's own session id: the transcript it keeps, and what a later session resumes. ORCA
   * chooses it for a session it starts; a claimed spare's comes with the claim.
   */
  let acpSessionId = resume ?? randomUUID();
  const input = new InputQueue();
  const abort = spare?.abort ?? new AbortController();
  let activeTurn: ActiveTurn | undefined;
  /** Which tool call started the subagent that made a tool call, from the stream (this turn's). */
  const parents = new Map<string, string>();
  // Set once the session is up; an ask before then has no turn and is denied anyway.
  let failAsk: (turnId: string, error: unknown) => void = () => undefined;
  /** Aborted when the session ends: its MCP servers serve nothing after it (#1125). */
  const sessionLive = new AbortController();
  /**
   * Who takes the session's audit trail (#1145): tool results, denials, config changes,
   * subagents, prompts and compactions, kept with the tool calls, so reported only when they are.
   * Denials, settings changes and compactions also reach the run's timeline as notices, always.
   */
  const reportListeners = new Set<(report: AgentReportInput) => void>();
  /** The files Claude's edit tools change, read before and after each edit (#1139). */
  const edits = options.fileCheckpoints ? fileEditObserver({ cwd, logger }) : undefined;
  // `emit` is defined further down, once the session's listeners are; a notice before then is dropped.
  let noticeSink: (update: acp.SessionUpdate) => void = () => undefined;
  const audit = claudeSdkAuditHooks({
    ...(telemetry
      ? {
          report: (r: AgentReportInput) => {
            for (const l of reportListeners)
              try {
                l(r);
              } catch (error) {
                logger.warn("a diagnostics listener failed", { error: errorName(error) });
              }
          },
        }
      : {}),
    notice: (update) => noticeSink(update),
    turnId: () => activeTurn?.id,
    secretValues: options.secretValues,
    onDropped: (count) =>
      logger.warn("audit reports came faster than they could be prepared; some were dropped", { count }),
  });
  const { preToolUse, canUseTool, authorizeMcp, elicitMcp, userDialog } = claudeSdkPermissionBridge({
    // A typed result's answer tool (#1137) is Claude handing in its answer, not a tool call.
    ...(outputSchema ? { typedResult: true } : {}),
    agent: options.agent,
    sessionId: id,
    cwd,
    protectedPaths: options.protectedPaths,
    permissionFiles: options.permissionFiles,
    askPermission: options.askPermission,
    askElicitation: options.askElicitation,
    onPermission: options.onPermission,
    liveTurn: () =>
      activeTurn && !activeTurn.cancelReason && !activeTurn.abort.signal.aborted
        ? { id: activeTurn.id, signal: activeTurn.abort.signal }
        : undefined,
    parentOf: (toolUseId) => parents.get(toolUseId),
    onAskFailed: (turnId, error) => failAsk(turnId, error),
    // Claude Code's offer to retry a refused turn on another model (#1135): only from the
    // session's own model to another one it offers, in a live turn; the person's pick is
    // recorded for that turn.
    modelFallback: {
      eligible: (original, fallback) =>
        activeTurn !== undefined &&
        original === model &&
        fallback !== model &&
        models.some((c) => c.value === fallback),
      approved: (original, fallback) => {
        if (activeTurn) activeTurn.approvedFallback = { from: original, to: fallback };
      },
      setting: options.modelFallbackOffer,
    },
    agentId: options.agent.id,
    sessionSignal: sessionLive.signal,
    additionalDirectories: options.additionalDirectories,
    remoteWorkspace: remote !== undefined,
    // The judge (#701, #1146): nothing it is sent may hold one of the session's secrets.
    ...(options.judgePermission
      ? {
          judgePermission: options.judgePermission,
          judgeKinds: options.judgeKinds,
          mcpServerNames: (options.mcpServers ?? []).map((m) => m.name),
          redact: (text: string) => redactSecretValues(text, [...(options.secretValues ?? [])]),
        }
      : {}),
    ...(telemetry ? { onToolCallTelemetry: (line: HookTelemetryLine) => telemetry.record(line) } : {}),
    logger,
  });
  /** Claude Code's retry offers being put to a person now: no live model switch meanwhile (#1144). */
  let offersOpen = 0;
  const countedUserDialog: typeof userDialog = async (...args) => {
    offersOpen++;
    try {
      return await userDialog(...args);
    } finally {
      offersOpen--;
    }
  };
  // ORCA's MCP relay (#1125): the real servers run on ORCA's side, started only for a request
  // the bridge allows; Claude is told a name and nothing else.
  const mcpServers = options.mcpServers ?? [];
  // Admitted once Claude has answered `initialize` and the session is ready, refused if it never
  // gets there or teardown begins first: no server starts for a session that is not open.
  let admit: (ready: boolean) => void = () => undefined;
  const ready = new Promise<boolean>((r) => (admit = r));
  let relay: McpRelay | undefined;
  /** Every value the session read, the servers' own included: none of them reaches Claude through a server. */
  const mcpSecretValues = [...(options.secretValues ?? [])];
  if (mcpServers.length > 0) {
    if (!options.host)
      throw new OrcaError("INTERNAL", `agent ${options.agent.id}: MCP servers need the session's host to run on`);
    relay = createMcpRelay({
      host: options.host,
      cwd,
      withheldEnv: options.withheldEnv,
      redact: (text) => redactSecretValues(text, mcpSecretValues),
      servers: mcpServers.map((m) => ({ name: m.name, command: m.command, args: [...m.args], env: { ...m.env } })),
      admitted: ready,
      authorize: authorizeMcp,
      // A form a server asks for during a tool call goes to a person, as Claude's questions do (#1135).
      ...(options.askElicitation ? { elicit: elicitMcp } : {}),
      logger,
      clientInfo: { ...ORCA_CLIENT_INFO },
      exitGraceMs,
    });
  }
  // The retry offer is counted while it is open, so a live model switch waits for it (#1144).
  const callbacks = {
    preToolUse,
    canUseTool,
    auditHooks: audit.hooks,
    userDialog: countedUserDialog,
    editHooks: edits?.hooks,
  };
  /** The session's query: started here, or, for a spare, the claim's (made once it is attested). */
  let q: Query | undefined = spare
    ? undefined
    : query({
        prompt: input,
        options: {
          ...claudeSdkHostOptions(host, callbacks, abort, proc.spawn),
          cwd,
          ...(options.additionalDirectories?.length
            ? { additionalDirectories: [...options.additionalDirectories] }
            : {}),
          // Copies of the files Claude's edit tools change, kept by each turn's message (#1139).
          // Start-only, so such a session never takes a spare either.
          ...(options.fileCheckpoints ? { enableFileCheckpointing: true } : {}),
          ...(resume ? { resume } : { sessionId: acpSessionId }),
          // A typed step result (#1137): Claude Code ends each turn with an answer of this shape.
          // Start-only, so such a session never takes a spare (`claudeSdkSpareIneligible`).
          ...(outputSchema ? { outputFormat: { type: "json_schema", schema: outputSchema } } : {}),
          ...(relay
            ? {
                mcpServers: claudeSdkMcpServers(relay, mcpServers, (value) =>
                  redactSecretValues(value, mcpSecretValues),
                ),
              }
            : {}),
        },
      });

  let terminating: Promise<void> | undefined;
  let resolveClosed: () => void = () => undefined;
  const closed = new Promise<void>((r) => (resolveClosed = r));
  /** End the input, give claude `exitGraceMs` to exit, then kill its group. Settles either way. */
  const terminate = (): Promise<void> =>
    (terminating ??= (async () => {
      // Retired first: nothing new is admitted or started once teardown begins.
      admit(false);
      sessionLive.abort();
      const relayClosed = relay?.close().catch(() => undefined);
      input.end();
      // A spare never claimed is discarded: its process ends on its own.
      if (spare && !q) spare.spare.close();
      if (proc.spawned && !(await within(exited, exitGraceMs))) {
        logger.warn("claude did not exit after its input ended; killing it", { agentId: options.agent.id });
        killGroup("SIGKILL");
        abort.abort();
        await within(exited, KILL_SETTLE_MS);
      }
      abort.abort();
      try {
        q?.close();
      } catch {
        // already closed
      }
      // Closed means nothing of it still runs on the other machine either, or says it may.
      if (proc.spawned && remote) await stopRemote();
      await relayClosed;
      // The last reports and lines the hooks recorded are handed over before the session counts
      // as closed.
      audit.flush();
      await telemetry?.finish();
      resolveClosed();
    })());

  // ---- startup ---------------------------------------------------------------------------
  const startupTimeoutMs = options.startupTimeoutMs ?? CLAUDE_SDK_STARTUP_TIMEOUT_MS;
  let startupTimer: ReturnType<typeof setTimeout> | undefined;
  let onOpenAbort: (() => void) | undefined;
  let initResult: SDKControlInitializeResponse | undefined;
  /** Ends a startup step that is still running when the open is refused. */
  const startupAbort = new AbortController();
  /** Which Claude Code runs (#1124), from ORCA's own side; see `runtimeAttestation`. */
  // A `claude` on another machine is not ORCA's child: what it runs is not attested (#1130).
  const attest: typeof attestClaudeSdkRuntime = remote
    ? () =>
        Promise.resolve({
          verified: false,
          reason: `Claude Code runs on host ${remote.hostId}, where ORCA does not attest it`,
        })
    : (options.runtimeAttestation?.attest ?? attestClaudeSdkRuntime);
  const required = options.runtimeAttestation?.required === true;
  let attestation: Promise<ClaudeSdkRuntimeAttestation> | undefined;
  const reportAttestation = (result: ClaudeSdkRuntimeAttestation) => {
    try {
      options.runtimeAttestation?.onResult?.(result);
    } catch {
      // An observer's failure is not the session's.
    }
    return result;
  };
  const openedAt = performance.now();
  /** Why a taken spare could not serve the session, which then starts cold; its prompt never ran. */
  let spareFallback: string | undefined;
  /** How long the claimed spare was parked. */
  let parkedMs: number | undefined;
  try {
    // Each loser of the races below must not become an unhandled rejection later.
    const exitedFirst = exited.then(() => Promise.reject(startupFailure("exited before it answered")));
    exitedFirst.catch(() => undefined);
    // One deadline and one cancellation for the whole open, the attestation included.
    const bounded = new Promise<never>((_, reject) => {
      startupTimer = setTimeout(
        () => reject(startupFailure("did not answer in time", { startup: "timeout" })),
        startupTimeoutMs,
      );
      onOpenAbort = () => reject(new OrcaError("CANCELLED", `opening agent ${options.agent.id} was cancelled`));
      options.signal?.addEventListener("abort", onOpenAbort, { once: true });
      if (options.signal?.aborted) onOpenAbort();
    });
    bounded.catch(() => undefined);
    const attestNow = () =>
      attest({
        pid: proc.pid,
        claudeCodeVersion: options.preflight.version,
        pairs: options.runtimeAttestation?.pairs,
        signal: startupAbort.signal,
      }).then(reportAttestation);
    const refuseUnverified = (result: ClaudeSdkRuntimeAttestation) => {
      if (!result.verified)
        throw new OrcaError(
          "NOT_SUPPORTED",
          `agent ${options.agent.id} has nativeToolHook: experimental, but the Claude Code it runs is not one ORCA verified: ${result.reason}. ` +
            `ORCA refuses the session rather than run it unattested; use the pinned Claude Code (docs/agents/claude-agent-sdk.md), or remove nativeToolHook.`,
          { agentId: options.agent.id, executable, reason: result.reason },
        );
    };
    if (spare) {
      // A spare that went away is no failure of the session: nothing ran in it, so it starts cold.
      const spareGone = exited.then(() => Promise.reject(new SpareFallback("spare_exited")));
      spareGone.catch(() => undefined);
      // The spare's process is attested before it is given any work (#1124): it is the process
      // the session will run, started by ORCA as a cold one is.
      attestation = attestNow();
      if (required) {
        refuseUnverified(await Promise.race([attestation, bounded, spareGone]));
        if (options.signal?.aborted)
          throw new OrcaError("CANCELLED", `opening agent ${options.agent.id} was cancelled`);
      }
      if (proc.exitObserved) throw new SpareFallback("spare_exited");
      // ORCA's decisions take over from the spare's deny-everything stand-ins, then the claim.
      spare.bind(callbacks);
      try {
        q = spare.spare.claim({
          prompt: input,
          options: {
            cwd,
            ...(options.additionalDirectories?.length
              ? { additionalDirectories: [...options.additionalDirectories] }
              : {}),
            permissionMode: "default",
          },
        });
      } catch {
        throw new SpareFallback("claim_not_sent");
      }
      const claimed = await Promise.race([
        spare.spare.claimed.catch((e: unknown) => Promise.reject(new SpareFallback(claimCode(e)))),
        bounded,
      ]);
      if (!CLAUDE_SESSION_ID.test(claimed.sessionId)) throw new SpareFallback("session_id_not_uuid");
      // The folder Claude Code took must be the session's.
      const expected = await realpath(cwd).catch(() => cwd);
      if (claimed.cwd !== expected) throw new SpareFallback("cwd_differs");
      acpSessionId = claimed.sessionId;
      parkedMs = claimed.parkedMs;
      const initialized = q.initializationResult();
      initialized.catch(() => undefined);
      initResult = await Promise.race([initialized, bounded, exitedFirst]);
    } else {
      const initialized = q!.initializationResult();
      initialized.catch(() => undefined);
      initResult = await Promise.race([initialized, bounded, exitedFirst]);
      attestation = attestNow();
      if (required) {
        refuseUnverified(await Promise.race([attestation, bounded, exitedFirst]));
        // The process that was attested must still be the one the session runs.
        if (proc.exitObserved) throw startupFailure("exited while ORCA checked it");
        if (options.signal?.aborted)
          throw new OrcaError("CANCELLED", `opening agent ${options.agent.id} was cancelled`);
      }
    }
  } catch (e) {
    startupAbort.abort();
    if (e instanceof SpareFallback) spareFallback = e.code;
    else {
      const error =
        e instanceof OrcaError ? e : startupFailure("refused to start a session", { sdkError: errorName(e) });
      // The child, its group and the relay (nothing admitted, nothing queued served) go first.
      await terminate();
      throw withStartupTermination(error, proc.spawned && !proc.exitObserved ? terminated : Promise.resolve());
    }
  } finally {
    if (startupTimer) clearTimeout(startupTimer);
    if (onOpenAbort) options.signal?.removeEventListener("abort", onOpenAbort);
  }
  if (spareFallback !== undefined) {
    // Nothing ran in it: it is let go, and the session starts its own Claude Code once it is gone.
    logger.info("a prewarmed Claude Code process could not take the session; starting one", {
      agentId: options.agent.id,
      reason: spareFallback,
    });
    spares?.pool.claimFailed(claudeSdkSpareKey(host));
    await terminate();
    // A cold Claude Code starts only once the spare's is known to be gone. When its exit cannot
    // be confirmed, or its cleanup reports a failure, the launch is refused and says so rather
    // than run a second process beside one that may still be there.
    if (!proc.exitObserved)
      throw withStartupTermination(
        new OrcaError(
          "AGENT_TRANSPORT",
          `agent ${options.agent.id}: a prewarmed Claude Code could not take the session and ORCA could not confirm it stopped; no other was started`,
          { agentId: options.agent.id, reason: "spare-cleanup-unconfirmed", claim: spareFallback },
        ),
        terminated,
      );
    const cleanup = await terminated.then(
      () => undefined,
      (e: unknown) => e,
    );
    if (cleanup !== undefined)
      throw cleanup instanceof Error
        ? cleanup
        : new OrcaError("AGENT_TRANSPORT", `agent ${options.agent.id}: the prewarmed Claude Code's cleanup failed`);
    return openClaudeSdkProcess({ ...options, spares: undefined }, resume).then((session) => {
      spares?.pool.fill(host, spares.count, logger);
      return session;
    });
  }

  function startupFailure(what: string, details: Record<string, unknown> = {}): OrcaError {
    return new OrcaError(
      "AGENT_TRANSPORT",
      `agent ${options.agent.id}: Claude Code (${executable}) ${what} when the Claude Agent SDK started it`,
      { agentId: options.agent.id, executable, ...details },
    );
  }
  // Not required: the session runs whatever the result, which is only logged.
  if (!required)
    void attestation?.then((result) => {
      if (!result.verified)
        logger.warn("the Claude Code this session runs is not one ORCA verified", {
          agentId: options.agent.id,
          reason: result.reason,
        });
    });

  // ---- the session -----------------------------------------------------------------------
  admit(true);
  // How long the open took, with or without a spare (#1143), and the spares kept topped up.
  logger.info("Claude Code session ready", {
    agentId: options.agent.id,
    prewarmed: spare !== undefined,
    readyMs: Math.round(performance.now() - openedAt),
    ...(parkedMs !== undefined ? { parkedMs } : {}),
  });
  if (spares && !spareIneligible) spares.pool.fill(host, spares.count, logger);
  const sdk: Query = q!;
  const models = claudeModelChoices(initResult!.models);
  let model = initialModel(models);
  let effort = CLAUDE_SDK_DEFAULT_EFFORT;
  let configOptions = claudeSdkConfigOptions(models, model, effort);
  /** One change at a time, so the SDK and the options never disagree about the order. */
  let configChain: Promise<unknown> = Promise.resolve();
  const configRefusal = (configId: string, value: unknown, why: string, details: Record<string, unknown> = {}) =>
    new OrcaError(
      "AGENT_PROTOCOL",
      `agent '${options.agent.id}' rejected session/set_config_option ${configId}=${String(value)}: ${why}`,
      { configId, value, ...details },
    );
  const sendEffort = (next: string) =>
    sdk.applyFlagSettings({ effortLevel: next === CLAUDE_SDK_DEFAULT_EFFORT ? null : (next as ClaudeEffort) });
  /** Changes asked for and not yet settled: no turn starts then, and no change starts during a turn. */
  let configPending = 0;
  /** `live`: a person's live switch (#1144), which may land in a running turn. */
  const setOption = async (configId: string, value: string | boolean, live = false): Promise<SessionConfigOption[]> => {
    if (ended || terminating)
      throw new OrcaError("AGENT_TRANSPORT", `agent ${options.agent.id}: the session has ended`);
    if (activeTurn && !live)
      throw new OrcaError(
        "RUN_STATE",
        `agent ${options.agent.id}: a turn is running; change ${configId} after it ends`,
      );
    // The retry a person is being shown, or picked, names the session's model now (#1135): a
    // switch under it would make that retry one nobody approved.
    if (live && (offersOpen > 0 || activeTurn?.approvedFallback))
      throw new OrcaError(
        "RUN_STATE",
        `agent ${options.agent.id}: Claude Code's offer to retry on another model is open; switch the model after it is answered`,
      );
    if (typeof value !== "string") throw configRefusal(configId, value, "it takes a value from its list");
    const option = configOptions.find((o) => o.id === configId);
    if (!option) throw configRefusal(configId, value, "the session has no such option");
    const offered = configOptionValues(option).map((o) => o.value);
    if (!offered.includes(value))
      throw configRefusal(configId, value, `offered: ${offered.join(", ")}`, { available: offered });
    const nextModel = configId === CLAUDE_SDK_MODEL_OPTION ? value : model!;
    // An effort the new model does not take goes back to the default, which every model takes,
    // so it is set first, while the old model is still on: then only the model call is left.
    const nextEffort =
      configId === CLAUDE_SDK_MODEL_OPTION
        ? effortFits(models, value, effort)
          ? effort
          : CLAUDE_SDK_DEFAULT_EFFORT
        : value;
    {
      let effortSent = false;
      try {
        if (nextEffort !== effort) {
          await sendEffort(nextEffort);
          effortSent = true;
        }
        if (nextModel !== model) await sdk.setModel(nextModel);
      } catch (e) {
        // Put back what was already changed. If that fails too, ORCA no longer knows what Claude
        // runs on, so the session is stopped rather than left in a state nobody chose.
        if (effortSent) {
          try {
            await sendEffort(effort);
          } catch {
            logger.warn("claude did not take back an effort change; stopping the session", {
              agentId: options.agent.id,
            });
            void terminate();
            throw new OrcaError(
              "AGENT_TRANSPORT",
              `agent ${options.agent.id}: Claude Code took part of the change ${configId}=${value} and refused to undo it; the session was stopped`,
              { configId, value, sdkError: errorName(e) },
            );
          }
        }
        throw configRefusal(configId, value, "Claude Code refused it", { sdkError: errorName(e) });
      }
      model = nextModel;
      effort = nextEffort;
      configOptions = claudeSdkConfigOptions(models, model, effort);
      return configOptions;
    }
  };
  const listeners = new Set<(e: SessionUpdateEvent) => void>();
  const tools = new Map<string, string>();
  /** Claude Code's background tasks, and the permission mode it last reported (#1144). */
  const tasks = new LiveTaskSet();
  let permissionMode: string | undefined = "default";
  /** Set while ORCA waits for Claude Code to confirm it left a mode ORCA does not offer: no turn starts. */
  let modeFenced = false;
  let rateLimit: SDKRateLimitInfo | undefined;
  let ended: Error | undefined;

  const emit = (raw: acp.SessionUpdate) => {
    const event: SessionUpdateEvent = { sessionId: id, raw, summary: summarizeUpdate(raw), at: clock.now() };
    for (const l of listeners) {
      try {
        l(event);
      } catch (e) {
        logger.warn("session update listener threw", { error: String(e) });
      }
    }
  };
  // The audit hooks' timeline notices (#1145) go out as the session's own updates.
  noticeSink = emit;

  const settle = (turn: ActiveTurn, outcome: TurnResult | Error) => {
    if (activeTurn !== turn) return;
    activeTurn = undefined;
    turn.abort.abort("turn ended");
    parents.clear();
    if (turn.grace) clearTimeout(turn.grace);
    if (outcome instanceof Error) turn.reject(outcome);
    else turn.resolve(outcome);
  };

  /**
   * Claude Code reported a refused turn retried on another model (#1135) that nobody approved:
   * the turn fails and the session stops, and the model option is unchanged.
   */
  const unapprovedFallback = () => {
    const error = new OrcaError(
      "AGENT_PROTOCOL",
      `agent ${options.agent.id}: Claude Code retried a refused turn on a model nobody approved; the session was stopped`,
    );
    logger.warn("Claude Code retried a refused turn on a model nobody approved; stopping the session", {
      agentId: options.agent.id,
    });
    ended ??= error;
    if (activeTurn) settle(activeTurn, error);
    void terminate();
  };

  const handle = (m: SDKMessage) => {
    tasks.handle(m);
    if (m.type === "system" && (m.subtype === "init" || m.subtype === "status") && typeof m.permissionMode === "string")
      permissionMode = m.permissionMode;
    // A subagent's tool calls name the tool call that started it.
    if (m.type === "assistant" && typeof m.parent_tool_use_id === "string")
      for (const block of m.message.content) if (block.type === "tool_use") parents.set(block.id, m.parent_tool_use_id);
    for (const update of sessionUpdates(m, tools)) emit(update);
    // Usage and limits as Claude Code reports them (#1127).
    if (m.type === "assistant" && m.parent_tool_use_id === null) {
      if (activeTurn && m.message.usage && typeof m.message.model === "string")
        activeTurn.lastCall = { usage: m.message.usage, model: m.message.model };
      if (m.error === "rate_limit" && activeTurn) activeTurn.rateLimitedCall = true;
    }
    // A turn retried on the fallback model (#1135). Only the retry a person picked in this turn,
    // from the session's model to the one they were shown, is taken: the session's model then
    // follows it, and it is said. Any other retry ran on a model nobody approved, so the turn
    // fails and the session is stopped rather than shown as running on it.
    if (m.type === "system" && m.subtype === "model_refusal_fallback" && m.direction === "retry") {
      const turn = activeTurn;
      const approved = turn?.approvedFallback;
      if (turn) delete turn.approvedFallback;
      if (
        !turn ||
        !approved ||
        m.original_model !== approved.from ||
        m.fallback_model !== approved.to ||
        approved.from !== model ||
        !models.some((c) => c.value === approved.to)
      ) {
        unapprovedFallback();
        return;
      }
      emit(refusalFallbackNotice(m));
      if (m.scope !== "local") {
        model = approved.to;
        if (!effortFits(models, model, effort)) effort = CLAUDE_SDK_DEFAULT_EFFORT;
        configOptions = claudeSdkConfigOptions(models, model, effort);
      }
    }
    if (m.type === "rate_limit_event") {
      rateLimit = m.rate_limit_info;
      if (activeTurn && m.rate_limit_info.status === "rejected") activeTurn.rejectedInTurn = true;
      const notice = rateLimitNotice(m.rate_limit_info);
      if (notice) emit(notice);
    }
    if (m.type === "result" && activeTurn) {
      const usage = usageUpdate(m, activeTurn.lastCall);
      if (usage) emit(usage);
    }
    // A turn that went through says a reached limit has lifted, whether or not Claude Code said so.
    if (m.type === "result" && m.subtype === "success" && !m.is_error && rateLimit?.status === "rejected")
      rateLimit = undefined;
    if (m.type === "result" && activeTurn) {
      const turn = activeTurn;
      const limit = turn.cancelReason
        ? undefined
        : usageLimitFailure(options.agent.id, m, {
            rateLimit,
            rateLimitedCall: turn.rateLimitedCall === true,
            rejectedInTurn: turn.rejectedInTurn === true,
            now: clock.now(),
          });
      settle(turn, limit ?? turnOutcome(m, turn, clock.now(), options.agent.id, outputSchema !== undefined));
    }
  };

  void (async () => {
    let end: OrcaError;
    try {
      for await (const m of sdk) handle(m);
      end = new OrcaError("AGENT_TRANSPORT", `agent ${options.agent.id}: Claude Code ended the session`);
    } catch (e) {
      end = new OrcaError("AGENT_TRANSPORT", `agent ${options.agent.id}: the Claude Agent SDK session failed`, {
        sdkError: errorName(e),
      });
    }
    ended = end;
    if (activeTurn) settle(activeTurn, end);
    await terminate();
  })();

  const requestCancel = (reason: string) => {
    const turn = activeTurn;
    if (!turn || turn.cancelReason) return;
    turn.cancelReason = reason;
    turn.abort.abort(reason);
    logger.debug("interrupting claude turn", { reason, graceMs: cancelGraceMs });
    void sdk.interrupt().catch(() => undefined /* the process may already be gone */);
    turn.grace = setTimeout(() => {
      settle(
        turn,
        new OrcaError(
          "AGENT_TRANSPORT",
          `agent ${options.agent.id}: Claude Code did not end its turn within ${cancelGraceMs}ms of an interrupt (${reason}); stopping it`,
          { reason },
        ),
      );
      void terminate();
    }, cancelGraceMs);
  };

  // ---- live controls (#1144) ----------------------------------------------------------------
  const mcpNames = mcpServers.map((m) => m.name);
  const liveRefusal = (what: string, details: Record<string, unknown> = {}) =>
    new OrcaError("AGENT_PROTOCOL", `agent ${options.agent.id}: ${what}`, details);
  const assertLive = () => {
    if (ended || terminating)
      throw new OrcaError("AGENT_TRANSPORT", `agent ${options.agent.id}: the session has ended`);
  };
  /** One control at a time, after any config change already asked for. */
  let liveChain: Promise<unknown> = Promise.resolve();
  const serialized = <T>(work: () => Promise<T>): Promise<T> => {
    const next = liveChain.then(work);
    liveChain = next.catch(() => undefined);
    return next;
  };
  /** The MCP servers a live control turned off (#1144), for the step's put-back. */
  const mcpOff = new Set<string>();
  /** A config change through the same chain as a run's model selection, allowed in a running turn. */
  const liveOption = (configId: string, value: string, check: () => void = () => undefined) => {
    configPending++;
    const next = configChain
      .then(() => {
        check();
        return setOption(configId, value, true);
      })
      .finally(() => configPending--);
    configChain = next.catch(() => undefined);
    return next;
  };
  /** Ask for `mode` and accept only an answer that names it. */
  const confirmedMode = async (mode: LivePermissionMode): Promise<boolean> => {
    try {
      return (await sdk.setPermissionMode(mode))?.mode === mode;
    } catch {
      return false;
    }
  };
  /**
   * Put the permission mode back to `target` before anything else runs: no turn starts until
   * Claude Code's answer names `target` (and a running one is interrupted when `interrupt`), and
   * any other answer, or none, stops the session.
   */
  const fenceMode = async (target: LivePermissionMode, interrupt: boolean, why: string): Promise<void> => {
    modeFenced = true;
    permissionMode = undefined;
    if (interrupt && activeTurn) requestCancel(why);
    if (!(await confirmedMode(target))) {
      const stopped = new OrcaError(
        "AGENT_TRANSPORT",
        `agent ${options.agent.id}: Claude Code did not confirm a permission mode ORCA offers; the session was stopped`,
      );
      logger.warn("Claude Code did not confirm a permission mode ORCA offers; stopping the session", {
        agentId: options.agent.id,
      });
      ended ??= stopped;
      if (activeTurn) settle(activeTurn, stopped);
      void terminate();
      throw stopped;
    }
    permissionMode = target;
    modeFenced = false;
  };
  const applyLive = async (
    control: LiveSessionControl,
    scope: LiveControlScope | undefined,
  ): Promise<LiveSessionControlOutcome> => {
    assertLive();
    // A control is its step's (Cal on PR 1639): once the step lets go, it changes nothing more.
    const held = () => {
      if (scope && !scope.held())
        throw new OrcaError(
          "RUN_STATE",
          `agent ${options.agent.id}: the step let go of the session; the ${control.kind} control changed nothing`,
        );
    };
    held();
    switch (control.kind) {
      case "model": {
        const before = model;
        const beforeEffort = effort;
        configPending++;
        const next = configChain
          .then(() => {
            held();
            return setOption(CLAUDE_SDK_MODEL_OPTION, control.model, true);
          })
          .finally(() => configPending--);
        configChain = next.catch(() => undefined);
        await next;
        const reset = effort !== beforeEffort ? `; effort back to ${effort}` : "";
        return { record: `model switched to ${control.model} (was ${before ?? "unknown"})${reset}` };
      }
      case "permission-mode": {
        if (!(LIVE_PERMISSION_MODES as readonly string[]).includes(control.mode))
          throw liveRefusal(`permission mode ${String(control.mode)} is not one ORCA offers`, {
            available: [...LIVE_PERMISSION_MODES],
          });
        const before = permissionMode;
        const back: LivePermissionMode =
          before !== undefined && (LIVE_PERMISSION_MODES as readonly string[]).includes(before)
            ? (before as LivePermissionMode)
            : "default";
        // A step that let go is refused before anything is sent: then nothing changed.
        held();
        let answered: string | undefined;
        try {
          answered = (await sdk.setPermissionMode(control.mode))?.mode;
        } catch (e) {
          // Sent, but not answered: whether the mode changed is unknown (#1144 review). Nothing
          // more runs until Claude Code confirms the mode the step had, or the session stops.
          await fenceMode(back, false, "Claude Code did not answer a permission mode change");
          throw liveRefusal(
            `Claude Code did not answer permission mode ${control.mode}; it confirmed it is back to ${back}`,
            { sdkError: errorName(e) },
          );
        }
        // Only Claude Code's answer naming a mode says which mode is on: an answer with no mode
        // confirms nothing, not even the one asked for (#1144 review).
        if (answered === undefined || !(LIVE_PERMISSION_MODES as readonly string[]).includes(answered)) {
          // Claude Code runs in a mode ORCA never offers, or one nobody knows. Until Claude Code
          // itself confirms `default`, nothing more runs: no turn starts, and a running one is
          // interrupted. Only an answer naming `default` is that confirmation; an answer with no
          // mode, another mode, or a failure is none, and the session is stopped.
          await fenceMode("default", true, "Claude Code did not confirm a permission mode ORCA offers");
          throw liveRefusal(
            `Claude Code did not confirm permission mode ${control.mode}; it confirmed it is back to default`,
          );
        }
        if (answered !== control.mode && answered === back) {
          permissionMode = answered;
          throw liveRefusal(`Claude Code answered permission mode ${control.mode} with ${answered}, as before`);
        }
        if (answered !== control.mode) {
          // Another mode ORCA offers is on: a change all the same, and not the one asked for. It
          // is put back now, with Claude Code's confirmation, so no caller has to know of it.
          permissionMode = answered;
          await fenceMode(back, false, "Claude Code answered another permission mode");
          throw liveRefusal(
            `Claude Code answered permission mode ${control.mode} with ${answered}; it confirmed it is back to ${back}`,
          );
        }
        permissionMode = answered;
        return { record: `permission mode set to ${answered} (was ${before ?? "unknown"})` };
      }
      case "stop-task": {
        if (!tasks.has(control.taskId))
          throw liveRefusal(`no running background task ${control.taskId}`, { taskId: control.taskId });
        try {
          held();
          await sdk.stopTask(control.taskId);
        } catch (e) {
          throw liveRefusal(`Claude Code did not stop task ${control.taskId}`, { sdkError: errorName(e) });
        }
        return { record: `background task ${control.taskId} stopped` };
      }
      case "mcp-reconnect":
      case "mcp-enabled": {
        // Only the servers ORCA gave the session; their calls are still decided by ORCA's policy.
        if (!mcpNames.includes(control.server))
          throw liveRefusal(`the session has no MCP server ${control.server} from ORCA`, { server: control.server });
        held();
        try {
          if (control.kind === "mcp-reconnect") await sdk.reconnectMcpServer(control.server);
          else {
            await sdk.toggleMcpServer(control.server, control.enabled);
            if (control.enabled) mcpOff.delete(control.server);
            else mcpOff.add(control.server);
          }
        } catch (e) {
          throw liveRefusal(`Claude Code refused the change to MCP server ${control.server}`, {
            server: control.server,
            sdkError: errorName(e),
          });
        }
        return {
          record:
            control.kind === "mcp-reconnect"
              ? `MCP server ${control.server} reconnected`
              : `MCP server ${control.server} turned ${control.enabled ? "on" : "off"}`,
        };
      }
      default:
        throw liveRefusal(`unknown live control ${String((control as { kind?: unknown }).kind)}`);
    }
  };
  const diagnostics = async (): Promise<LiveSessionDiagnostics> => {
    assertLive();
    const unavailable: LiveSessionDiagnostics["unavailable"] = [];
    const [commands, context, servers] = await Promise.all([
      answerWithin(sdk.supportedCommands(), LIVE_READ_MS),
      // `summary`: from the last response and local estimates, with no token-count calls.
      answerWithin(sdk.getContextUsage({ detail: "summary" }), LIVE_READ_MS),
      mcpNames.length > 0 ? answerWithin(sdk.mcpServerStatus(), LIVE_READ_MS) : Promise.resolve([]),
    ]);
    if (commands === undefined) unavailable.push("commands");
    const contextUsage = liveContextUsage(context);
    if (contextUsage === undefined) unavailable.push("context");
    if (servers === undefined) unavailable.push("mcpServers");
    return {
      ...(model !== undefined ? { model } : {}),
      effort,
      ...(permissionMode !== undefined ? { permissionMode } : {}),
      permissionModes: [...LIVE_PERMISSION_MODES] as LivePermissionMode[],
      turnRunning: activeTurn !== undefined,
      models: models.map((c) => ({
        value: c.value,
        name: c.name,
        ...(c.description ? { description: c.description } : {}),
      })),
      commands: liveCommands(commands),
      ...(contextUsage ? { context: contextUsage } : {}),
      mcpServers: servers === undefined ? [] : liveMcpServers(servers, mcpNames),
      tasks: tasks.list(),
      unavailable,
    };
  };
  const liveControls: LiveSessionControls = {
    kinds: [
      "model",
      "permission-mode",
      "stop-task",
      ...(mcpNames.length > 0 ? (["mcp-reconnect", "mcp-enabled"] as const) : []),
    ],
    diagnostics,
    apply: (control, scope) => serialized(() => applyLive(control, scope)),
    checkpoint: () => {
      const saved = { model, effort, permissionMode, off: new Set(mcpOff) };
      return {
        // Between steps, after the turn: what this step's controls changed goes back before the
        // session can reach the next step. A setting that cannot be put back, with Claude Code's
        // confirmation where it gives one, stops the session rather than hand it on.
        restore: () =>
          serialized(async () => {
            const restored: LiveSettingRestored[] = [];
            if (ended || terminating) return restored;
            const fail = () => {
              const stopped = new OrcaError(
                "AGENT_TRANSPORT",
                `agent ${options.agent.id}: a live control could not be put back when its step ended; the session was stopped`,
              );
              logger.warn("a live control could not be put back when its step ended; stopping the session", {
                agentId: options.agent.id,
              });
              ended ??= stopped;
              void terminate();
              return restored;
            };
            try {
              if (saved.model !== undefined && model !== saved.model) {
                const was = model;
                await liveOption(CLAUDE_SDK_MODEL_OPTION, saved.model);
                restored.push({
                  kind: "model",
                  record: `model put back to ${saved.model} (was ${was ?? "unknown"}) as its step ended`,
                });
              }
              if (effort !== saved.effort) {
                const was = effort;
                await liveOption(CLAUDE_SDK_EFFORT_OPTION, saved.effort);
                restored.push({
                  kind: "effort",
                  record: `effort put back to ${saved.effort} (was ${was}) as its step ended`,
                });
              }
            } catch {
              return fail();
            }
            if (saved.permissionMode !== undefined && permissionMode !== saved.permissionMode) {
              const target = saved.permissionMode as LivePermissionMode;
              const was = permissionMode;
              if (!(LIVE_PERMISSION_MODES as readonly string[]).includes(target) || !(await confirmedMode(target)))
                return fail();
              permissionMode = target;
              restored.push({
                kind: "permission-mode",
                record: `permission mode put back to ${target} (was ${was ?? "unknown"}) as its step ended`,
              });
            }
            for (const server of mcpNames) {
              const wasOff = saved.off.has(server);
              if (mcpOff.has(server) === wasOff) continue;
              try {
                await sdk.toggleMcpServer(server, !wasOff);
              } catch {
                return fail();
              }
              if (wasOff) mcpOff.add(server);
              else mcpOff.delete(server);
              restored.push({
                kind: "mcp-enabled",
                record: `MCP server ${server} turned ${wasOff ? "off" : "on"} again as its step ended`,
              });
            }
            return restored;
          }),
      };
    },
  };

  // An answerer that failed fails the live turn it was asked in, as on the ACP route, and the
  // session is retired with it: Claude's turn has not ended, and whatever it sends later must
  // never be taken for the next prompt's (#1306 review).
  failAsk = (turnId, error) => {
    const turn = activeTurn;
    if (!turn || turn.id !== turnId) return;
    ended = new OrcaError(
      "AGENT_TRANSPORT",
      `agent ${options.agent.id}: the session was stopped after its permission answerer failed`,
    );
    settle(
      turn,
      error instanceof Error ? error : new OrcaError("INTERNAL", "permission callback failed", {}, { cause: error }),
    );
    void terminate();
  };

  /**
   * Claude Code's rewind of the files its edit tools changed since `checkpoint` (#1139), as a
   * preview (`dryRun`, which names the files) or for real (which names none). Never during a
   * turn, when Claude could be changing them still.
   */
  const askRewind = async (checkpoint: string, dryRun: boolean) => {
    if (ended || terminating)
      throw new OrcaError("AGENT_TRANSPORT", `agent ${options.agent.id}: the session has ended`);
    if (activeTurn || configPending > 0)
      throw new OrcaError("RUN_STATE", `agent ${options.agent.id}: a turn is running; wind files back after it ends`);
    if (!CLAUDE_SESSION_ID.test(checkpoint))
      throw new OrcaError("AGENT_PROTOCOL", `agent ${options.agent.id}: a file checkpoint is a message UUID`);
    try {
      return await sdk.rewindFiles(checkpoint, dryRun ? { dryRun: true } : undefined);
    } catch (e) {
      throw new OrcaError("AGENT_PROTOCOL", `agent ${options.agent.id}: Claude Code did not answer the file rewind`, {
        sdkError: errorName(e),
      });
    }
  };
  const fileCheckpoints: FileCheckpoints | undefined = edits
    ? {
        sessionId: acpSessionId,
        observe: (listener) => edits.observe(listener),
        async preview(checkpoint) {
          const r = await askRewind(checkpoint, true);
          if (!r.canRewind) return { canRewind: false, error: rewindError(r.error), files: [] };
          return {
            canRewind: true,
            files: Array.isArray(r.filesChanged)
              ? r.filesChanged.filter((f): f is string => typeof f === "string")
              : [],
            ...(typeof r.insertions === "number" ? { insertions: r.insertions } : {}),
            ...(typeof r.deletions === "number" ? { deletions: r.deletions } : {}),
          };
        },
        async rewind(checkpoint) {
          const r = await askRewind(checkpoint, false);
          if (!r.canRewind) return { canRewind: false, error: rewindError(r.error) };
          return { canRewind: true, ...(typeof r.skippedLinks === "number" ? { skippedLinks: r.skippedLinks } : {}) };
        },
      }
    : undefined;

  return {
    id,
    agentId: options.agent.id,
    hostId: options.hostId,
    cwd,
    acpSessionId,
    closed,
    terminated,
    promptCapabilities: { embeddedContext: false },
    ...(outputSchema ? { structuredOutput: true } : {}),
    ...(telemetry ? { hookTelemetry: telemetry } : {}),
    ...(telemetry
      ? {
          onReport(listener: (report: AgentReportInput) => void) {
            reportListeners.add(listener);
            return () => void reportListeners.delete(listener);
          },
        }
      : {}),
    // What was sent, never that it took effect; the SDK stands where the ACP route has its adapter.
    ...(options.ownMemory
      ? {
          ownMemory: ownMemoryRecord(
            options.ownMemory,
            { name: CLAUDE_SDK_PACKAGE, version: CLAUDE_AGENT_SDK_VERSION },
            false,
          ),
        }
      : {}),
    get configOptions() {
      return configOptions;
    },
    liveControls,
    ...(fileCheckpoints ? { fileCheckpoints } : {}),

    async prompt(promptInput, promptOptions: PromptOptions = {}): Promise<TurnResult> {
      if (ended || terminating)
        throw new OrcaError("AGENT_TRANSPORT", `agent ${options.agent.id}: the session has ended`);
      if (activeTurn) throw new OrcaError("RUN_STATE", "a prompt turn is already active on this session");
      if (configPending > 0)
        throw new OrcaError("RUN_STATE", `agent ${options.agent.id}: a model or effort change is being applied`);
      if (modeFenced)
        throw new OrcaError(
          "RUN_STATE",
          `agent ${options.agent.id}: Claude Code's permission mode is being put back to default`,
        );
      if (promptOptions.signal?.aborted)
        throw new OrcaError("CANCELLED", String(promptOptions.signal.reason ?? "cancelled"));
      // Claude Code's output format is fixed when it starts (#1137): a turn asking for another
      // shape, or for none on a session that has one, would get the wrong kind of answer.
      if (schemaKey(promptOptions.outputSchema) !== openedSchemaKey)
        throw new OrcaError(
          "NOT_SUPPORTED",
          promptOptions.outputSchema
            ? `agent ${options.agent.id}: this Claude Agent SDK session was not opened for this step's output schema`
            : `agent ${options.agent.id}: this Claude Agent SDK session was opened for a typed result and takes only prompts that ask for it`,
          { agentId: options.agent.id },
        );
      const content = claudeContent(promptInput);
      let turn!: ActiveTurn;
      const done = new Promise<TurnResult>((resolve, reject) => {
        turn = { id: randomUUID(), abort: new AbortController(), started: clock.now(), resolve, reject };
      });
      activeTurn = turn;
      const onAbort = () => requestCancel(`aborted: ${String(promptOptions.signal?.reason ?? "cancelled")}`);
      promptOptions.signal?.addEventListener("abort", onAbort, { once: true });
      const timer = promptOptions.timeoutMs
        ? setTimeout(() => requestCancel(`turn timed out after ${promptOptions.timeoutMs}ms`), promptOptions.timeoutMs)
        : undefined;
      // The caller's id for this message, which Claude Code keeps its file checkpoint by (#1139).
      const checkpoint =
        options.fileCheckpoints && promptOptions.fileCheckpoint && CLAUDE_SESSION_ID.test(promptOptions.fileCheckpoint)
          ? promptOptions.fileCheckpoint
          : undefined;
      input.push({
        type: "user",
        message: { role: "user", content },
        parent_tool_use_id: null,
        session_id: "",
        ...(checkpoint ? { uuid: checkpoint } : {}),
      } as SDKUserMessage);
      try {
        return await done;
      } finally {
        if (timer) clearTimeout(timer);
        promptOptions.signal?.removeEventListener("abort", onAbort);
      }
    },

    onUpdate(listener) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },

    setConfigOption(configId, value) {
      // Counted from the call, so a prompt sent while this change waits its turn is refused too.
      configPending++;
      const next = configChain.then(() => setOption(configId, value)).finally(() => configPending--);
      configChain = next.catch(() => undefined);
      return next;
    },

    async cancel() {
      requestCancel("cancel requested");
    },

    async close() {
      await terminate();
      // On another machine, a stop that could not be confirmed is not reported as closure.
      const unconfirmed = proc.spawned && remote ? await stopRemote() : undefined;
      if (unconfirmed) throw unconfirmed;
    },
  };
}

/** How long one diagnostics read waits for Claude Code before that part is left out. */
const LIVE_READ_MS = 5_000;

/** `p`'s value when it resolves within `ms`; undefined when it fails or is late. */
async function answerWithin<T>(p: Promise<T>, ms: number): Promise<T | undefined> {
  p.catch(() => undefined);
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      p.catch(() => undefined),
      new Promise<undefined>((r) => (timer = setTimeout(() => r(undefined), ms))),
    ]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

/** Resolves true when `p` settles within `ms`, false otherwise. */
async function within(p: Promise<unknown>, ms: number): Promise<boolean> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      p.then(
        () => true,
        () => true,
      ),
      new Promise<boolean>((r) => (timer = setTimeout(() => r(false), ms))),
    ]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

/**
 * Claude Code's reason a rewind could not run, bounded: its own fixed sentences ("No file
 * checkpoint found for this message.") name nothing from the workspace.
 */
function rewindError(error: unknown): string {
  return typeof error === "string" && error.length > 0
    ? error.slice(0, 300)
    : "Claude Code could not wind the files back";
}

/** The error's class name only: an SDK message may quote what the CLI printed. */
function errorName(e: unknown): string {
  return e instanceof Error ? e.name : typeof e;
}

/** Streaming input for `query()`: one user message per turn, ended when the session closes. */
class InputQueue implements AsyncIterable<SDKUserMessage> {
  private readonly items: SDKUserMessage[] = [];
  private waiting: ((r: IteratorResult<SDKUserMessage>) => void) | undefined;
  private done = false;

  push(m: SDKUserMessage): void {
    if (this.done) return;
    if (this.waiting) {
      const w = this.waiting;
      this.waiting = undefined;
      w({ value: m, done: false });
    } else this.items.push(m);
  }

  end(): void {
    this.done = true;
    if (this.waiting) {
      const w = this.waiting;
      this.waiting = undefined;
      w({ value: undefined, done: true });
    }
  }

  [Symbol.asyncIterator](): AsyncIterator<SDKUserMessage> {
    return {
      next: () => {
        const m = this.items.shift();
        if (m) return Promise.resolve({ value: m, done: false });
        if (this.done) return Promise.resolve({ value: undefined, done: true });
        return new Promise((r) => (this.waiting = r));
      },
      return: () => {
        this.end();
        return Promise.resolve({ value: undefined, done: true });
      },
    };
  }
}

type ClaudeContentBlock =
  { type: "text"; text: string } | { type: "image"; source: { type: "base64"; media_type: string; data: string } };

const IMAGE_TYPES = new Set(["image/jpeg", "image/png", "image/gif", "image/webp"]);

/** An ORCA prompt as Claude message content: text, images, and text resources as text. */
export function claudeContent(input: string | acp.ContentBlock[]): ClaudeContentBlock[] {
  if (typeof input === "string") return [{ type: "text", text: input }];
  return input.map((b): ClaudeContentBlock => {
    switch (b.type) {
      case "text":
        return { type: "text", text: b.text };
      case "image":
        if (!IMAGE_TYPES.has(b.mimeType))
          throw new OrcaError("NOT_SUPPORTED", `a Claude Agent SDK prompt cannot carry an image of type ${b.mimeType}`);
        return { type: "image", source: { type: "base64", media_type: b.mimeType, data: b.data } };
      case "resource_link":
        return { type: "text", text: `[${b.name}](${b.uri})` };
      default:
        throw new OrcaError("NOT_SUPPORTED", `a Claude Agent SDK prompt cannot carry a ${b.type} block yet`);
    }
  });
}

const TOOL_KINDS: Record<string, acp.ToolKind> = {
  Read: "read",
  Edit: "edit",
  MultiEdit: "edit",
  Write: "edit",
  NotebookEdit: "edit",
  Bash: "execute",
  Glob: "search",
  Grep: "search",
  WebFetch: "fetch",
  WebSearch: "fetch",
  TodoWrite: "think",
};

/** The ACP session updates one SDK message stands for. `tools` remembers tool names by id. */
export function sessionUpdates(m: SDKMessage, tools: Map<string, string>): acp.SessionUpdate[] {
  const updates: acp.SessionUpdate[] = [];
  if (m.type === "assistant") {
    for (const block of m.message.content as unknown as Array<Record<string, unknown>>) {
      if (block.type === "text" && typeof block.text === "string" && block.text.length > 0)
        updates.push({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: block.text } });
      else if (block.type === "thinking" && typeof block.thinking === "string" && block.thinking.length > 0)
        updates.push({ sessionUpdate: "agent_thought_chunk", content: { type: "text", text: block.thinking } });
      else if (block.type === "tool_use" && typeof block.id === "string" && typeof block.name === "string") {
        tools.set(block.id, block.name);
        const rawInput = block.input as Record<string, unknown> | undefined;
        const path = typeof rawInput?.file_path === "string" ? rawInput.file_path : undefined;
        updates.push({
          sessionUpdate: "tool_call",
          toolCallId: block.id,
          title: block.name,
          kind: TOOL_KINDS[block.name] ?? "other",
          status: "pending",
          ...(rawInput ? { rawInput } : {}),
          ...(path ? { locations: [{ path }] } : {}),
        });
        const plan = block.name === "TodoWrite" ? planEntries(rawInput) : undefined;
        if (plan) updates.push({ sessionUpdate: "plan", entries: plan });
      }
    }
  } else if (m.type === "user" && Array.isArray(m.message.content)) {
    for (const block of m.message.content as unknown as Array<Record<string, unknown>>) {
      if (block.type !== "tool_result" || typeof block.tool_use_id !== "string") continue;
      if (!tools.has(block.tool_use_id)) continue;
      const text = toolResultText(block.content);
      updates.push({
        sessionUpdate: "tool_call_update",
        toolCallId: block.tool_use_id,
        status: block.is_error === true ? "failed" : "completed",
        ...(text ? { content: [{ type: "content", content: { type: "text", text } }] } : {}),
      });
    }
  }
  return updates;
}

function toolResultText(content: unknown): string | undefined {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return undefined;
  const parts = content
    .filter((c): c is { type: "text"; text: string } => c?.type === "text" && typeof c.text === "string")
    .map((c) => c.text);
  return parts.length ? parts.join("\n") : undefined;
}

const PLAN_STATUS = new Set(["pending", "in_progress", "completed"]);

function planEntries(input: Record<string, unknown> | undefined): acp.PlanEntry[] | undefined {
  if (!Array.isArray(input?.todos)) return undefined;
  return (input.todos as Array<Record<string, unknown>>)
    .filter((t) => typeof t?.content === "string")
    .map((t) => ({
      content: t.content as string,
      priority: "medium",
      status: PLAN_STATUS.has(t.status as string) ? (t.status as acp.PlanEntryStatus) : "pending",
    }));
}

/**
 * A schema as one string, keys sorted at every depth, so two schemas compare by content (#1137).
 * Undefined stays undefined.
 */
function schemaKey(schema: Record<string, unknown> | undefined): string | undefined {
  if (schema === undefined) return undefined;
  const sorted = (v: unknown): unknown =>
    Array.isArray(v)
      ? v.map(sorted)
      : v !== null && typeof v === "object"
        ? Object.fromEntries(
            Object.keys(v)
              .sort()
              .map((k) => [k, sorted((v as Record<string, unknown>)[k])]),
          )
        : v;
  return JSON.stringify(sorted(schema));
}

/**
 * How a turn ended, from its `result` message: a stop reason, or an error with no CLI text.
 * On a session with an output schema (#1137), a turn that ended normally carries Claude Code's
 * `structured_output` as `finalAnswer`, serialized as it came; the engine checks it.
 */
function turnOutcome(
  m: Extract<SDKMessage, { type: "result" }>,
  turn: ActiveTurn,
  now: number,
  agentId: string,
  typed: boolean,
): TurnResult | Error {
  const durationMs = now - turn.started;
  if (turn.cancelReason) return { stopReason: "cancelled", durationMs };
  if (m.subtype === "success" && !m.is_error) {
    const stopReason: acp.StopReason =
      m.stop_reason === "max_tokens" ? "max_tokens" : m.stop_reason === "refusal" ? "refusal" : "end_turn";
    // Only a turn that ended normally hands in an answer: one that came with a refusal or a
    // token limit is dropped, whatever it holds (#1137 review).
    const answer =
      typed && stopReason === "end_turn" && m.structured_output !== undefined
        ? JSON.stringify(m.structured_output)
        : undefined;
    return { stopReason, durationMs, ...(answer !== undefined ? { finalAnswer: answer } : {}) };
  }
  if (m.subtype === "error_max_turns") return { stopReason: "max_turn_requests", durationMs };
  // Claude Code checks the answer itself and asks Claude again a few times before it gives up.
  if (m.subtype === "error_max_structured_output_retries")
    return new OrcaError(
      "ARTIFACT_INVALID",
      `agent ${agentId}: Claude gave no answer matching the step's output schema within Claude Code's own retries`,
      { agentId, subtype: m.subtype },
    );
  return new OrcaError("AGENT_PROTOCOL", `agent ${agentId}: Claude ended the turn with an error (${m.subtype})`, {
    agentId,
    subtype: m.subtype,
  });
}

/** A taken spare could not serve the session; `code` is the reason's code, never the CLI's text. */
class SpareFallback extends Error {
  constructor(readonly code: string) {
    super(code);
    this.name = "SpareFallback";
  }
}

/** The leading code of a refused claim (`cwd_not_found: …`), and nothing of what follows it. */
function claimCode(e: unknown): string {
  const m = e instanceof Error ? /^[a-z_]{1,64}(?=:|$)/.exec(e.message) : null;
  return m ? m[0] : "claim_refused";
}
