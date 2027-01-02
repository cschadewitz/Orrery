/**
 * The Codex app-server session driver (#1157): one `codex app-server` process and one Codex
 * thread, presented as an Orrery `AgentSession`, so nothing above `packages/agents` changes.
 *
 * **Not reachable from a run yet.** The session factory, the ACP launch and delegation still
 * refuse `driver: codex-app-server` (`codex-app-server.ts`) until Orrery's policy answers Codex's
 * asks (#1159). Until then this opens a session only for a caller that names the thread's
 * approval policy and sandbox itself.
 *
 * - **Open:** the user's Codex CLI started as `codex app-server` on Orrery's own host
 *   (`codexAppServerLaunch`, secrets delivered as for any agent), the pinned handshake, the
 *   login check (`account/read`), then `thread/start` with the given approval policy and
 *   sandbox and the reviewer `user`, which are also the process's session flags. The session is
 *   refused, and the process stopped, when the thread comes back with another reviewer,
 *   approval policy, sandbox or working directory, when its sandbox could write a path Orrery
 *   protects, or when Codex's effective config (read before and after the thread starts) is not
 *   Orrery's (`codex-app-server-config.ts`, #1160): Orrery never lets `auto_review` or
 *   `guardian_subagent` decide an ask.
 * - **Turns:** `turn/start` per prompt; the turn ends on Codex's `turn/completed` for that turn
 *   (`completed` → `end_turn`, `interrupted` → `cancelled`, `failed` → an error with Codex's
 *   message). Cancel, abort and timeout send `turn/interrupt`; a turn Codex does not end within
 *   the cancel grace kills the process, as on the ACP route, and the caller settles then even
 *   while `turn/start` is unanswered.
 * - **Cancel outcome (#1299):** `interrupted` says the turn stopped, not that a command it started
 *   did. A cancelled turn waits up to the cancel grace for Codex to report each command in flight
 *   ended (a command it reports starting meanwhile included), and its result's `cancel` says
 *   `confirmed`, `unconfirmed` or `not-carried-out`. While a command from a cancelled turn lacks
 *   a report that it ended, and for good once one was reported completed, the session takes no
 *   further prompt (so no restart resumes the thread); closing it is not taken as stopping it.
 * - **Failures:** a `turn/start` whose outcome is unknown (no answer in time, the connection
 *   lost, an answer without a turn id) ends the session, since Codex may be running the turn; a
 *   refusal Codex answers with an error does not. Every notification Orrery reads is checked
 *   against the pinned protocol before use: anything malformed closes the connection as
 *   `AGENT_PROTOCOL`, fails the turn and stops the process.
 * - **Events:** Codex's items and deltas become ACP session updates (`codexItemUpdate` and
 *   friends below), so the event log, the app and the ACP facade read them unchanged.
 * - **Asks:** every approval ask is declined and any other ask refused until #1159.
 */
import { realpathSync } from "node:fs";
import { realpath } from "node:fs/promises";
import { randomUUID } from "node:crypto";
import type * as acp from "@agentclientprotocol/sdk";
import {
  newId,
  literalEnv,
  OrreryError,
  redactSecretValues,
  silentLogger,
  systemClock,
  type AgentSpec,
  type Clock,
  type ElicitationAnswer,
  type ElicitationForm,
  type JudgedDecision,
  type Logger,
  type PermissionExplanation,
  type SecretsConfig,
  type SessionConfigOption,
} from "@orrery/core";
import type { AgentHost, AgentProcessHandle, ProcessExit, SpawnAgentOptions } from "./host.js";
import { SshHost } from "./hosts/ssh-host.js";
import {
  codexLocalView,
  codexSshLaunch,
  codexSshSeparation,
  type CodexSshView,
  type CodexSshAccepted,
  type CodexSshHeartbeat,
  type CodexSshPins,
} from "./codex-app-server-remote.js";
import {
  CODEX_APP_SERVER_SUBCOMMAND,
  codexAppServerLaunch,
  codexAppServerRequested,
  codexAppServerRefused,
  codexLoginRefused,
  CODEX_ACCOUNT_READ_PARAMS,
} from "./codex-app-server.js";
import {
  CodexAppServerClient,
  CodexGuardedResult,
  CodexRpcError,
  initializeCodexAppServer,
  stdioLineTransport,
} from "./codex-app-server-client.js";
import type { ThreadItem } from "./codex-protocol/0.180.0/v2/ThreadItem.js";
import type { ReviewTarget } from "./codex-protocol/0.180.0/v2/ReviewTarget.js";
import type { SandboxPolicy } from "./codex-protocol/0.180.0/v2/SandboxPolicy.js";
import type { ThreadStartParams } from "./codex-protocol/0.180.0/v2/ThreadStartParams.js";
import type { TurnPlanStep } from "./codex-protocol/0.180.0/v2/TurnPlanStep.js";
import type { ThreadTokenUsage } from "./codex-protocol/0.180.0/v2/ThreadTokenUsage.js";
import { processCleanup } from "./process-cleanup.js";
import {
  CODEX_VERIFIED_IMAGES,
  codexImageTarget,
  boundedCheck,
  checkCodexInstallSealed,
  type SealedInstall,
  checkCodexPackage,
  checkSystemBwrap,
  CODEX_IMAGE_CHECK_TIMEOUT_MS,
  codexVersionForImage,
  fileImageIdentity,
  ownChildImageDigest,
  type ImageIdentity,
} from "./codex-image.js";
import type { CodexAppServerHook } from "./native-tool-hook-session.js";
import type { FileUpdateChange } from "./codex-protocol/0.180.0/v2/FileUpdateChange.js";
import {
  codexAskRequest,
  codexAskResponse,
  codexCommandStepRequest,
  isCodexPolicyAsk,
  codexEnvironmentForeign,
  codexEnvironmentProblem,
  type CodexAskEffect,
  type CodexAskOutcome,
  type CodexMcpCall,
  type CodexPolicyAsk,
} from "./codex-app-server-asks.js";
import {
  CODEX_QUESTION_FLAGS,
  CODEX_QUESTION_METHOD,
  codexMcpForm,
  codexMcpFormResponse,
  codexQuestionCall,
  codexQuestionForm,
  codexQuestionResponse,
  isCodexMcpToolCallAsk,
} from "./codex-app-server-questions.js";
import {
  CODEX_APPS_OFF_FLAGS,
  codexForeignMcpServer,
  codexForeignMcpServers,
  codexMcpServersConfig,
  codexMcpStartupProblem,
  type CodexMcpServerStatus,
} from "./codex-app-server-mcp.js";
import {
  codexListedModels,
  codexLiveHooks,
  codexLiveMcpServers,
  codexLiveModelChoices,
  codexLiveTerminals,
  codexVisibleModels,
  type CodexListedModel,
} from "./codex-app-server-live-controls.js";
import { clearCodexSandboxLeftovers } from "./codex-sandbox-leftovers.js";
import type {
  LiveControlScope,
  LiveSettingRestored,
  LiveSessionControl,
  LiveSessionControlOutcome,
  LiveSessionControls,
  LiveSessionDiagnostics,
} from "./live-controls.js";
import {
  attachCodexGateEnvironment,
  CODEX_GATE_ENVIRONMENT,
  CODEX_GATE_METHODS,
  codexGateEnvironments,
  codexGateThreadProblem,
  isCodexGateEnvironment,
  type CodexAppServerExecutor,
} from "./codex-app-server-exec-gate.js";
import type { LocalMcpServer } from "./mcp-relay.js";
import { ORRERY_MEMORY_SERVER } from "./memory-tool-names.js";
import { ORRERY_PEERS_SERVER } from "./peer-tools.js";
import type { FsAuthorizationRecord, FsOutcomeRecorder, PermissionInvocation } from "./acp-session.js";
import {
  answerCodexOrreryTool,
  codexOrreryToolSpecs,
  type CodexOrreryToolsOptions,
} from "./codex-app-server-orrery-tools.js";
import { judgedAdvice, judgedLane, judgedNetworkLane, type JudgedOperation } from "./judged-lane.js";
import {
  explainPermission,
  loadEffectivePermissionPolicy,
  permissionRuleRecord,
  resolvePermission,
  type PermissionRuleRecord,
  type ProtectedPaths,
} from "./permissions.js";
import type { ToolHooks } from "./tool-hooks.js";
import type { JudgePermission } from "./review-judge/plain-rule.js";
import {
  codexAccountContinuity,
  codexAccountIdentity,
  codexAccountSwitched,
  codexLimitBucket,
  codexRateLimitsProblem,
  codexSignedOut,
  codexUsageLimitFailure,
  mergeCodexRateLimits,
  type CodexAccountIdentity,
  type CodexAccountStatus,
  type CodexRateLimits,
} from "./codex-app-server-account.js";
import {
  codexConfigCheck,
  codexSessionFlags,
  codexWorkspaceOverlap,
  codexWorkspaceRoots,
  codexWritableRoots,
  codexWritableRootsProblem,
  type CodexThreadPolicy,
  type CodexVerifiedConfig,
} from "./codex-app-server-config.js";
import {
  checkSecretUse,
  ENV_SECRET_DELIVERY,
  fillMcpSecrets,
  planSessionSecrets,
  redactError,
  redactingLogger,
  type AuthorizeSecretUse,
} from "./secrets.js";
import {
  sessionUpdateEvent,
  withStartupTermination,
  type AgentReportInput,
  type AgentSession,
  type CodeReviewTarget,
  type CommandOptions,
  type CommandResult,
  type PromptOptions,
  type SessionUpdateEvent,
  type SteerResult,
  type TurnDeliverable,
  type TurnResult,
} from "./session.js";

export interface OpenCodexAppServerSessionOptions {
  host: AgentHost;
  agent: AgentSpec;
  cwd: string;
  /**
   * The thread's approval policy and sandbox (`never` and full access are not offered), set as
   * session flags and thread parameters and verified against Codex's effective config.
   */
  thread: CodexThreadPolicy;
  /**
   * A new thread opened to answer one question (`ask-agent/`): these instructions in place of
   * Codex's own, nothing of the thread kept on disk, and Codex's web search switched off. Refused
   * with `resumeThreadId` or `fork`. Codex keeps its shell and patch tools, held by `thread.sandbox`.
   */
  oneQuestion?: { instructions: string };
  /** Called with the version of each verified Codex app-server Orrery started. */
  onCodexVersion?: (version: string) => void;
  /**
   * Paths no writable root of the thread may overlap: Orrery's config directory and sidecars.
   * The session is refused when the sandbox Codex reports could write one.
   */
  protectedPaths?: readonly string[];
  /**
   * Who answers an ask Orrery's policy puts to a person (#1159), as on the ACP route: the chosen
   * option (`accept` or `decline`), or undefined to decline. Omitted, such an ask is declined.
   */
  askPermission?: (
    req: acp.RequestPermissionRequest,
    invocation?: PermissionInvocation,
    judged?: JudgedDecision,
  ) => Promise<string | undefined>;
  /**
   * Puts Codex's questions and an MCP server's own form to a person (#1170), as `askElicitation`
   * does on the ACP route (#1133): Orrery's checked form, undefined for no answer. Given, Codex is
   * offered its question tool outside Plan mode; absent, every question is answered with nothing
   * and every form declined. Orrery's policy, its rules and the judge never answer one.
   */
  askElicitation?: (
    form: ElicitationForm,
    invocation: PermissionInvocation,
    /** `judged`: the judge's advice on the form (#1187), shown where the person answers it; never an answer. */
    about: { toolCallId?: string; judged?: JudgedDecision },
  ) => Promise<ElicitationAnswer | undefined>;
  /** Permission sidecars layered under the agent's configured rules, as on the ACP route. */
  permissionFiles?: readonly string[];
  /** Orrery's own files, which no ask Codex makes may reach whatever the policy says (C4-01). */
  policyProtectedPaths?: ProtectedPaths;
  /** The judge for plain-language rules: command advice, as on the ACP route (#701). */
  judgePermission?: JudgePermission;
  /**
   * The owner's `tool.pre` and `permission.request` hooks (#1939, experimental flag `hooks`): asked
   * on each ask Codex sends, after the policy and the judge, only ever to make it stricter.
   */
  toolHooks?: ToolHooks | undefined;
  /**
   * The experimental classes this route reads, each used only alongside `judgePermission`:
   * - `command`: advice on a command ask; a person answers.
   * - `network`: advice on the network access a command ask carries (#1184), by host and protocol, when the command
   *   is already allowed by a typed rule. A person answers; the verdict never answers Codex, and Orrery never accepts
   *   the host amendment Codex proposes.
   * - `elicitation`: advice on an MCP server's own form (#1187), shown on the form; the person fills it in or not.
   * - `prompt`: advice on a delegated run's task (#1187), recorded when the step's first turn starts; the turn goes
   *   ahead whatever it says.
   */
  judgeKinds?: {
    command?: JudgePermission | undefined;
    network?: JudgePermission | undefined;
    elicitation?: JudgePermission | undefined;
    prompt?: JudgePermission | undefined;
  };
  /**
   * Where the run's prompts come from when not from this daemon's own people (#1187): `delegation`, a run another
   * daemon created here. With the `prompt` judge, the step's task is shown to the judge for advice.
   */
  incomingPrompts?: "delegation";
  /** Each ask's decision, with what decided it (#702), as on the ACP route. */
  onPermission?: (info: { toolCallId?: string; title: string; decision: string; rule?: PermissionRuleRecord }) => void;
  /**
   * Orrery's own tools (#1173): `read_file`, `update_plan` and `report_deliverable` in the
   * namespace `orrery`, declared on `thread/start` as app-server dynamic tools (so the handshake
   * asks for Codex's experimental API) and run by Orrery itself when Codex calls them
   * (`codex-app-server-orrery-tools.ts`). Codex keeps a thread's dynamic tools, so a resumed
   * thread has the ones the session that started it declared: without this option every call
   * is refused, and a resumed thread gets no new ones.
   *
   * `read` admits Orrery's file read, which runs on Orrery's host outside Codex's sandbox, and is
   * off unless given (#1638 review); it needs `orreryTools` and `recordFsOperation`, or the
   * session is refused before anything starts. Without it the read is not declared, and a
   * call to it is refused before anything is looked at.
   */
  orreryTools?: {
    read?: boolean;
    /**
     * The peer tools (#376; experimental `peer-collaboration`): the engine's `orrery-peers` server, its
     * tools declared in the `orrery` namespace on a new thread. `servedLocalMcpServers` says
     * whether this session declared them.
     */
    peers?: LocalMcpServer | undefined;
    /**
     * Orrery's project memory tools (#1815; `inProcessMemoryServer`), declared like the peer tools. On a
     * resumed or forked thread nothing is declared, but a call to one the thread kept is answered when
     * this session is offered it: what it may read is settled by this session's run, never the thread's.
     */
    memory?: LocalMcpServer | undefined;
  };
  /**
   * The engine's durable record of Orrery's own file executor (#703): required for Orrery's read,
   * whose authorization is recorded before the I/O and its outcome after.
   */
  recordFsOperation?: (record: FsAuthorizationRecord) => Promise<FsOutcomeRecorder>;
  /** Called with what Orrery verified of Codex's config, on open and after each restart. */
  onVerifiedConfig?: (config: CodexVerifiedConfig) => void;
  /**
   * Called with each startup report Codex sends for one of the agent's MCP servers (#1163), a
   * failed start included. Codex's reason is redacted of the session's secrets.
   */
  onMcpServerStatus?: (status: CodexMcpServerStatus) => void;
  /** Called with the account Codex runs on, at open and whenever Codex reports it changed (#1164). */
  onAccount?: (account: CodexAccountStatus) => void;
  /**
   * Called with Codex's usage limits whenever it reports them, merged with what was known
   * (#1164); `null` when what was reported no longer holds (the account is being read again, or a
   * new app-server took over). No limits are reported while the account is unconfirmed or refused.
   */
  onRateLimits?: (limits: CodexRateLimits | null) => void;
  env?: Record<string, string>;
  secrets?: SecretsConfig | undefined;
  authorizeSecretUse?: AuthorizeSecretUse | undefined;
  logger?: Logger;
  clock?: Clock;
  /** Orrery's version, for Codex's `clientInfo`. */
  orreryVersion?: string;
  /** Per-request limit for the handshake and thread requests. Default 30 s. */
  requestTimeoutMs?: number;
  /** Overrides `agent.cancelGraceMs`. */
  cancelGraceMs?: number;
  /** Called once with the token usage Codex last reported, whenever it changes. */
  onTokenUsage?: (usage: ThreadTokenUsage) => void;
  /**
   * A listener for the session's updates from the start, so it also gets the history a resumed
   * thread replays before the session is returned.
   */
  onUpdate?: (event: SessionUpdateEvent) => void;
  /**
   * Resume this Codex thread (`thread/resume`) instead of starting one, replaying its history
   * as session updates. Explicit opt-in only: nothing restores an ask that was pending.
   */
  resumeThreadId?: string;
  /** Fail the open when the thread cannot be resumed, instead of starting a new one. */
  requireContextRecovery?: boolean;
  /**
   * Branch an earlier thread instead of starting one (#1175, `thread/fork`): the new thread keeps
   * the source's turns up to and including `fork.at` (all of them when absent) and goes on
   * independently of it. Not with `resumeThreadId`. A fork never works in the source's
   * workspace, and one Codex cannot open is refused, never turned into a fresh thread.
   */
  fork?: CodexFork;
  /** Whether the session resumed the thread or started a new one, and why. */
  onSessionContinuity?: (state: CodexSessionContinuity) => void;
  /** Overrides the crash-loop budget for restarting an app-server that exited. */
  recovery?: Partial<CodexRecoveryLimits>;
  /**
   * For tests: called once a person's answer to a question or form has been handed to the
   * transport, just before it is checked a last time and written (#1170).
   */
  beforeAnswerWrite?: (method: string) => void;
  /** For tests: how the restart backoff waits. */
  sleep?: (ms: number) => Promise<void>;
  /** For tests: how long each stop signal waits for the process to exit (default 2 s). */
  exitGraceMs?: number;
  /**
   * Handed every secret value each app-server was given, a restarted one included, before Orrery
   * sends it anything, so the caller can redact them from what the run records.
   */
  onSecretValues?: (values: readonly string[]) => void;
  /**
   * Orrery's pre-tool hook (#1161), from `NativeToolHookSession.codexAppServer()` after `prepare`:
   * installed through the session flags, required by the config check as the only hook, and
   * admitted (fail-closed line and probe) against each app-server Orrery starts before a thread
   * starts or resumes on it. The context file's environment must reach Codex through `env`.
   */
  nativeToolHook?: CodexAppServerHook;
  /**
   * Orrery's exec gate as the thread's only executor (#1171): attached with `environment/add` to
   * each app-server Orrery starts, and ready, before a thread starts or resumes on it; every
   * thread names it alone in `environments`. Codex's experimental API is asked for. The
   * caller owns the gate and its executor, and closes them after the session.
   */
  executor?: CodexAppServerExecutor;
  /** For tests: how long Codex has to report the gate's environment ready. */
  executorReadyMs?: number;
  /** For tests: how the Codex executable is checked before Orrery starts it (#1162). */
  imageFile?: (path: string) => Promise<ImageIdentity | { error: string }>;
  /** For tests: how the image of the app-server Orrery started is attested (#1162). */
  imageDigest?: (pid: number | undefined) => Promise<ImageIdentity | { error: string }>;
  /** For tests: this machine's `<platform>-<arch>`, the key of the verified images. */
  imageTarget?: string;
  /**
   * For tests: how the package around a verified entrypoint, and the bubblewrap Codex would
   * find on its PATH, are checked before Orrery starts it (#1286); why not, or undefined.
   */
  packageCheck?: (
    command: string,
    version: string,
    signal: AbortSignal,
    path: string | undefined,
  ) => Promise<string | undefined>;
  /** For tests: the one deadline for that whole check (#1286). */
  packageCheckTimeoutMs?: number;
  /**
   * Whether each local start must be sealed (#1286): the Codex entrypoint and its pinned package
   * files root's alone on every hop of their lookup, so no process of the user's own can change
   * what Orrery checked before it starts. The install is checked before any digest is read and
   * again after, and the entrypoint's digest must come from the inode its protected lookup
   * reaches. `require` refuses a start that is not sealed, before anything starts or any secret
   * is read for it. `report` (the default) starts it and logs that the start
   * holds only under the trusted-install assumption. Checked again at every start.
   */
  launchSeal?: "require" | "report";
  /** For tests: how a local start is checked to be sealed (#1286); why not, or undefined. */
  installSealCheck?: (command: string, signal: AbortSignal) => Promise<SealedInstall | { problem: string }>;
  /** For tests: the pins an SSH host's report is checked against (#1166). */
  remotePins?: CodexSshPins;
  /** For tests: the host-side stop's heartbeat on an SSH host (#1166). */
  remoteHeartbeat?: CodexSshHeartbeat;
  /** For tests: this machine's kernel, mount namespace and mounts, compared with an SSH host's (#1166). */
  remoteLocalView?: () => CodexSshView | undefined;
}

/** What a fork branches (#1175): an earlier thread, at one of its turns. */
export interface CodexFork {
  /** The `acpSessionId` (Codex thread id) of the session to branch. */
  sessionId: string;
  /**
   * The turn the fork keeps history up to, inclusive: a `forkPoint` the source reported.
   * Required: it is the fixed boundary of what the fork inherits and of what `authorize` approves.
   */
  at: string;
  /** The workspace the source session worked in. The fork must work somewhere else. */
  sourceCwd: string;
  /**
   * Every root the source could write beside its cwd: its `workspaceRoots`. No fork is opened
   * without them, and none whose own workspace meets one of them.
   */
  sourceRoots: readonly string[];
  /**
   * The caller's check, against current authority, that the session being opened may read
   * everything in the source's history up to `boundary.at` (what the source was given, its
   * secrets included). Called before the app-server starts, again right before Codex is asked
   * to copy the history, and again before any of it is published. Throwing refuses the fork.
   */
  authorize: (boundary: { sessionId: string; at: string }) => Promise<void>;
}

/**
 * Refuses a fork Orrery cannot open as asked (#1175), before anything starts: a resume asked for
 * as well, an empty source or fork point, source roots Orrery was not given, or a workspace that
 * cannot be resolved or that meets the source's (two sessions must never write the same files).
 */
export function codexForkRefusal(
  agentId: string,
  opts: { cwd: string; resumeThreadId?: string | undefined; fork: CodexFork },
): OrreryError | undefined {
  const refuse = (why: string, forkRefusal: string) =>
    new OrreryError("CONFIG_INVALID", `agent ${agentId}: cannot fork a Codex thread: ${why}`, { agentId, forkRefusal });
  const fork = opts.fork;
  if (opts.resumeThreadId?.trim()) return refuse("a session is either resumed or forked, not both", "resume-and-fork");
  if (!fork.sessionId.trim()) return refuse("the source has no thread id", "source-id");
  if (typeof fork.at !== "string" || !fork.at.trim())
    return refuse("a fork needs the fixed turn it keeps history up to", "fork-point");
  if (!fork.sourceRoots.length)
    return refuse("Orrery does not know where the source could write", "unknown-source-roots");
  return codexForkWorkspaceRefusal(agentId, [opts.cwd], fork);
}

/** The caller's history authority for a fork (#1175), asked for the fork's fixed boundary; a refusal is the fork's. */
async function authorizeFork(agentId: string, fork: CodexFork): Promise<void> {
  try {
    await fork.authorize({ sessionId: fork.sessionId, at: fork.at });
  } catch (error) {
    throw new OrreryError(
      "CONFIG_INVALID",
      `agent ${agentId}: cannot fork a Codex thread: the session is not allowed everything in the source's history`,
      { agentId, forkRefusal: "history-authority", ...(error instanceof OrreryError ? { cause: error.code } : {}) },
    );
  }
}

/** The fork's workspace against the source's, as `codexForkRefusal` checks it. */
function codexForkWorkspaceRefusal(agentId: string, ours: readonly string[], fork: CodexFork): OrreryError | undefined {
  const problem = codexWorkspaceOverlap(ours, [fork.sourceCwd, ...fork.sourceRoots]);
  if (problem === undefined) return undefined;
  const unverified = problem.startsWith("Orrery could not resolve");
  return new OrreryError(
    "CONFIG_INVALID",
    `agent ${agentId}: cannot fork a Codex thread: ${
      unverified ? problem : "a fork works in its own workspace, never in or around the one it branched from"
    }`,
    { agentId, forkRefusal: unverified ? "unverified-workspace" : "shared-workspace" },
  );
}

/** As `SessionContinuity` on the ACP route: the thread was resumed, or a new one started. */
export interface CodexSessionContinuity {
  mode: "fresh" | "loaded";
  reason: "new" | "load-supported" | "load-failed";
}

/**
 * How often a session restarts an app-server that exited before it gives up: at most
 * `crashLimit` exits or failed restarts within `windowMs`, the n-th restart waiting
 * `backoffMs[n - 1]` (the last entry after that).
 */
export interface CodexRecoveryLimits {
  crashLimit: number;
  windowMs: number;
  backoffMs: readonly number[];
}

export const CODEX_RECOVERY_LIMITS: CodexRecoveryLimits = {
  crashLimit: 3,
  windowMs: 5 * 60_000,
  backoffMs: [0, 1_000, 2_000, 4_000],
};

/**
 * An allow by an explicit typed rule a person wrote (the config or the sidecar), not the fallthrough or Orrery's default
 * rules: the only allow a judge's allow of another effect of the same ask may be bundled with (Cal on #1643).
 */
function explicitlyAllowed(explained: PermissionExplanation): boolean {
  return (
    explained.decision === "allow" &&
    explained.basis === "rule" &&
    explained.origin !== undefined &&
    explained.origin.layer !== "default"
  );
}

/** One app-server process and Orrery's connection to it. */
interface Connection {
  proc: AgentProcessHandle;
  client: CodexAppServerClient;
  cleanup: () => Promise<void>;
  /** The account Codex reported at the handshake, or at its latest re-read. */
  account: CodexAccountIdentity;
  /** Codex sent `account/updated` that Orrery has not re-read the account for yet. */
  accountUpdated?: boolean;
  /** Codex reported a thread on this connection connected to an environment other than `local`. */
  foreignEnvironment?: boolean;
  /** Codex reported Orrery's gate, the thread's only executor, disconnected (#1171). */
  executorLost?: boolean;
  /** The verified Codex version whose image Orrery attested for this process (#1162). */
  imageVersion?: string;
  /** The agent's MCP servers as this process's threads are given them, secrets filled (#1163). */
  mcpServers?: Record<string, Record<string, unknown>>;
  /** MCP servers Orrery did not configure that Codex reported starting on this connection (#1163). */
  foreignMcp?: string[];
}

/** Provider errors can carry private context: report only the failed recovery boundary, as the ACP route does. */
function codexRecoveryFailure(reason: "missing-thread-id" | "load-failed"): OrreryError {
  return reason === "missing-thread-id"
    ? new OrreryError("CONFIG_INVALID", "Required agent context recovery needs a nonempty resumeThreadId.", {
        contextRecoveryReason: reason,
      })
    : new OrreryError("AGENT_PROTOCOL", "Required agent context could not be loaded; no fresh session was opened.", {
        contextRecoveryReason: reason,
      });
}

/** How many turns a history page asks for, and how many pages Orrery reads at most. */
const HISTORY_PAGE = 50;
const HISTORY_MAX_PAGES = 200;

/**
 * A thread's history as the session updates a live run of it reported: the user's messages,
 * Codex's messages and reasoning summaries, and each tool call started and ended. Read
 * oldest first with `thread/turns/list`; every item is checked against the pinned protocol.
 */
export async function codexThreadHistory(
  client: CodexAppServerClient,
  threadId: string,
  agentId: string,
  /** Filled with the thread's turn ids, oldest first (#1175). */
  turnIds?: string[],
): Promise<acp.SessionUpdate[]> {
  const updates: acp.SessionUpdate[] = [];
  const malformed = (what: string) =>
    new OrreryError("AGENT_PROTOCOL", `agent ${agentId}: thread/turns/list answered with ${what}`);
  let cursor: string | null = null;
  for (let page = 0; ; page++) {
    if (page >= HISTORY_MAX_PAGES) throw malformed(`more than ${HISTORY_MAX_PAGES} pages`);
    const answer = await client.request("thread/turns/list", {
      threadId,
      sortDirection: "asc",
      itemsView: "full",
      limit: HISTORY_PAGE,
      ...(cursor ? { cursor } : {}),
    });
    if (!isObject(answer) || !Array.isArray(answer.data)) throw malformed("no list of turns");
    for (const turn of answer.data as unknown[]) {
      if (!isObject(turn) || !Array.isArray(turn.items)) throw malformed("a turn without its items");
      if (turnIds) {
        if (typeof turn.id !== "string" || !turn.id) throw malformed("a turn without its id");
        turnIds.push(turn.id);
      }
      for (const item of turn.items as unknown[]) {
        const problem = codexItemProblem(item);
        if (problem) throw malformed(problem);
        updates.push(...codexHistoryUpdates(item as ThreadItem));
      }
    }
    if (answer.nextCursor === null || answer.nextCursor === undefined) return updates;
    if (typeof answer.nextCursor !== "string" || answer.nextCursor === cursor)
      throw malformed("a cursor that does not advance");
    cursor = answer.nextCursor;
  }
}

/** One saved item as the updates a live run reported for it. */
export function codexHistoryUpdates(item: ThreadItem): acp.SessionUpdate[] {
  switch (item.type) {
    case "userMessage":
      return item.content.flatMap((c) =>
        c.type === "text" && c.text
          ? [{ sessionUpdate: "user_message_chunk" as const, content: { type: "text" as const, text: c.text } }]
          : [],
      );
    case "agentMessage":
      return item.text ? [{ sessionUpdate: "agent_message_chunk", content: { type: "text", text: item.text } }] : [];
    case "reasoning":
      return item.summary
        .filter((t) => t)
        .map((t) => ({ sessionUpdate: "agent_thought_chunk" as const, content: { type: "text" as const, text: t } }));
    default:
      return [codexItemUpdate(item, "started"), codexItemUpdate(item, "completed")].filter(
        (u): u is acp.SessionUpdate => u !== undefined,
      );
  }
}

/** Methods every session of this driver calls; the handshake refuses a protocol without them. */
export const CODEX_SESSION_METHODS = [
  "account/read",
  "thread/start",
  "turn/start",
  "turn/interrupt",
  "thread/unsubscribe",
  "thread/resume",
  "thread/turns/list",
  "model/list",
  "config/read",
  "configRequirements/read",
  "hooks/list",
  "account/rateLimits/read",
  "mcpServerStatus/list",
] as const;

/** The notifications the session reads; anything else Codex sends is ignored. */
const HANDLED_NOTIFICATIONS = new Set([
  "item/agentMessage/delta",
  "item/reasoning/summaryTextDelta",
  "item/reasoning/textDelta",
  "item/started",
  "item/completed",
  "turn/plan/updated",
  "thread/tokenUsage/updated",
  "turn/started",
  "turn/completed",
  "account/updated",
  "account/rateLimits/updated",
  "thread/environment/connected",
  "mcpServer/startupStatus/updated",
]);

/** What Orrery takes from a subagent's thread (#1183): its turns and items, never its message deltas or plan. */
const SUBAGENT_NOTIFICATIONS = new Set([
  "item/started",
  "item/completed",
  "turn/started",
  "turn/completed",
  "hook/completed",
]);

/** Codex's legacy (v1) approvals, which a v2 thread does not send: declined. */
const APPROVAL_ASKS: Readonly<Record<string, unknown>> = {
  execCommandApproval: { decision: "denied" },
  applyPatchApproval: { decision: "denied" },
};

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** The sandbox a thread reports for each mode Orrery asks for. */
const SANDBOX_TYPES: Record<CodexThreadPolicy["sandbox"], string> = {
  "read-only": "readOnly",
  "workspace-write": "workspaceWrite",
};

/** Paths compared as the host resolves them, links followed, when they exist. */
function samePath(a: string, b: string): boolean {
  const real = (p: string) => {
    try {
      return realpathSync(p);
    } catch {
      return p;
    }
  };
  return real(a) === real(b);
}

/** A Codex item's status as an ACP tool call status. */
function toolStatus(status: unknown): acp.ToolCallStatus {
  switch (status) {
    case "completed":
      return "completed";
    case "failed":
    case "declined":
      return "failed";
    default:
      return "in_progress";
  }
}

const text = (t: string): acp.ToolCallContent => ({ type: "content", content: { type: "text", text: t } });

/**
 * The ACP update for a Codex item starting (`started`) or ending, or undefined for an item
 * that is not a tool call (messages and reasoning arrive as deltas; the user's own message and
 * Codex's bookkeeping are not reported). An item type Orrery does not know is reported as a
 * generic tool call, never dropped.
 */
export function codexItemUpdate(item: ThreadItem, phase: "started" | "completed"): acp.SessionUpdate | undefined {
  const start = phase === "started";
  const head = { toolCallId: item.id };
  switch (item.type) {
    case "userMessage":
    case "hookPrompt":
    case "agentMessage":
    case "reasoning":
    case "plan":
    case "contextCompaction":
      return undefined;
    case "commandExecution": {
      if (start) return { sessionUpdate: "tool_call", ...head, ...commandFacts(item), status: "in_progress" };
      const output = item.aggregatedOutput ?? "";
      return {
        sessionUpdate: "tool_call_update",
        ...head,
        status: toolStatus(item.status),
        rawOutput: { exitCode: item.exitCode, output, ...(item.status === "declined" ? { declined: true } : {}) },
        ...(output ? { content: [text(output)] } : {}),
      };
    }
    case "fileChange": {
      const locations = item.changes.map((c) => ({ path: c.path }));
      if (start)
        return {
          sessionUpdate: "tool_call",
          ...head,
          title: FILE_CHANGE_TITLE,
          kind: "edit",
          status: "in_progress",
          locations,
          rawInput: { changes: item.changes },
          content: item.changes.map(changeContent),
        };
      return {
        sessionUpdate: "tool_call_update",
        ...head,
        status: toolStatus(item.status),
        rawOutput: { status: item.status },
      };
    }
    case "mcpToolCall": {
      if (start)
        return {
          sessionUpdate: "tool_call",
          ...head,
          title: `mcp__${item.server}__${item.tool}`,
          kind: "other",
          status: "in_progress",
          rawInput: item.arguments,
        };
      return {
        sessionUpdate: "tool_call_update",
        ...head,
        status: toolStatus(item.status),
        rawOutput: item.error ? { error: item.error } : (item.result ?? null),
      };
    }
    case "subAgentActivity": {
      // A subagent Codex started for the turn, shown under the step as one call (#1183): Codex
      // reports each thing it did as an item of its own, all about the same subagent thread.
      const sub = { toolCallId: `subagent:${item.agentThreadId}` };
      if (start && item.kind === "started")
        return {
          sessionUpdate: "tool_call",
          ...sub,
          title: `Codex subagent ${item.agentPath}`,
          kind: "other",
          status: "in_progress",
          rawInput: { agentPath: item.agentPath, threadId: item.agentThreadId, model: item.model },
        };
      if (!start && (item.kind === "completed" || item.kind === "interrupted"))
        return {
          sessionUpdate: "tool_call_update",
          ...sub,
          status: item.kind === "completed" ? "completed" : "failed",
        };
      return undefined;
    }
    case "dynamicToolCall": {
      // One of Orrery's own tools (#1173), shown by its name; what it returned stays out of the
      // record (a read's contents are the file's).
      const name = item.namespace ? `${item.namespace}.${item.tool}` : item.tool;
      return start
        ? {
            sessionUpdate: "tool_call",
            ...head,
            title: name,
            kind: item.namespace === "orrery" && item.tool === "read_file" ? "read" : "other",
            status: "in_progress",
          }
        : { sessionUpdate: "tool_call_update", ...head, status: toolStatus(item.status) };
    }
    case "functionCallOutput": {
      // Only the pictures and recordings in it (#2536): what else a function returned, a link or
      // file id included, is not reported.
      if (start) return { sessionUpdate: "tool_call", ...head, title: item.type, kind: "other", status: "in_progress" };
      const parts = Array.isArray(item.output) ? (item.output as (Record<string, unknown> | null)[]) : [];
      const media = parts.filter((part) =>
        [part?.image_url, part?.audio_url].some((url) => typeof url === "string" && /^data:/i.test(url)),
      );
      return {
        sessionUpdate: "tool_call_update",
        ...head,
        status: "completed",
        ...(media.length ? { rawOutput: media } : {}),
      };
    }
    case "imageGeneration": {
      if (start) return { sessionUpdate: "tool_call", ...head, title: item.type, kind: "other", status: "in_progress" };
      // Codex sends the picture in base64 without its type, or only a file id (#2536). The file it
      // saved is named by a path on the host, which is not read here.
      const picture = "result" in item && typeof item.result === "string" ? item.result : "";
      return {
        sessionUpdate: "tool_call_update",
        ...head,
        status: item.status === undefined ? "completed" : toolStatus(item.status),
        ...(picture
          ? { content: [{ type: "content", content: { type: "image", data: picture, mimeType: "image/*" } }] }
          : {}),
      };
    }
    case "webSearch":
      return start
        ? { sessionUpdate: "tool_call", ...head, title: "Web search", kind: "fetch", status: "in_progress" }
        : { sessionUpdate: "tool_call_update", ...head, status: "completed" };
    default: {
      // sub-agents, image views (only a path on the host, which is not read), review mode, sleep,
      // and anything newer: reported as what Codex calls it.
      const status = (item as { status?: unknown }).status;
      return start
        ? { sessionUpdate: "tool_call", ...head, title: item.type, kind: "other", status: "in_progress" }
        : {
            sessionUpdate: "tool_call_update",
            ...head,
            status: status === undefined ? "completed" : toolStatus(status),
          };
    }
  }
}

/**
 * A Codex subagent thread working for the session's thread (#1183), known from Codex's report
 * that it started one: its path (`/root/worker`) names it, and its turn, while it runs one, is
 * rooted in the turn of the session's thread that the work is for.
 */
export interface CodexSubagent {
  threadId: string;
  path: string;
  /** The subagent's running turn, between Codex's turn/started and turn/completed for it. */
  turnId?: string;
  /** The session thread's turn the running turn's work is for (`rootTurnId`). */
  rootTurnId?: string | null;
  /**
   * Aborted when the running turn ends, is replaced by another, is stopped, or its process
   * exits: an ask of that turn still being decided is then no longer answered with an allow.
   */
  turnLive?: AbortController;
}

/** Codex's `review/start` target for Orrery's review target (#1176), refusing a malformed one. */
export function codexReviewTarget(agentId: string, target: CodeReviewTarget): ReviewTarget {
  const bad = (why: string) =>
    new OrreryError("NOT_SUPPORTED", `agent ${agentId}: a code review target ${why}`, { agentId });
  switch (target.type) {
    case "uncommittedChanges":
      return { type: "uncommittedChanges" };
    case "baseBranch":
      if (!target.branch.trim() || target.branch.startsWith("-")) throw bad("needs a branch name");
      return { type: "baseBranch", branch: target.branch };
    case "commit":
      if (!/^[0-9a-fA-F]{4,64}$/.test(target.sha)) throw bad("needs a commit sha");
      return { type: "commit", sha: target.sha, title: target.title ?? null };
    default:
      throw bad("of a kind Orrery does not know");
  }
}

/**
 * Whether a command step may run on Orrery's decision (#1180): `allowed` only by an explicit
 * allow, from a rule a person wrote in the config or recorded in the permission sidecar, or by
 * a person's one-time allow. An allow from the policy's fallthrough, a built-in default rule or
 * a judge is `implicit-allow`, which alone never runs one. Anything else is `refused`; a deny
 * always wins.
 */
export function commandStepAuthority(resolved: {
  decision: string;
  rule?: PermissionRuleRecord | undefined;
}): "allowed" | "implicit-allow" | "refused" {
  if (resolved.decision === "ask:allow_once") return "allowed";
  if (resolved.decision !== "allow") return "refused";
  const rule = resolved.rule;
  return rule?.basis === "rule" && (rule.layer === "config" || rule.layer === "sidecar") && !rule.judge
    ? "allowed"
    : "implicit-allow";
}

/**
 * Whether a policy decision leaves a command step to its trusted grant (#1852,
 * `CommandOptions.trustedStep`): an allow, or an ask with nobody to answer it (a granted step asks
 * nobody). A deny, a protected path, an expired or cancelled ask, or any decision this does not
 * know is never overridden.
 */
export function commandGrantable(decision: string): boolean {
  return decision === "allow" || decision === "ask:no-answerer";
}

/** What is wrong with a `command/exec` answer, or undefined when it is Codex's final result. */
export function commandExecAnswerProblem(answer: unknown): string | undefined {
  return isObject(answer) &&
    typeof answer.exitCode === "number" &&
    Number.isInteger(answer.exitCode) &&
    typeof answer.stdout === "string" &&
    typeof answer.stderr === "string"
    ? undefined
    : "a command/exec answer without its exit code and output";
}

/** At most this much of each of a command step's streams is kept (#1180). */
export const COMMAND_OUTPUT_CAP = 1024 * 1024;

/** How a subagent turn Codex never reported ended is held among the unsettled commands (#1183). */
const subagentTurnKey = (turnId: string) => `${turnId}\0(subagent turn)`;

/** At most this many subagent threads are followed in a session; any beyond are not (their asks are declined). */
export const CODEX_SUBAGENT_LIMIT = 64;

/** What the subagent's own work is shown as: its call ids kept apart from the parent's, its title naming it. */
export function codexSubagentUpdate(update: acp.SessionUpdate, sub: Pick<CodexSubagent, "threadId" | "path">) {
  if (update.sessionUpdate !== "tool_call" && update.sessionUpdate !== "tool_call_update") return update;
  return {
    ...update,
    toolCallId: `${sub.threadId}:${update.toolCallId}`,
    ...(update.title ? { title: `${sub.path}: ${update.title}` } : {}),
    _meta: { ...(update._meta ?? {}), orrery: { subagent: { threadId: sub.threadId, path: sub.path } } },
  } as acp.SessionUpdate;
}

/**
 * The ask a person is shown for a subagent's call (#1183): the subagent named in its title and
 * first line. Only what is shown changes; Orrery's policy decides the call's effects as they are.
 */
export function codexSubagentReview(
  review: acp.RequestPermissionRequest,
  sub: Pick<CodexSubagent, "threadId" | "path">,
): acp.RequestPermissionRequest {
  const by = `Asked by Codex subagent ${sub.path}`;
  return {
    ...review,
    toolCall: {
      ...review.toolCall,
      title: `${sub.path}: ${review.toolCall.title ?? ""}`,
      content: [text(by), ...(review.toolCall.content ?? [])],
      _meta: { ...(review.toolCall._meta ?? {}), orrery: { subagent: { threadId: sub.threadId, path: sub.path } } },
    },
  };
}

/** The title the ACP route gives a file change (codex-acp 2.18.0), so both routes read alike. */
const FILE_CHANGE_TITLE = "Editing files";

/** `bash -lc 'cmd'` as `cmd`: the title the ACP route shows for a shell command. */
export function stripShellPrefix(command: string): string {
  const shell = /^(?:\/(?:[^\s/]+\/)*)?(?:bash|zsh|sh)\s+(?:-[lc]+\s+)?/.exec(command);
  if (!shell) return command;
  const rest = command.slice(shell[0].length);
  if (rest.startsWith("-")) return command;
  if (/^'[^']*'$/.test(rest)) return rest.slice(1, -1);
  if (/^"(?:[^"\\]|\\[\s\S])*"$/.test(rest))
    return rest.slice(1, -1).replace(/\\([$`"\\\n])/g, (_, c: string) => (c === "\n" ? "" : c));
  return rest;
}

/**
 * Kind, title and input of a command, from Codex's own reading of it when that is a single
 * action (a file read, a search, a listing), as the ACP route reports them; any other command
 * is `execute`, titled by the command without its shell.
 */
function commandFacts(item: Extract<ThreadItem, { type: "commandExecution" }>): {
  title: string;
  kind: acp.ToolKind;
  locations?: acp.ToolCallLocation[];
  rawInput: unknown;
} {
  const action = item.commandActions.length === 1 ? item.commandActions[0] : undefined;
  const rawInput = { command: item.command, cwd: item.cwd };
  switch (action?.type) {
    case "read":
      return { kind: "read", title: `Read file '${action.path}'`, locations: [{ path: action.path }], rawInput };
    case "search": {
      const { query, path } = action;
      const title =
        query && path
          ? `Search for '${query}' in ${path}`
          : query
            ? `Search for '${query}'`
            : path
              ? `Search in '${path}'`
              : "Search";
      return { kind: "search", title, rawInput };
    }
    case "listFiles":
      return { kind: "read", title: action.path ? `List files in '${action.path}'` : "List files", rawInput };
    default:
      return { kind: "execute", title: stripShellPrefix(item.command), rawInput };
  }
}

/** A file change as ACP content: a whole added or deleted file as a diff, an update as its patch text. */
function changeContent(change: { path: string; kind: { type: string }; diff: string }): acp.ToolCallContent {
  if (change.kind.type === "add") return { type: "diff", path: change.path, oldText: null, newText: change.diff };
  if (change.kind.type === "delete") return { type: "diff", path: change.path, oldText: change.diff, newText: "" };
  return text(change.diff);
}

/** Codex's plan as an ACP plan. */
export function codexPlanUpdate(plan: readonly TurnPlanStep[]): acp.SessionUpdate {
  return {
    sessionUpdate: "plan",
    entries: plan.map((s) => ({
      content: s.step,
      status: s.status === "inProgress" ? "in_progress" : s.status,
      priority: "medium",
    })),
  };
}

/** What a finished turn tells Orrery. */
export function codexStopReason(
  agentId: string,
  turn: unknown,
  reported: readonly CodexRateLimits[] = [],
): acp.StopReason {
  const t = isObject(turn) ? turn : {};
  if (t.status === "completed") return "end_turn";
  if (t.status === "interrupted") return "cancelled";
  const limited =
    t.status === "failed" && isObject(t.error)
      ? codexUsageLimitFailure(agentId, t.error.codexErrorInfo, reported)
      : undefined;
  if (limited) throw limited;
  const error = isObject(t.error) && typeof t.error.message === "string" ? t.error.message : undefined;
  throw new OrreryError(
    "AGENT_PROTOCOL",
    t.status === "failed"
      ? `agent ${agentId}: Codex failed the turn${error ? `: ${error}` : ""}`
      : `agent ${agentId}: Codex ended the turn with status ${JSON.stringify(t.status)}`,
    { agentId, status: t.status ?? null },
  );
}

const isString = (v: unknown): v is string => typeof v === "string";
/** A nullable field: absent, null or a string. */
const optionalString = (v: unknown) => v === undefined || v === null || typeof v === "string";
const PLAN_STATUSES = new Set(["pending", "inProgress", "completed"]);

/**
 * What is wrong with an item Codex sent, against the pinned protocol, for the fields Orrery reads;
 * undefined when nothing is. Checked before `codexItemUpdate` reads nested fields, so a
 * malformed item ends the session as a protocol failure instead of throwing in the stdio callback.
 */
export function codexItemProblem(item: unknown): string | undefined {
  if (!isObject(item) || !isString(item.id) || !item.id || !isString(item.type))
    return "an item without an id and a type";
  const status = item.status === undefined || isString(item.status);
  switch (item.type) {
    case "agentMessage":
      return isString(item.text) ? undefined : "an agentMessage item without its text";
    case "userMessage":
      return Array.isArray(item.content) &&
        (item.content as unknown[]).every(
          (c) => isObject(c) && isString(c.type) && (c.type !== "text" || isString(c.text)),
        )
        ? undefined
        : "a userMessage item without its content";
    case "reasoning":
      return Array.isArray(item.summary) && (item.summary as unknown[]).every(isString)
        ? undefined
        : "a reasoning item without its summary";
    case "commandExecution": {
      if (!isString(item.command) || !isString(item.cwd) || !Array.isArray(item.commandActions) || !status)
        return "a commandExecution item without its command, cwd, actions or status";
      if (!optionalString(item.aggregatedOutput) || !(item.exitCode == null || typeof item.exitCode === "number"))
        return "a commandExecution item with a malformed output or exit code";
      for (const a of item.commandActions as unknown[]) {
        if (!isObject(a) || !isString(a.type)) return "a command action without a type";
        if (a.type === "read" && !isString(a.path)) return "a read command action without its path";
        if (a.type === "listFiles" && !optionalString(a.path))
          return "a listFiles command action with a malformed path";
        if (a.type === "search" && !(optionalString(a.path) && optionalString(a.query)))
          return "a search command action with a malformed query or path";
      }
      return undefined;
    }
    case "fileChange":
      if (!Array.isArray(item.changes) || !status) return "a fileChange item without its changes or status";
      for (const c of item.changes as unknown[])
        if (!isObject(c) || !isString(c.path) || !isString(c.diff) || !isObject(c.kind) || !isString(c.kind.type))
          return "a file change without its path, kind or diff";
      return undefined;
    case "mcpToolCall":
      return isString(item.server) && isString(item.tool) && status
        ? undefined
        : "an mcpToolCall item without its server, tool or status";
    case "dynamicToolCall":
      return isString(item.tool) && optionalString(item.namespace) && status
        ? undefined
        : "a dynamicToolCall item without its tool or status";
    case "subAgentActivity":
      return isString(item.agentThreadId) && item.agentThreadId && isString(item.agentPath) && isString(item.kind)
        ? undefined
        : "a subAgentActivity item without its thread, path or kind";
    case "enteredReviewMode":
    case "exitedReviewMode":
      return isString(item.review) ? undefined : `an ${item.type} item without its review`;
    default:
      return status ? undefined : `a ${item.type} item with a malformed status`;
  }
}

/** What is wrong with a plan Codex sent, or undefined. */
export function codexPlanProblem(plan: unknown): string | undefined {
  if (!Array.isArray(plan)) return "a plan that is not a list";
  for (const step of plan as unknown[])
    if (!isObject(step) || !isString(step.step) || !PLAN_STATUSES.has(step.status as string))
      return "a plan step without its text or a known status";
  return undefined;
}

const TOKEN_FIELDS = [
  "totalTokens",
  "inputTokens",
  "cachedInputTokens",
  "cacheWriteInputTokens",
  "outputTokens",
  "reasoningOutputTokens",
] as const;

/** What is wrong with token usage Codex sent, or undefined. */
export function codexTokenUsageProblem(usage: unknown): string | undefined {
  const breakdown = (b: unknown) => isObject(b) && TOKEN_FIELDS.every((f) => typeof b[f] === "number");
  if (!isObject(usage) || !breakdown(usage.total) || !breakdown(usage.last))
    return "token usage without its total and last counts";
  if (!(usage.modelContextWindow == null || typeof usage.modelContextWindow === "number"))
    return "token usage with a malformed context window";
  return undefined;
}

/** A turn as Codex reported its end, and whether its time limit had already passed by then. */
interface FinishedTurn {
  turn: unknown;
  timedOut: boolean;
}

/**
 * The thread's token totals as an ACP `usage_update`, in the shape the Claude route uses. Codex counts
 * the input its cache read and wrote within `inputTokens`, and gives no cost. A subagent's thread has totals of its own that
 * are not in these: `partial` says so.
 */
export function codexUsageUpdate(
  { total, last, modelContextWindow }: ThreadTokenUsage,
  partial: boolean,
): acp.SessionUpdate {
  return {
    sessionUpdate: "usage_update",
    used: last.totalTokens,
    size: modelContextWindow ?? 0,
    _meta: {
      orrery: {
        tokens: {
          input: total.inputTokens - total.cachedInputTokens - total.cacheWriteInputTokens,
          cacheRead: total.cachedInputTokens,
          cacheCreation: total.cacheWriteInputTokens,
          output: total.outputTokens,
          ...(partial ? { partial: true } : {}),
        },
      },
    },
  };
}

interface ActiveTurn {
  /** Codex's turn id, once `turn/start` answers. */
  turnId?: string;
  /** Turns Codex finished while `turn/start` had not answered yet; dropped with the turn. */
  finishedEarly: Map<string, FinishedTurn>;
  /** Agent message items that streamed deltas, so their completion does not repeat the text. */
  streamed: Set<string>;
  /** The text of the turn's last completed agent message that is not commentary (#1172). */
  finalAnswer?: string;
  /**
   * Final answers that came before turn/start answered with the turn's id, by the turn each
   * names: only the one for this turn's id counts, once it is known (#1172).
   */
  earlyAnswers: Map<string, string>;
  /** A review turn (#1176): Codex's own code review, read-only, whose asks are all declined. */
  review?: boolean;
  /** The review's findings as Codex wrote them up (its exitedReviewMode item), by the turn each names. */
  reviews: Map<string, string>;
  cancelReason?: string;
  /** The cancel was for the turn's own time limit. */
  timedOut?: true;
  /** Aborted when the turn is cancelled or ends: an ask still open then is no longer answered by anyone. */
  asks: AbortController;
  /** Resolved once turn/start answered with the turn's id, or the turn ended without one. */
  turnIdKnown: Promise<void>;
  knowTurnId: () => void;
  /** The file change items Codex started in this turn, by turn and item id: what its file change asks are about. */
  fileChanges: Map<string, FileUpdateChange[]>;
  /** The MCP tool calls Codex started in this turn and has not finished, by turn and item id (#1163). */
  mcpCalls: Map<string, CodexMcpCall>;
  /** The step's deliverables for this turn (`PromptOptions.turn`), for `report_deliverable` (#1173). */
  deliverables: readonly TurnDeliverable[];
  /**
   * What the turn's step says of its protected values (#363), for what the judge may be shown (#1187): absent when
   * the prompt came without a step's context, and then nothing of the turn is disclosed to a judge.
   */
  protection?: { sensitive: boolean; values: readonly string[] };
  /**
   * The command items in flight when this turn's cancel was asked for, or started after it, by
   * turn and item id (#1299): the work the cancel has to be shown to have ended.
   */
  cancelOwned: Set<string>;
  /** How Codex reported each owned command ended (its item's final status). */
  cancelEnded: Map<string, string>;
  /** Waiting on an account re-read, before any turn/start: a cancel ends the wait, nothing else. */
  waking?: () => void;
  grace?: ReturnType<typeof setTimeout>;
  /** The turn already failed (the cancel grace ran out, or the connection ended). */
  failed?: boolean;
  done: (turn: FinishedTurn) => void;
  fail: (error: Error) => void;
}

/** The hook events whose hook decides a call: a failure there leaves the call without its decision (#1182). */
const DECIDING_HOOK_EVENTS: ReadonlySet<string> = new Set(["preToolUse", "permissionRequest"]);
const HOOK_RUN_STATUSES: ReadonlySet<string> = new Set(["completed", "failed", "blocked", "stopped"]);

/** A finished hook run from Codex's `hook/completed` (#1182), or undefined when it cannot be read. */
export function codexHookRunReport(params: Record<string, unknown>): AgentReportInput | undefined {
  const run = params.run;
  if (!isObject(run) || typeof run.eventName !== "string" || typeof run.status !== "string") return undefined;
  if (!HOOK_RUN_STATUSES.has(run.status)) return undefined;
  const status = run.status as "completed" | "failed" | "blocked" | "stopped";
  const out: AgentReportInput = {
    kind: "hook-run",
    event: run.eventName,
    status,
    possibleFailOpen: DECIDING_HOOK_EVENTS.has(run.eventName) && (status === "failed" || status === "stopped"),
  };
  if (typeof params.turnId === "string") out.turnId = params.turnId;
  if (typeof run.statusMessage === "string") out.statusMessage = run.statusMessage;
  if (typeof run.sourcePath === "string") out.handler = run.sourcePath;
  if (typeof run.durationMs === "number" && Number.isFinite(run.durationMs) && run.durationMs >= 0)
    out.durationMs = run.durationMs;
  return out;
}

/** One report per file of a change Codex applied (#1182). */
export function codexFileDiffReports(
  item: { id: string; changes?: unknown },
  turnId: string | undefined,
): AgentReportInput[] {
  if (!Array.isArray(item.changes)) return [];
  const out: AgentReportInput[] = [];
  for (const change of item.changes as unknown[]) {
    if (!isObject(change) || typeof change.path !== "string" || typeof change.diff !== "string") continue;
    const kind = isObject(change.kind) ? change.kind.type : undefined;
    if (kind !== "add" && kind !== "delete" && kind !== "update") continue;
    out.push({
      kind: "file-diff",
      ...(turnId !== undefined ? { turnId } : {}),
      itemId: item.id,
      path: change.path,
      change: kind,
      diff: change.diff,
    });
  }
  return out;
}

/** What the model is told when a person sends guidance into its turn (#1174). */
export function personGuidance(text: string): string {
  return `A person sent you this guidance while you work: ${text}`;
}

/** What the model is told when a person declined an ask and wrote why (#1174). */
export function declineNote(title: string, note: string): string {
  return `A person declined ${title ? `"${title}"` : "your request"} and wrote this note: ${note}`;
}

/** The command statuses that report a command ended (#1299); `completed` means it ran to its end. */
const TERMINAL_COMMAND_STATUSES: ReadonlySet<string> = new Set(["completed", "failed", "declined"]);

/** How long Orrery watches for Codex's own exit once its connection closed during the handshake. */
const STARTUP_EXIT_WAIT_MS = 1_000;

/** The process's exit if it is observed within `ms`, otherwise undefined. */
async function exitedWithin(exited: Promise<ProcessExit>, ms: number): Promise<ProcessExit | undefined> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      exited.catch(() => undefined),
      new Promise<undefined>((r) => (timer = setTimeout(() => r(undefined), ms))),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Startup failures Orrery recognizes in Codex's stderr, each reported by a fixed reason and
 * diagnosis. Nothing captured (text, paths, values) is ever repeated.
 */
const CODEX_STARTUP_DIAGNOSES: readonly { pattern: RegExp; reason: string; diagnosis: string }[] = [
  {
    pattern: /approval_policy = "untrusted" is no longer supported/,
    reason: "untrusted-approval-policy",
    diagnosis: 'a Codex config sets approval_policy = "untrusted", which this Codex no longer supports',
  },
  {
    pattern: /CODEX_HOME points to .*, but that path (does not exist|is not a directory)/,
    reason: "codex-home-missing",
    diagnosis: "CODEX_HOME does not name an existing directory",
  },
];

/**
 * The failure for a Codex app-server that stopped answering before the handshake finished. It
 * carries no cause: the transport's close error can embed an underlying stream error's text.
 */
function codexStartupFailure(
  agentId: string,
  exit: ProcessExit | undefined,
  stopped: boolean,
  stderr: string,
): OrreryError {
  const known = CODEX_STARTUP_DIAGNOSES.find((d) => d.pattern.test(stderr));
  const how = !exit
    ? `closed its connection before Orrery's handshake finished, and Orrery ${stopped ? "stopped it" : "attempted to stop it but did not see it exit"}`
    : exit.code !== null
      ? `exited with code ${exit.code} before Orrery's handshake finished`
      : `was stopped by ${exit.signal ?? "a signal"} before Orrery's handshake finished`;
  const why = known
    ? `: ${known.diagnosis}`
    : ". Orrery does not recognize its reason and does not repeat Codex's output; run `codex app-server` as the account Orrery runs Codex as to see it";
  return new OrreryError("AGENT_TRANSPORT", `agent ${agentId}: the Codex app-server ${how}${why}`, {
    agentId,
    reason: known?.reason ?? "unrecognized",
    exited: exit !== undefined,
    ...(exit ? { exitCode: exit.code, signal: exit.signal } : { stopped }),
  });
}

/** Orrery refuses a Codex it cannot attest as a verified build for this machine (#1162). */
function codexImageRefusal(
  agentId: string,
  target: string,
  why: string,
  details: Record<string, unknown> = {},
): OrreryError {
  const verified = Object.keys(CODEX_VERIFIED_IMAGES).filter((v) => CODEX_VERIFIED_IMAGES[v]![target] !== undefined);
  return new OrreryError(
    "NOT_SUPPORTED",
    `agent ${agentId}: ${why}` +
      (verified.length ? `. Orrery verified Codex ${verified.join(", ")} for ${target}` : "") +
      `. Orrery does not start this session.`,
    { agentId, reason: "codex-image-unverified", platform: target, ...details },
  );
}

/**
 * Whether an environment name would give Codex an executor of its own choosing (#1171 review):
 * `CODEX_EXEC_SERVER_URL` and the `CODEX_EXEC_SERVER_NOISE_*` relay settings Codex 0.180.0 reads,
 * matched as a prefix and case-insensitively so a later setting of the same family counts too.
 */
export function isCodexExecutorOverride(name: string): boolean {
  return name.toUpperCase().startsWith("CODEX_EXEC_SERVER_");
}

/**
 * Open a Codex app-server session. Refused unless the spec asks for the driver and the host is
 * Orrery's own or an SSH host (#1166); every failure after the process starts stops it, with its
 * exit attached.
 */
export async function openCodexAppServerSession(opts: OpenCodexAppServerSessionOptions): Promise<AgentSession> {
  const agent = opts.agent;
  if (!codexAppServerRequested(agent))
    throw new OrreryError("NOT_SUPPORTED", `agent ${agent.id} does not ask for driver: codex-app-server`, {
      agentId: agent.id,
    });
  if (opts.oneQuestion && (opts.resumeThreadId !== undefined || opts.fork))
    throw new OrreryError("NOT_SUPPORTED", `agent ${agent.id}: a thread for one question is always a new one`, {
      agentId: agent.id,
    });
  // On an SSH host (#1166) only `codex app-server` runs there, checked and bound by the host
  // before Orrery speaks to it (`codexSshLaunch`); any other host is refused.
  const remote = opts.host.spec.type === "ssh" && opts.host instanceof SshHost ? opts.host : undefined;
  if (opts.host.spec.type !== "local" && !remote) throw codexAppServerRefused(agent, "non-local-host", opts.host.spec)!;
  // What cannot be verified on another machine is refused there before anything starts: Orrery's
  // hook is admitted against a process on this machine (#1161), as on the ACP route.
  if (remote && opts.nativeToolHook)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id}: Orrery's pre-tool hook (nativeToolHook: experimental) is refused on SSH host ${remote.id}: ` +
        `Orrery admits the hook against a process on its own machine and cannot attest it on another. Run the agent on Orrery's own machine, or without the hook.`,
      { agentId: agent.id, host: remote.id, reason: "codex-remote-hook" },
    );
  // Codex's executor is chosen by Orrery alone (#1171 review): its own on this route, or Orrery's gate
  // on the exec gate route. Codex reads another one from its environment (CODEX_EXEC_SERVER_URL,
  // and the CODEX_EXEC_SERVER_NOISE_* relay settings in 0.180.0), so any CODEX_EXEC_SERVER_*
  // name in what Codex would be started with (a secret reference's name included) refuses the
  // session first, before a secret is read or anything is checked or started. On this machine
  // Codex inherits Orrery's own environment, so that counts too.
  const executorOverride = Object.keys({
    ...(remote ? {} : process.env),
    ...agent.env,
    ...(opts.env ?? {}),
  }).find(isCodexExecutorOverride);
  if (executorOverride)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id}: ${executorOverride} is set for Codex, which would give it an executor Orrery did not choose; unset it`,
      { agentId: agent.id, name: executorOverride, reason: "codex-exec-server-override" },
    );
  const policy = opts.thread as Partial<CodexThreadPolicy> | undefined;
  // Codex 0.180.0 refuses approval_policy="untrusted" at startup, so on-request is the only
  // policy under which Codex asks before it acts outside its sandbox (#1269).
  if (
    !policy ||
    policy.approvalPolicy !== "on-request" ||
    !["read-only", "workspace-write"].includes(policy.sandbox as string)
  )
    throw new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id}: a Codex app-server session needs the approval policy on-request (Codex no longer supports untrusted) and a sandbox (read-only or workspace-write)`,
      { agentId: agent.id },
    );
  // Codex 0.180.0's thread/fork takes no `environments`, so a fork could not be bound to Orrery's
  // gate (#1171): on the exec gate route a fork is refused before anything starts.
  if (opts.fork && opts.executor)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id}: a fork is not supported on the exec gate route, since Codex cannot be told to fork onto Orrery's gate`,
      { agentId: agent.id, reason: "codex-gate-fork" },
    );
  if (opts.fork) {
    const refusal = codexForkRefusal(agent.id, { cwd: opts.cwd, resumeThreadId: opts.resumeThreadId, fork: opts.fork });
    if (refusal) throw refusal;
    // Before anything starts: may this session read the source's history up to the boundary?
    await authorizeFork(agent.id, opts.fork);
  } else if (opts.requireContextRecovery && !opts.resumeThreadId?.trim())
    throw codexRecoveryFailure("missing-thread-id");
  /**
   * Whether the handshake asks for Codex's experimental API: the one session-level switch for
   * every feature that needs it. Orrery's own tools do (#1173): thread/start refuses dynamic
   * tools without it in 0.180.0. So does the exec gate (#1171): environment/add, environment/status
   * and thread/start `environments` are experimental. A session that asks for it for either also
   * lists and stops its background terminals (#1652); that alone does not ask for it.
   */
  const experimentalApi = opts.orreryTools !== undefined || opts.executor !== undefined;
  // Orrery's read runs on Orrery's host, outside Codex's sandbox (#1173): only explicitly admitted,
  // and never without its durable record.
  if (opts.orreryTools?.read && !opts.recordFsOperation)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id}: Orrery's file read for Codex needs the run's file-operation record, so every read is recorded before it happens`,
      { agentId: agent.id, reason: "codex-orrery-read-unrecorded" },
    );
  // Orrery starts only a Codex build it verified for this machine (#1162): the file is checked
  // before it is started, and the process it started is then attested to run that same file.
  // A machine with no verified build is refused before anything starts.
  // On an SSH host the machine is known only from the host's own report, checked as it comes.
  const imageTarget = opts.imageTarget ?? codexImageTarget();
  if (!remote && !Object.values(CODEX_VERIFIED_IMAGES).some((images) => images[imageTarget] !== undefined))
    throw codexImageRefusal(agent.id, imageTarget, `Orrery has no verified Codex build for ${imageTarget}`);

  // A read-only session runs a code review (#1176): no MCP server is started for it, since
  // neither Codex's sandbox nor an ask covers what a server or its tools do. A session that
  // names any is refused here, before a secret is read or anything starts.
  if (opts.thread.sandbox === "read-only" && agent.mcpServers.length > 0)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id}: a read-only Codex app-server session starts no MCP server, and this one names ${agent.mcpServers.length}`,
      { agentId: agent.id, reason: "codex-read-only-mcp" },
    );
  // On the exec gate route (#1171) the gate is the only executor, attached per thread. MCP
  // servers run beside Codex, not through the gate, so none is started on this route. Refused
  // here, before a secret is read or anything starts.
  if (opts.executor) {
    // The gate listens on this machine's loopback: a Codex on an SSH host (#1166) cannot reach it.
    if (remote)
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${agent.id}: the exec gate route runs only on Orrery's own machine, and this session is on SSH host ${remote.id}`,
        { agentId: agent.id, host: remote.id, reason: "codex-gate-remote" },
      );
    if (agent.mcpServers.length > 0)
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${agent.id}: on the exec gate route Codex starts no MCP server, since its calls would not pass Orrery's gate, and this agent names ${agent.mcpServers.length}`,
        { agentId: agent.id, reason: "codex-gate-mcp" },
      );
  }
  const secretPlan = planSessionSecrets(opts.host, agent, opts.secrets);
  // Secrets are read where the agent runs, and reported back for redaction, on the ACP route's
  // SSH launch only; this route does not carry them to another machine yet.
  if (remote && secretPlan.deliveries.length > 0)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id}: with driver: codex-app-server, secret references are not carried to SSH host ${remote.id}. ` +
        `Set the values in the Codex login's own environment there, or run the agent on Orrery's own machine.`,
      { agentId: agent.id, host: remote.id, reason: "codex-remote-secret" },
    );
  // Nor may a secret deliver one (already refused above by its name; kept for a plan that adds names).
  const secretOverride = secretPlan.deliveries.flatMap((d) => d.env).find(isCodexExecutorOverride);
  if (secretOverride)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id}: ${secretOverride} cannot come from a secret, since it would give Codex an executor Orrery did not choose`,
      { agentId: agent.id, name: secretOverride, reason: "codex-exec-server-override" },
    );
  // Codex's PATH decides which bubblewrap it runs (#1286): Orrery checks the PATH it starts
  // Codex with, so no secret may set it. Refused before any value is read.
  if (secretPlan.deliveries.some((d) => d.env.includes("PATH")))
    throw new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id}: a Codex app-server's PATH cannot come from a secret, since Orrery checks the PATH it starts Codex with. Set PATH as a plain value`,
      { agentId: agent.id, reason: "codex-path-secret" },
    );
  await checkSecretUse(secretPlan, opts.host, agent.id, opts.authorizeSecretUse);
  // The agent's MCP servers (#1163), checked before anything starts; each process's threads
  // get them with the secrets that process's host read.
  codexMcpServersConfig(agent.id, secretPlan.agent.mcpServers);
  const mcpNames: ReadonlySet<string> = new Set(agent.mcpServers.map((s) => s.name));
  const values: string[] = [];
  const redacted = <T>(work: () => Promise<T>) =>
    work().catch((error: unknown) => {
      throw redactError(error, values);
    });

  const sessionFlags = [
    ...codexSessionFlags(opts.thread),
    // Codex's connector server is never Orrery's, so it is never started (#2328).
    ...CODEX_APPS_OFF_FLAGS,
    // Codex's question tool is offered only where somebody can be asked (#1170).
    ...(opts.askElicitation ? CODEX_QUESTION_FLAGS : []),
    ...(opts.nativeToolHook?.sessionFlags ?? []),
  ];
  // On an SSH host the command is found, resolved and checked by the host itself, at each start.
  const launch = remote
    ? { command: agent.command, args: [...agent.args, ...sessionFlags, CODEX_APP_SERVER_SUBCOMMAND] }
    : await codexAppServerLaunch(agent, {
        cwd: opts.cwd,
        env: { ...process.env, ...(opts.env ?? {}) },
        sessionFlags,
      });
  // The file itself, not a link to it, is what is checked and then started: a link moved in
  // between cannot change what runs.
  let command: string;
  try {
    command = remote ? launch.command : await realpath(launch.command);
  } catch (error) {
    throw codexImageRefusal(
      agent.id,
      imageTarget,
      `Orrery could not resolve the Codex at its command (${error instanceof Error ? error.message : String(error)})`,
    );
  }
  const spec: AgentSpec = { ...secretPlan.agent, command, args: launch.args };
  /**
   * The `PATH` Codex is started with (#1286), fixed once here: the one Orrery checks before each
   * start, and the one each start is given explicitly (or withheld, when there is none), so a
   * restart never inherits another. A secret cannot set it (refused above).
   */
  const childPath =
    opts.env?.["PATH"] ??
    literalEnv(spec.env)["PATH"] ??
    (secretPlan.withheldEnv.includes("PATH") ? undefined : process.env["PATH"]);
  const secretSpawn = ENV_SECRET_DELIVERY.spawnOptions(secretPlan);
  const spawnEnv: Pick<SpawnAgentOptions, "env" | "withheldEnv"> =
    childPath === undefined
      ? {
          ...(opts.env ? { env: opts.env } : {}),
          withheldEnv: [...new Set([...(secretSpawn.withheldEnv ?? []), "PATH"])],
        }
      : {
          env: { ...(opts.env ?? {}), PATH: childPath },
          ...(secretSpawn.withheldEnv ? { withheldEnv: secretSpawn.withheldEnv } : {}),
        };
  const packageCheck = async (entrypoint: string, version: string, signal: AbortSignal, path: string | undefined) =>
    (await checkCodexPackage(entrypoint, version, imageTarget, { signal })) ??
    (await checkSystemBwrap(path, { signal }));
  const sealCheck = (entrypoint: string, signal: AbortSignal) =>
    checkCodexInstallSealed(entrypoint, imageTarget, { signal });
  /** The seal check (#1286) under its own deadline: what it found, or why not. */
  const sealCheckWithin = async (): Promise<SealedInstall | { problem: string }> => {
    let found: SealedInstall | undefined;
    const problem = await boundedCheck(opts.packageCheckTimeoutMs ?? CODEX_IMAGE_CHECK_TIMEOUT_MS, async (signal) => {
      const r = await (opts.installSealCheck ?? sealCheck)(spec.command, signal);
      if ("problem" in r) return r.problem;
      found = r;
      return undefined;
    });
    return problem === undefined && found ? found : { problem: problem ?? "Orrery's seal check gave no result" };
  };
  /** The `$TMPDIR` Codex sees, which a workspace-write sandbox lets it write unless excluded. */
  const fromAgent = agent.env.TMPDIR;
  const tmpdir = opts.env?.TMPDIR ?? (typeof fromAgent === "string" ? fromAgent : process.env.TMPDIR);
  /** On an SSH host: what the host reported at the latest start, read before any thread on it. */
  let remoteStart: CodexSshAccepted | undefined;
  // Everything logged passes the session's secret values through redaction first: a stderr
  // tail or a provider message can carry them.
  const logger = redactingLogger(
    (opts.logger ?? silentLogger).child({ agent: agent.id, host: opts.host.id }),
    () => values,
  );
  const clock = opts.clock ?? systemClock;
  const sleep = opts.sleep ?? ((ms: number) => new Promise<void>((r) => setTimeout(r, ms)));
  const limits = { ...CODEX_RECOVERY_LIMITS, ...(opts.recovery ?? {}) };
  const listeners = new Set<(e: SessionUpdateEvent) => void>();
  if (opts.onUpdate) listeners.add(opts.onUpdate);
  const id = newId("sess", clock.now());
  let threadId = "";
  let active: ActiveTurn | undefined;
  /** Command items Codex started and has not reported finished, by turn and item id (#1299). */
  const openCommands = new Set<string>();
  /**
   * Commands from a cancelled turn whose end Codex has not reported (#1299). While any remains,
   * old work may still run, so no new prompt (and so no restart and resume) is taken.
   */
  const unsettled = new Set<string>();
  /** Woken whenever Codex reports a command started or finished. */
  const commandWaiters = new Set<() => void>();
  /** Turns Orrery cancelled: a command Codex reports starting in one of them is never left untracked. */
  const cancelledTurns = new Set<string>();
  /**
   * The subagent threads Codex started for this session's thread, or for one of them (#1183),
   * by thread id. Only their notifications and asks are taken from another thread than the session's.
   */
  const subagents = new Map<string, CodexSubagent>();
  /** Each subagent turn Orrery saw start, and the session thread's turn it was for. */
  const subagentTurns = new Map<string, string | null>();
  /** Stop a subagent's running turn: Codex is asked to interrupt it, and a command it starts from then on is not Orrery's to let run. */
  const stopSubagentTurn = (c: Connection | undefined, sub: CodexSubagent) => {
    if (!sub.turnId || cancelledTurns.has(sub.turnId)) return;
    cancelledTurns.add(sub.turnId);
    sub.turnLive?.abort();
    // Until Codex reports this turn ended it may start more work: no prompt is taken meanwhile.
    unsettled.add(subagentTurnKey(sub.turnId));
    if (c)
      void c.client.request("turn/interrupt", { threadId: sub.threadId, turnId: sub.turnId }).catch(() => undefined);
  };
  /** The subagents whose running turn is for `root`, the session thread's turn. */
  const subagentsOf = (root: string) => [...subagents.values()].filter((s) => s.turnId && s.rootTurnId === root);
  /**
   * Set once Codex reported a command it was asked to stop as completed (#1299): the person
   * expected it to stop and may need to reconcile what it changed, so the session takes no
   * further prompt, whether or not the command has since ended.
   */
  let cancelNotCarriedOut = false;
  /** The thread's sandbox as Orrery checked it, which a command step runs in (#1180). */
  let checkedSandbox: SandboxPolicy | undefined;
  /** The command step running, at most one, and never beside a turn (#1180). */
  let runningCommand: { processId: string } | undefined;
  /**
   * Whether Codex may have run a command in this session, whose sandbox can leave directories
   * behind (#1068). Set by a turn or a command step, not by a command Codex reports: Codex can
   * report one only after it runs, and a cancel and close can come first.
   */
  let mayHaveRun = false;
  /**
   * A person's reasons for declining that are known not to have reached the turn they were
   * about (#1174): it ended first, or Codex answered the steer with an error. Each goes to the
   * model ahead of the next prompt, and stays here until a `turn/start` carrying it is accepted.
   * Guidance a step sent as a live control carries that step's `scope`: it is the step's own, and
   * is dropped unsent when the step lets go of the session (`checkpoint().restore`).
   */
  let undelivered: { text: string; scope?: LiveControlScope }[] = [];
  /**
   * The session thread's turns, oldest first, as far as this session knows them (#1175): a
   * resumed or forked thread's history, then each turn Codex took. A fork or a rewind names one.
   */
  let turnIds: string[] = [];
  /** Set while a rewind is under way: no prompt starts meanwhile (#1175). */
  let rewinding = false;
  /** Set once the session cannot take another prompt: Codex may still be running a turn. */
  let broken: OrreryError | undefined;
  /** The account the session started on, which every later answer is compared to. */
  const sessionAccount: { identity?: CodexAccountIdentity } = {};
  /**
   * Set while Codex reports the user signed out or on another account, or while Orrery could not
   * confirm the account after Codex reported a change: new turns are refused.
   */
  let accountProblem: OrreryError | undefined;
  /** The account re-read in progress after `account/updated`; new turns wait for it. */
  let accountCheck: Promise<void> | undefined;
  /** Bumped per account re-read, so only the latest answer counts. */
  let accountReads = 0;
  /**
   * Codex's usage limits per bucket (`limitId`), for the live connection and account only, each
   * with the sequence number of its last update so a stale read never overwrites a newer one.
   */
  const limitBuckets = new Map<string, { limits: CodexRateLimits; seq: number }>();
  let limitSeq = 0;
  /**
   * Each snapshot as Codex sent it, unmerged, with its sequence number: the evidence a failed turn
   * is read against, so a window known only from before the turn never names its failure.
   */
  let limitReports: { seq: number; snapshot: unknown }[] = [];
  /** A new account or process: what was known of its usage limits no longer holds. */
  const forgetLimits = () => {
    accountGen++;
    const published = limitBuckets.size > 0;
    limitBuckets.clear();
    limitReports = [];
    if (published) opts.onRateLimits?.(null);
  };
  /**
   * Bumped when the account is read again or a new process is installed: a usage-limit read
   * begun before it describes another account or process, and is dropped.
   */
  let accountGen = 0;
  /** The live app-server; undefined after it exited, until the next prompt restarts it. */
  let conn: Connection | undefined;
  /** The connection that exited last, whose process the restart waits on. */
  let lost: Connection | undefined;
  /** Every app-server this session started; `terminated` waits on all of their exits. */
  const owned = new Set<Connection>();
  /** The replacement being started, until it is installed or given up. */
  let starting: Connection | undefined;
  /** The restart in progress, which close waits out. */
  let restarting: Promise<unknown> | undefined;
  /** Ends a restart's backoff early, when the prompt is cancelled or the session stops. */
  let wakeRestart: (() => void) | undefined;
  /** When each exit or failed restart happened, for the crash-loop budget. */
  const crashes: number[] = [];
  let closing = false;
  /** Whether the open finished: from then on an exit is recovered rather than the open's failure. */
  let open = false;
  let closedResolve!: () => void;
  const closed = new Promise<void>((r) => (closedResolve = r));
  let terminatedResolve!: () => void;
  let terminatedReject!: (error: unknown) => void;
  const terminated = new Promise<void>((resolve, reject) => {
    terminatedResolve = resolve;
    terminatedReject = reject;
  });
  void terminated.catch(() => undefined);

  const event = (update: acp.SessionUpdate) => sessionUpdateEvent(threadId, update, clock.now());
  const emit = (update: acp.SessionUpdate) => {
    const e = event(update);
    for (const l of listeners) l(e);
  };
  /** What Codex last said the thread has used, until a turn's end has put it in the log (#345). */
  let tokenUsage: ThreadTokenUsage | undefined;
  const reportTokenUsage = () => {
    if (tokenUsage) emit(codexUsageUpdate(tokenUsage, subagents.size > 0));
    tokenUsage = undefined;
  };
  /** Who takes the hook runs and file diffs Codex reports (#1182): diagnostics, never a decision. */
  const reportListeners = new Set<(report: AgentReportInput) => void>();
  const report = (r: AgentReportInput) => {
    for (const l of reportListeners) {
      try {
        l(r);
      } catch (error) {
        logger.warn("a diagnostics listener failed", { error: error instanceof Error ? error.message : String(error) });
      }
    }
  };

  /** Codex sent something the pinned protocol does not allow: the connection ends, and the session with it. */
  class PayloadProblem extends Error {}
  const check = (problem: string | undefined) => {
    if (problem) throw new PayloadProblem(problem);
  };

  /**
   * A usage-limit snapshot from `c` into its bucket. A read (`read`) is dropped when the account
   * or process changed since it began, or Codex updated the bucket since; it is never evidence
   * about a turn, since finishing during one says nothing of when Codex measured it.
   */
  const applyLimits = (c: Connection, snapshot: unknown, read?: { since: number; gen: number }) => {
    if (conn !== c) return;
    if (read && read.gen !== accountGen) return;
    // While the account is being read again, or is refused, no one's usage is reported.
    if (pendingAccountCheck() || accountProblem) return;
    const since = read?.since;
    const bucket = codexLimitBucket({ limitId: (snapshot as { limitId: string | null }).limitId ?? null });
    const previous = limitBuckets.get(bucket);
    if (since !== undefined && previous && previous.seq > since) return;
    const limits = mergeCodexRateLimits(previous?.limits, snapshot);
    limitBuckets.set(bucket, { limits, seq: ++limitSeq });
    if (!read) limitReports.push({ seq: limitSeq, snapshot });
    opts.onRateLimits?.(limits);
  };
  /**
   * What Codex reported after sequence number `since`, per bucket, merging only those reports:
   * nothing known from before counts. Older reports are dropped, since only one turn runs at a time.
   */
  const limitsSince = (since: number) => {
    limitReports = limitReports.filter((r) => r.seq > since);
    const byBucket = new Map<string, CodexRateLimits>();
    for (const { snapshot } of limitReports) {
      const bucket = codexLimitBucket({ limitId: (snapshot as { limitId: string | null }).limitId ?? null });
      byBucket.set(bucket, mergeCodexRateLimits(byBucket.get(bucket), snapshot));
    }
    return [...byBucket.values()];
  };

  /**
   * Read `c`'s account again after Codex reported it changed, as `c.account`. `undefined` when the
   * read failed: no answer in time, a refusal, or the connection lost.
   */
  const rereadAccount = async (c: Connection): Promise<CodexAccountIdentity | undefined> => {
    c.accountUpdated = false;
    let answer: unknown;
    try {
      answer = await c.client.request("account/read", CODEX_ACCOUNT_READ_PARAMS);
    } catch {
      return undefined;
    }
    const now = codexAccountIdentity(answer);
    if (!now) {
      c.client.closeOnProtocolError("an account/read answer with a shape Orrery does not know");
      return undefined;
    }
    c.account = now;
    return now;
  };
  /** Whether `now` may run turns for a session that started on `then`; its refusal otherwise. */
  const accountRefusal = (now: CodexAccountIdentity, then: CodexAccountIdentity): OrreryError | undefined => {
    if (now.signedOut) return codexSignedOut(agent.id);
    const continuity = codexAccountContinuity(now, then);
    if (continuity === "different") return codexAccountSwitched(agent.id);
    if (continuity === "unverifiable")
      logger.info(
        "Codex reports no account id for this kind of login, so Orrery cannot confirm it is the same account",
        {
          kind: now.status.kind,
        },
      );
    return undefined;
  };
  /**
   * After Codex reports the account changed on the live connection: new turns wait for the
   * re-read, and are refused while the user is signed out, on another account, or the account
   * could not be confirmed. Only the latest re-read counts; usage limits start over.
   */
  /** The account re-read in progress, read anew each time (it changes across awaits). */
  const pendingAccountCheck = () => accountCheck;
  const recheckAccount = (c: Connection) => {
    const read = ++accountReads;
    // What was reported of the usage limits, and any read begun before this, may describe an
    // account that is gone.
    forgetLimits();
    const check = (async () => {
      const then = sessionAccount.identity;
      const now = await rereadAccount(c);
      if (read !== accountReads || !then) return;
      if (!now) {
        // A lost connection is the restart's to deal with: it reads the account again.
        accountProblem = c.client.closed
          ? undefined
          : new OrreryError(
              "NOT_SUPPORTED",
              `agent ${agent.id}: Codex reported its account changed, and Orrery could not read it again. Orrery ` +
                `starts no new turn until it can; start a new session.`,
              { agentId: agent.id, reason: "codex-account-unconfirmed" },
            );
        return;
      }
      accountProblem = accountRefusal(now, then);
      logger.info("Codex reported its account changed", {
        kind: now.status.kind,
        planType: now.status.planType,
        refused: accountProblem?.details?.["reason"] ?? null,
      });
      opts.onAccount?.(now.status);
    })();
    const gen = accountGen;
    accountCheck = check.finally(() => {
      if (accountCheck === settled) accountCheck = undefined;
    });
    const settled = accountCheck;
    // Allowed again: its usage limits are read anew, bound to this check. Chained on it, so no
    // other update can come in between; and refused by readRateLimits once anything moved.
    void settled.then(() => readRateLimits(c, gen));
    return settled;
  };
  /**
   * Codex's usage limits, read once a ChatGPT login is in place (Codex answers no other login):
   * in the background, since the read goes to OpenAI, and only as diagnostics. Every bucket Codex
   * answers with is kept apart, and none overwrites an update Codex sent after the read began.
   */
  const readRateLimits = async (c: Connection, gen = accountGen) => {
    // Only for the live connection's confirmed, allowed account, as of `gen`.
    const current = () => conn === c && gen === accountGen && !pendingAccountCheck() && !accountProblem;
    if (!current() || c.account.status.kind !== "chatgpt") return;
    const read = { since: limitSeq, gen };
    let answer: unknown;
    try {
      answer = await c.client.request(
        "account/rateLimits/read",
        { excludeResetCreditDetails: true },
        { timeoutMs: 10_000 },
      );
    } catch (error) {
      logger.debug("Codex reported no usage limits", {
        code: error instanceof CodexRpcError || error instanceof OrreryError ? error.code : "unknown",
      });
      return;
    }
    // Begun before the account was read again or another app-server took over: dropped unread.
    if (!current()) return;
    const a = isObject(answer) ? answer : {};
    const byId = a.rateLimitsByLimitId;
    const snapshots =
      byId === null || byId === undefined ? [a.rateLimits] : isObject(byId) ? Object.values(byId) : [undefined];
    for (const snapshot of snapshots) {
      const problem = codexRateLimitsProblem(snapshot);
      if (problem) {
        c.client.closeOnProtocolError(`an account/rateLimits/read answer with ${problem}`);
        return;
      }
    }
    for (const snapshot of snapshots) applyLimits(c, snapshot, read);
  };

  /** Orrery's policy for this agent, read again for every ask, sidecars included. */
  const warnedSidecars = new Set<string>();
  const policyForAsk = () =>
    loadEffectivePermissionPolicy(
      agent,
      opts.permissionFiles ?? [],
      (file, e) => {
        if (warnedSidecars.has(file)) return;
        warnedSidecars.add(file);
        logger.warn("permission sidecar unreadable; asking instead of allowing anything it could have refused", {
          file,
          error: e instanceof Error ? e.message : String(e),
        });
      },
      (file, rule) => {
        const key = `${file}\0${JSON.stringify(rule)}`;
        if (warnedSidecars.has(key)) return;
        warnedSidecars.add(key);
        logger.warn("permission sidecar rule ignored: a wildcard allow belongs in the config, not the sidecar", {
          file,
          rule,
        });
      },
    );
  /** Rules Orrery writes are workspace-relative; Orrery's own files go ahead of every rule (C4-01). */
  const evalScope = {
    workspaceCwd: opts.cwd,
    ...(opts.policyProtectedPaths ? { protectedPaths: opts.policyProtectedPaths } : {}),
  };
  /** Command advice from a plain-language rule's judge, as on the ACP route (#702): it answers nothing. */
  const judged =
    opts.judgePermission && opts.judgeKinds?.command
      ? judgedLane({
          judge: opts.judgePermission,
          reload: policyForAsk,
          localHost: opts.host.spec.type === "local",
          command: opts.judgeKinds.command,
          redact: (text) => redactSecretValues(text, values),
          reads: false,
        })
      : undefined;
  /** The network judge (#1184): only alongside the read judge, only on this machine, and only when given its own. */
  const networkJudge =
    opts.judgePermission && opts.judgeKinds?.network && opts.host.spec.type === "local"
      ? opts.judgeKinds.network
      : undefined;
  /**
   * The advice kinds (#1187): a recommendation on an MCP server's form or a delegated task, never an answer. Only
   * alongside the read judge, and each only when given its own.
   */
  const elicitationAdvice =
    opts.judgePermission && opts.judgeKinds?.elicitation
      ? judgedAdvice({ judge: opts.judgeKinds.elicitation, redact: (text) => redactSecretValues(text, values) })
      : undefined;
  const promptAdvice =
    opts.judgePermission && opts.judgeKinds?.prompt && opts.incomingPrompts
      ? judgedAdvice({ judge: opts.judgeKinds.prompt, redact: (text) => redactSecretValues(text, values) })
      : undefined;
  /** The network lane for one network effect: its typed answer is read from the effect as Orrery mapped it. */
  const networkLane = (judge: JudgePermission, effect: CodexAskEffect) =>
    judgedNetworkLane({
      judge,
      reload: policyForAsk,
      explain: (p) => explainPermission(p, effect.call, evalScope),
      redact: (text) => redactSecretValues(text, values),
    });
  /**
   * Codex's command, file change or permission ask on `c`, decided by Orrery's policy (#1159) and
   * answered once: `accept`, `decline` or `cancel`, never anything Codex would remember. Only an
   * ask about the live turn is decided; any other, and one after the turn is cancelled, is
   * declined. An ask still open when a person stops the turn is answered `cancel`.
   */
  const answerAsk = async (c: Connection, method: CodexPolicyAsk, params: unknown): Promise<unknown> => {
    const respond = (outcome: CodexAskOutcome, why: string, title = "") => {
      opts.onPermission?.({ title, decision: `codex:${outcome}:${why}` });
      logger.debug("Codex ask answered", { method, outcome, why });
      return codexAskResponse(method, outcome);
    };
    const turn = active;
    if (conn !== c || !turn || turn.cancelReason || turn.asks.signal.aborted || closing || isBroken())
      return respond("decline", "no-live-turn");
    // An ask can come before turn/start has answered with the turn's id.
    if (!turn.turnId) await turn.turnIdKnown;
    const live = () =>
      conn === c && active === turn && !turn.cancelReason && !turn.asks.signal.aborted && !closing && !isBroken();
    if (!live() || !turn.turnId) return respond("decline", "no-live-turn");
    // A code review is read-only (#1176): nothing it asks to do beyond its sandbox is allowed.
    if (turn.review) return respond("decline", "review-is-read-only");
    // A subagent's ask, from a turn it runs for this one (#1183), is decided as this turn's own
    // would be; any other thread's is not about this turn.
    const from = isObject(params) && typeof params.threadId === "string" ? params.threadId : threadId;
    const sub = from !== threadId ? subagents.get(from) : undefined;
    if (from !== threadId && (!sub?.turnId || sub.rootTurnId !== turn.turnId))
      return respond("decline", "not-the-live-turn");
    const askTurn = sub?.turnId ?? turn.turnId;
    // A subagent's ask is bound to that very subagent turn: it is answered with an allow only
    // while that turn still runs, for this turn, and was not stopped.
    const childLive = sub?.turnLive?.signal;
    const subagentLive = () =>
      !sub ||
      (sub.turnId === askTurn &&
        sub.rootTurnId === turn.turnId &&
        childLive !== undefined &&
        !childLive.aborted &&
        !cancelledTurns.has(askTurn));
    if (!subagentLive()) return respond("decline", "not-the-live-turn");
    // Only a change Codex started in this very turn is what the ask is about.
    const itemId = isObject(params) && typeof params.itemId === "string" ? params.itemId : undefined;
    const mapping = codexAskRequest(threadId, method, params, {
      changes: itemId ? turn.fileChanges.get(`${askTurn}\0${itemId}`) : undefined,
      mcpCalls: turn.mcpCalls.values(),
      mcpServers: mcpNames,
      ...(opts.executor ? { environment: CODEX_GATE_ENVIRONMENT } : {}),
    });
    if (mapping.target && (mapping.target.threadId !== from || mapping.target.turnId !== askTurn))
      return respond("decline", "not-the-live-turn");
    if ("refused" in mapping) {
      logger.warn("Codex asked something Orrery declines without asking", { method, why: mapping.refused });
      return respond("decline", "refused");
    }
    // An MCP ask is bound to the one call it matched (#1163): no other ask is attributed to that
    // call, and the decision is given only while that very call still runs.
    const mcpKey = method === "mcpServer/elicitation/request" ? `${askTurn}\0${mapping.target.itemId}` : undefined;
    const mcpCall = mcpKey ? turn.mcpCalls.get(mcpKey) : undefined;
    if (mcpKey) {
      if (!mcpCall || mcpCall.asked) return respond("decline", "refused");
      mcpCall.asked = true;
    }
    const callLive = () => !mcpKey || turn.mcpCalls.get(mcpKey) === mcpCall;
    const { effects } = mapping;
    // The person is shown which subagent asks; the policy decides the effects as they are.
    const review = sub ? codexSubagentReview(mapping.review, sub) : mapping.review;
    const title = review.toolCall.title ?? "";
    /** What the person wrote beside their answer, when they wrote anything (#1174). */
    let note: string | undefined;
    const invocation: PermissionInvocation = {
      sessionId: id,
      turnId: turn.turnId,
      invocationId: randomUUID(),
      signal: childLive ? AbortSignal.any([turn.asks.signal, childLive]) : turn.asks.signal,
      onNote: (text) => {
        if (text.trim()) note = text.trim();
      },
    };
    const askFailed = (error: unknown): never => {
      const failure =
        error instanceof Error
          ? error
          : new OrreryError("INTERNAL", "permission callback failed", {}, { cause: error });
      // A host that cannot hold or record the ask fails the turn, as on the ACP route.
      if (active === turn && !turn.asks.signal.aborted) {
        turn.fail(failure);
        requestCancel("permission callback failed");
      }
      throw failure;
    };
    /** The person, shown `review` (every effect): their option, or undefined once the turn moved on. */
    const askPerson = (said?: JudgedDecision): Promise<string | undefined> => {
      const signal = invocation.signal;
      if (signal.aborted) return Promise.resolve(undefined);
      return new Promise<string | undefined>((resolve, reject) => {
        const abort = () => resolve(undefined);
        signal.addEventListener("abort", abort, { once: true });
        (said ? opts.askPermission!(review, invocation, said) : opts.askPermission!(review, invocation)).then(
          (answer) => {
            signal.removeEventListener("abort", abort);
            resolve(signal.aborted ? undefined : answer);
          },
          (error: unknown) => {
            signal.removeEventListener("abort", abort);
            reject(error instanceof Error ? error : new Error("permission callback failed", { cause: error }));
          },
        );
      }).catch(askFailed);
    };
    /**
     * The network judge on the ask's network effect (#1184), asked only when it alone stands between the ask and an
     * allow. ADVICE ONLY on this route (Cal on #1643): Codex's `accept` answers the whole ask, and nothing here shows
     * that what it grants at execution is limited to the reported host and protocol, or that the host may receive
     * the request's data. So even a covered verdict is shown to the person as a recommendation, and the person
     * decides; the judge's answer never becomes Codex's. Records what it said.
     */
    const network = mapping.network;
    const judgeNetwork = async (
      policy: Awaited<ReturnType<typeof policyForAsk>>,
    ): Promise<Extract<JudgedOperation, { allowed: false }> | undefined> => {
      if (!networkJudge || !network) return undefined;
      const effect = effects[network.effect]!;
      const op = await networkLane(networkJudge, effect)(
        policy,
        { host: network.host, protocol: network.protocol, request: effect.call, ctx: evalScope },
        invocation.signal,
      );
      if (!op.judged) return undefined;
      const advice: JudgedDecision = { ...op.judged, advisory: true };
      opts.onPermission?.({
        toolCallId: effect.request.toolCall.toolCallId,
        title: effect.call.title,
        decision: "judged:advice",
        rule: permissionRuleRecord({ decision: "ask", basis: "default", judged: advice }),
      });
      return { allowed: false, judged: advice };
    };
    /** Whether the judge was asked: a person's allow after that is checked for denies again. */
    let judgeConsulted = false;
    /** Whether any effect is denied under `now`, a protected path included. */
    const anyDenied = (now: Awaited<ReturnType<typeof policyForAsk>>): boolean =>
      effects.some((effect) => explainPermission(now, effect.call, evalScope).decision === "deny");
    let accepted: boolean;
    try {
      const policy = await policyForAsk();
      if (effects.length === 1) {
        // One effect: its neutral call decided as on the ACP route (#1155), the person shown it
        // with Codex's context.
        const effect = effects[0]!;
        // A network access alone (#1184): the judge's advice goes with the ask; the person decides.
        const op = network?.effect === 0 ? await judgeNetwork(policy) : undefined;
        const advice = op?.judged;
        // The judge may have taken a while: the ask is decided on the policy as it is now.
        const { response, decision, rule } = await resolvePermission(op ? await policyForAsk() : policy, {
          request: effect.request,
          call: effect.call,
          signal: invocation.signal,
          ...(opts.askPermission
            ? {
                ask: (_req: acp.RequestPermissionRequest, said?: JudgedDecision) => askPerson(said ?? advice),
              }
            : {}),
          scope: evalScope,
          ...(judged ? { judged } : {}),
          ...(opts.toolHooks ? { toolHooks: opts.toolHooks } : {}),
        });
        opts.onPermission?.({
          toolCallId: effect.request.toolCall.toolCallId,
          title,
          decision,
          ...(rule ? { rule } : {}),
        });
        accepted = response.outcome.outcome === "selected" && response.outcome.optionId === "accept";
        if (op) judgeConsulted = true;
      } else {
        // Several effects, which Codex carries out as one: each is decided by the policy on its
        // own, any refused one declines them all, and a person is asked once, about all of them.
        let needsPerson = false;
        let refused = false;
        /** Whether the network effect asks a person while every other effect is allowed: the judge's case. */
        let networkAsks = false;
        /** Whether an effect other than the network access is allowed by anything but an explicit typed rule. */
        let othersImplicit = false;
        for (const [i, effect] of effects.entries()) {
          const { decision, rule } = await resolvePermission(policy, {
            request: effect.request,
            call: effect.call,
            signal: invocation.signal,
            scope: evalScope,
            // Each effect is shown to the owner's hooks (#1939): a deny refuses them all, an ask needs the person.
            ...(opts.toolHooks ? { toolHooks: opts.toolHooks } : {}),
          });
          opts.onPermission?.({
            toolCallId: effect.request.toolCall.toolCallId,
            title: effect.call.title,
            decision,
            ...(rule ? { rule } : {}),
          });
          if (decision === "ask:no-answerer") {
            if (network?.effect === i && networkJudge) networkAsks = true;
            else needsPerson = true;
          } else if (decision !== "allow") refused = true;
          else if (network?.effect !== i && !explicitlyAllowed(explainPermission(policy, effect.call, evalScope)))
            othersImplicit = true;
        }
        // The judge is asked only when the network access alone is left for the person: every other effect allowed by
        // an explicit typed rule (Cal on #1643), never about a command a person decides or one only the fallthrough
        // allows. Its view goes with the ask as advice.
        let advice: JudgedDecision | undefined;
        if (!refused && !needsPerson && networkAsks && !othersImplicit) {
          const op = await judgeNetwork(policy);
          // The judge may have taken a while: a typed deny of any effect since then refuses the whole ask.
          if (anyDenied(await policyForAsk())) refused = true;
          else {
            needsPerson = true;
            advice = op?.judged;
            judgeConsulted = op !== undefined;
          }
        } else if (networkAsks) needsPerson = true;
        if (refused) accepted = false;
        else if (!needsPerson) accepted = true;
        else if (!opts.askPermission) {
          opts.onPermission?.({ toolCallId: review.toolCall.toolCallId, title, decision: "ask:no-answerer" });
          accepted = false;
        } else {
          const answer = await askPerson(advice);
          opts.onPermission?.({
            toolCallId: review.toolCall.toolCallId,
            title,
            decision:
              answer === undefined ? "ask:cancelled" : `ask:${answer === "accept" ? "allow_once" : "reject_once"}`,
          });
          accepted = answer === "accept";
        }
      }
      // A person's allow after the judge was consulted: a typed deny since then still refuses the whole ask.
      if (judgeConsulted && accepted && anyDenied(await policyForAsk())) {
        opts.onPermission?.({ toolCallId: review.toolCall.toolCallId, title, decision: "ask:denied-since" });
        accepted = false;
      }
    } catch {
      return respond(turn.cancelReason ? "cancel" : "decline", "ask-failed", title);
    }
    // A person stopped the turn while it was asked: cancel. Otherwise only a live turn is allowed.
    if (turn.cancelReason) return respond("cancel", "turn-cancelled", title);
    if (!live()) return respond("decline", "turn-ended", title);
    if (!subagentLive()) return respond("decline", "subagent-turn-ended", title);
    if (!callLive()) return respond("decline", "call-ended", title);
    // Codex's decline carries no message: a person's reason reaches the model by steering the
    // turn once the decline is answered (#1174).
    if (!accepted && note !== undefined) {
      const reason = declineNote(title, note);
      const turnId = turn.turnId;
      setImmediate(() => steerWithNote(c, turn, turnId, reason));
    }
    return codexAskResponse(method, accepted ? "accept" : "decline");
  };

  /**
   * Puts a form to a person for the live turn on `c` (#1170): Codex's question or an MCP
   * server's own form, from the thread `from` and its turn `askTurn`, which must be this
   * session's live turn or a subagent turn running for it (#1183). Undefined is no answer: nobody
   * to ask, the turn moved on, Codex withdrew the request (`withdrawn`), the originating call
   * ended (`bound`), or `waitMs` ran out. Only `opts.askElicitation` answers; Orrery's policy, its
   * rules and the judge are never consulted.
   *
   * A person's answer keeps its authority only while all of that still holds: `valid` says so,
   * and the client checks it again in the same tick it writes the answer (`CodexGuardedResult`),
   * so a request retired after the person answered gets the no-answer result instead.
   */
  const askForm = async (
    c: Connection,
    from: string,
    askTurn: string,
    form: ElicitationForm,
    about: { toolCallId?: string; judged?: JudgedDecision },
    withdrawn: AbortSignal,
    bound: () => boolean = () => true,
    waitMs?: number,
  ): Promise<{ answer: ElicitationAnswer | undefined; why: string; valid: () => boolean }> => {
    const none = (why: string) => ({ answer: undefined, why, valid: () => false });
    const turn = active;
    if (conn !== c || !turn || turn.cancelReason || turn.asks.signal.aborted || closing || isBroken())
      return none("no-live-turn");
    if (!turn.turnId) await turn.turnIdKnown;
    const live = () =>
      conn === c && active === turn && !turn.cancelReason && !turn.asks.signal.aborted && !closing && !isBroken();
    if (!live() || !turn.turnId) return none("no-live-turn");
    // A code review is unattended and read-only (#1176): nobody is asked anything during one.
    if (turn.review) return none("review");
    const sub = from !== threadId ? subagents.get(from) : undefined;
    if (
      from === threadId
        ? askTurn !== turn.turnId
        : !sub?.turnId || sub.rootTurnId !== turn.turnId || sub.turnId !== askTurn
    )
      return none("not-the-live-turn");
    const childLive = sub?.turnLive?.signal;
    if (childLive?.aborted || cancelledTurns.has(askTurn)) return none("not-the-live-turn");
    if (withdrawn.aborted) return none("withdrawn");
    if (!bound()) return none("call-ended");
    if (!opts.askElicitation) return none("no-answerer");
    // A non-blocking question is answered with nothing once its time runs out, as Codex's own
    // terminal UI does; the person's open question is withdrawn with it.
    const expired = new AbortController();
    const timer = waitMs !== undefined ? setTimeout(() => expired.abort(), waitMs) : undefined;
    const signals = [turn.asks.signal, expired.signal, withdrawn, ...(childLive ? [childLive] : [])];
    const invocation: PermissionInvocation = {
      sessionId: id,
      turnId: turn.turnId,
      invocationId: randomUUID(),
      signal: AbortSignal.any(signals),
    };
    const valid = () =>
      live() &&
      !invocation.signal.aborted &&
      !cancelledTurns.has(askTurn) &&
      (!sub || (sub.turnId === askTurn && sub.rootTurnId === turn.turnId)) &&
      bound();
    try {
      const answer = await new Promise<ElicitationAnswer | undefined>((resolve, reject) => {
        const signal = invocation.signal;
        if (signal.aborted) return resolve(undefined);
        const abort = () => resolve(undefined);
        signal.addEventListener("abort", abort, { once: true });
        opts.askElicitation!(form, invocation, about).then(
          (a) => {
            signal.removeEventListener("abort", abort);
            resolve(a);
          },
          (error: unknown) => {
            signal.removeEventListener("abort", abort);
            reject(error instanceof Error ? error : new Error("question callback failed", { cause: error }));
          },
        );
      });
      if (expired.signal.aborted) return none("timed-out");
      if (withdrawn.aborted) return none("withdrawn");
      if (!answer || !valid()) return none(answer ? "turn-ended" : "unanswered");
      return { answer, why: answer.action, valid };
    } catch (error) {
      // As for a permission ask: a host that cannot hold or record the question fails the turn;
      // a late rejection of a retired one fails nothing.
      if (valid()) {
        turn.fail(error as Error);
        requestCancel("question callback failed");
      }
      return none("ask-failed");
    } finally {
      clearTimeout(timer);
    }
  };

  /**
   * Codex's `request_user_input` call (#1170): its questions as one form for a person, answered
   * in Codex's own shape. Anything but a person's answer (a decline, no answer, a question Orrery
   * does not show, a turn that ended) answers nothing, which Codex tells the model. The answer
   * is bound to this request and its turn up to the moment it is written.
   */
  const answerQuestion = async (c: Connection, params: unknown, withdrawn: AbortSignal): Promise<unknown> => {
    const call = codexQuestionCall(params);
    const done = (why: string, title = "Codex asks") => {
      opts.onPermission?.({ title, decision: `codex-question:${why}` });
      logger.debug("Codex question answered", { why });
    };
    if ("problem" in call) {
      done("refused");
      logger.warn("Codex asked a question Orrery cannot read; it is answered with nothing", { why: call.problem });
      return codexQuestionResponse([], undefined);
    }
    const nothing = codexQuestionResponse(call.questions, undefined);
    const checked = codexQuestionForm(call.questions);
    if ("refused" in checked) {
      done("refused");
      logger.warn("Codex asked a question Orrery does not show; it is answered with nothing", { why: checked.refused });
      return nothing;
    }
    const { answer, why, valid } = await askForm(
      c,
      call.threadId,
      call.turnId,
      checked.form,
      { toolCallId: call.itemId },
      withdrawn,
      undefined,
      call.waitMs,
    );
    done(why);
    if (!answer) return nothing;
    return new CodexGuardedResult(codexQuestionResponse(call.questions, answer), nothing, valid);
  };

  /**
   * An MCP server's own form (#1170), from a server Orrery configured, put to a person in the
   * live turn. The form names no call, so it is bound to the one call of that server Codex
   * started in that turn and has not finished: with none, or several (which one asks is
   * unknown), it is declined unasked, and the answer is given only while that very call runs.
   * One Orrery does not show is declined, nobody asked; no answer is a cancel.
   */
  const answerMcpForm = async (c: Connection, params: unknown, withdrawn: AbortSignal): Promise<unknown> => {
    const call = codexMcpForm(params, mcpNames);
    const done = (why: string, title: string) => {
      opts.onPermission?.({ title, decision: `mcp-question:${why}` });
      logger.debug("MCP server's form answered", { why });
    };
    if ("refused" in call) {
      done("refused", "MCP server form");
      logger.warn("an MCP server asked for a form Orrery does not show; it is declined", { why: call.refused });
      return codexMcpFormResponse("decline");
    }
    const title = `${call.serverName}: form`;
    const turn = active;
    const calls = turn
      ? [...turn.mcpCalls.entries()].filter(([, m]) => m.turnId === call.turnId && m.server === call.serverName)
      : [];
    if (calls.length !== 1) {
      done("refused", title);
      logger.warn(
        calls.length === 0
          ? "an MCP server asked for a form outside any call of its own; it is declined"
          : "an MCP server asked for a form while several of its calls run; which one asks is unknown, so it is declined",
        { server: call.serverName },
      );
      return codexMcpFormResponse("decline");
    }
    const [key, source] = calls[0]!;
    const bound = () => active === turn && turn!.mcpCalls.get(key) === source;
    // The judge's advice on the form (#1187), shown on it: the person still fills it in or not, and no answer comes
    // from it. Only the server's name is Orrery's own (a server Orrery configured); its message and fields are what the
    // server wrote, and are labelled so in what the judge is shown.
    let judged: JudgedDecision | undefined;
    // A form inside a turn that holds a protected value, or one whose step context is unknown, is not shown to the
    // judge (#363): what the server wrote may repeat that value, which is not a process secret and so is not redacted.
    // The person's form is the same either way.
    const evidence = {
      configuredServer: call.serverName,
      claimedByServer: {
        message: call.form.message,
        fields: call.form.fields.map((f) => ({
          key: f.key,
          ...(f.title ? { title: f.title } : {}),
          kind: f.kind,
          ...("format" in f && f.format ? { format: f.format } : {}),
        })),
      },
    };
    // Any protected value listed for the step holds advice too, whatever the form says: a search of the form's text
    // could miss a value written differently, so absence is never inferred from one.
    const disclosable =
      turn?.protection !== undefined && !turn.protection.sensitive && turn.protection.values.length === 0;
    if (elicitationAdvice && opts.askElicitation && turn && !turn.review && disclosable) {
      judged = await elicitationAdvice(
        await policyForAsk(),
        {
          about: "elicitations",
          title: `A form from MCP server ${call.serverName}`,
          evidence,
        },
        AbortSignal.any([turn.asks.signal, withdrawn]),
      ).catch(() => undefined);
      if (judged) done("judged:advisory", title);
    }
    const { answer, why, valid } = await askForm(
      c,
      call.threadId,
      call.turnId,
      call.form,
      judged ? { judged } : {},
      withdrawn,
      bound,
    );
    done(why, title);
    const cancel = codexMcpFormResponse(undefined);
    if (!answer) return cancel;
    return new CodexGuardedResult(codexMcpFormResponse(answer), cancel, valid);
  };

  /** Codex's requests to a person still open on each connection, by request id: Codex can withdraw one. */
  const openForms = new WeakMap<Connection, Map<string | number, AbortController>>();
  const formRequest = (
    c: Connection,
    requestId: string | number,
    handle: (withdrawn: AbortSignal) => Promise<unknown>,
  ): Promise<unknown> => {
    let open = openForms.get(c);
    if (!open) openForms.set(c, (open = new Map()));
    const withdrawn = new AbortController();
    open.set(requestId, withdrawn);
    const forget = () => {
      if (open.get(requestId) === withdrawn) open.delete(requestId);
    };
    return handle(withdrawn.signal).then(
      (result) =>
        result instanceof CodexGuardedResult
          ? new CodexGuardedResult(result.value, result.fallback, () => {
              forget();
              return !withdrawn.signal.aborted && result.valid();
            })
          : (forget(), result),
      (error: unknown) => {
        forget();
        throw error;
      },
    );
  };
  /** Codex says it resolved a request itself (`serverRequest/resolved`): a person's answer to it no longer counts. */
  const formWithdrawn = (c: Connection, params: unknown) => {
    if (!isObject(params) || typeof params.threadId !== "string")
      throw new PayloadProblem("a resolved request without its thread");
    const requestId = params.requestId;
    if (typeof requestId !== "string" && !(typeof requestId === "number" && Number.isSafeInteger(requestId)))
      throw new PayloadProblem("a resolved request without its id");
    openForms.get(c)?.get(requestId)?.abort();
  };

  /**
   * Hands the turn a person's words with `turn/steer`, bound to that turn's id (#1174). A turn
   * that ended, or that Codex will not steer (a review or a compaction: Codex answers with an
   * error), gets them with the next prompt instead. A steer whose outcome is unknown (no answer
   * in time, the connection ended) may have reached the turn, so it is not sent again: the miss
   * is logged and reported.
   */
  /**
   * Holds a person's words for the next prompt (#1174), unless `stopped` (the caller's own check
   * of its cancel and of the session) says the call ended first: then nothing is held.
   */
  const holdForNext = (
    text: string,
    why: string,
    stopped?: () => OrreryError | undefined,
    scope?: LiveControlScope,
    hold = true,
  ): SteerResult => {
    const stop = stopped?.();
    if (stop) throw stop;
    // The caller keeps it (#1854): nothing is held for the next prompt.
    if (!hold) return { outcome: "not-steered", reason: why };
    logger.info("a person's words go with the next prompt", { agentId: agent.id, why });
    undelivered.push(scope ? { text, scope } : { text });
    return { outcome: "next-prompt", reason: why };
  };
  const steerTurn = async (
    c: Connection,
    turn: ActiveTurn,
    turnId: string,
    text: string,
    stopped?: () => OrreryError | undefined,
    scope?: LiveControlScope,
    hold = true,
  ): Promise<SteerResult> => {
    if (conn !== c || active !== turn || turn.cancelReason || closing || isBroken())
      return holdForNext(text, "the turn ended", stopped, scope, hold);
    // The last check before the words go out: a call cancelled by now sends nothing.
    const stop = stopped?.();
    if (stop) throw stop;
    let answer: unknown;
    try {
      answer = await c.client.request("turn/steer", {
        threadId,
        expectedTurnId: turnId,
        input: [{ type: "text", text, text_elements: [] }],
      });
    } catch (error) {
      // Codex refused: the words did not reach the turn.
      if (error instanceof CodexRpcError) return holdForNext(text, error.message, stopped, scope, hold);
      const why = error instanceof Error ? error.message : "steer failed";
      logger.warn("whether a person's words reached the turn is unknown; they are not sent again", {
        agentId: agent.id,
        why,
      });
      return { outcome: "unknown", reason: why };
    }
    // Only an answer naming the very turn the steer was bound to confirms it. Anything else may
    // still have reached a turn, so the words are not held for another copy.
    if (isObject(answer) && answer.turnId === turnId) {
      logger.debug("steered the turn with a person's words", { agentId: agent.id });
      return { outcome: "steered" };
    }
    logger.warn("Codex answered a steer without naming the turn; whether the words reached it is unknown", {
      agentId: agent.id,
    });
    return { outcome: "unknown", reason: "Codex's answer did not name the turn" };
  };
  /** A person's reason for a decline: the run log already has it beside the answer. */
  const steerWithNote = (c: Connection, turn: ActiveTurn, turnId: string, text: string) =>
    void steerTurn(c, turn, turnId, text).catch(() => undefined);

  /**
   * What Orrery's own tools (#1173) see of the session on connection `c`: its thread, the live
   * turn a call names (bound to that connection), the policy as every ask reads it, and the
   * person who answers. Undefined without `orreryTools`.
   */
  const judgeRead =
    opts.judgePermission && opts.orreryTools?.read && opts.recordFsOperation && opts.host.spec.type === "local"
      ? judgedLane({
          judge: opts.judgePermission,
          reload: policyForAsk,
          localHost: true,
          redact: (text) => redactSecretValues(text, values),
        })
      : undefined;
  /**
   * Whether this session declared the peer tools on the thread it started (#376). A resumed or
   * forked thread keeps whatever dynamic tools its first session declared, and Codex does not say
   * which: Orrery does not assume them. Its peer tools are not served (`servedLocalMcpServers`
   * is empty) and a call to one is refused, so the participant is checkpoint-only, and a node
   * that needs the tools is refused at session open (`peerSessionRefusal`).
   */
  let peerToolsDeclared = false;
  /** Whether this session declared the memory tools (#1815) on the thread it started. */
  let memoryToolsDeclared = false;
  const orreryTools = opts.orreryTools
    ? (c: Connection): CodexOrreryToolsOptions => ({
        sessionId: id,
        threadId: () => threadId,
        liveTurn: async (turnId) => {
          const turn = active;
          if (conn !== c || !turn || turn.review) return undefined;
          // A call can come before turn/start has answered with the turn's id.
          if (!turn.turnId) await turn.turnIdKnown;
          const live = () =>
            conn === c && active === turn && !turn.cancelReason && !turn.asks.signal.aborted && !closing && !isBroken();
          if (!live() || turn.turnId !== turnId) return undefined;
          return { id: turnId, signal: turn.asks.signal, live, deliverables: turn.deliverables };
        },
        roots: [opts.cwd],
        protectedPaths: opts.policyProtectedPaths,
        host: opts.host,
        policy: policyForAsk,
        scope: evalScope,
        ...(opts.askPermission
          ? {
              askPermission: (
                req: acp.RequestPermissionRequest,
                inv?: PermissionInvocation,
                judged?: JudgedDecision,
              ) => (judged ? opts.askPermission!(req, inv, judged) : opts.askPermission!(req, inv)),
            }
          : {}),
        // The judged read lane (#1186): only with Orrery's read admitted, a judge given, and on this machine, whose
        // file system the targets are verified on.
        ...(judgeRead ? { judgeRead } : {}),
        onAskFailed: (turnId, error) => {
          const turn = active;
          if (!turn || turn.turnId !== turnId || turn.asks.signal.aborted) return;
          // A host that cannot hold or record the ask fails the turn, as on the ACP route.
          turn.fail(
            error instanceof Error
              ? error
              : new OrreryError("INTERNAL", "permission callback failed", {}, { cause: error }),
          );
          requestCancel("permission callback failed");
        },
        ...(opts.orreryTools?.read && opts.recordFsOperation
          ? { read: { recordFsOperation: opts.recordFsOperation } }
          : {}),
        // Answered only where this session declared them (#376): the same fact as
        // `servedLocalMcpServers`, so a resumed or forked thread, whose retained tools Orrery cannot
        // verify, has its peer tool calls refused and receives at checkpoints only.
        ...(opts.orreryTools?.peers && peerToolsDeclared ? { peers: opts.orreryTools.peers } : {}),
        // Unlike a peer's, a memory call depends on nothing the thread holds: answered wherever offered.
        ...(opts.orreryTools?.memory ? { memory: opts.orreryTools.memory } : {}),
        onPermission: opts.onPermission,
        emit,
        logger,
      })
    : undefined;

  const onNotification = (method: string, params: unknown) => {
    if (!isObject(params)) {
      if (HANDLED_NOTIFICATIONS.has(method)) throw new PayloadProblem("params that are not an object");
      return;
    }
    // Another thread's: only a subagent's of this session (#1183), and only its turns and items.
    const sub =
      threadId && typeof params.threadId === "string" && params.threadId !== threadId
        ? subagents.get(params.threadId)
        : undefined;
    if (threadId && typeof params.threadId === "string" && params.threadId !== threadId) {
      if (!sub || !SUBAGENT_NOTIFICATIONS.has(method)) return;
    }
    switch (method) {
      // Fenced on the connection (see connect); here only its payload is checked.
      case "thread/environment/connected":
        check(codexEnvironmentProblem(params));
        return;
      case "hook/completed": {
        // Diagnostics only (#1182): a run Orrery cannot read is not reported, and ends nothing.
        const r = codexHookRunReport(params);
        if (r) report(r);
        else logger.debug("Codex reported a hook run Orrery cannot read", { agentId: agent.id });
        return;
      }
      case "item/agentMessage/delta":
        check(isString(params.itemId) && isString(params.delta) ? undefined : "a delta without its item id and text");
        active?.streamed.add(params.itemId as string);
        if (params.delta)
          emit({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: params.delta as string } });
        return;
      case "item/reasoning/summaryTextDelta":
      case "item/reasoning/textDelta":
        check(isString(params.delta) ? undefined : "a reasoning delta without its text");
        if (params.delta)
          emit({ sessionUpdate: "agent_thought_chunk", content: { type: "text", text: params.delta as string } });
        return;
      case "item/started":
      case "item/completed": {
        check(codexItemProblem(params.item));
        const item = params.item as ThreadItem;
        // A subagent Codex started, for this thread or one of its subagents (#1183).
        if (item.type === "subAgentActivity" && item.kind === "started" && !subagents.has(item.agentThreadId)) {
          if (subagents.size >= CODEX_SUBAGENT_LIMIT)
            logger.warn("Codex started more subagents than Orrery follows; the rest are not followed", {
              agentId: agent.id,
              path: item.agentPath,
            });
          else subagents.set(item.agentThreadId, { threadId: item.agentThreadId, path: item.agentPath });
        }
        // What a file change ask is about: Codex starts the item before it asks (#1159).
        // Keyed by its turn too: it can come before turn/start has answered with the turn's id.
        if (item.type === "fileChange" && active && typeof params.turnId === "string")
          active.fileChanges.set(`${params.turnId}\0${item.id}`, item.changes);
        // What an MCP ask is about (#1163): the call Codex started, until it finishes.
        if (item.type === "mcpToolCall" && active && typeof params.turnId === "string") {
          const key = `${params.turnId}\0${item.id}`;
          if (method === "item/started" && item.status === "inProgress")
            active.mcpCalls.set(key, {
              itemId: item.id,
              turnId: params.turnId,
              server: item.server,
              tool: item.tool,
              arguments: item.arguments,
            });
          else active.mcpCalls.delete(key);
        }
        // Commands in flight, for telling whether a cancel ended them (#1299).
        if (item.type === "commandExecution") {
          const key = `${typeof params.turnId === "string" ? params.turnId : ""}\0${item.id}`;
          const turnId = typeof params.turnId === "string" ? params.turnId : undefined;
          if (method === "item/started") {
            if (item.status === "inProgress") {
              openCommands.add(key);
              // A command started once its turn's cancel was asked for, or after that turn
              // returned, is the cancel's to account for too.
              // Owned by the turn the event names: a later cancel never shadows an earlier one's fence.
              if (turnId !== undefined && cancelledTurns.has(turnId) && active?.turnId !== turnId) {
                unsettled.add(key);
                logger.warn("Codex started a command in a turn Orrery cancelled", { agentId: agent.id, item: item.id });
              } else if (active?.cancelReason && (active.turnId === undefined || active.turnId === turnId))
                active.cancelOwned.add(key);
            }
          } else if (!TERMINAL_COMMAND_STATUSES.has(item.status)) {
            // Only a recognized terminal report settles a command: any other keeps it tracked.
            logger.warn("Codex reported a command finished with a status that does not end it", {
              agentId: agent.id,
              item: item.id,
              status: item.status,
            });
          } else {
            openCommands.delete(key);
            if (active?.cancelOwned.has(key)) active.cancelEnded.set(key, item.status);
            // A subagent's command that ran to completion after Orrery stopped its turn (#1183):
            // as for the session thread's own cancelled turn (#1299), no further prompt.
            if (
              item.status === "completed" &&
              turnId !== undefined &&
              subagentTurns.has(turnId) &&
              cancelledTurns.has(turnId) &&
              !unsettled.has(key)
            ) {
              cancelNotCarriedOut = true;
              logger.warn("Codex reported a command of a stopped subagent turn completed", {
                agentId: agent.id,
                item: item.id,
              });
            }
            if (unsettled.delete(key)) {
              if (item.status === "completed") cancelNotCarriedOut = true;
              logger.warn("Codex reported a command from a cancelled turn finished", {
                agentId: agent.id,
                item: item.id,
                status: item.status,
              });
            }
          }
          for (const wake of commandWaiters) wake();
        }
        // A subagent's messages go to the thread that started it, which answers in its own words.
        if (
          !sub &&
          method === "item/completed" &&
          item.type === "agentMessage" &&
          !active?.streamed.has(item.id) &&
          item.text
        )
          emit({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: item.text } });
        // The turn's final answer (#1172): its last message that Codex does not mark as commentary.
        // Before the turn's id is known an answer is kept under the turn it names, to be matched then.
        if (
          method === "item/completed" &&
          item.type === "agentMessage" &&
          item.phase !== "commentary" &&
          active &&
          !sub
        ) {
          if (active.turnId === undefined) {
            if (typeof params.turnId === "string") active.earlyAnswers.set(params.turnId, item.text);
          } else if (params.turnId === active.turnId) active.finalAnswer = item.text;
        }
        // A review's findings (#1176), kept under the turn the item names.
        if (method === "item/completed" && item.type === "exitedReviewMode" && active?.review && !sub)
          active.reviews.set(typeof params.turnId === "string" ? params.turnId : "", item.review);
        // Each file of a change Codex applied, as diagnostics (#1182).
        if (method === "item/completed" && item.type === "fileChange" && item.status === "completed")
          for (const r of codexFileDiffReports(item, typeof params.turnId === "string" ? params.turnId : undefined))
            report(r);
        const update = codexItemUpdate(item, method === "item/started" ? "started" : "completed");
        if (update) emit(sub ? codexSubagentUpdate(update, sub) : update);
        return;
      }
      case "turn/started": {
        // Only a subagent's turn is followed (#1183); this thread's own turn is known from turn/start.
        if (!sub) return;
        const turn = params.turn;
        check(isObject(turn) && isString(turn.id) && turn.id ? undefined : "a turn without its id");
        const t = turn as { id: string; rootTurnId?: unknown };
        const root = typeof t.rootTurnId === "string" ? t.rootTurnId : null;
        // A new turn replaces the one before it: no ask of that one is allowed from now on.
        sub.turnLive?.abort();
        sub.turnLive = new AbortController();
        sub.turnId = t.id;
        sub.rootTurnId = root;
        subagentTurns.set(t.id, root);
        // Work for no running step, or for one that is being cancelled or has ended, is stopped.
        const forLiveTurn =
          active &&
          !active.cancelReason &&
          !active.asks.signal.aborted &&
          (active.turnId === undefined ? root !== null : active.turnId === root);
        if (!forLiveTurn) {
          logger.warn("Codex started a subagent turn for no running step; Orrery stops it", {
            agentId: agent.id,
            path: sub.path,
          });
          stopSubagentTurn(conn, sub);
        }
        return;
      }
      case "turn/plan/updated":
        check(codexPlanProblem(params.plan));
        emit(codexPlanUpdate(params.plan as TurnPlanStep[]));
        return;
      case "thread/tokenUsage/updated":
        check(codexTokenUsageProblem(params.tokenUsage));
        tokenUsage = params.tokenUsage as ThreadTokenUsage;
        opts.onTokenUsage?.(tokenUsage);
        return;
      case "account/rateLimits/updated":
        check(codexRateLimitsProblem(params.rateLimits));
        if (conn) applyLimits(conn, params.rateLimits);
        return;
      case "account/updated":
        check(
          optionalString(params.authMode) && optionalString(params.planType) && optionalString(params.reason)
            ? undefined
            : "an account update whose auth mode, plan or reason is not a string",
        );
        // Signed out: no new turn until Codex reports an account again.
        if (params.authMode === null) accountProblem = codexSignedOut(agent.id);
        // Before the session is open there is no account to compare yet: the open re-reads it.
        if (conn && sessionAccount.identity) void recheckAccount(conn);
        return;
      case "turn/completed": {
        const turn = params.turn;
        check(
          isObject(turn) && isString(turn.id) && isString(turn.status) ? undefined : "a turn without its id and status",
        );
        const turnId = (turn as { id: string }).id;
        if (sub) {
          if (sub.turnId === turnId) {
            sub.turnLive?.abort();
            delete sub.turnLive;
            delete sub.turnId;
            delete sub.rootTurnId;
          }
          unsettled.delete(subagentTurnKey(turnId));
          for (const wake of commandWaiters) wake();
          return;
        }
        if (!active) return;
        const finished: FinishedTurn = { turn, timedOut: active.timedOut === true };
        if (active.turnId === turnId) {
          // Ended: no ask of it is answered from now on, before the prompt even settles.
          active.asks.abort();
          active.done(finished);
        }
        // Only while this session's turn/start is still unanswered: its turn may finish first,
        // and then none of its asks is answered either.
        else if (active.turnId === undefined) {
          active.finishedEarly.set(turnId, finished);
          active.asks.abort();
        }
        return;
      }
      default:
        return;
    }
  };

  /** Exits and failed restarts within the window, after dropping older ones. */
  const recentCrashes = () => {
    const since = clock.now() - limits.windowMs;
    while (crashes.length && crashes[0]! < since) crashes.shift();
    return crashes.length;
  };
  const crashLoop = (last: Error) =>
    new OrreryError(
      "AGENT_TRANSPORT",
      `agent ${agent.id}: the Codex app-server exited or failed to restart ${crashes.length} times within ` +
        `${Math.round(limits.windowMs / 1000)}s; Orrery stops the session (last: ${last.message})`,
      { agentId: agent.id, crashes: crashes.length },
    );

  /**
   * The connection ended. Orrery's own close is nothing more; a protocol error ends the session;
   * anything else is Codex exiting or its stdio closing: the turn fails, any ask it raised goes
   * unanswered (the client never writes to a closed connection), the process is stopped, and the
   * next prompt starts a new app-server on the same thread, within the crash budget.
   */
  const connectionClosed = (c: Connection, error: OrreryError) => {
    if (conn !== c) return;
    // The subagents' turns ran in the process that ended.
    for (const sub of subagents.values()) {
      sub.turnLive?.abort();
      delete sub.turnLive;
      delete sub.turnId;
      delete sub.rootTurnId;
    }
    // While opening, the open's pending request fails with this error and the open stops it.
    if (closing || !open || error.code === "AGENT_PROTOCOL") {
      active?.fail(error);
      if (open && !closing) breakSession(error);
      return;
    }
    conn = undefined;
    lost = c;
    void c.cleanup().catch(() => undefined);
    crashes.push(clock.now());
    if (recentCrashes() >= limits.crashLimit) {
      const loop = crashLoop(error);
      active?.fail(loop);
      breakSession(loop);
      return;
    }
    active?.fail(error);
    logger.warn("Codex app-server exited; Orrery restarts it on the next prompt", {
      error: error.message,
      stderr: c.proc.stderrTail(),
      crashes: crashes.length,
    });
  };

  /**
   * Start `codex app-server`, handshake and check the login. The session owns the process from
   * its spawn (`owned`, and `starting` for a replacement), so a close or cancel can stop it at
   * any step; `stopped` says why it must not go on. The process is stopped on any failure.
   */
  const connect = async (replacement: boolean, stopped: () => Error | undefined): Promise<Connection> =>
    remote ? connectRemote(remote, replacement, stopped) : connectLocal(replacement, stopped);

  /**
   * Start `codex app-server` on the SSH host (#1166): the host checks the file it finds against
   * Orrery's pins and binds the process it starts to it before Orrery speaks to it, and the launch is
   * owned from the spawn, so a close or cancel stops it there at any step.
   */
  const connectRemote = async (
    host: SshHost,
    replacement: boolean,
    stopped: () => Error | undefined,
  ): Promise<Connection> => {
    const early = stopped();
    if (early) throw early;
    const launch = codexSshLaunch({
      host,
      agentId: agent.id,
      command: spec.command,
      args: spec.args,
      cwd: opts.cwd,
      env: { ...literalEnv(spec.env), ...(opts.env ?? {}) },
      withheld: secretPlan.withheldEnv,
      imageRefusal: (target, why, details) => codexImageRefusal(agent.id, target, why, details),
      ...(opts.remotePins ? { pins: opts.remotePins } : {}),
      ...(opts.remoteHeartbeat ? { heartbeat: opts.remoteHeartbeat } : {}),
    });
    const c = { proc: launch.handle, cleanup: launch.cleanup } as Connection;
    owned.add(c);
    if (replacement) starting = c;
    let started: CodexSshAccepted;
    try {
      started = await launch.ready;
    } catch (error) {
      // The launch's `exited` settles only once the host confirmed nothing of it runs there, not
      // when ssh here ends: it is what the failure carries, so a caller holding the session's
      // slot keeps it until then. A stop the host cannot confirm is the failure itself, and on a
      // restart it ends the session: no replacement starts beside what may still run there.
      const unconfirmed = await launch.cleanup().then(
        () => undefined,
        (e: unknown) => e,
      );
      if (unconfirmed !== undefined) {
        const failure =
          unconfirmed instanceof OrreryError
            ? unconfirmed
            : new OrreryError(
                "AGENT_TRANSPORT",
                `agent ${agent.id}: Orrery could not confirm the launch on host ${host.id} stopped`,
                {
                  reason: "remote-cleanup-unconfirmed",
                },
              );
        if (replacement) breakSession(failure);
        throw withStartupTermination(failure, launch.handle.exited);
      }
      const why = stopped();
      const failure = why ?? redactError(error instanceof Error ? error : new Error(String(error)), values);
      if (replacement && !why && failure instanceof OrreryError && failure.code === "NOT_SUPPORTED")
        breakSession(failure);
      throw withStartupTermination(failure, launch.handle.exited);
    }
    c.imageVersion = started.version;
    remoteStart = started;
    const mcpConfig = codexMcpServersConfig(agent.id, fillMcpSecrets(secretPlan, new Map<string, string>()));
    if (mcpConfig) c.mcpServers = mcpConfig;
    return handshake(c, replacement, stopped);
  };

  const connectLocal = async (replacement: boolean, stopped: () => Error | undefined): Promise<Connection> => {
    // Whether the install is protected from the user's own processes (#1286), checked before
    // any digest is read, so the digests below can be bound to it. Under `require` an install
    // that is not is refused here, before anything else is read or started.
    const sealedBefore = await (async (): Promise<{ install?: SealedInstall; problem?: string }> => {
      const r = await sealCheckWithin();
      return "problem" in r ? { problem: r.problem } : { install: r };
    })();
    const sealEarly = stopped();
    if (sealEarly) throw sealEarly;
    const sealRefusal = (why: string) => {
      const refusal = codexImageRefusal(
        agent.id,
        imageTarget,
        `the start would not be sealed: ${why}. Install Codex where only root can change it (every directory on the way, and its package files, owned by root and writable by no one else)`,
        { check: "codex-install-seal", reason: "codex-install-not-sealed" },
      );
      if (replacement) breakSession(refusal);
      return refusal;
    };
    if (sealedBefore.problem !== undefined && opts.launchSeal === "require") throw sealRefusal(sealedBefore.problem);
    // The executable is checked before it is started, on every start: nothing it is not runs,
    // and no secret is read for it (the host reads them as it starts the process). A restart
    // onto another build ends the session (#1162).
    const file = await (opts.imageFile ?? fileImageIdentity)(spec.command);
    // A close or cancel during the check wins: nothing is started, and no secret resolved,
    // after it.
    const early = stopped();
    if (early) throw early;
    const fileVersion = "sha256" in file ? codexVersionForImage(file.sha256, imageTarget) : undefined;
    if (fileVersion === undefined) {
      const refusal = codexImageRefusal(
        agent.id,
        imageTarget,
        "sha256" in file
          ? "the Codex at its command is not a build Orrery verified. Set the agent's command to the native codex binary of a verified version (an npm install's codex command is a Node script, which then starts that binary)"
          : `Orrery could not check the Codex at its command before starting it: ${file.error}`,
        "sha256" in file ? { sha256: file.sha256 } : {},
      );
      if (replacement) breakSession(refusal);
      throw refusal;
    }
    // The rest of the package Codex runs from it (its sandbox, code-mode host and rg), and any
    // bubblewrap on its PATH that Codex would run instead of its own (#1286).
    // One deadline for the whole check; a result that arrives after it, or after a close or
    // cancel, never lets the start go on.
    const packageProblem = await boundedCheck(opts.packageCheckTimeoutMs ?? CODEX_IMAGE_CHECK_TIMEOUT_MS, (signal) =>
      (opts.packageCheck ?? packageCheck)(spec.command, fileVersion, signal, childPath),
    );
    const late = stopped();
    if (late) throw late;
    if (packageProblem !== undefined) {
      const refusal = codexImageRefusal(agent.id, imageTarget, packageProblem, { check: "codex-package" });
      if (replacement) breakSession(refusal);
      throw refusal;
    }
    // Sealed only if the install was protected before any digest was read, is the same files
    // now, and the entrypoint's digest came from that protected inode (#1286).
    let unsealed = sealedBefore.problem;
    if (unsealed === undefined) {
      const after = await sealCheckWithin();
      const sealLate = stopped();
      if (sealLate) throw sealLate;
      const before = sealedBefore.install!.files;
      if ("problem" in after) unsealed = after.problem;
      else if (JSON.stringify(after.files) !== JSON.stringify(before))
        unsealed = "the protected install changed while Orrery checked it";
      else if (before[spec.command] !== `${(file as ImageIdentity).dev}:${(file as ImageIdentity).ino}`)
        unsealed = "the Codex Orrery read for its digest is not the file its protected lookup reaches";
    }
    if (unsealed !== undefined) {
      if (opts.launchSeal === "require") throw sealRefusal(unsealed);
      logger.warn("Codex start is not sealed: it holds only while no process of the user's own changes the install", {
        reason: unsealed,
      });
    } else logger.info("Codex start is sealed: its install is root's alone", { command: spec.command });
    const checked = file as ImageIdentity;
    const proc = await opts.host.spawnAgent(spec, {
      cwd: opts.cwd,
      ...secretSpawn,
      ...spawnEnv,
    });
    values.push(...(proc.secretValues?.values() ?? []));
    const cleanup = processCleanup(proc, opts.exitGraceMs);
    const c = { proc, cleanup } as Connection;
    const mcpConfig = codexMcpServersConfig(
      agent.id,
      fillMcpSecrets(secretPlan, proc.secretValues ?? new Map<string, string>()),
    );
    if (mcpConfig) c.mcpServers = mcpConfig;
    owned.add(c);
    if (replacement) starting = c;
    const fail = failFor(c);
    // Before the handshake, and once the process is owned: nothing it says reaches the run
    // before its values do. A run that cannot take them cannot redact this process's output,
    // so the open, or the whole session on a restart, stops; the callback's own error is not
    // repeated.
    if (proc.secretValues?.size && opts.onSecretValues)
      try {
        opts.onSecretValues([...values]);
      } catch {
        const refusal = new OrreryError(
          "AGENT_TRANSPORT",
          `agent ${agent.id}: Orrery could not register the Codex app-server's secret values for redaction, so it stops the app-server`,
          { agentId: agent.id, reason: "codex-secret-redaction" },
        );
        if (replacement) breakSession(refusal);
        return fail(refusal);
      }
    // Corroboration, before Orrery sends it anything: the process Orrery just started runs the
    // very file checked above (same inode, same digest), read from the kernel's view of the
    // child, never from a path or a version the process reports. Otherwise it is stopped before
    // any thread starts, and a restart ends the session (#1162).
    const image = await (opts.imageDigest ?? ownChildImageDigest)(proc.pid);
    const bound =
      "sha256" in image && image.sha256 === checked.sha256 && image.dev === checked.dev && image.ino === checked.ino;
    if (!bound) {
      // A process that exited before its image could be read gets the startup diagnosis it
      // would have had at the handshake (a restart counts it as a crash, as before): Orrery never
      // talks to it either way.
      const exit = "error" in image ? await exitedWithin(proc.exited, STARTUP_EXIT_WAIT_MS) : undefined;
      if (exit !== undefined)
        return fail((stopped: boolean) => codexStartupFailure(agent.id, exit, stopped, proc.stderrTail()));
      const refusal = codexImageRefusal(
        agent.id,
        imageTarget,
        "sha256" in image
          ? "the process Orrery started does not run the Codex file Orrery checked before starting it"
          : `Orrery could not attest the Codex it started: ${image.error}`,
        "sha256" in image ? { sha256: image.sha256 } : {},
      );
      if (replacement) breakSession(refusal);
      return fail(refusal);
    }
    c.imageVersion = fileVersion;
    return handshake(c, replacement, stopped);
  };

  /** Stop `c`'s process and fail with `reason`, the process's exit attached. */
  const failFor =
    (c: Connection) =>
    async (reason: unknown): Promise<never> => {
      await c.cleanup().catch(() => undefined);
      // Built once the stop was attempted, from whether the process was then seen gone.
      const error =
        typeof reason === "function"
          ? (reason as (stopped: boolean) => unknown)((await exitedWithin(c.proc.exited, 0)) !== undefined)
          : reason;
      const failure = redactError(error instanceof Error ? error : new Error(String(error)), values);
      throw withStartupTermination(failure, c.proc.exited);
    };

  /**
   * The handshake on a started and attested app-server: its client, `initialize`, the version
   * check against the attested image, the login, and Orrery's hook when installed.
   */
  const handshake = async (
    c: Connection,
    replacement: boolean,
    stopped: () => Error | undefined,
  ): Promise<Connection> => {
    const proc = c.proc;
    const imageVersion = c.imageVersion;
    const fail = failFor(c);
    const why = stopped();
    if (why) return fail(why);
    if (!proc.stdio)
      return fail(new OrreryError("NOT_SUPPORTED", `host ${opts.host.id} cannot give an agent's raw stdio`));
    /** This connection's life: aborted when its client closes (a close, a cancel, an exit). */
    const lifetime = new AbortController();
    const client: CodexAppServerClient = new CodexAppServerClient(stdioLineTransport(proc.stdio()), {
      requestTimeoutMs: opts.requestTimeoutMs ?? 30_000,
      ...(opts.beforeAnswerWrite ? { beforeAnswerWrite: opts.beforeAnswerWrite } : {}),
      onNotification: (method, params) => {
        // Noted for a connection not yet live too: it is not published until it is re-read.
        if (method === "account/updated") c.accountUpdated = true;
        // Orrery's checks read this machine's filesystem: a thread Codex connects anywhere else
        // (or a connection report Orrery cannot read) fences this connection, whether it is live,
        // opening or a replacement being resumed (#1154).
        if (
          method === "thread/environment/connected" &&
          (opts.executor
            ? codexEnvironmentProblem(params) !== undefined || !isCodexGateEnvironment(params)
            : codexEnvironmentForeign(params))
        ) {
          c.foreignEnvironment = true;
          if (conn === c && open) {
            const error = foreignEnvironmentRefusal();
            active?.fail(error);
            breakSession(error);
          }
        }
        // The gate's environment disconnecting leaves the thread with no executor (#1171): the
        // turn in progress fails and the session ends, and nothing is tried elsewhere. Any
        // other disconnect report is about an environment no thread of Orrery's runs on.
        if (opts.executor && method === "thread/environment/disconnected" && isCodexGateEnvironment(params)) {
          c.executorLost = true;
          if (conn === c && open) {
            const error = executorLostRefusal();
            active?.fail(error);
            breakSession(error);
          }
        }
        // An MCP server Orrery did not configure fences the connection the same way (#1163); a
        // report for one of Orrery's is the session's diagnostics.
        if (method === "mcpServer/startupStatus/updated" && isObject(params) && !codexMcpStartupProblem(params)) {
          const name = params.name as string;
          if (!mcpNames.has(name)) {
            c.foreignMcp = [...new Set([...(c.foreignMcp ?? []), name])];
            if (conn === c && open) {
              const error = codexForeignMcpServer(agent.id, c.foreignMcp);
              active?.fail(error);
              breakSession(error);
            }
            return;
          }
          const status: CodexMcpServerStatus = {
            server: name,
            status: params.status as CodexMcpServerStatus["status"],
            ...(typeof params.error === "string" ? { error: redactSecretValues(params.error, values) } : {}),
          };
          if (status.status === "failed") logger.warn("an MCP server failed to start", { ...status });
          else logger.debug("MCP server status", { ...status });
          opts.onMcpServerStatus?.(status);
        }
        // Codex retired one of its requests itself: a person's answer to it is not sent (#1170).
        if (method === "serverRequest/resolved")
          try {
            formWithdrawn(c, params);
          } catch (error) {
            if (!(error instanceof PayloadProblem)) throw error;
            client.closeOnProtocolError(`a ${method} notification with ${error.message}`);
            return;
          }
        if (conn !== c) return;
        try {
          onNotification(method, params);
        } catch (error) {
          if (!(error instanceof PayloadProblem)) throw error;
          client.closeOnProtocolError(`a ${method} notification with ${error.message}`);
        }
      },
      // Command, file change and permission asks go through Orrery's policy (#1159). The legacy
      // v1 approvals are declined; anything else is refused.
      onServerRequest: async (method, params, request) => {
        // Codex's questions and an MCP server's own form go to a person, never the policy (#1170).
        if (method === CODEX_QUESTION_METHOD)
          return formRequest(c, request.id, (withdrawn) => answerQuestion(c, params, withdrawn));
        if (method === "mcpServer/elicitation/request" && !isCodexMcpToolCallAsk(params))
          return formRequest(c, request.id, (withdrawn) => answerMcpForm(c, params, withdrawn));
        if (isCodexPolicyAsk(method)) return answerAsk(c, method, params);
        // Orrery's own tools (#1173): run by Orrery, each call decided as its tool says.
        if (method === "item/tool/call") return answerCodexOrreryTool(orreryTools?.(c), params);
        const answer = APPROVAL_ASKS[method];
        if (answer !== undefined) {
          logger.warn("Codex sent a legacy approval ask; Orrery declines it", { method });
          return answer;
        }
        throw new CodexRpcError(-32601, `Orrery does not answer ${method} yet`);
      },
      onClose: (error) => {
        // Whatever still runs for this connection (the hook's admission, #1161) stops with it.
        lifetime.abort(error);
        connectionClosed(c, error);
      },
    });
    c.client = client;
    try {
      const { version } = await initializeCodexAppServer(client, {
        agentId: agent.id,
        orreryVersion: opts.orreryVersion ?? "0.0.0",
        requiredMethods: opts.executor ? [...CODEX_SESSION_METHODS, ...CODEX_GATE_METHODS] : CODEX_SESSION_METHODS,
        ...(experimentalApi ? { experimentalApi: true } : {}),
      });
      if (version !== imageVersion)
        throw codexImageRefusal(
          agent.id,
          imageTarget,
          `the Codex it started reports version ${version}, but its image is the verified Codex ${imageVersion} build`,
          { version },
        );
      opts.onCodexVersion?.(version);
      const answer = await client.request("account/read", CODEX_ACCOUNT_READ_PARAMS);
      const login = codexLoginRefused(agent.id, answer);
      if (login) throw login;
      const account = codexAccountIdentity(answer);
      if (!account)
        throw new OrreryError(
          "AGENT_PROTOCOL",
          `agent ${agent.id}: Codex answered account/read with a shape Orrery does not know`,
          {
            agentId: agent.id,
          },
        );
      c.account = account;
      // Orrery's hook, when installed, is admitted against this very process before any thread
      // starts or resumes on it; a restart that cannot be admitted ends the session (#1161).
      // The admission is bound to this connection: a close, a cancel or the process ending
      // stops the probe, and the caller's own outcome (closed, cancelled) is reported as such,
      // not as a refusal of the hook.
      if (opts.nativeToolHook) {
        const before = stopped();
        if (before) throw before;
        if (lifetime.signal.aborted) throw client.closed ?? new OrreryError("AGENT_TRANSPORT", "the app-server closed");
        try {
          await opts.nativeToolHook.admit(proc.pid, lifetime.signal);
        } catch (error) {
          const why = stopped();
          if (why) throw why;
          if (lifetime.signal.aborted) throw client.closed ?? error;
          if (replacement && error instanceof OrreryError && error.code === "NOT_SUPPORTED") breakSession(error);
          throw error;
        }
        const late = stopped();
        if (late) throw late;
      }
      // Orrery's gate, the only executor the thread will have (#1171), is attached to this very
      // process and reported ready before any thread starts or resumes on it. A restart whose
      // gate cannot be attached ends the session: nothing falls back to Codex's own.
      if (opts.executor) {
        const before = stopped();
        if (before) throw before;
        try {
          await attachCodexGateEnvironment(client, opts.executor, {
            agentId: agent.id,
            signal: lifetime.signal,
            readyMs: opts.executorReadyMs,
          });
        } catch (error) {
          const why = stopped();
          if (why) throw why;
          if (lifetime.signal.aborted) throw client.closed ?? error;
          if (replacement && error instanceof OrreryError && error.code === "NOT_SUPPORTED") breakSession(error);
          throw error;
        }
        const late = stopped();
        if (late) throw late;
      }
      return c;
    } catch (error) {
      // Codex stopped answering before the handshake finished. Its stderr may hold the user's
      // own profile, paths or provider diagnostics, which Orrery does not know to redact, so the
      // failure names only a fixed diagnosis for output Orrery recognizes, and says whether the
      // process was seen to exit on its own before Orrery stopped it.
      if (client.closed !== undefined && error instanceof OrreryError && error.code === "AGENT_TRANSPORT") {
        const exit = await exitedWithin(proc.exited, STARTUP_EXIT_WAIT_MS);
        client.close("closed after a refused open");
        return fail((stopped: boolean) => codexStartupFailure(agent.id, exit, stopped, proc.stderrTail()));
      }
      client.close("closed after a refused open");
      return fail(error);
    }
  };

  const policyParams = () => ({
    cwd: opts.cwd,
    approvalPolicy: opts.thread.approvalPolicy,
    approvalsReviewer: "user" as const,
    sandbox: opts.thread.sandbox,
  });
  /** The thread Codex answered with, refused unless it is what Orrery asked for. */
  const acceptThread = (method: string, answer: unknown, want?: string) => {
    const t = isObject(answer) ? answer : {};
    const thread = isObject(t.thread) ? t.thread : {};
    if (typeof thread.id !== "string" || !thread.id)
      throw new OrreryError("AGENT_PROTOCOL", `agent ${agent.id}: ${method} answered without a thread id`);
    const refuse = (what: string, got: unknown) =>
      new OrreryError(
        "NOT_SUPPORTED",
        `agent ${agent.id}: Codex ${method === "thread/start" ? "started" : method === "thread/fork" ? "forked" : "resumed"} the thread with ${what} ${JSON.stringify(got)}, not what Orrery asked for. Orrery refuses the session.`,
        { agentId: agent.id, [what.replace(/ /g, "_")]: got ?? null },
      );
    if (want !== undefined && thread.id !== want) throw refuse("thread id", thread.id);
    if (t.approvalsReviewer !== "user") throw refuse("approvals reviewer", t.approvalsReviewer);
    if (t.approvalPolicy !== opts.thread.approvalPolicy) throw refuse("approval policy", t.approvalPolicy);
    // On an SSH host the directory is that machine's: as given, or as the host resolved it.
    const sameCwd = remote
      ? t.cwd === opts.cwd || (remoteStart !== undefined && t.cwd === remoteStart.cwd)
      : typeof t.cwd === "string" && samePath(t.cwd, opts.cwd);
    if (typeof t.cwd !== "string" || !sameCwd) throw refuse("working directory", t.cwd);
    const sandbox = isObject(t.sandbox) ? t.sandbox.type : undefined;
    const roots = codexWritableRoots(t.sandbox, opts.cwd, remote ? remoteStart?.tmpdir : tmpdir);
    if (roots === undefined || sandbox !== SANDBOX_TYPES[opts.thread.sandbox])
      throw configRefusal(refuse("sandbox", sandbox));
    if (opts.executor) {
      const problem = codexGateThreadProblem(thread, opts.cwd, roots);
      if (problem)
        throw configRefusal(
          new OrreryError(
            "NOT_SUPPORTED",
            `agent ${agent.id}: ${problem}. On the exec gate route Orrery's gate is the thread's only executor; Orrery refuses the session.`,
            { agentId: agent.id, reason: "codex-gate-environment" },
          ),
        );
    }
    // On an SSH host Orrery's protected files are this machine's: the roots there are checked
    // against them as here when the host shares this machine's view of its files; anything else
    // that can write is refused (`codexSshSeparation`).
    const overlap = remote ? remoteOverlap(roots) : codexWritableRootsProblem(roots, opts.protectedPaths ?? []);
    if (overlap)
      throw configRefusal(
        new OrreryError("NOT_SUPPORTED", `agent ${agent.id}: ${overlap}. Orrery refuses the session.`, {
          agentId: agent.id,
        }),
      );
    // The sandbox Orrery just checked is the one a command step runs in (#1180).
    checkedSandbox = structuredClone(t.sandbox) as SandboxPolicy;
    return {
      id: thread.id,
      workspace: codexWorkspaceRoots(t.sandbox, opts.cwd) ?? [opts.cwd],
      model: typeof t.model === "string" ? t.model : undefined,
      effort: typeof t.reasoningEffort === "string" ? t.reasoningEffort : null,
    };
  };
  /**
   * On an SSH host: why the thread's writable roots may reach Orrery's protected files, or
   * undefined. A read-only thread has none. Otherwise the host must share this machine's kernel
   * and mount namespace, so the roots are checked as here; on another kernel Orrery has no trusted
   * evidence of where the host's storage lives, so a session there that can write is refused.
   */
  const remoteOverlap = (roots: readonly string[]): string | undefined => {
    const guarded = opts.protectedPaths ?? [];
    if (guarded.length === 0 || roots.length === 0) return undefined;
    const start = remoteStart;
    if (!start) return `Orrery has no report from host ${opts.host.id} to check the thread's writable roots against`;
    const separation = codexSshSeparation(opts.host.id, start.view, (opts.remoteLocalView ?? codexLocalView)());
    if (separation === "same-view") return codexWritableRootsProblem(roots, guarded);
    return `Orrery cannot establish that the thread's writable roots on host ${opts.host.id} are apart from its protected files (${separation.problem})`;
  };
  /**
   * Refusals of what Codex would run with: its config, or the sandbox a thread came back with.
   * On a restart these stop the session; a request that failed or was cut short is not one.
   */
  function foreignEnvironmentRefusal() {
    return new OrreryError(
      "NOT_SUPPORTED",
      opts.executor
        ? `agent ${agent.id}: Codex connected a thread to an environment other than Orrery's gate, the only executor on this route; Orrery stops the session`
        : `agent ${agent.id}: Codex connected a thread to an environment other than this machine, whose filesystem Orrery's checks do not read; Orrery stops the session`,
      { agentId: agent.id, reason: "codex-foreign-environment" },
    );
  }
  function executorLostRefusal() {
    return new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agent.id}: Codex lost its connection to Orrery's gate, the thread's only executor; Orrery stops the session rather than run anything elsewhere`,
      { agentId: agent.id, reason: "codex-executor-lost" },
    );
  }
  const configRefusals = new WeakSet<object>();
  const configRefusal = (error: OrreryError) => {
    configRefusals.add(error);
    return error;
  };
  /**
   * What Codex will run with on `c`, read back and checked (`codexConfigCheck`): before a thread
   * is started or resumed, and again on the thread, since starting a workspace-write thread has
   * Codex trust the project and load its config.
   */
  const verifyConfig = async (c: Connection, thread?: string) => {
    const config = await c.client.request("config/read", { includeLayers: true, cwd: opts.cwd });
    const requirements = await c.client.request("configRequirements/read", undefined);
    const hooks = await c.client.request("hooks/list", thread ? { threadId: thread } : { cwds: [opts.cwd] });
    let verified: CodexVerifiedConfig;
    try {
      verified = codexConfigCheck(
        agent.id,
        opts.thread,
        { config, requirements, hooks },
        opts.nativeToolHook?.command,
        [...mcpNames],
      );
    } catch (error) {
      throw configRefusal(error as OrreryError);
    }
    // On the thread: the MCP servers Codex runs for it are Orrery's only (#1163). One still
    // starting is not listed yet; its startup report is checked as it comes.
    if (thread) {
      const foreign: string[] = [];
      let cursor: string | null = null;
      for (let page = 0; ; page++) {
        const answer: unknown = await c.client.request("mcpServerStatus/list", {
          threadId: thread,
          ...(cursor ? { cursor } : {}),
        });
        foreign.push(...codexForeignMcpServers(agent.id, answer, mcpNames));
        const next = (answer as { nextCursor?: unknown }).nextCursor;
        if (next === null || next === undefined) break;
        if (typeof next !== "string" || page >= 20)
          throw new OrreryError("AGENT_PROTOCOL", `agent ${agent.id}: mcpServerStatus/list did not end`, {
            agentId: agent.id,
          });
        cursor = next;
      }
      if (foreign.length) throw codexForeignMcpServer(agent.id, [...new Set(foreign)]);
    }
    if (c.foreignMcp) throw codexForeignMcpServer(agent.id, c.foreignMcp);
    return verified;
  };
  const recordConfig = (verified: CodexVerifiedConfig) => {
    logger.info("Codex's effective config verified", { ...verified });
    opts.onVerifiedConfig?.(verified);
  };
  /** `thread/resume` of `want` on `c`, with Orrery's policy, history left to `thread/turns/list`. */
  const resumeOn = async (c: Connection, want: string) =>
    acceptThread(
      "thread/resume",
      await c.client.request("thread/resume", {
        threadId: want,
        ...policyParams(),
        // The gate alone, again: a resumed thread is not trusted to keep what it had (#1171).
        ...(opts.executor ? { environments: codexGateEnvironments(opts.cwd) } : {}),
        // Servers run per thread: a resumed thread is given Orrery's again (#1163).
        ...(c.mcpServers ? { config: { mcp_servers: c.mcpServers } } : {}),
        ...(model ? { model } : {}),
        excludeTurns: true,
      }),
      want,
    );

  let configOptions: SessionConfigOption[] = [];
  /** The workspace roots Codex reported for the thread at the open, checked (#1175). */
  let workspaceRoots: readonly string[] = [opts.cwd];
  let model: string | undefined;
  let effort: string | null = null;
  let continuity: CodexSessionContinuity = { mode: "fresh", reason: "new" };
  conn = await connect(false, () => undefined);
  /**
   * Stop the opening app-server and fail the open: the failure carries the process's exit, so a
   * caller can wait for it when the stop could not be confirmed.
   */
  const refuseOpen = async (error: unknown): Promise<never> => {
    const c = conn!;
    closing = true;
    c.client.close("closed after a refused open");
    await c.cleanup().catch(() => undefined);
    throw withStartupTermination(
      redactError(error instanceof Error ? error : new Error(String(error)), values),
      c.proc.exited,
    );
  };
  let verified: CodexVerifiedConfig;
  try {
    await verifyConfig(conn);
    let opened: ReturnType<typeof acceptThread> | undefined;
    if (opts.resumeThreadId) {
      // The environment fence, synchronously before the thread is resumed (and below, before
      // it is started, and before the session is published).
      if (conn.foreignEnvironment) throw foreignEnvironmentRefusal();
      if (conn.executorLost) throw executorLostRefusal();
      try {
        opened = await resumeOn(conn, opts.resumeThreadId);
        threadId = opened.id;
        // History is part of the resume: a thread whose history cannot be read is not resumed.
        const ids: string[] = [];
        for (const update of await codexThreadHistory(conn.client, threadId, agent.id, ids)) emit(update);
        turnIds = ids;
        continuity = { mode: "loaded", reason: "load-supported" };
      } catch (error) {
        // A closed connection is the open's own failure, never a failed resume to fall back from.
        if (conn.client.closed) throw conn.client.closed;
        if (opts.requireContextRecovery) throw codexRecoveryFailure("load-failed");
        // The provider's own words stay out of the log, as out of the recovery failure.
        logger.warn("Codex could not resume the thread; Orrery starts a new one", {
          code: error instanceof OrreryError ? error.code : error instanceof CodexRpcError ? error.code : "unknown",
        });
        opened = undefined;
        threadId = "";
        continuity = { mode: "fresh", reason: "load-failed" };
      }
    }
    if (opts.fork) {
      const fork = opts.fork;
      // Authority again, as it is now, right before Codex copies the history up to the boundary.
      await authorizeFork(agent.id, fork);
      if (conn.foreignEnvironment) throw foreignEnvironmentRefusal();
      try {
        // The fork's own cwd is named: without it the new thread would work in the source's.
        opened = acceptThread(
          "thread/fork",
          await conn.client.request("thread/fork", {
            threadId: fork.sessionId,
            lastTurnId: fork.at,
            ...policyParams(),
            ...(conn.mcpServers
              ? { config: { mcp_servers: conn.mcpServers } as NonNullable<ThreadStartParams["config"]> }
              : {}),
            ...(agent.defaultModel ? { model: agent.defaultModel } : {}),
            excludeTurns: true,
          }),
        );
        threadId = opened.id;
        // The roots Codex reports the fork can write stay out of the source's, too.
        const shared = codexForkWorkspaceRefusal(agent.id, opened.workspace, fork);
        if (shared) throw shared;
        // The shared history is the fork: one whose history cannot be read, or that does not end
        // at the turn asked for, is not opened. Nothing of it is published until it is checked.
        const ids: string[] = [];
        const history = await codexThreadHistory(conn.client, threadId, agent.id, ids);
        if (ids.at(-1) !== fork.at)
          throw new OrreryError(
            "AGENT_PROTOCOL",
            `agent ${agent.id}: the fork does not end at the turn it was asked for`,
          );
        // And once more, as it is now, before anything of it is published.
        await authorizeFork(agent.id, fork);
        for (const update of history) emit(update);
        turnIds = ids;
        continuity = { mode: "loaded", reason: "load-supported" };
      } catch (error) {
        if (conn.client.closed) throw conn.client.closed;
        // A thread that is not what Orrery asked for, or that meets the source's workspace, is refused as such.
        if (error instanceof OrreryError && (error.code === "NOT_SUPPORTED" || error.code === "CONFIG_INVALID"))
          throw error;
        // Never a fresh thread instead: without the shared history it is not a fork.
        logger.warn("Codex could not fork the thread", {
          code: error instanceof OrreryError ? error.code : error instanceof CodexRpcError ? error.code : "unknown",
        });
        throw codexRecoveryFailure("load-failed");
      }
    }
    if (!opened) {
      // No `cwd`: the app-server already runs in it. A `thread/start` that names a cwd Codex
      // has no trust recorded for, with a sandbox that can write it, has Codex write that
      // project as trusted into the user's own config.toml (0.180.0
      // `thread_processor.rs`, `requested_cwd.is_some() && …`), a lasting change to their
      // profile that also puts the project's config, hooks and exec policies in force. The
      // thread's cwd is still checked against Orrery's in the answer.
      const { cwd: _cwd, ...startPolicy } = policyParams();
      const params: ThreadStartParams & { environments?: { environmentId: string; cwd: string }[] } = {
        ...startPolicy,
        // Orrery's gate as the only executor (#1171), an experimental parameter.
        ...(opts.executor ? { environments: codexGateEnvironments(opts.cwd) } : {}),
        ...(agent.defaultModel ? { model: agent.defaultModel } : {}),
        // Orrery's MCP servers, in the request and never on the command line: their environment
        // can carry secrets (#1163).
        ...(conn.mcpServers || opts.oneQuestion
          ? {
              config: {
                ...(conn.mcpServers ? { mcp_servers: conn.mcpServers } : {}),
                ...(opts.oneQuestion ? { web_search: "disabled" } : {}),
              } as NonNullable<ThreadStartParams["config"]>,
            }
          : {}),
        ...(opts.oneQuestion ? { ephemeral: true, baseInstructions: opts.oneQuestion.instructions } : {}),
        // Experimental, so not in the stable types Orrery pins (#1173).
        ...(opts.orreryTools
          ? ({
              dynamicTools: codexOrreryToolSpecs({
                read: opts.orreryTools.read === true,
                peers: opts.orreryTools.peers,
                memory: opts.orreryTools.memory,
              }),
            } as Partial<ThreadStartParams>)
          : {}),
      };
      if (conn.foreignEnvironment) throw foreignEnvironmentRefusal();
      if (conn.executorLost) throw executorLostRefusal();
      opened = acceptThread("thread/start", await conn.client.request("thread/start", params));
      peerToolsDeclared = opts.orreryTools?.peers !== undefined;
      memoryToolsDeclared = opts.orreryTools?.memory !== undefined;
      threadId = opened.id;
    }
    verified = await verifyConfig(conn, threadId);
    model = opened.model;
    effort = opened.effort;
    workspaceRoots = opened.workspace;
    configOptions = await readConfigOptions(conn.client, model, effort, logger);
  } catch (error) {
    return refuseOpen(error);
  }
  // An account update during the open: the session starts on the account Codex reports now.
  while (conn.accountUpdated) {
    const now = await rereadAccount(conn);
    const refusal = !now
      ? new OrreryError(
          "AGENT_TRANSPORT",
          `agent ${agent.id}: Codex reported its account changed during the open, and Orrery could not read it again`,
          { agentId: agent.id },
        )
      : now.signedOut
        ? codexSignedOut(agent.id)
        : undefined;
    if (refusal) return refuseOpen(refusal);
  }
  // From here to the session's publication nothing is awaited: this is the last fence for an
  // environment connection Codex reported during the open, the account re-reads included.
  if (conn.foreignEnvironment) return refuseOpen(foreignEnvironmentRefusal());
  if (conn.executorLost) return refuseOpen(executorLostRefusal());
  if (conn.foreignMcp) return refuseOpen(codexForeignMcpServer(agent.id, conn.foreignMcp));
  opts.onSessionContinuity?.(continuity);
  recordConfig(verified);
  sessionAccount.identity = conn.account;
  logger.info("Codex account", { kind: conn.account.status.kind, planType: conn.account.status.planType });
  opts.onAccount?.(conn.account.status);
  void readRateLimits(conn);

  const cancelGraceMs = opts.cancelGraceMs ?? agent.cancelGraceMs;
  let terminating: Promise<void> | undefined;
  /**
   * Close: unsubscribe from the thread while the live connection is up, stop a replacement
   * still starting, wait out the restart, then stop every process the session started.
   * `terminated` resolves once each of them has exited.
   */
  const terminate = () =>
    (terminating ??= (async () => {
      closing = true;
      stopWatchingExecutor();
      // Stopping the app-server is no evidence that a command it started has ended (#1299).
      if (unsettled.size)
        logger.warn("the session closes with commands from a cancelled turn that Codex never reported ended", {
          agentId: agent.id,
          commands: [...unsettled].map((k) => k.split("\0")[1]),
        });
      wakeRestart?.();
      starting?.client?.close("closed by Orrery: the session closed during a restart");
      const c = conn;
      if (c && !c.client.closed) {
        await c.client.request("thread/unsubscribe", { threadId }, { timeoutMs: 5_000 }).catch(() => undefined);
        c.client.close();
      }
      for (const o of owned) if (o.client && !o.client.closed) o.client.close();
      closedResolve();
      await restarting?.catch(() => undefined);
      const results = await Promise.allSettled([...owned].map((o) => o.cleanup()));
      void Promise.all([...owned].map((o) => o.proc.exited)).then(
        () => terminatedResolve(),
        (error: unknown) => terminatedReject(error),
      );
      const failed = results.find((r): r is PromiseRejectedResult => r.status === "rejected");
      if (failed) throw failed.reason;
      // With every app-server gone: what a killed command's sandbox left in the workspace (#1068).
      if (mayHaveRun) await clearCodexSandboxLeftovers(opts.host, opts.cwd, logger);
    })());
  /**
   * Stop now, waiting on no reply: every connection is closed first, so a pending unsubscribe
   * or handshake fails at once, and the processes are stopped.
   */
  const stopNow = () => {
    closing = true;
    for (const o of owned) if (o.client && !o.client.closed) o.client.close("closed by Orrery: the session stopped");
    return terminate();
  };
  /** The session takes no further prompt, and stops. */
  function breakSession(error: OrreryError) {
    broken ??= error;
    void stopNow().catch(() => undefined);
  }
  open = true;
  // Codex may have exited between its last answer and here.
  if (conn.client.closed) connectionClosed(conn, conn.client.closed);
  // The caller's word that its gate or the gate's executor is gone (#1171). Codex learns it only
  // when it next connects, and then waits on its own retries with the turn unanswered; Orrery ends
  // the session at once instead, and takes no further prompt.
  // (Function declarations: `terminate` may stop watching before the open got this far.)
  function onExecutorLost() {
    const error = executorLostRefusal();
    active?.fail(error);
    breakSession(error);
  }
  function stopWatchingExecutor() {
    opts.executor?.lost?.removeEventListener("abort", onExecutorLost);
  }
  if (opts.executor?.lost?.aborted) onExecutorLost();
  else opts.executor?.lost?.addEventListener("abort", onExecutorLost, { once: true });

  /**
   * A new app-server for the same thread after the last one exited: after the backoff its crash
   * count calls for, once the old process is gone, with the same policy checks as the open.
   * A failed restart counts against the budget like an exit.
   */
  /** The session's failure, read fresh (TypeScript narrows `broken` across awaits). */
  const isBroken = (): OrreryError | undefined => broken;
  /** A restart given up because its prompt was cancelled: not a crash, and the prompt ends cancelled. */
  class RestartCancelled extends Error {}
  /**
   * Wait for `c`'s process to be gone. When its exit cannot be confirmed, Codex may still be
   * running on the thread, so the session stops and takes no further prompt.
   */
  const confirmGone = async (c: Connection, which: string) => {
    try {
      await c.cleanup();
    } catch {
      breakSession(
        new OrreryError(
          "AGENT_TRANSPORT",
          `agent ${agent.id}: the Codex app-server ${which} could not be confirmed gone, so Orrery does not ` +
            `start another on its thread and stops the session`,
          { agentId: agent.id, stderr: c.proc.stderrTail() },
        ),
      );
      throw isBroken()!;
    }
  };
  const restart = async (turn: ActiveTurn): Promise<Connection> => {
    const stopped = () =>
      isBroken() ??
      (closing ? new OrreryError("RUN_STATE", "the session closed during the restart") : undefined) ??
      (turn.cancelReason ? new RestartCancelled(turn.cancelReason) : undefined);
    const n = recentCrashes();
    const wait = n === 0 ? 0 : limits.backoffMs[Math.min(n, limits.backoffMs.length) - 1]!;
    if (wait > 0) await Promise.race([sleep(wait), new Promise<void>((r) => (wakeRestart = r))]);
    wakeRestart = undefined;
    const early = stopped();
    if (early) throw early;
    // Two app-servers never own the thread: the last one has to be seen gone first.
    if (lost) await confirmGone(lost, "that exited");
    let c: Connection | undefined;
    try {
      c = await connect(true, stopped);
      // A config or sandbox that no longer holds is not a crash to retry: the session stops.
      // A cancel or close first keeps its own outcome, since it closes the replacement under
      // whatever request is in flight; any other failure is a failed restart, as before.
      const refused = (error: unknown): never => {
        const why = stopped();
        if (why) throw why;
        if (error instanceof OrreryError && configRefusals.has(error)) breakSession(error);
        throw error;
      };
      // The account the replacement runs on, re-read if Codex reported a change since: another
      // account than the session started on stops the session, before the thread is resumed on it
      // and again before the replacement is published.
      const checkAccount = async (live: Connection) => {
        while (live.accountUpdated)
          if (!(await rereadAccount(live)))
            refused(
              new OrreryError(
                "AGENT_TRANSPORT",
                `agent ${agent.id}: Orrery could not read the restarted Codex's account`,
              ),
            );
        const switched = sessionAccount.identity ? accountRefusal(live.account, sessionAccount.identity) : undefined;
        if (switched) refused(configRefusal(switched));
      };
      await verifyConfig(c).catch(refused);
      // The synchronous `accountUpdated` test right before thread/resume is sent (and below, right
      // before the replacement is published) fences any update Codex sent during the awaits.
      await checkAccount(c);
      while (c.accountUpdated) await checkAccount(c);
      // And the same synchronous fence for an environment connection, before the resume and
      // right before the replacement is published.
      if (c.foreignEnvironment) refused(configRefusal(foreignEnvironmentRefusal()));
      if (c.executorLost) refused(configRefusal(executorLostRefusal()));
      const resumed = await resumeOn(c, threadId).catch(refused);
      const reverified = await verifyConfig(c, threadId).catch(refused);
      await checkAccount(c);
      while (c.accountUpdated) await checkAccount(c);
      if (c.foreignEnvironment) refused(configRefusal(foreignEnvironmentRefusal()));
      if (c.executorLost) refused(configRefusal(executorLostRefusal()));
      if (c.foreignMcp) refused(codexForeignMcpServer(agent.id, c.foreignMcp));
      const late = stopped();
      if (late) throw late;
      conn = c;
      lost = undefined;
      // A new process: usage limits start over, and the account is the one just confirmed.
      forgetLimits();
      accountProblem = undefined;
      model = resumed.model ?? model;
      logger.info("Codex app-server restarted on the same thread", { threadId, crashes: crashes.length });
      recordConfig(reverified);
      void readRateLimits(c);
      return c;
    } catch (error) {
      // A replacement that failed or was cancelled is stopped, and has to be seen gone like an
      // exited one: otherwise the next prompt could start a third app-server beside it.
      const replacement = c ?? starting;
      if (replacement) {
        replacement.client?.close("closed after a failed restart");
        await confirmGone(replacement, "Orrery was starting");
      }
      const why = stopped();
      if (why) throw why;
      crashes.push(clock.now());
      const failure = new OrreryError(
        "AGENT_TRANSPORT",
        `agent ${agent.id}: Orrery could not restart the Codex app-server: ${(error as Error).message}`,
        { agentId: agent.id },
      );
      if (recentCrashes() >= limits.crashLimit) {
        breakSession(crashLoop(failure));
        throw isBroken() ?? failure;
      }
      throw failure;
    } finally {
      starting = undefined;
    }
  };

  /**
   * Whether a cancelled turn's commands are known to have ended (#1299). Codex's `interrupted`
   * says the turn stopped, not that a command it started did: Orrery waits up to the cancel grace
   * for Codex to report each command in flight at the cancel ended. One still open then may run
   * on, so the session takes no further prompt until Codex reports it ended.
   */
  /**
   * Once a turn of the session's thread ended, however it ended, the subagents still working for
   * it are stopped (#1183): Orrery waits up to the cancel grace for Codex to report their turns and
   * commands ended. A command still open then may run on, so, as for a cancelled turn's (#1299),
   * the session takes no further prompt until Codex reports it ended.
   */
  const settleSubagents = async (root: string) => {
    const turns = () => new Set([...subagentTurns].filter(([, r]) => r === root).map(([t]) => t));
    const open = () => {
      const mine = turns();
      return [...openCommands].filter((k) => mine.has(k.slice(0, k.indexOf("\0"))));
    };
    const running = subagentsOf(root);
    if (!running.length && !open().length) return;
    if (running.length)
      logger.warn("Codex subagents were still working when the step's turn ended; Orrery stops them", {
        agentId: agent.id,
        subagents: running.map((s) => s.path),
      });
    for (const sub of running) stopSubagentTurn(conn, sub);
    let wake!: () => void;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timedOut = new Promise<void>((r) => (timer = setTimeout(r, cancelGraceMs)));
    try {
      while (subagentsOf(root).length || open().length) {
        const woken = new Promise<void>((r) => (wake = r));
        commandWaiters.add(wake);
        const out = await Promise.race([woken.then(() => false), timedOut.then(() => true)]);
        commandWaiters.delete(wake);
        if (out) break;
      }
    } finally {
      commandWaiters.delete(wake);
      clearTimeout(timer);
    }
    const stillOpen = open();
    for (const key of stillOpen) unsettled.add(key);
    const stillRunning = subagentsOf(root);
    if (stillOpen.length || stillRunning.length)
      logger.warn("Codex did not report that the stopped subagents ended; their commands may still run", {
        agentId: agent.id,
        subagents: stillRunning.map((s) => s.path),
        commands: stillOpen.map((k) => k.split("\0")[1]),
      });
  };

  const cancelOutcome = async (turn: ActiveTurn): Promise<NonNullable<TurnResult["cancel"]>> => {
    if (turn.turnId !== undefined) cancelledTurns.add(turn.turnId);
    // Only this turn's: a command from an app-server that since exited is never reported ended.
    // Read live: a command Codex reports starting during the wait is the cancel's as well.
    const owned = () => [...turn.cancelOwned].filter((k) => k.startsWith(`${turn.turnId ?? ""}\0`));
    const open = () => owned().filter((k) => openCommands.has(k));
    if (open().length) {
      let wake!: () => void;
      let timer: ReturnType<typeof setTimeout> | undefined;
      const timedOut = new Promise<void>((r) => (timer = setTimeout(r, cancelGraceMs)));
      try {
        while (open().length) {
          const woken = new Promise<void>((r) => (wake = r));
          commandWaiters.add(wake);
          const out = await Promise.race([woken.then(() => false), timedOut.then(() => true)]);
          commandWaiters.delete(wake);
          if (out) break;
        }
      } finally {
        commandWaiters.delete(wake);
        clearTimeout(timer);
      }
    }
    // Read with no await before the prompt settles, so no report falls between this and the fence.
    const stillOpen = open();
    const completed = owned().filter((k) => turn.cancelEnded.get(k) === "completed");
    for (const key of stillOpen) unsettled.add(key);
    const outcome = completed.length ? "not-carried-out" : stillOpen.length ? "unconfirmed" : "confirmed";
    if (completed.length) cancelNotCarriedOut = true;
    if (outcome !== "confirmed")
      logger.warn(
        outcome === "not-carried-out"
          ? "Codex ended the turn as interrupted, but reported a command in flight at the cancel as completed"
          : "Codex ended the turn as interrupted without reporting that its commands ended; they may still run",
        {
          agentId: agent.id,
          completed: completed.map((k) => k.split("\0")[1]),
          stillOpen: stillOpen.map((k) => k.split("\0")[1]),
        },
      );
    return outcome;
  };

  const requestCancel = (reason: string, timedOut = false) => {
    const turn = active;
    if (!turn || turn.cancelReason) return;
    turn.cancelReason = reason;
    if (timedOut) turn.timedOut = true;
    // The commands this cancel has to be shown to have ended (#1299).
    for (const key of openCommands) turn.cancelOwned.add(key);
    // An ask a person is answering is answered `cancel` now (#1159).
    turn.asks.abort();
    // Still waiting on an account re-read: no turn was started, and none will be.
    if (turn.waking) {
      turn.waking();
      return;
    }
    // While the app-server restarts there is no turn yet: the replacement is stopped where it
    // is, and the prompt ends cancelled.
    const c = conn;
    if (!c) {
      wakeRestart?.();
      starting?.client?.close("closed by Orrery: the prompt was cancelled during a restart");
      return;
    }
    const interrupt = () => {
      if (!turn.turnId) return;
      void c.client.request("turn/interrupt", { threadId, turnId: turn.turnId }).catch(() => undefined);
      // Its subagents' turns end with it (#1183).
      for (const sub of subagentsOf(turn.turnId)) stopSubagentTurn(c, sub);
    };
    // Before turn/start answers there is no turn id yet; the prompt sends the interrupt then.
    interrupt();
    turn.grace = setTimeout(() => {
      const err = new OrreryError(
        "AGENT_TRANSPORT",
        `agent '${agent.id}' did not end its turn within ${cancelGraceMs}ms of turn/interrupt (${reason}); killing it`,
        { reason, stderr: c.proc.stderrTail() },
      );
      // The caller settles now, whether turn/start has answered or not, and the process stops
      // without waiting on any reply from it.
      turn.fail(err);
      breakSession(err);
    }, cancelGraceMs);
  };

  /** Takes the session thread back to `at` with `thread/revert` (#1175); see `rewindConversation`. */
  const rewindThread = async (at: string | undefined): Promise<{ removedTurns: number }> => {
    const c = conn;
    if (!c)
      throw new OrreryError(
        "RUN_STATE",
        `agent ${agent.id}: Codex is not running for this session; it is not rewound`,
        {
          agentId: agent.id,
        },
      );
    // The thread's turns as Codex has them now, so no turn Orrery did not start survives the rewind.
    const ids: string[] = [];
    await codexThreadHistory(c.client, threadId, agent.id, ids);
    const keep = at === undefined ? 0 : ids.indexOf(at) + 1;
    if (keep === 0 && at !== undefined)
      throw new OrreryError("RUN_STATE", `agent ${agent.id}: the thread has no turn ${at} to rewind to`, {
        agentId: agent.id,
      });
    const removed = ids.length - keep;
    if (removed === 0) {
      turnIds = ids;
      return { removedTurns: 0 };
    }
    if (active || conn !== c || closing || broken)
      throw new OrreryError("RUN_STATE", `agent ${agent.id}: the session changed while it was being rewound`, {
        agentId: agent.id,
      });
    /** The revert's outcome is unknown: the thread's history is unknown, so the session stops. */
    const unknown = (what: string) => {
      const stop = new OrreryError(
        "AGENT_TRANSPORT",
        `agent ${agent.id}: thread/revert got ${what}, so the thread's history is unknown; ` +
          `Orrery stops the session and takes no further prompt on it`,
        { agentId: agent.id },
      );
      breakSession(stop);
      return stop;
    };
    let answer: unknown;
    try {
      answer = await c.client.request("thread/revert", { threadId, beforeTurnId: ids[keep]! });
    } catch (error) {
      // Codex refused: the history is as it was.
      if (error instanceof CodexRpcError)
        throw new OrreryError("AGENT_PROTOCOL", `agent ${agent.id}: Codex refused thread/revert: ${error.message}`, {
          agentId: agent.id,
          code: error.code,
        });
      throw unknown("no usable answer");
    }
    // Success is what Codex then holds: this thread, ending right before the dropped turn.
    if (!isObject(answer) || !isObject(answer.thread) || answer.thread.id !== threadId)
      throw unknown("an answer for another thread");
    const after: string[] = [];
    try {
      await codexThreadHistory(c.client, threadId, agent.id, after);
    } catch {
      throw unknown("a history Orrery could not read back");
    }
    const kept = ids.slice(0, keep);
    if (after.length !== kept.length || after.some((id, n) => id !== kept[n]))
      throw unknown("a history that does not end where it was asked to");
    turnIds = kept;
    // What was held for the next prompt was about turns that are gone.
    undelivered = [];
    logger.info("rewound the Codex thread; files are not restored", { agentId: agent.id, removedTurns: removed });
    return { removedTurns: removed };
  };

  /**
   * A command step (#1180): `command` run with Codex's `command/exec` in the thread's own sandbox,
   * as Orrery checked it, without a model turn. Orrery's policy decides it first, as it would the
   * agent's own command, a person asked when it says ask; a command not allowed is not sent.
   * Cancelled or out of time, the command is terminated; one Codex does not report ended within
   * the cancel grace may still run, so the session takes nothing further.
   */
  const runCommand = async (command: readonly string[], options: CommandOptions): Promise<CommandResult> => {
    // command/exec runs on Codex's own executor, never through a thread's environment: on the
    // exec gate route (#1171), where Orrery's gate is the only executor, it would bypass the gate.
    if (opts.executor)
      throw new OrreryError(
        "NOT_SUPPORTED",
        `agent ${agent.id}: a command step is not supported on the exec gate route, since Codex's command/exec does not run through Orrery's gate`,
        { agentId: agent.id, reason: "codex-gate-command" },
      );
    if (broken) throw broken;
    if (closing) throw new OrreryError("RUN_STATE", "the session is closed");
    if (active) throw new OrreryError("RUN_STATE", "a prompt turn is already active on this session");
    if (runningCommand) throw new OrreryError("RUN_STATE", "a command step is already running on this session");
    if (rewinding) throw new OrreryError("RUN_STATE", "the session's thread is being rewound");
    if (cancelNotCarriedOut || unsettled.size)
      throw new OrreryError(
        "RUN_STATE",
        `agent ${agent.id}: a command Orrery stopped may still have run or be running; Orrery runs nothing further on this session`,
        { agentId: agent.id, reason: "codex-cancel-unconfirmed" },
      );
    if (command.length === 0 || command.some((w) => typeof w !== "string") || !command[0])
      throw new OrreryError("NOT_SUPPORTED", `agent ${agent.id}: a command step needs a command to run`, {
        agentId: agent.id,
      });
    const c = conn;
    const sandbox = checkedSandbox;
    if (!c || !sandbox)
      throw new OrreryError(
        "RUN_STATE",
        `agent ${agent.id}: Codex is not running for this session; a command step runs only while it is`,
        { agentId: agent.id },
      );
    if (options.signal?.aborted) throw new OrreryError("CANCELLED", String(options.signal.reason ?? "cancelled"));
    const processId = `orrery-${randomUUID()}`;
    const mine = { processId };
    runningCommand = mine;
    mayHaveRun = true;
    const started = clock.now();
    const toolCallId = `command:${processId}`;
    try {
      // Orrery's policy first, exactly as for the agent's own command.
      const request = codexCommandStepRequest(id, toolCallId, command, opts.cwd);
      const title = request.toolCall.title ?? "";
      const asks = new AbortController();
      const onAbort = () => asks.abort(options.signal?.reason);
      options.signal?.addEventListener("abort", onAbort, { once: true });
      let decision: string;
      let allowed: boolean;
      try {
        const invocation: PermissionInvocation = {
          sessionId: id,
          turnId: processId,
          invocationId: randomUUID(),
          signal: asks.signal,
        };
        // A trusted step (#1852) asks nobody and consults no judge: its grant decides, below.
        const grant = options.trustedStep;
        const resolved = await resolvePermission(await policyForAsk(), {
          request,
          signal: asks.signal,
          ...(opts.askPermission && !grant
            ? {
                ask: (req: acp.RequestPermissionRequest, said?: JudgedDecision) =>
                  said ? opts.askPermission!(req, invocation, said) : opts.askPermission!(req, invocation),
              }
            : {}),
          scope: evalScope,
          ...(judged && !grant ? { judged } : {}),
          ...(opts.toolHooks ? { toolHooks: opts.toolHooks } : {}),
        });
        decision = resolved.decision;
        opts.onPermission?.({ toolCallId, title, decision, ...(resolved.rule ? { rule: resolved.rule } : {}) });
        const verdict = commandStepAuthority(resolved);
        if (grant) {
          // The grant stands in for an allow rule for this call only; a deny still wins. It must
          // name this run and exactly this argv, and hold when re-checked now.
          const denied = !commandGrantable(resolved.decision) || asks.signal.aborted;
          const matches =
            options.turn?.runId === grant.runId &&
            grant.argv.length === command.length &&
            grant.argv.every((word, index) => word === command[index]);
          allowed = !denied && matches && (await grant.confirm().catch(() => false)) === true;
          if (!denied) {
            decision = allowed ? `allow:trusted-step:${grant.source}` : "trusted-step:refused";
            opts.onPermission?.({ toolCallId, title, decision });
          }
        } else if (verdict === "implicit-allow") {
          // Allowed only by the policy's fallthrough, a built-in default rule or a judge: not
          // enough to run a command step. A person decides it, and with nobody to ask it is not run.
          if (!opts.askPermission || asks.signal.aborted) {
            decision = "allow:not-explicit";
            allowed = false;
          } else {
            const answer = await opts.askPermission(request, invocation).catch(() => undefined);
            decision = asks.signal.aborted
              ? "ask:expired"
              : answer === "accept"
                ? "ask:allow_once"
                : answer === "decline"
                  ? "ask:reject_once"
                  : "ask:cancelled";
            allowed = decision === "ask:allow_once";
          }
          opts.onPermission?.({ toolCallId, title, decision });
        } else allowed = verdict === "allowed";
      } finally {
        options.signal?.removeEventListener("abort", onAbort);
      }
      if (options.signal?.aborted) throw new OrreryError("CANCELLED", String(options.signal.reason ?? "cancelled"));
      if (!allowed) return { outcome: "denied", decision, durationMs: clock.now() - started };
      const brokenSince = isBroken();
      if (brokenSince) throw brokenSince;
      if (closing || conn !== c) throw new OrreryError("RUN_STATE", "the session ended before the command step ran");
      emit({
        sessionUpdate: "tool_call",
        toolCallId,
        title,
        kind: "execute",
        status: "in_progress",
        rawInput: { command: [...command], cwd: opts.cwd },
      });
      const timeoutMs = options.timeoutMs ?? agent.turnTimeoutMs;
      const runner = options.trustedStep?.run;
      if (runner) {
        // A trusted step whose inputs its own code bound (#2150): that code runs it, as allowed above.
        let done: { exitCode: number; stdout: string; stderr: string };
        try {
          done = await runner({
            ...(options.signal ? { signal: options.signal } : {}),
            ...(timeoutMs ? { timeoutMs } : {}),
          });
        } catch (error) {
          emit({ sessionUpdate: "tool_call_update", toolCallId, status: "failed" });
          throw error;
        }
        emit({
          sessionUpdate: "tool_call_update",
          toolCallId,
          status: done.exitCode === 0 ? "completed" : "failed",
          content: [text(`exit ${done.exitCode}`)],
        });
        const { exitCode, stdout, stderr } = done;
        return { outcome: "ran", exitCode, stdout, stderr, durationMs: clock.now() - started };
      }
      const exec = c.client.request(
        "command/exec",
        {
          command: [...command],
          processId,
          cwd: opts.cwd,
          sandboxPolicy: sandbox,
          outputBytesCap: COMMAND_OUTPUT_CAP,
          ...(timeoutMs ? { timeoutMs } : { disableTimeout: true }),
        },
        // Codex answers once the process exits: Orrery waits as long as Codex lets it run, and a grace.
        { timeoutMs: (timeoutMs ?? 24 * 3600_000) + cancelGraceMs },
      );
      exec.catch(() => undefined);
      let stop: (() => void) | undefined;
      const stopped = new Promise<"stopped">((r) => (stop = () => r("stopped")));
      const onStop = () => stop?.();
      options.signal?.addEventListener("abort", onStop, { once: true });
      let answer: unknown;
      try {
        const first = await Promise.race([exec, stopped]);
        if (first === "stopped") {
          // Stopped by the step: Codex is asked to end it, and the session waits for it to say so.
          void c.client.request("command/exec/terminate", { processId }).catch(() => undefined);
          let timer: ReturnType<typeof setTimeout> | undefined;
          // Only Codex's own final answer for the process, well formed, shows it ended: a lost
          // connection, a timeout or an error answer leaves whether it still runs unknown.
          const ended = await Promise.race([
            exec.then(
              (done) => commandExecAnswerProblem(done) === undefined,
              () => false,
            ),
            new Promise<false>((r) => (timer = setTimeout(() => r(false), cancelGraceMs))),
          ]);
          if (timer) clearTimeout(timer);
          // Whether the stop was confirmed goes on the step's own record, not only on the session.
          const cancel = ended ? "confirmed" : "unconfirmed";
          emit({
            sessionUpdate: "tool_call_update",
            toolCallId,
            status: "failed",
            rawOutput: ended
              ? { stopped: "confirmed" }
              : { stopped: "unconfirmed", reason: "codex-cancel-unconfirmed", mayStillRun: true },
          });
          if (!ended) {
            const error = new OrreryError(
              "AGENT_TRANSPORT",
              `agent ${agent.id}: Codex did not report the command step ended after Orrery stopped it; it may still be running, so Orrery stops the session`,
              { agentId: agent.id, reason: "codex-cancel-unconfirmed" },
            );
            breakSession(error);
          }
          throw new OrreryError(
            "CANCELLED",
            ended
              ? String(options.signal?.reason ?? "cancelled")
              : `${String(options.signal?.reason ?? "cancelled")}; Codex did not confirm the command ended, so it may still be running`,
            { cancel, ...(ended ? {} : { reason: "codex-cancel-unconfirmed" }) },
          );
        }
        answer = first;
      } catch (error) {
        if (error instanceof OrreryError && error.code === "CANCELLED") throw error;
        emit({ sessionUpdate: "tool_call_update", toolCallId, status: "failed" });
        // Codex refused it: it did not run. Any other failure leaves whether it ran unknown.
        if (error instanceof CodexRpcError)
          throw new OrreryError("AGENT_PROTOCOL", `agent ${agent.id}: Codex refused command/exec: ${error.message}`, {
            code: error.code,
          });
        const unknown = new OrreryError(
          "AGENT_TRANSPORT",
          `agent ${agent.id}: command/exec got no usable answer (${(error as Error).message}), so whether the command still runs is unknown; Orrery stops the session`,
          { agentId: agent.id, reason: "codex-cancel-unconfirmed" },
        );
        breakSession(unknown);
        throw unknown;
      } finally {
        options.signal?.removeEventListener("abort", onStop);
      }
      if (commandExecAnswerProblem(answer) !== undefined || !isObject(answer)) {
        c.client.closeOnProtocolError("a command/exec answer without its exit code and output");
        throw new OrreryError(
          "AGENT_PROTOCOL",
          `agent ${agent.id}: command/exec answered without its exit code and output`,
        );
      }
      const done = answer as { exitCode: number; stdout: string; stderr: string };
      const result = {
        outcome: "ran" as const,
        exitCode: done.exitCode,
        stdout: done.stdout,
        stderr: done.stderr,
        durationMs: clock.now() - started,
      };
      emit({
        sessionUpdate: "tool_call_update",
        toolCallId,
        status: result.exitCode === 0 ? "completed" : "failed",
        content: [text(`exit ${result.exitCode}`)],
      });
      return result;
    } finally {
      if (runningCommand === mine) runningCommand = undefined;
    }
  };

  /**
   * Live controls and diagnostics (#1181). On Codex's stable protocol a model or effort switch
   * applies from the next turn (`turn/start` carries it). No control here reaches the approval
   * policy, the approvals reviewer or the sandbox: those stay what `policyParams` set. There is
   * no MCP reload: Codex's `config/mcpServer/reload` reads its config at the call and starts any
   * server added there, and Orrery cannot bind that config to what it admitted (Cal, PR 1639).
   */
  const LIVE_PART_MS = 5_000;
  const liveConnection = (): Connection => {
    if (broken) throw broken;
    if (closing) throw new OrreryError("RUN_STATE", "the session is closed");
    const c = conn;
    if (!c || c.client.closed || restarting)
      throw new OrreryError(
        "RUN_STATE",
        `agent ${agent.id}: the Codex app-server is restarting; try again once it runs`,
        {
          agentId: agent.id,
        },
      );
    return c;
  };
  /**
   * After an await: the control still applies to the connection it was asked on. A session that
   * broke, closed or restarted meanwhile takes no change from it (#1181, Cal on PR 1639).
   */
  const stillOn = (c: Connection, scope: LiveControlScope | undefined) => {
    if (scope && !scope.held())
      throw new OrreryError("RUN_STATE", `agent ${agent.id}: the step let go of the session; nothing was changed`, {
        agentId: agent.id,
      });
    if (conn !== c || c.client.closed || broken || closing)
      throw new OrreryError(
        "RUN_STATE",
        `agent ${agent.id}: the session changed while the control was read; nothing was changed`,
        {
          agentId: agent.id,
        },
      );
  };
  /** Codex's models, read now; a list Codex cannot give is a refusal that quotes nothing Codex said. */
  const listModels = async (c: Connection): Promise<CodexListedModel[]> => {
    try {
      return codexListedModels(await c.client.request("model/list", {}, { timeoutMs: LIVE_PART_MS }));
    } catch {
      throw new OrreryError("AGENT_PROTOCOL", `agent ${agent.id}: Codex did not list its models`, {
        agentId: agent.id,
      });
    }
  };
  /** One page-bounded read of Orrery's MCP servers on the thread. */
  const listMcpServers = async (c: Connection) => {
    const servers: LiveSessionDiagnostics["mcpServers"] = [];
    let cursor: string | null = null;
    for (let page = 0; page < 20; page++) {
      const answer: unknown = await c.client.request(
        "mcpServerStatus/list",
        { threadId, detail: "toolsAndAuthOnly", ...(cursor ? { cursor } : {}) },
        { timeoutMs: LIVE_PART_MS },
      );
      servers.push(...codexLiveMcpServers(answer, mcpNames));
      const next = isObject(answer) ? answer.nextCursor : undefined;
      if (typeof next !== "string" || !next) break;
      cursor = next;
    }
    return servers;
  };
  /**
   * The commands still running in the thread's terminals (#1652), read now. Only a session that
   * asked for Codex's experimental API has the method.
   */
  const listTerminals = async (c: Connection): Promise<LiveSessionDiagnostics["tasks"]> => {
    const terminals: LiveSessionDiagnostics["tasks"] = [];
    let cursor: string | null = null;
    // Codex keeps at most 64 at a time, so more pages than this is not a list to trust.
    for (let page = 0; page < 20; page++) {
      const answer: unknown = await c.client.request(
        "thread/backgroundTerminals/list",
        { threadId, ...(cursor ? { cursor } : {}) },
        { timeoutMs: LIVE_PART_MS },
      );
      terminals.push(...codexLiveTerminals(answer, (text) => redactSecretValues(text, values)));
      const next = isObject(answer) ? answer.nextCursor : undefined;
      // Only null ends the list. Anything else that is no cursor leaves it unknown whether more follow.
      if (next === null) return terminals;
      if (typeof next !== "string" || !next)
        throw new Error("Codex's list of background terminals has no valid cursor");
      cursor = next;
    }
    throw new Error("Codex's list of background terminals has no end");
  };
  /**
   * A person's guidance (#1174): into the running turn with `turn/steer`, or first in the next
   * prompt when no turn can take it. Rechecks the caller's cancel, the step's hold on the session
   * (a live control), and the session before each thing it changes.
   */
  const giveGuidance = (
    text: string,
    signal?: AbortSignal,
    scope?: LiveControlScope,
    how: { from?: "person" | "peer"; hold?: boolean } = {},
  ): Promise<SteerResult> =>
    redacted(async (): Promise<SteerResult> => {
      const hold = how.hold !== false;
      const words = text.trim();
      if (!words) throw new OrreryError("NOT_SUPPORTED", "there is nothing to send: the guidance is empty");
      /** The caller's cancel and the session, checked again before each thing the call changes. */
      const stopped = (): OrreryError | undefined => {
        if (signal?.aborted) return new OrreryError("CANCELLED", String(signal.reason ?? "cancelled"));
        if (scope && !scope.held())
          return new OrreryError("RUN_STATE", `agent ${agent.id}: the step let go of the session; nothing was sent`, {
            agentId: agent.id,
          });
        if (broken) return broken;
        if (closing) return new OrreryError("RUN_STATE", "the session is closed");
        if (cancelNotCarriedOut || unsettled.size)
          return new OrreryError(
            "RUN_STATE",
            `agent ${agent.id}: the session takes no further prompt, so it takes no guidance`,
            { agentId: agent.id },
          );
        return undefined;
      };
      const stop = stopped();
      if (stop) throw stop;
      // Peer messages (#1854) come framed by Orrery already; a person's words are framed here.
      const guidance = how.from === "peer" ? words : personGuidance(words);
      const turn = active;
      // No turn is running: the words go first in the next one.
      if (!turn || turn.cancelReason || turn.review)
        return holdForNext(
          guidance,
          !turn
            ? "no turn is running"
            : turn.review
              ? "a code review turn takes no guidance"
              : "the turn was cancelled",
          stopped,
          scope,
          hold,
        );
      // Before turn/start answers there is no turn id to bind the steer to: wait for it.
      if (!turn.turnId) {
        let onAbort: (() => void) | undefined;
        const aborted = new Promise<never>((_, reject) => {
          onAbort = () => reject(new OrreryError("CANCELLED", String(signal?.reason ?? "cancelled")));
          signal?.addEventListener("abort", onAbort, { once: true });
        });
        aborted.catch(() => undefined);
        try {
          await Promise.race([turn.turnIdKnown, aborted]);
        } finally {
          if (onAbort) signal?.removeEventListener("abort", onAbort);
        }
      }
      const c = conn;
      if (!turn.turnId || !c) return holdForNext(guidance, "the turn ended", stopped, scope, hold);
      return steerTurn(c, turn, turn.turnId, guidance, stopped, scope, hold);
    });

  const liveControls: LiveSessionControls = {
    kinds: experimentalApi ? ["model", "effort", "steer", "stop-task"] : ["model", "effort", "steer"],
    diagnostics: () =>
      redacted(async (): Promise<LiveSessionDiagnostics> => {
        const c = liveConnection();
        const [models, servers, hooks, terminals] = await Promise.allSettled([
          listModels(c),
          mcpNames.size ? listMcpServers(c) : Promise.resolve([]),
          c.client.request("hooks/list", { threadId }, { timeoutMs: LIVE_PART_MS }),
          experimentalApi ? listTerminals(c) : Promise.resolve([]),
        ]);
        const unavailable: LiveSessionDiagnostics["unavailable"] = [];
        if (models.status === "rejected") unavailable.push("models");
        if (servers.status === "rejected") unavailable.push("mcpServers");
        if (hooks.status === "rejected") unavailable.push("hooks");
        const listed = models.status === "fulfilled" ? models.value : [];
        const current = listed.find((m) => m.model === model);
        return {
          ...(model ? { model } : {}),
          ...(effort ? { effort } : {}),
          permissionModes: [],
          turnRunning: active !== undefined,
          models: codexLiveModelChoices(codexVisibleModels(listed, model)),
          commands: [],
          mcpServers: servers.status === "fulfilled" ? servers.value : [],
          ...(terminals.status === "fulfilled"
            ? { tasks: terminals.value }
            : { tasks: [], tasksUnavailable: true as const }),
          ...(current?.efforts.length ? { efforts: [...current.efforts] } : {}),
          ...(hooks.status === "fulfilled" ? { hooks: codexLiveHooks(hooks.value) } : {}),
          settingsApply: "next-turn",
          unavailable,
        };
      }),
    checkpoint: () => {
      const before = { model, effort, configOptions };
      return {
        restore: () => {
          const restored: LiveSettingRestored[] = [];
          if (model !== before.model)
            restored.push({
              kind: "model",
              record: `model put back to ${before.model ?? "Codex's default"} for the next step`,
            });
          if (effort !== before.effort)
            restored.push({
              kind: "effort",
              record: before.effort
                ? `reasoning effort put back to ${before.effort} for the next step`
                : "reasoning effort left to Codex again for the next step",
            });
          if (restored.length) {
            model = before.model;
            effort = before.effort;
            configOptions = before.configOptions;
            logger.info("Codex model and effort put back for the next step", { model, effort });
          }
          // Guidance the step queued and never sent is its own: the next step does not get it.
          const unsent = undelivered.filter((n) => n.scope && !n.scope.held());
          if (unsent.length) {
            undelivered = undelivered.filter((n) => !unsent.includes(n));
            restored.push({
              kind: "steer",
              record: `guidance the step held for its next prompt dropped unsent (${unsent.length})`,
            });
            logger.info("a step's unsent guidance dropped as it let go of the session", { agentId: agent.id });
          }
          return restored;
        },
      };
    },
    apply: (control: LiveSessionControl, scope?: LiveControlScope) =>
      redacted(async (): Promise<LiveSessionControlOutcome> => {
        const c = liveConnection();
        const refuse = (message: string, details: Record<string, unknown> = {}) =>
          new OrreryError("NOT_SUPPORTED", `agent ${agent.id}: ${message}`, { agentId: agent.id, ...details });
        switch (control.kind) {
          case "model": {
            const listed = codexVisibleModels(await listModels(c), model);
            stillOn(c, scope);
            const chosen =
              typeof control.model === "string" ? listed.find((m) => m.model === control.model) : undefined;
            if (!chosen) throw refuse("Codex does not offer that model", { control: "model" });
            const from = model;
            model = chosen.model;
            // An effort the new model does not take would fail the next turn: it runs on the model's default.
            let note = "";
            if (effort && !chosen.efforts.includes(effort)) {
              effort = chosen.defaultEffort ?? null;
              note = effort ? `; reasoning effort set to its default, ${effort}` : "; reasoning effort left to Codex";
            }
            configOptions = configOptionsFrom(listed, model, effort);
            logger.info("Codex model switched", { from, to: model });
            return { record: `model switched to ${model} from the next turn${note}` };
          }
          case "effort": {
            const listed = await listModels(c);
            stillOn(c, scope);
            const efforts = listed.find((m) => m.model === model)?.efforts ?? [];
            if (typeof control.effort !== "string" || !efforts.includes(control.effort))
              throw refuse("the current model does not take that reasoning effort", { control: "effort" });
            effort = control.effort;
            configOptions = configOptionsFrom(codexVisibleModels(listed, model), model, effort);
            logger.info("Codex reasoning effort switched", { effort });
            return { record: `reasoning effort switched to ${effort} from the next turn` };
          }
          case "stop-task": {
            if (!experimentalApi) throw refuse("Codex sessions do not take that control", { control: "stop-task" });
            let terminals: LiveSessionDiagnostics["tasks"];
            try {
              terminals = await listTerminals(c);
            } catch {
              throw new OrreryError(
                "AGENT_PROTOCOL",
                `agent ${agent.id}: Codex did not list its background terminals`,
                {
                  agentId: agent.id,
                },
              );
            }
            stillOn(c, scope);
            // Only an id Codex just listed for this thread goes back to it.
            const terminal = terminals.find((t) => t.taskId === control.taskId);
            if (!terminal) throw refuse("no background terminal with that id is running", { control: "stop-task" });
            let stopped: unknown;
            try {
              const answer: unknown = await c.client.request(
                "thread/backgroundTerminals/terminate",
                { threadId, processId: terminal.taskId },
                { timeoutMs: LIVE_PART_MS },
              );
              stopped = isObject(answer) ? answer.terminated : undefined;
            } catch {
              // No answer, or a refusal: whether it still runs is not known.
            }
            if (stopped === false)
              throw refuse(`background terminal ${terminal.taskId} was not stopped: Codex no longer has it running`, {
                control: "stop-task",
              });
            if (stopped !== true)
              throw new OrreryError(
                "AGENT_PROTOCOL",
                `agent ${agent.id}: Codex did not confirm that it stopped background terminal ${terminal.taskId}; it may still be running`,
                { agentId: agent.id },
              );
            logger.info("Codex background terminal stopped", { processId: terminal.taskId });
            return { record: `background terminal ${terminal.taskId} stopped` };
          }
          case "steer": {
            stillOn(c, scope);
            // The record never repeats the person's words: the run's log keeps only what happened.
            const sent = await giveGuidance(control.text, undefined, scope);
            return {
              record:
                sent.outcome === "steered"
                  ? "guidance sent into the running turn"
                  : sent.outcome === "next-prompt"
                    ? "guidance held for the next prompt"
                    : "guidance sent, but Codex did not confirm the running turn took it",
              // `not-steered` is a peer steer's (#1854, `hold: false`); a person's steer always holds,
              // so it never comes here. Were it to, the words were not delivered: never `steered`.
              delivery: sent.outcome === "not-steered" ? "unknown" : sent.outcome,
            };
          }
          default:
            throw refuse("Codex sessions do not take that control", { control: "unsupported" });
        }
      }),
  };

  const session: AgentSession = {
    id,
    liveControls,
    agentId: agent.id,
    hostId: opts.host.id,
    cwd: opts.cwd,
    acpSessionId: threadId,
    get servedLocalMcpServers() {
      return [
        ...(peerToolsDeclared ? [ORRERY_PEERS_SERVER] : []),
        ...(memoryToolsDeclared ? [ORRERY_MEMORY_SERVER] : []),
      ];
    },
    closed,
    terminated,
    promptCapabilities: { embeddedContext: false },
    structuredOutput: true,
    codeReview: true,
    get workspaceRoots() {
      return workspaceRoots;
    },
    // The last turn of the thread that is not running: Codex forks through no turn in progress.
    get forkPoint() {
      const last = turnIds.at(-1);
      return last !== undefined && active?.turnId === last ? turnIds.at(-2) : last;
    },
    ...(opts.fork ? { forkedFrom: { sessionId: opts.fork.sessionId, at: opts.fork.at } } : {}),

    rewindConversation: (at) =>
      redacted(async () => {
        if (broken) throw broken;
        if (closing) throw new OrreryError("RUN_STATE", "the session is closed");
        // Codex would take a running turn's history away under it (0.180.0 accepts the revert).
        if (active) throw new OrreryError("RUN_STATE", "a prompt turn is active on this session; rewind once it ends");
        if (runningCommand)
          throw new OrreryError("RUN_STATE", "a command step is running on this session; rewind once it ends");
        if (rewinding) throw new OrreryError("RUN_STATE", "the session's thread is already being rewound");
        if (cancelNotCarriedOut || unsettled.size)
          throw new OrreryError(
            "RUN_STATE",
            `agent ${agent.id}: the session takes no further prompt, so it is not rewound`,
            {
              agentId: agent.id,
            },
          );
        rewinding = true;
        try {
          return await rewindThread(at);
        } finally {
          rewinding = false;
        }
      }),

    prompt: (input, options: PromptOptions = {}) =>
      redacted(async (): Promise<TurnResult> => {
        if (broken) throw broken;
        if (closing) throw new OrreryError("RUN_STATE", "the session is closed");
        if (active) throw new OrreryError("RUN_STATE", "a prompt turn is already active on this session");
        if (runningCommand) throw new OrreryError("RUN_STATE", "a command step is running on this session");
        if (rewinding) throw new OrreryError("RUN_STATE", "the session's thread is being rewound");
        if (cancelNotCarriedOut)
          throw new OrreryError(
            "RUN_STATE",
            `agent ${agent.id}: Codex ran a command to completion after Orrery cancelled its turn; ` +
              `Orrery takes no further prompt on this session. Close it, and check what the command changed before going on`,
            { agentId: agent.id, reason: "codex-cancel-not-carried-out" },
          );
        if (unsettled.size)
          throw new OrreryError(
            "RUN_STATE",
            `agent ${agent.id}: a command from a cancelled turn may still be running (Codex has not reported it ended); ` +
              `Orrery takes no further prompt on this session. Close it, and check the workspace before going on`,
            { agentId: agent.id, reason: "codex-cancel-unconfirmed", commands: unsettled.size },
          );
        if (options.signal?.aborted) throw new OrreryError("CANCELLED", String(options.signal.reason ?? "cancelled"));
        // A code review (#1176) runs only on a thread that cannot write, and asks for no shape.
        const review = options.review;
        if (review && opts.thread.sandbox !== "read-only")
          throw new OrreryError(
            "NOT_SUPPORTED",
            `agent ${agent.id}: a code review runs only in a session opened read-only; this one's sandbox is ${opts.thread.sandbox}`,
            { agentId: agent.id },
          );
        if (review && options.outputSchema)
          throw new OrreryError("NOT_SUPPORTED", `agent ${agent.id}: a code review takes no output schema`, {
            agentId: agent.id,
          });
        const reviewTarget = review ? codexReviewTarget(agent.id, review) : undefined;
        // A delegated run's task (#1187): the judge's advice on it, recorded beside the turn, once per step at its first
        // turn. Only the task as the step's template rendered it, never the assembled prompt, and nothing of a task that
        // holds a protected value (#363). It answers nothing: the turn goes ahead whatever the judge says, and a typed
        // rule is what would stop a call that follows.
        const step = options.turn;
        if (promptAdvice && !review && step && !step.sensitive && step.followUp === 0 && step.task !== "") {
          const from = opts.incomingPrompts!;
          const signal = options.signal;
          void (async () => {
            const said = await promptAdvice(
              await policyForAsk(),
              { about: "incomingPrompts", title: "A task from another daemon", evidence: { from, task: step.task } },
              signal ?? new AbortController().signal,
            );
            if (said)
              opts.onPermission?.({
                title: "Incoming prompt",
                decision: "prompt:judged:advisory",
                rule: permissionRuleRecord({ decision: "ask", basis: "default", judged: said }),
              });
          })().catch(() => undefined);
        }
        const blocks: acp.ContentBlock[] = typeof input === "string" ? [{ type: "text", text: input }] : [...input];
        const other = blocks.find((b) => b.type !== "text");
        if (other)
          throw new OrreryError(
            "NOT_SUPPORTED",
            `agent ${agent.id}: the Codex app-server driver takes text prompts only, not ${other.type}`,
          );
        // A person's decline reasons that missed their turn go first (#1174). They are dropped
        // only once Codex accepts a turn/start carrying them; a note that arrives meanwhile waits.
        const held = review ? [] : [...undelivered];
        if (held.length) blocks.unshift(...held.map((n) => ({ type: "text" as const, text: n.text })));
        const started = clock.now();
        // Only limits Codex reports during this turn can name the window a failure ran into.
        const limitsAtStart = limitSeq;
        limitReports = [];
        let turn!: ActiveTurn;
        let knowTurnId!: () => void;
        const turnIdKnown = new Promise<void>((r) => (knowTurnId = r));
        const ended = new Promise<FinishedTurn>((resolve, reject) => {
          turn = {
            done: resolve,
            fail: (error) => {
              turn.failed = true;
              reject(error);
            },
            finishedEarly: new Map(),
            earlyAnswers: new Map(),
            ...(review ? { review: true } : {}),
            reviews: new Map(),
            streamed: new Set(),
            asks: new AbortController(),
            turnIdKnown,
            knowTurnId,
            fileChanges: new Map(),
            mcpCalls: new Map(),
            deliverables: options.turn?.deliverables ?? [],
            ...(options.turn
              ? {
                  protection: {
                    sensitive: options.turn.sensitive === true,
                    values: options.turn.protectedValues ?? [],
                  },
                }
              : {}),
            cancelOwned: new Set(),
            cancelEnded: new Map(),
          };
        });
        /** turn/start's outcome is unknown: Codex may be running the turn, so the session stops. */
        const unknownStart = (what: string) => {
          const error = new OrreryError(
            "AGENT_TRANSPORT",
            `agent ${agent.id}: turn/start got ${what}, so whether Codex is running the turn is unknown; ` +
              `Orrery stops the session and takes no further prompt on it`,
            { agentId: agent.id },
          );
          breakSession(error);
          return error;
        };
        /** Marks a cancelled turn that its time limit ended. */
        const overLimit = () => (turn.timedOut ? { timedOut: true as const } : {});
        ended.catch(() => undefined);
        active = turn;
        const onAbort = () => requestCancel(`aborted: ${String(options.signal?.reason ?? "cancelled")}`);
        options.signal?.addEventListener("abort", onAbort, { once: true });
        const timer = options.timeoutMs
          ? setTimeout(() => requestCancel(`turn timed out after ${options.timeoutMs}ms`, true), options.timeoutMs)
          : undefined;
        try {
          // The account gate, passed with no await between it and turn/start going out: a pending
          // account re-read holds the turn until it answers, under the prompt's cancel and
          // deadline (once either fires, no turn/start goes out). After a restart the gate runs
          // again, since the replacement's handoff to this prompt is itself an await.
          let c: Connection;
          for (;;) {
            for (let check = pendingAccountCheck(); check && !turn.cancelReason; check = pendingAccountCheck()) {
              const woken = new Promise<void>((r) => (turn.waking = r));
              await Promise.race([check, woken]);
              delete turn.waking;
            }
            if (turn.cancelReason)
              return { stopReason: "cancelled", durationMs: clock.now() - started, ...overLimit() };
            const brokenSince = isBroken();
            if (brokenSince) throw brokenSince;
            if (accountProblem) throw accountProblem;
            if (closing) throw new OrreryError("RUN_STATE", "the session is closed");
            const live = conn;
            if (live) {
              c = live;
              break;
            }
            // The last app-server exited: a new one on the same thread first.
            const r = restart(turn);
            restarting = r;
            try {
              await r;
            } catch (error) {
              // Cancelled while it restarted: no turn was started.
              if (error instanceof RestartCancelled)
                return { stopReason: "cancelled", durationMs: clock.now() - started, ...overLimit() };
              throw error;
            } finally {
              if (restarting === r) restarting = undefined;
            }
          }
          mayHaveRun = true;
          const start = reviewTarget
            ? // The review runs inline on the session's thread, which is read-only (#1176).
              c.client.request("review/start", { threadId, target: reviewTarget, delivery: "inline" })
            : c.client.request("turn/start", {
                threadId,
                clientUserMessageId: randomUUID(),
                input: blocks.map((b) => ({ type: "text", text: (b as { text: string }).text, text_elements: [] })),
                ...(model ? { model } : {}),
                ...(effort ? { effort } : {}),
                ...(options.outputSchema ? { outputSchema: options.outputSchema } : {}),
              });
          start.catch(() => undefined);
          let answer: unknown;
          try {
            // Before turn/start answers, `ended` can only fail (the cancel grace, the connection
            // ending), and then the caller settles without waiting on the answer.
            answer = await Promise.race([start, ended]);
          } catch (error) {
            if (turn.failed) throw error;
            // Codex answered with an error: it did not start the turn, and the session goes on.
            if (error instanceof CodexRpcError)
              throw new OrreryError(
                "AGENT_PROTOCOL",
                `agent ${agent.id}: Codex refused ${review ? "review/start" : "turn/start"}: ${error.message}`,
                {
                  code: error.code,
                },
              );
            // No usable answer (timeout, a malformed error): Codex may be running the turn, so the session ends.
            throw unknownStart(`no usable answer (${(error as Error).message})`);
          }
          const turnId =
            isObject(answer) && isObject(answer.turn) && typeof answer.turn.id === "string" && answer.turn.id
              ? answer.turn.id
              : undefined;
          if (!turnId) throw unknownStart("an answer without a turn id");
          // Codex took the turn and with it the held notes.
          if (held.length) undelivered = undelivered.filter((n) => !held.includes(n));
          turn.turnId = turnId;
          turnIds.push(turnId);
          // A subagent turn taken while this turn's id was unknown is reconciled now: one whose
          // work is for another turn is stopped before anything of it is answered (#1183).
          for (const sub of subagents.values())
            if (sub.turnId && sub.rootTurnId !== turnId && !cancelledTurns.has(sub.turnId)) {
              logger.warn("Codex started a subagent turn for another turn than the step's; Orrery stops it", {
                agentId: agent.id,
                path: sub.path,
              });
              stopSubagentTurn(c, sub);
            }
          const early = turn.earlyAnswers.get(turnId);
          if (early !== undefined) turn.finalAnswer = early;
          turn.earlyAnswers.clear();
          turn.knowTurnId();
          if (turn.finishedEarly.has(turnId)) {
            turn.done(turn.finishedEarly.get(turnId)!);
          } else if (turn.cancelReason) {
            void c.client.request("turn/interrupt", { threadId, turnId }).catch(() => undefined);
            for (const sub of subagentsOf(turnId)) stopSubagentTurn(c, sub);
          }
          const finished = await ended;
          // No subagent works on past the step it worked for (#1183).
          await settleSubagents(turnId);
          const reported = codexStopReason(agent.id, finished.turn, limitsSince(limitsAtStart));
          // A turn that ended after its time limit is a stopped one, also when Codex says it completed.
          const stopReason = finished.timedOut ? "cancelled" : reported;
          if (stopReason !== "cancelled")
            return {
              stopReason,
              durationMs: clock.now() - started,
              forkPoint: turnId,
              ...(options.outputSchema && turn.finalAnswer !== undefined ? { finalAnswer: turn.finalAnswer } : {}),
              ...(review && turn.reviews.has(turnId) ? { finalAnswer: turn.reviews.get(turnId)! } : {}),
            };
          // The turn ended: its cancel grace is over, and what remains is whether its commands did.
          if (turn.grace) clearTimeout(turn.grace);
          return {
            stopReason,
            durationMs: clock.now() - started,
            ...(finished.timedOut ? { timedOut: true } : {}),
            forkPoint: turnId,
            cancel: await cancelOutcome(turn),
          };
        } finally {
          if (timer) clearTimeout(timer);
          if (turn.grace) clearTimeout(turn.grace);
          options.signal?.removeEventListener("abort", onAbort);
          turn.finishedEarly.clear();
          turn.asks.abort();
          turn.knowTurnId();
          active = undefined;
          // However the turn ended: what it used is spent. Once a turn, not at each model call.
          reportTokenUsage();
        }
      }),

    onUpdate(listener) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
    onReport(listener) {
      reportListeners.add(listener);
      return () => void reportListeners.delete(listener);
    },

    get configOptions() {
      return configOptions;
    },

    setConfigOption: (configId, value) =>
      redacted(async () => {
        const option = configOptions.find((o) => o.id === configId);
        if (!option || option.type !== "select" || typeof value !== "string")
          throw new OrreryError(
            "AGENT_PROTOCOL",
            `agent '${agent.id}' has no option ${configId} that takes ${String(value)}`,
            {
              configId,
              value,
            },
          );
        const offered = option.options.flatMap((o) => ("group" in o ? o.options : [o])).some((o) => o.value === value);
        if (!offered)
          throw new OrreryError("AGENT_PROTOCOL", `agent '${agent.id}' does not offer ${value} for ${configId}`, {
            configId,
            value,
          });
        if (configId === MODEL_OPTION) model = value;
        else effort = value;
        const c = conn;
        if (c) configOptions = await readConfigOptions(c.client, model, effort, logger);
        return configOptions;
      }),

    runCommand: (command, options: CommandOptions = {}) => redacted(() => runCommand(command, options)),

    steer: (text, options = {}) =>
      giveGuidance(text, options.signal, undefined, {
        ...(options.from ? { from: options.from } : {}),
        ...(options.holdForNext !== undefined ? { hold: options.holdForNext } : {}),
      }),
    cancel: async () => requestCancel("cancel requested"),

    close: () => redacted(terminate),
  };
  return session;
}

const MODEL_OPTION = "model";
const EFFORT_OPTION = "reasoning_effort";

/**
 * The model and reasoning-effort options, from Codex's own model list. A list Codex cannot
 * give leaves only the current model, never a guess.
 */
async function readConfigOptions(
  client: CodexAppServerClient,
  model: string | undefined,
  effort: string | null,
  logger: Logger,
): Promise<SessionConfigOption[]> {
  let models: CodexListedModel[] = [];
  try {
    models = codexListedModels(await client.request("model/list", {}, { timeoutMs: 10_000 }));
  } catch (error) {
    logger.warn("Codex did not list its models", { error: (error as Error).message });
  }
  return configOptionsFrom(models, model, effort);
}

/** The model and reasoning-effort options from Codex's listed models; only the current model when none are listed. */
function configOptionsFrom(
  models: readonly CodexListedModel[],
  model: string | undefined,
  effort: string | null,
): SessionConfigOption[] {
  if (!model) return [];
  const visible = codexVisibleModels(models, model);
  if (!visible.some((m) => m.model === model))
    visible.unshift({ model, displayName: model, description: "", hidden: false, efforts: [] });
  const options: SessionConfigOption[] = [
    {
      type: "select",
      id: MODEL_OPTION,
      name: "Model",
      category: "model",
      currentValue: model,
      options: visible.map((m) => ({
        value: m.model,
        name: m.displayName,
        ...(m.description ? { description: m.description } : {}),
      })),
    },
  ];
  const current = visible.find((m) => m.model === model);
  const efforts = current?.efforts ?? [];
  // A Codex config that names no effort leaves the thread without one: it then runs on the model's default.
  const running = effort ?? current?.defaultEffort;
  if (efforts.length && running)
    options.push({
      type: "select",
      id: EFFORT_OPTION,
      name: "Reasoning effort",
      category: "thought_level",
      currentValue: running,
      options: efforts.map((e) => ({ value: e, name: e })),
    });
  return options;
}
