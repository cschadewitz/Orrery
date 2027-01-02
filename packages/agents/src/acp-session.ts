/**
 * ACP client implementation of AgentSession.
 *
 * Lifecycle: spawn process on host -> initialize -> session/new -> N prompt
 * turns -> close. Orrery serves the agent's `fs/*` requests from the host file
 * system (scoped to the session cwd) and answers `session/request_permission`
 * through the agent's PermissionPolicy — configured rules, then whatever the
 * permission sidecars say at that moment, then the defaults (ADR 0009, #271).
 * Orrery's own files are refused to both, ahead of any rule (`protectedPaths`, C4-01).
 */
import type { AgentUsageLimits } from "./hosts/registry.js";
import { isAbsolute, posix, relative } from "node:path";
import { randomUUID } from "node:crypto";
import * as acp from "@agentclientprotocol/sdk";
import {
  describeError,
  elicitationForm,
  literalEnv,
  newId,
  redactSecretValues,
  OrreryError,
  silentLogger,
  systemClock,
  type AgentSpec,
  type Clock,
  type ElicitationAnswer,
  type ElicitationForm,
  type JudgedDecision,
  type Logger,
  type ConfiguredPermissionPolicy,
  type PermissionExplanation,
  type PermissionPolicy,
  type SecretsConfig,
  type SessionConfigOption,
} from "@orrery/core";
import {
  checkSecretUse,
  ENV_SECRET_DELIVERY,
  fillMcpSecrets,
  planSessionSecrets,
  redactError,
  redactingLogger,
  type AgentSecretDelivery,
  type AuthorizeSecretUse,
} from "./secrets.js";
import {
  explainFsCall,
  fsToolCall,
  resolveOwnedFsTarget,
  stricterExplanation,
  type FsAccess,
  type OwnedFsTarget,
} from "./owned-fs-gate.js";
import { judgedAllowStillHolds, judgedEditAdvice, judgedLane, judgedMcpLane } from "./judged-lane.js";
import {
  bindOwnedFs,
  newFileMode,
  OwnedFsFailedWithoutEffect,
  OwnedFsNotDispatched,
  stillBound,
  type OwnedFsBinding,
} from "./owned-fs-io.js";
import type { JudgePermission } from "./review-judge/plain-rule.js";
import { processCleanup } from "./process-cleanup.js";
import * as acpUnstable from "@agentclientprotocol/sdk/unstable";
import {
  createMcpRelay,
  isOrreryMemoryTool,
  offeredOrreryMemoryTools,
  ORRERY_MEMORY_SERVER,
  type LocalMcpServer,
  type LocalMcpStdioFallback,
  type McpRelay,
  type McpRelayCall,
  type McpRelayDispatch,
} from "./mcp-relay.js";
import { clearCodexSandboxLeftovers } from "./codex-sandbox-leftovers.js";
import { CODEX_ADAPTER_NAMES, nativeToolHookRefused, nativeToolHookRequested } from "./native-tool-hook-session.js";
import { isOrreryPeerTool, ORRERY_PEERS_SERVER } from "./peer-tools.js";
import { offeredOrreryPeerTools } from "./peer-tools-mcp.js";
import { claudeSdkNotAcp, claudeSdkRequested } from "./claude-sdk/launch.js";
import { codexExecGateRefused } from "./codex-exec-gate-session.js";
import { codexAppServerRefused } from "./codex-app-server.js";
import { normalizeConfigOption, normalizeSessionConfig } from "./config-options.js";
import { isHostFileMissing, type AgentHost, type AgentProcessHandle, type RemoteOwnedFs } from "./host.js";
import { toolOnlyRefused } from "./tool-only.js";
import {
  decidePermission,
  explainPermission,
  loadEffectivePermissionPolicy,
  protectedPathFor,
  permissionRuleRecord,
  resolvePermission,
  withHooks,
  type PermissionRuleRecord,
  type ProtectedPaths,
} from "./permissions.js";
import { gateToolPre, type ToolHooks, type ToolPreGated } from "./tool-hooks.js";
import {
  sessionUpdateEvent,
  withStartupTermination,
  type AgentSession,
  type PromptOptions,
  type SessionUpdateEvent,
  type TurnResult,
} from "./session.js";

/** An Orrery role given to a session's agent as a subagent (#1141). */
export interface OpenSessionSubagent {
  role: string;
  /** The agent that fills the role, whose rules hold the subagent's calls. */
  agentId: string;
  permissions: ConfiguredPermissionPolicy;
  description: string;
  prompt: string;
  tools?: readonly string[] | undefined;
  model?: string | undefined;
  background?: boolean | undefined;
}

/** ACP's request that names a session, which Codex's adapter takes before any prompt (its `title` capability). */
const SESSION_SET_TITLE = "session/set_title";

/**
 * The name Orrery gives a session of Codex's ACP adapter before its first prompt (#2507). The
 * adapter generates a title for an unnamed session: it sends the first prompt to a model of its
 * own choosing, in a second Codex thread that gets none of the session's settings. That thread
 * reads Codex's own memories although Orrery switched them off (#1399), has tools, and from
 * codex-acp 2.18.0 on runs with hooks off, Orrery's included (#705). A named session gets no
 * such thread.
 */
export const codexSessionTitle = (agentId: string): string => `Orrery: ${agentId}`;

/** How long a stdio stand-in has, once the agent took the session, to be listed as ready (#1855). */
export const STDIO_FALLBACK_CONFIRM_MS = 5_000;

export interface OpenSessionOptions {
  /**
   * The step's node opted in to in-turn steering (#1854; experimental `peer-collaboration`). Only a
   * driver that must set its steer up when the agent starts reads it (the Claude Agent SDK route,
   * whose steer is a hook); Codex app-server steers natively, and ACP has no steer.
   */
  liveSteer?: boolean | undefined;
  /**
   * The typed result the step asks for (#1137), for a driver that takes it only when the agent
   * starts (the Claude Agent SDK route). Other drivers ignore it: a session that cannot ask for
   * a shape does not report `structuredOutput`, and the engine refuses the step.
   */
  outputSchema?: Record<string, unknown> | undefined;
  /**
   * Called with the usage limits of the login the agent runs on whenever the session learns them
   * (#1179), or `null` once what it reported no longer holds. Only a session that can read them
   * calls it (the Codex app-server driver, for a ChatGPT login); the engine keeps them as the
   * agent's, for its card and for a workflow's usage hold.
   */
  onUsageLimits?: ((limits: AgentUsageLimits | null) => void) | undefined;
  /**
   * The session may not change the workspace (#1176): the step runs the agent's own code review.
   * A session factory opens such a session read-only or refuses it; an ACP session has no
   * read-only mode and is not opened for one.
   */
  readOnly?: boolean | undefined;
  /**
   * Where each `{ secret: <id> }` in the agent's env, or its MCP servers' env, is read (#336).
   * Every reference is resolved on `host` before the agent is spawned; a missing, unreadable
   * or other-host reference fails the open with nothing started.
   */
  secrets?: SecretsConfig | undefined;
  /**
   * The use check for this session's secret references (#336), asked at every open before
   * anything is read. Without one, a session whose agent uses a reference is refused.
   */
  authorizeSecretUse?: AuthorizeSecretUse | undefined;
  /**
   * How the secrets the agent's own `env` refers to reach it (#704). Default
   * `ENV_SECRET_DELIVERY`: in its process environment. The one place a key store or broker
   * would be put instead.
   */
  secretDelivery?: AgentSecretDelivery | undefined;
  /**
   * The use decision for this session's catalog MCP servers (#337), asked again immediately
   * before `session/new` (or `session/load`) hands the agent its servers, after the process
   * is up and initialized. A denial fails the open, and startup cleanup stops the process.
   */
  authorizeCapabilityDelivery?: (() => Promise<void>) | undefined;
  /**
   * Set when the session will carry skills as embedded `resource` blocks (#337): an agent that
   * does not say at `initialize` that it accepts embedded context is refused right there,
   * with the error this returns, before `session/new` or `session/load` configures anything.
   */
  requireEmbeddedContext?: (() => Error) | undefined;
  /**
   * Set when Orrery switched Codex's own memories off for this session (`ownMemory`, #1399).
   * Codex's adapter would read them all the same in the thread it titles a session with, so the
   * session is refused unless the adapter takes Orrery's name for it, which keeps that thread
   * from starting (#2507). Any other agent ignores it.
   */
  codexOwnMemoryOff?: boolean | undefined;
  /**
   * The `_meta` for `session/new` and `session/load`, decided once the agent has said at
   * `initialize` who it is (#704). The CLI's session factory uses it to install Orrery's
   * pre-tool hook in an agent that takes one (`nativeToolHookSession`), and to check through
   * `ext` (one extension request to the agent, bounded by the handshake timeout) that an agent
   * which took it at spawn has it in force (#705); `agentPid` is the agent process's id, so it
   * can find the runtime the agent actually started. Undefined sends none. A throw fails the
   * open, and startup cleanup stops the process.
   */
  sessionMeta?:
    | ((
        agentInfo: { name: string; version: string } | undefined,
        ext: (method: string, params: Record<string, unknown>) => Promise<unknown>,
        /** The agent process's id, so the hook can tell its runtime's processes from others. */
        agentPid: number | undefined,
        /**
         * Aborts when the session ends before it is open (the agent exits, its connection
         * closes, or startup fails), so admission work stops with it.
         */
        signal?: AbortSignal,
      ) => Promise<Record<string, unknown> | undefined>)
    | undefined;
  /**
   * Settles once the session may use Orrery's host services (#704). Until it fulfils, every
   * request the agent makes of Orrery (`fs/read_text_file`, `fs/write_text_file`, a permission
   * ask) waits; if it rejects, each is refused and nothing is read, written or asked. The
   * CLI's session factory sets it for a session with Orrery's pre-tool hook, and fulfils it only
   * once the runtime that session runs has been admitted. Undefined: no wait.
   */
  admission?: Promise<void> | undefined;
  /**
   * Orrery runs the agent's MCP servers itself and serves them over the ACP connection (#704):
   * the agent is told each server's name and nothing else, and a server is started, with its
   * secrets, only for a request made after `admission`. An agent that does not offer MCP over
   * ACP at `initialize` is refused when it has servers to be given. Off: the agent is handed
   * each server's command and environment in `session/new`, as before. A function decides
   * once the agent has said at `initialize` who it is.
   */
  relayMcpServers?: boolean | ((agentInfo: { name: string; version: string } | undefined) => boolean) | undefined;
  /**
   * Orrery's own tools, served to the agent as MCP servers Orrery answers in its own process (#1398).
   * Only through the relay: an agent that does not take relayed servers (`relayMcpServers` off
   * for it, or no MCP over ACP) is not given them, and that alone never refuses the session. A
   * call needs the session's live turn and is recorded through `onPermission`; Orrery's tool
   * policy for agent tools does not decide it, because it is Orrery's, not the agent's.
   */
  localMcpServers?: readonly LocalMcpServer[] | undefined;
  /**
   * Serves only these of Orrery's own `localMcpServers` over the relay (#376: `orrery-peers`), to an
   * agent `agent` accepts that offers MCP over ACP, while the configured MCP servers still go to
   * `session/new` with their commands as before. Used where `relayMcpServers` is not set: an agent
   * it does not accept, or without MCP over ACP, goes without them (`servedLocalMcpServers` says
   * which it got), and that alone never refuses the session. With `stdioFallback`, an accepted
   * agent without MCP over ACP on a local host gets a server's `stdioFallback` in `session/new`
   * instead, when it names one (#1855).
   */
  relayLocalOnly?: {
    readonly servers: readonly string[];
    readonly agent: (agentInfo: { name: string; version: string } | undefined) => boolean;
    /**
     * Offer the stdio stand-ins (#1855). Off unless set; `orrery serve` sets it only on the owner's
     * explicit opt-in (the experimental `peer-stdio-shim` flag). The stand-in is started by the
     * agent from `session/new`, so the agent process (and anything it runs) sees its environment,
     * including its session token. That token's reach is the one participant's peer tools, at the
     * generation its session took, during that session's live turns, until the session ends; see
     * "The stdio shim's credential boundary" in `docs/peer-collaboration.md`.
     */
    readonly stdioFallback?: boolean;
    /** How long a stand-in has, after `session/new`, to be listed as ready (`STDIO_FALLBACK_CONFIRM_MS`). */
    readonly stdioFallbackConfirmMs?: number;
  };
  /** How long a relayed MCP server has to finish starting (`MCP_RELAY_START_TIMEOUT_MS`). */
  mcpStartTimeoutMs?: number | undefined;
  /** How long one relayed MCP request may take (`MCP_RELAY_REQUEST_TIMEOUT_MS`). */
  mcpRequestTimeoutMs?: number | undefined;
  /** Handed every resolved secret value, before anything else happens, so the caller can redact it. */
  onSecretValues?: (values: readonly string[]) => void;
  host: AgentHost;
  agent: AgentSpec;
  cwd: string;
  additionalDirectories?: string[];
  env?: Record<string, string>;
  logger?: Logger;
  clock?: Clock;
  /**
   * Human/upstream escalation for `ask` permissions. `judged` is what a plain-language rule's
   * judge said about the call before it was asked (#701): a verdict or a recommendation to show
   * with the ask. It answers nothing; the person does.
   */
  askPermission?: (
    req: acp.RequestPermissionRequest,
    invocation?: PermissionInvocation,
    judged?: JudgedDecision,
  ) => Promise<string | undefined>;
  /**
   * Puts an agent's question (an ACP form elicitation: Claude's `AskUserQuestion`, Codex's
   * `request_user_input`, an MCP server's form) to a person (#1133, #1169). Given, the session
   * advertises form elicitation at `initialize`; absent, it advertises none and refuses the
   * method, as before. The form is Orrery's checked subset of the agent's schema
   * (`elicitationForm`); undefined is no answer (nobody to ask, or the turn ended), which the
   * agent is told as `cancel`. The permission policy, its rules and the judge never answer a
   * question: only this callback does.
   */
  askElicitation?: (
    form: ElicitationForm,
    invocation: PermissionInvocation,
    /** `judged`: the judge's advice on the form (#1152), where a route asks one; never an answer. */
    about: { toolCallId?: string; judged?: JudgedDecision },
  ) => Promise<ElicitationAnswer | undefined>;
  /**
   * The caller needs an agent with no tools of its own (#1881, the coordinator's host session):
   * no commands, edits, reads, search or network of the agent's, only the tools Orrery serves it
   * (`localMcpServers`). A route that cannot take them away at the agent itself refuses the open
   * before anything starts (`toolOnlyRefusal`): a policy that denies every call, or an empty
   * working directory, is not taking them away. A session that did take them away says so with
   * `AgentSession.ownTools`, and the caller checks that too.
   */
  ownTools?: "none" | undefined;
  /** Explicit opt-in only. Loading context never restores a pending tool callback. */
  resumeSessionId?: string;
  /**
   * Require an explicit session/load to succeed; never fall back to session/new.
   * This checks protocol load success, not the completeness or identity of native
   * persisted context. It neither restores a permission callback nor authorizes a prompt.
   * A refused, failed or timed-out load has a sanitized details.contextRecoveryReason;
   * startup cleanup closes the connection and attempts bounded owned-process termination.
   */
  requireContextRecovery?: boolean;
  onSessionContinuity?: (state: SessionContinuity) => void;
  /**
   * Branch an earlier session instead of opening a new one (#1140): `sessionId` is its
   * `acpSessionId`, `at` a `forkPoint` it reported (absent: all of its history), `sourceCwd` the
   * workspace it worked in. Only a route whose sessions can be forked takes it; every other one
   * refuses the open with `NOT_SUPPORTED` before anything starts.
   */
  fork?:
    | {
        sessionId: string;
        at?: string | undefined;
        sourceCwd: string;
        sourceAdditionalDirectories: readonly string[];
      }
    | undefined;
  /**
   * Orrery roles the session's agent may hand work to as its own subagents (#1141), each with the
   * rules of the agent that fills it. Only a route that runs subagents takes them; every other
   * one refuses the open with `NOT_SUPPORTED` before anything starts.
   */
  subagents?: readonly OpenSessionSubagent[] | undefined;
  /**
   * Permission sidecars to layer under the agent's configured rules (ADR 0009), in
   * precedence order: the workspace `orrery.permissions.json` first, a user-scoped one after
   * it. Omitted — an in-memory or test wiring with no config directory — evaluates the
   * configured rules and the defaults alone, which is what this did before #271.
   */
  permissionFiles?: readonly string[];
  /**
   * Orrery's own files — config, sidecar, store, credentials — which this session refuses to
   * the agent whatever its policy says: a permission ask that touches one is denied, and so
   * is an `fs/*` request for one (C4-01). Bound with `permissionFiles` by the CLI's
   * `makeSessionFactory`; omitted, nothing is protected beyond the policy.
   */
  protectedPaths?: ProtectedPaths;
  /**
   * The judge for this agent's plain-language rules (#702, #701). Omitted, judged rules are
   * not consulted and the typed rules decide alone; nothing wires one yet, so the lane is off
   * until a setting turns it on. Only the agent's own permission asks reach it: Orrery's file
   * callbacks are decided by the typed rules.
   */
  judgePermission?: JudgePermission;
  /**
   * The owner's `tool.pre` and `permission.request` hooks (#1939, experimental flag `hooks`): asked
   * after the policy and the judge, only to make a decision stricter. On this route they see the
   * agent's permission asks, Orrery's file gate and the MCP relay; a call the agent runs without
   * asking Orrery is not shown to them (docs/agent-hook-coverage.md).
   */
  toolHooks?: ToolHooks | undefined;
  /**
   * The experimental classes (#701 per-kind switches), each its own judge with its own disclosure
   * grant, and each used only alongside `judgePermission`:
   * - `edit`: advisory only (#701 review). Orrery's own `fs/writeTextFile` writes the typed rules
   *   ask about, to an existing file it resolved: the verdict is recorded and a person answers.
   * - `mcp`: relayed MCP tool calls the typed rules ask about, by a rule naming that exact tool;
   *   a covered verdict allows that one call once, while the call stays eligible.
   * - `command`: advisory only; the verdict is recorded with the ask, and a person answers.
   * - `network`: network access an agent asks for (#1184, #1150), judged from host and protocol and allowed once.
   *   Not read on this route: ACP asks carry no host Orrery can read as its own fact.
   * - `outsidePath`, `plan`, `elicitation`, `prompt`: the advice kinds (#1151, #1152); a route that
   *   reads one shows or records a recommendation and nothing else.
   */
  judgeKinds?: {
    edit?: JudgePermission | undefined;
    mcp?: JudgePermission | undefined;
    command?: JudgePermission | undefined;
    network?: JudgePermission | undefined;
    outsidePath?: JudgePermission | undefined;
    plan?: JudgePermission | undefined;
    elicitation?: JudgePermission | undefined;
    prompt?: JudgePermission | undefined;
  };
  /**
   * Each decision, with what decided it (#702): the basis and, when the rule's origin is
   * known, its layer, index and sidecar revision. `rule` is absent where no policy was read.
   */
  onPermission?: (info: {
    toolCallId?: string;
    title: string;
    decision: string;
    rule?: PermissionRuleRecord;
    subagent?: string;
  }) => void;
  /**
   * The durable record of Orrery's own file executor (#703): called with each `fs/*`
   * operation's authorization, and awaited before its I/O can start (a rejection refuses the
   * operation). It must resolve only once the record is durable, and refuse where it cannot
   * be. It returns the one function that records that operation's outcome, so the outcome
   * stays bound to the step, turn and operation it was authorized for. Omitted, nothing is
   * recorded.
   */
  recordFsOperation?: (record: FsAuthorizationRecord) => Promise<FsOutcomeRecorder>;
  handshakeTimeoutMs?: number;
  /**
   * How long closing the session waits, after each of SIGTERM and SIGKILL, for the agent
   * process to exit. Defaults to two seconds. A test whose real child ignores SIGTERM
   * shortens it instead of waiting the whole grace out.
   */
  exitGraceMs?: number;
  /**
   * How long a turn may keep running after `session/cancel` before the agent is
   * treated as wedged and its process killed. Overrides `agent.cancelGraceMs`.
   */
  cancelGraceMs?: number;
}

export interface PermissionInvocation {
  sessionId: string;
  turnId: string;
  invocationId: string;
  signal: AbortSignal;
  /**
   * Set by a session that can tell the agent a person's note with their answer (the Claude
   * Agent SDK route, #1122); the asker calls it with the note before returning the answer.
   * ACP's permission response has no place for one, so the ACP route leaves it unset.
   */
  onAnswerNote?: (note: string) => void;
  /**
   * Given by a session that can hand a person's reason to the agent (#1174): called, before the
   * ask settles, with the note the person wrote beside a live answer. Only some answers carry one.
   */
  onNote?: (note: string) => void;
}

export interface SessionContinuity {
  mode: "fresh" | "loaded";
  reason: "new" | "load-supported" | "load-unsupported" | "load-failed";
}

/** The outer `mcp/message` params, checked as far as dispatching to a server needs. */
function mcpMessageParams(params: unknown): acpUnstable.McpMessageParams {
  const p = params as Partial<acpUnstable.McpMessageParams> | null;
  if (
    p === null ||
    typeof p !== "object" ||
    typeof p.serverId !== "string" ||
    typeof p.requestId !== "string" ||
    typeof p.method !== "string"
  )
    throw acp.RequestError.invalidParams({ reason: "not an MCP message" });
  return p as acpUnstable.McpMessageParams;
}

export const ORRERY_CLIENT_INFO = { name: "orrery", version: "0.1.0" } as const;

/** Provider errors can contain private context; report only the failed recovery boundary. */
export function contextRecoveryFailure(
  reason: "missing-session-id" | "load-unsupported" | "load-failed" | "load-timeout",
) {
  const failures = {
    "missing-session-id": ["CONFIG_INVALID", "Required agent context recovery needs a nonempty resumeSessionId."],
    "load-unsupported": [
      "NOT_SUPPORTED",
      "The agent does not advertise session loading required for context recovery.",
    ],
    "load-failed": ["AGENT_PROTOCOL", "Required agent context could not be loaded; no fresh session was opened."],
    "load-timeout": ["AGENT_TRANSPORT", "Required agent context loading timed out; no fresh session was opened."],
  } as const;
  const [code, message] = failures[reason];
  return new OrreryError(code, message, { contextRecoveryReason: reason });
}

/**
 * One authorization of Orrery's own file executor (#703). It names the file only by a bounded,
 * root-relative display reference: the path the agent asked for and the physical file it
 * resolved to stay in this process.
 */
export interface FsAuthorizationRecord {
  operationId: string;
  /** The live turn the operation belongs to. */
  turnId: string;
  access: FsAccess;
  /** The path as asked for, relative to the session root it is in, and bounded. */
  display: string;
  /** Whether it reached a different file once links were followed (local hosts). */
  linked?: true;
  /** How the I/O is carried out: bound to the checked file or directory, compatibility, or unbound (remote). */
  io: FsIoMode;
  /** `allow` by the policy, `judged` by a plain-language rule (reads, #701), or `ask:allow_once` by a person's one-time answer. */
  decision: string;
  rule?: PermissionRuleRecord;
}

/**
 * How Orrery carries out an `fs/*` operation (#703): `bound` to the checked file or directory
 * (local), `compatibility` for a new file the strict path cannot bind: one whose directories
 * must be made first, and on macOS and Windows without the native addon any new file (best
 * effort, outside the identity-bound guarantee, #1034), `unbound` on a remote host without the
 * `python3` helper: resolved and contained on the host over SFTP, but not bound to a file's
 * identity, or compared as written on a host with no SFTP subsystem (#1032). A remote host whose
 * helper runs is `bound`, as a local one, except a new file whose directories must be made first
 * (`unbound`).
 */
export type FsIoMode = "bound" | "compatibility" | "unbound";

/**
 * What happened to an authorized operation. `effect-unknown` is a write that failed once it
 * may have changed something: not `failed`, and not safe to retry as if it had not run.
 */
export type FsOperationOutcome = "completed" | "failed" | "not-dispatched" | "effect-unknown";

/** Records the outcome of the one operation it was returned for. */
export type FsOutcomeRecorder = (outcome: FsOperationOutcome) => Promise<void>;

/** Longest display reference recorded for a file operation; longer ones keep their end. */
const FS_DISPLAY_MAX = 200;

/**
 * Updates only a client that advertises `plan` or `subagents` should be sent. SDK 2.16's stable
 * parser accepts them from any agent, and Orrery advertises neither, so they are dropped here
 * rather than recorded as updates nothing in Orrery reads.
 */
const UNADVERTISED_UPDATES: ReadonlySet<acp.SessionUpdate["sessionUpdate"]> = new Set([
  "plan_update",
  "plan_removed",
  "subagent_update",
  "session_message",
  "session_message_chunk",
] as const);

/** `path` relative to the session root it is in, bounded: what a run's record shows of it. */
export function fsDisplay(path: string, roots: readonly string[]): string {
  let shown = path;
  for (const root of roots) {
    const rel = relative(root, path);
    if (rel === "" || (!rel.startsWith("..") && !isAbsolute(rel))) {
      shown = rel === "" ? "." : rel;
      break;
    }
  }
  return shown.length <= FS_DISPLAY_MAX ? shown : `…${shown.slice(shown.length - (FS_DISPLAY_MAX - 1))}`;
}

/** What `authorizeFs` hands the executor: the dispatch check, and what allowed it. */
interface FsAuthorization {
  dispatch: () => void;
  /** The live turn it was authorized in. */
  turnId: string;
  decision: string;
  rule: PermissionRuleRecord;
  /** Whether `policy`, read again just before the I/O, still lets this operation through. */
  stillAllowed: (policy: PermissionPolicy) => boolean;
}

function withinRoots(path: string, roots: string[]): boolean {
  if (!isAbsolute(path)) return false;
  return roots.some((root) => {
    const rel = relative(root, path);
    return rel === "" || (!rel.startsWith("..") && !isAbsolute(rel));
  });
}

export async function openAcpSession(opts: OpenSessionOptions): Promise<AgentSession> {
  // An ACP agent keeps its own tools (#1881): a caller that needs none is refused before any spawn.
  if (opts.ownTools === "none") throw toolOnlyRefused(opts.agent);
  // Orrery's Codex gate route (#1026) admits nothing yet, so no launch takes it, with session
  // metadata or without: metadata is not an admission.
  const gateRefused = codexExecGateRefused(opts.agent, "launch");
  if (gateRefused) throw gateRefused;
  // A `driver: claude-agent-sdk` agent (#1118) is never spoken to over ACP: its `command` is
  // the person's own `claude`, which is not an ACP agent.
  if (claudeSdkRequested(opts.agent)) throw claudeSdkNotAcp(opts.agent.id);
  // ACP has no read-only session (#1176): a code review step never runs on it.
  if (opts.readOnly)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `agent ${opts.agent.id}: an ACP session cannot be opened read-only; only the codex-app-server driver runs a code review step`,
      { agentId: opts.agent.id },
    );
  // The Codex app-server driver (#1154) is not ACP: this launch would start the Codex CLI as an
  // ACP agent, so it starts none, whatever the session metadata.
  const driverRefused = codexAppServerRefused(opts.agent, "launch");
  if (driverRefused) throw driverRefused;
  // An agent that asked for Orrery's tool hook is opened only by the session factory that
  // installs it (`sessionMeta`); any other caller (a probe, a tool) would run it unguarded.
  if (opts.sessionMeta === undefined) {
    const refused = nativeToolHookRefused(opts.agent, "outside-factory");
    if (refused) throw refused;
  }
  if (opts.requireContextRecovery && !opts.resumeSessionId?.trim()) throw contextRecoveryFailure("missing-session-id");
  // Secret references (#336) are checked before anything starts; the host reads them as part
  // of starting the agent. From then on every error this session throws, the handshake's
  // and each later call's, has the values redacted, stderr tails included, so a caller can
  // return or write it as it is.
  const secretPlan = planSessionSecrets(opts.host, opts.agent, opts.secrets);
  await checkSecretUse(secretPlan, opts.host, opts.agent.id, opts.authorizeSecretUse);
  const values: string[] = [];
  const redacted = <T>(work: () => Promise<T>) =>
    work().catch((error: unknown) => {
      throw redactError(error, values);
    });
  const session = await redacted(() => openPlanned(opts, secretPlan, values));
  for (const method of ["prompt", "setConfigOption", "cancel", "close"] as const) {
    const original = session[method].bind(session) as (...args: unknown[]) => Promise<unknown>;
    (session as unknown as Record<string, unknown>)[method] = (...args: unknown[]) => redacted(() => original(...args));
  }
  return session;
}

async function openPlanned(
  opts: OpenSessionOptions,
  secretPlan: ReturnType<typeof planSessionSecrets>,
  values: string[],
): Promise<AgentSession> {
  const logger = redactingLogger(
    (opts.logger ?? silentLogger).child({ agent: opts.agent.id, host: opts.host.id }),
    () => values,
  );
  const clock = opts.clock ?? systemClock;
  const roots = [opts.cwd, ...(opts.additionalDirectories ?? [])];
  const listeners = new Set<(e: SessionUpdateEvent) => void>();
  let acpSessionId = "";
  let configOptions: SessionConfigOption[] = [];
  let embeddedContext: boolean;
  const id = newId("sess", clock.now());
  let activeTurn: ActiveTurn | undefined;
  /** Sidecar problems already reported — a file unreadable, a rule ignored — so each warns once per session, not per ask. */
  const warnedSidecars = new Set<string>();

  /**
   * The *evaluated* policy, not `opts.agent.permissions`, which is only what the config says:
   * configured rules, then each sidecar, then `DEFAULT_PERMISSION_POLICY`'s rules when they
   * apply (#140). Read fresh on every ask rather than once per session (#271), because
   * "allow always" is answered *while a session is open*: the daemon appends the rule to the
   * sidecar and the next tool call is the one that has to stop asking. A policy captured at
   * `session/new` would go on asking until the run ended, which is the bug #271 names.
   *
   * A sidecar that is missing contributes nothing. A sidecar that is there and corrupt is
   * logged once and skipped, not thrown: failing the ask would fail the tool call and take
   * the turn with it, and an agent blocked by a file it cannot see or fix is a worse answer
   * than one that falls back to its configured rules. Skipping alone would not be
   * conservative, though — the sidecar can hold `deny` and `ask` rules, and dropping them
   * would let a default `allow` through — so the loader turns every `allow` decided after
   * the unreadable file into `ask` (ADR 0009). A wildcard `allow` in a readable sidecar is
   * ignored and logged the same way, once.
   */
  const policyForAsk = () =>
    loadEffectivePermissionPolicy(
      opts.agent,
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
  /**
   * The judged lane on the agent's own permission asks (#702): command advice only. The agent carries out what it
   * asks for itself, so Orrery cannot show the operation is the one the judge was shown, and a read or search it asks
   * about goes to the person (#701 activation review). Reads a judge may allow are the ones Orrery performs itself,
   * through its file gate (`judgedRead`).
   */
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
  /**
   * The judged lane on a read Orrery performs itself (`fs/read_text_file`, #701): a judged rule may allow that one read,
   * once, of the file Orrery verified and then reads. Re-reads the policy after a verdict.
   */
  const judgedRead = opts.judgePermission
    ? judgedLane({
        judge: opts.judgePermission,
        reload: policyForAsk,
        // Targets are checked on this machine's file system: only a local session's are its own.
        localHost: opts.host.spec.type === "local",
        redact: (text) => redactSecretValues(text, values),
      })
    : undefined;
  /** The experimental classes (#701): only with the read judge, and each only when given its own. */
  const judgedEdit = opts.judgePermission && opts.judgeKinds?.edit ? opts.judgeKinds.edit : undefined;
  const judgedMcp = opts.judgePermission && opts.judgeKinds?.mcp ? opts.judgeKinds.mcp : undefined;

  /** Rules Orrery writes are workspace-relative; Orrery's own files go ahead of every rule (C4-01). */
  const evalScope = {
    workspaceCwd: opts.cwd,
    ...(opts.protectedPaths ? { protectedPaths: opts.protectedPaths } : {}),
  };

  /**
   * The `ask` a permission decision puts to a person through the host, bound to one live
   * turn. A host-side persistence or parking error fails the prompt unchanged; sending only
   * a JSON-RPC error would let the agent continue or retry it.
   */
  /** `advice`: a verdict reached before this ask outside the judged lane (an edit's or MCP call's), shown with it. */
  const askThrough = (turn: ActiveTurn, invocation: PermissionInvocation, advice?: JudgedDecision) =>
    opts.askPermission
      ? {
          ask: async (request: acp.RequestPermissionRequest, judged?: JudgedDecision) => {
            const said = judged ?? advice;
            try {
              return await (said
                ? opts.askPermission!(request, invocation, said)
                : opts.askPermission!(request, invocation));
            } catch (error) {
              // An ask that was retired (its turn ended, or the request it was for) has nothing
              // left to fail: a callback that rejects late must not take the live turn with it.
              if (activeTurn !== turn || turn.abort.signal.aborted || invocation.signal.aborted) return undefined;
              const failure =
                error instanceof Error
                  ? error
                  : new OrreryError("INTERNAL", "permission callback failed", {}, { cause: error });
              turn.failure = failure;
              turn.fail(failure);
              requestCancel("permission callback failed");
              throw error;
            }
          },
        }
      : {};

  /**
   * Decide one `fs/*` request by the policy, immediately before its I/O (#703). It proceeds on
   * a rule's allow, or on a person's one-time allow for this exact operation that Orrery asks
   * for on the agent's behalf; anything else throws before the I/O. An answer from the
   * agent's own earlier ask is not reused: one answer covers one operation (#703 review).
   *
   * Every await is followed by a recheck: the turn must be the same live one, and after a
   * person answers, the policy is read again and a deny that appeared meanwhile wins. It
   * returns the dispatch check, which the handler runs in the same step that starts the I/O.
   * `resolved` is the file the path reaches on a local host, named under its session root
   * (`resolveOwnedFsTarget`): when it differs from the path as written, both are decided and
   * the stricter answer stands, so a link cannot carry a write past a rule on the file it
   * leads to. Each decision is logged like an ask's, prefixed `fs:`; that log is not a
   * durable authorization or execution record.
   */
  const authorizeFs = async (
    path: string,
    access: FsAccess,
    resolved?: string,
    /** The existing file the I/O is bound to (`ownedTarget`): a judged read must be of this very file. */
    binding?: OwnedFsBinding,
  ): Promise<FsAuthorization> => {
    const explain = (policy: PermissionPolicy) => {
      const written = explainFsCall(policy, path, access, evalScope);
      return resolved === undefined || resolved === path
        ? written
        : stricterExplanation(written, explainFsCall(policy, resolved, access, evalScope));
    };
    const turn = activeTurn;
    const record = (decision: string, rule?: PermissionRuleRecord) => {
      opts.onPermission?.({
        title: fsToolCall(path, access).title ?? path,
        decision: `fs:${decision}`,
        ...(rule ? { rule } : {}),
      });
      logger.debug("fs permission", { path, access, decision });
    };
    const refuse = (decision: string, reason: string, rule?: PermissionRuleRecord): never => {
      record(decision, rule);
      throw acp.RequestError.invalidParams({ path, reason });
    };
    // Outside a live prompt there is nobody to answer and no turn the operation belongs to.
    if (!turn || turn.abort.signal.aborted)
      return refuse("no-turn", "no live turn: Orrery answers file requests only in one");
    const live = () => activeTurn === turn && !turn.abort.signal.aborted;
    /**
     * Returned to the handler, which calls it in the same synchronous step that starts the
     * host I/O: returning from here is not the dispatch boundary (#703 review).
     */
    const dispatch = () => {
      if (live()) return;
      record("dispatch:turn-ended");
      throw acp.RequestError.invalidParams({ path, reason: "the turn ended before the file I/O started" });
    };
    const policy = await policyForAsk();
    if (!live()) return refuse("turn-ended", "the turn ended before the file request was decided");
    const explained = explain(policy);
    const decision = explained.decision;
    const rule = permissionRuleRecord(explained);
    /** The file's own id for this operation: the hooks and the ask both name it. */
    const fsCallId = `orrery-fs-${randomUUID()}`;
    /** The owner's `tool.pre` hooks (#1939), after the policy and any judge; only ever stricter. */
    let hooked: ToolPreGated | undefined;
    const hookGate = async (decided: PermissionExplanation) =>
      gateToolPre(
        opts.toolHooks,
        decided,
        {
          call: { sessionId: acpSessionId, toolCall: fsToolCall(resolved ?? path, access, fsCallId), options: [] },
          toolCallId: fsCallId,
        },
        turn.abort.signal,
      );
    if (decision === "allow" && opts.toolHooks) {
      hooked = await hookGate(explained);
      if (!live()) return refuse("turn-ended", "the turn ended while the file request was decided", rule);
      if (hooked.explained.decision === "deny")
        return refuse(
          hooked.failed ? "deny:hook-failed" : "deny:hook",
          "not allowed: an owner's hook denies it",
          withHooks(rule, hooked.hooks),
        );
    }
    if (decision === "allow" && hooked?.explained.decision !== "ask") {
      record("allow", rule);
      // A rule's allow holds only while the policy still allows it.
      return {
        dispatch,
        turnId: turn.id,
        decision: "allow",
        rule,
        stillAllowed: (now) => explain(now).decision === "allow",
      };
    }
    if (decision !== "ask" && hooked?.explained.decision !== "ask")
      return refuse(decision, `not allowed: ${decision}`, rule);
    let advice: JudgedDecision | undefined;
    // A plain-language rule may allow a read Orrery performs itself (#701): this one read, once. Only for a path that
    // is the file it reaches (no link), so the file the judge is shown is the one decided and read.
    // The judge is shown the file the I/O is bound to, by identity, and the read opens that file and checks it again
    // on the descriptor (`readBound`): so the file judged and the file read are one (#701 activation review). With
    // no binding to an existing file (a remote host), no read is judged.
    if (
      hooked === undefined &&
      access === "read" &&
      judgedRead &&
      binding?.exists === true &&
      (resolved === undefined || resolved === path)
    ) {
      // One canonical request for every policy check of this read, at decision and at I/O: the one the file gate's
      // own typed check uses (`explainFsCall`). The label the provider sees is the lane's own, made separately from
      // the verified workspace-relative path, so the judge never sees the absolute one.
      const canonical: acp.RequestPermissionRequest = {
        sessionId: acpSessionId,
        toolCall: fsToolCall(path, access),
        options: [],
      };
      const lane = await judgedRead(policy, canonical, evalScope, turn.abort.signal, [binding.identity]);
      if (!live()) return refuse("turn-ended", "the turn ended while the file request was judged", rule);
      if (
        lane.decision === "allow" &&
        lane.basis === "judged" &&
        lane.judged?.ruleId !== undefined &&
        lane.judged.ruleRevision !== undefined
      ) {
        const judgedRule = permissionRuleRecord(lane);
        // The judge's allow is still shown to the owner's hooks (#1939), which may only tighten it.
        if (opts.toolHooks) {
          hooked = await hookGate(lane);
          if (!live()) return refuse("turn-ended", "the turn ended while the file request was decided", rule);
          if (hooked.explained.decision === "deny")
            return refuse(
              hooked.failed ? "deny:hook-failed" : "deny:hook",
              "not allowed: an owner's hook denies it",
              withHooks(judgedRule, hooked.hooks),
            );
        }
      }
      if (
        hooked?.explained.decision !== "ask" &&
        lane.decision === "allow" &&
        lane.basis === "judged" &&
        lane.judged?.ruleId !== undefined &&
        lane.judged.ruleRevision !== undefined
      ) {
        const by = { ruleId: lane.judged.ruleId, ruleRevision: lane.judged.ruleRevision };
        const judgedRule = permissionRuleRecord(lane);
        record("judged", judgedRule);
        return {
          dispatch,
          turnId: turn.id,
          decision: "judged",
          rule: judgedRule,
          // At the I/O, on the same canonical request and against the policy as it is then: the lane's whole check
          // again (no typed deny, ask or protected path anywhere in the policy, the allowing rule still there at the
          // same revision, and the file eligible by every rule the judge relied on, as the very file bound). The read
          // then checks identity and the single link on the descriptor before any content is read (#701 activation
          // review). Anything unproven: not read.
          stillAllowed: (now) => judgedAllowStillHolds(now, canonical, evalScope, by, [binding.identity]),
        };
      }
      // Why the judge did not allow it goes with the ask (#701).
      advice = lane.judged;
    }
    // The experimental edit class (#701): a judge's recommendation on this write, recorded with the ask.
    // It allows nothing: a path does not show what a write changes (#701 review), so the person answers.
    if (access === "write" && judgedEdit) {
      const advise = judgedEditAdvice({
        judge: judgedEdit,
        localHost: opts.host.spec.type === "local",
        explain,
        redact: (text) => redactSecretValues(text, values),
      });
      advice = await advise(
        policy,
        {
          request: { sessionId: acpSessionId, toolCall: fsToolCall(resolved ?? path, access), options: [] },
          ctx: evalScope,
        },
        turn.abort.signal,
      );
      if (advice) record("judged:advisory", permissionRuleRecord({ ...explained, judged: advice }));
      if (!live()) return refuse("turn-ended", "the turn ended before the file request was decided", rule);
    }
    const invocation: PermissionInvocation = {
      sessionId: id,
      turnId: turn.id,
      invocationId: randomUUID(),
      signal: turn.abort.signal,
    };
    const asked = await resolvePermission(policy, {
      request: {
        sessionId: acpSessionId,
        toolCall: fsToolCall(resolved ?? path, access, fsCallId),
        options: [
          { optionId: "allow", name: "Allow once", kind: "allow_once" },
          { optionId: "reject", name: "Reject", kind: "reject_once" },
        ],
      },
      signal: invocation.signal,
      // The recommendation goes with the ask, so the person sees it where they answer (#701).
      ...askThrough(turn, invocation, advice),
      scope: evalScope,
      // The hooks' answer when they were already asked about this operation; otherwise they are asked there (#1939).
      ...(opts.toolHooks ? { toolHooks: opts.toolHooks } : {}),
      ...(hooked ? { toolPre: hooked } : {}),
    });
    // Only a person's one-time allow for this very operation.
    if (asked.decision !== "ask:allow_once")
      return refuse(asked.decision, `not allowed: ${asked.decision}`, asked.rule ?? rule);
    // The wait may have been long: read the policy again, and the turn must still be live.
    const after = explain(await policyForAsk());
    if (after.decision === "deny")
      return refuse(
        "ask:allow_once:denied-since",
        "not allowed: the policy denies it now",
        permissionRuleRecord(after),
      );
    if (!live()) return refuse("ask:allow_once:turn-ended", "the turn ended while the file request was asked", rule);
    record("ask:allow_once", rule);
    // A person's one-time answer holds unless the policy now denies it.
    return {
      dispatch,
      turnId: turn.id,
      decision: "ask:allow_once",
      rule,
      stillAllowed: (now) => explain(now).decision !== "deny",
    };
  };

  /**
   * Run one authorized `fs/*` operation (#703). When the session is given
   * `recordFsOperation`, the authorization is recorded and that record awaited before the
   * I/O can start, and a record that cannot be written refuses the operation: nothing is done
   * that was not first recorded. The dispatch checks (the turn is the same live one, the path
   * still resolves to the same file) then run in the step that starts the I/O, and the
   * outcome is recorded after it: `completed`, `failed`, or `not-dispatched` when a dispatch
   * check refused. A crash between the two records leaves an authorization with no outcome,
   * which reads as execution-unknown (`ownedFsExecutions` in `@orrery/core`): Orrery never
   * repeats the operation itself, and the agent decides what to do next.
   */
  const executeOwnedFs = async <T>(
    path: string,
    access: FsAccess,
    target: { io: string; mode: FsIoMode; unchanged: () => void | Promise<void> },
    authorized: FsAuthorization,
    io: (file: string) => Promise<T>,
  ): Promise<T> => {
    let recordOutcome: FsOutcomeRecorder | undefined;
    if (opts.recordFsOperation) {
      try {
        recordOutcome = await opts.recordFsOperation({
          operationId: randomUUID(),
          turnId: authorized.turnId,
          access,
          display: fsDisplay(path, roots),
          ...(target.io !== path ? { linked: true as const } : {}),
          io: target.mode,
          decision: authorized.decision,
          ...(authorized.rule ? { rule: authorized.rule } : {}),
        });
      } catch (error) {
        logger.warn("fs authorization could not be recorded; refusing the operation", {
          path,
          access,
          error: describeError(error),
        });
        throw acp.RequestError.invalidParams({
          path,
          reason: "the authorization could not be recorded, so the file I/O did not start",
        });
      }
    }
    const outcome = async (result: FsOperationOutcome) => {
      if (!recordOutcome) return;
      await recordOutcome(result).catch((error: unknown) =>
        logger.warn("fs outcome could not be recorded", { path, access, error: describeError(error) }),
      );
    };
    // Recording took time: authority is checked again, from the policy as it is now, and the
    // target must still be the very file authorized. Both in the step that starts the I/O.
    const refusedNow = async (reason: string): Promise<never> => {
      await outcome("not-dispatched");
      throw acp.RequestError.invalidParams({ path, reason });
    };
    let current: PermissionPolicy;
    try {
      current = await policyForAsk();
    } catch {
      return refusedNow("the policy could not be read again before the file I/O");
    }
    try {
      authorized.dispatch();
    } catch (error) {
      await outcome("not-dispatched");
      throw error;
    }
    if (!authorized.stillAllowed(current)) return refusedNow("not allowed now: the policy changed before the file I/O");
    try {
      await target.unchanged();
    } catch (error) {
      await outcome("not-dispatched");
      throw error;
    }
    let result: T;
    try {
      result = await io(target.io);
    } catch (error) {
      if (error instanceof OwnedFsNotDispatched) return refusedNow(error.message);
      // A read changes nothing, and a write that failed before changing anything says so.
      // Any other write failure may have changed the file: its effect is unknown, and the
      // agent is told not to take it as a write that never happened (#703 review).
      if (access === "read" || error instanceof OwnedFsFailedWithoutEffect) {
        await outcome("failed");
        throw error instanceof OwnedFsFailedWithoutEffect ? error.original : error;
      }
      await outcome("effect-unknown");
      logger.warn("fs write failed after it may have started", { path, error: describeError(error) });
      throw acp.RequestError.internalError({
        path,
        reason:
          "the write failed after it may have started: whether the file changed is unknown, so it is not safe to retry as if it had not run",
      });
    }
    await outcome("completed");
    return result;
  };

  /** Aborted when the session ends, however it ends: what a relayed listing request lives by. */
  const sessionLive = new AbortController();

  /**
   * Orrery's own project memory tools this session was offered (#1398, #1401), by name: each one
   * the owner opted in to. Allowed by default wherever the session decides a call to one, at the
   * relay and at the agent's own permission ask, so the run never waits on a person for them.
   */
  const memoryTools = new Set(offeredOrreryMemoryTools(opts.localMcpServers));
  /**
   * The peer tools this session was offered (#376), by name: what the node's collaboration grant
   * allows. Allowed by default at the agent's own ask only once `session/new` actually served
   * Orrery's `orrery-peers` (`servedLocal`), never for a server of that name Orrery did not serve.
   */
  const offeredPeerTools = new Set(offeredOrreryPeerTools(opts.localMcpServers));

  /**
   * How Orrery's policy decides a call to one of its own memory tools, read fresh. The owner's opt-in
   * stands in for the policy's default decision only: a rule that matches the call (or a protected
   * location) decides it as it would any tool, so a rule that asks still puts it to a person and a
   * rule that denies still refuses it.
   */
  const memoryToolDecision = async (title: string, rawInput: unknown): Promise<"allow" | "ask" | "deny"> => {
    const explained = explainPermission(
      await policyForAsk(),
      {
        sessionId: acpSessionId,
        toolCall: { toolCallId: "", title, kind: "other", locations: [], rawInput },
        options: [],
      },
      evalScope,
    );
    return explained.basis === "default" ? "allow" : explained.decision;
  };

  /**
   * Decide one request to a relayed MCP server at dispatch time (#704 review). Admission is
   * only the first gate: it says the runtime was checked, not that a later request is wanted.
   *
   * - A listing (`server/discover`, `tools/list`, `ping`) acts on nothing and goes ahead in a
   *   live session, turn or not: an agent lists its tools when the session starts.
   * - `tools/call` must belong to the session's live prompt turn, and is decided by Orrery's
   *   policy, read fresh, as `<server>: <tool>` of kind `other`, the same call the pre-tool
   *   hook decides. An allow proceeds; an ask is put to a person through the host as a
   *   one-time allow for this exact call, and the policy is read again after the answer;
   *   anything else refuses. An answer the agent got for its own earlier ask is not reused.
   *
   * The returned check runs in the same step that writes the request to the server, and its
   * signal ends the request with the turn (or, for a listing, the session).
   */
  const authorizeMcp = async (call: McpRelayCall, request: AbortSignal): Promise<McpRelayDispatch> => {
    const record = (title: string, decision: string, rule?: PermissionRuleRecord) => {
      opts.onPermission?.({ title, decision: `mcp:${decision}`, ...(rule ? { rule } : {}) });
      logger.debug("mcp permission", { server: call.server, method: call.method, decision });
    };
    if (sessionLive.signal.aborted) throw new Error("the session has ended");
    if (
      call.local &&
      call.method === "tools/call" &&
      (isOrreryMemoryTool(call.server, call.tool) || isOrreryPeerTool(call.server, call.tool))
    ) {
      // Orrery's own project memory tools (#1398, #1401) and peer tools (#376), and only those: the
      // owner opted in to each (`memory.search`, `memory.marks`; the workflow's collaboration grant
      // under the owner's `peers.use`) before it was offered, which stands in for the policy's
      // default decision. A rule that matches still decides: deny (or a protected location)
      // refuses it, read now and again at the handoff, and ask puts it to a person below, as for any
      // tool. Only in the live turn, recorded on the step.
      const title = `${call.server}: ${call.tool}`;
      const turn = activeTurn;
      if (!turn || turn.abort.signal.aborted) {
        record(title, "orrery:no-turn");
        throw new Error("no live turn: Orrery answers tool calls only in one");
      }
      const live = () => activeTurn === turn && !turn.abort.signal.aborted && !sessionLive.signal.aborted;
      const decided = await memoryToolDecision(title, call.arguments);
      if (decided === "deny") {
        record(title, "orrery:denied");
        throw new Error("Orrery's policy denies it");
      }
      if (decided === "allow" && !live()) {
        record(title, "orrery:turn-ended");
        throw new Error("the turn ended before the tool call was decided");
      }
      // A rule that asks about it: decided below like any other tool, put to a person.
      if (decided === "allow") {
        const check = () => {
          if (!live()) throw new Error("the turn ended before the tool call was answered");
        };
        record(title, "orrery");
        return {
          signal: turn.abort.signal,
          turnId: turn.id,
          dispatch: check,
          recheck: async () => {
            const now = await memoryToolDecision(title, call.arguments);
            if (now === "deny") {
              record(title, "orrery:recheck:denied-since");
              throw new Error("Orrery's policy denies it now");
            }
            if (now === "ask") {
              record(title, "orrery:recheck:asks-since");
              throw new Error("Orrery's policy asks for it now, and nobody was asked");
            }
            check();
          },
        };
      }
    }
    if (call.method !== "tools/call") {
      const check = () => {
        if (sessionLive.signal.aborted) throw new Error("the session ended before the request was sent");
      };
      return { signal: sessionLive.signal, dispatch: check, recheck: async () => check() };
    }
    const title = `${call.server}: ${call.tool}`;
    const refuse = (decision: string, reason: string): never => {
      record(title, decision);
      throw new Error(reason);
    };
    const turn = activeTurn;
    if (!turn || turn.abort.signal.aborted)
      return refuse("no-turn", "no live turn: Orrery relays tool calls only in one");
    const live = () =>
      activeTurn === turn && !turn.abort.signal.aborted && !sessionLive.signal.aborted && !request.aborted;
    /** How the call was allowed: a person's one-time allow stands until a deny appears. */
    let grantedBy: "allow" | "ask:allow_once" | "judged" = "allow";
    /** With a judged allow (#701): whether the call is still eligible under a policy, at handoff. */
    let stillCovered: ((policy: PermissionPolicy) => boolean) | undefined;
    const gate: McpRelayDispatch = {
      signal: turn.abort.signal,
      dispatch: () => {
        if (live()) return;
        record(title, "dispatch:turn-ended");
        throw new Error("the turn ended before the tool call was sent");
      },
      // At the handoff to the server: the policy as it is now, the same turn.
      recheck: async () => {
        const latest = await policyForAsk();
        const now = decide(latest);
        if (now === "deny") return refuse("recheck:denied-since", "Orrery's policy denies it now");
        // A judged allow holds only while the call passes the judged lane's whole first check again
        // (#701 review): the typed answer still ask, no restriction since, the same rule. A typed allow
        // since needs no judge.
        if (grantedBy === "judged" && now !== "allow" && !(stillCovered?.(latest) ?? false))
          return refuse("recheck:judged-not-eligible", "the call is no longer one a plain-language rule may allow");
        if (now === "ask" && grantedBy === "allow")
          return refuse("recheck:asks-since", "Orrery's policy asks for it now, and nobody was asked");
        if (!live()) return refuse("recheck:turn-ended", "the turn ended while the server started");
      },
    };
    const toolCall = (toolCallId: string): acp.RequestPermissionRequest["toolCall"] => ({
      toolCallId,
      title,
      kind: "other",
      locations: [],
      rawInput: call.arguments,
    });
    const decide = (policy: Awaited<ReturnType<typeof policyForAsk>>) =>
      decidePermission(policy, { sessionId: acpSessionId, toolCall: toolCall(""), options: [] }, evalScope);
    const policy = await policyForAsk();
    if (!live()) return refuse("turn-ended", "the turn ended before the tool call was decided");
    const decision = decide(policy);
    /** The relayed call's own id for this request: the hooks and the ask both name it. */
    const mcpCallId = `orrery-mcp-${randomUUID()}`;
    /** The owner's `tool.pre` hooks (#1939), after the policy and any judge; only ever stricter. */
    let hooked: ToolPreGated | undefined;
    const hookGate = async (decided: PermissionExplanation): Promise<"deny" | "ask" | "allow"> => {
      hooked = await gateToolPre(
        opts.toolHooks,
        decided,
        { call: { sessionId: acpSessionId, toolCall: toolCall(mcpCallId), options: [] }, toolCallId: mcpCallId },
        AbortSignal.any([turn.abort.signal, request]),
      );
      if (!live()) refuse("turn-ended", "the turn ended before the tool call was decided");
      if (hooked.explained.decision === "deny") {
        opts.onPermission?.({
          title,
          decision: `mcp:${hooked.failed ? "deny:hook-failed" : "deny:hook"}`,
          rule: withHooks(permissionRuleRecord(hooked.explained), hooked.hooks),
        });
        throw new Error("an owner's hook denies it");
      }
      return hooked.explained.decision;
    };
    if (decision === "allow") {
      const explained = explainPermission(
        policy,
        { sessionId: acpSessionId, toolCall: toolCall(""), options: [] },
        evalScope,
      );
      if (!opts.toolHooks || (await hookGate(explained)) === "allow") {
        record(title, "allow");
        return gate;
      }
    }
    if (decision !== "ask" && hooked?.explained.decision !== "ask")
      return refuse(decision, `Orrery's policy says ${decision}`);
    // The experimental MCP class (#701): a judged rule naming this exact tool may allow this one call, once.
    let notAllowed: JudgedDecision | undefined;
    if (judgedMcp && hooked === undefined) {
      const ask = { sessionId: acpSessionId, toolCall: toolCall(""), options: [] };
      const lane = judgedMcpLane({
        judge: judgedMcp,
        reload: policyForAsk,
        explain: (p) => explainPermission(p, ask, evalScope),
        redact: (text) => redactSecretValues(text, values),
      });
      const outcome = await lane(
        policy,
        { server: call.server, tool: call.tool, arguments: call.arguments, request: ask, ctx: evalScope },
        AbortSignal.any([turn.abort.signal, request]),
      );
      const judgedAllow: PermissionExplanation = { decision: "allow", basis: "judged", judged: outcome.judged };
      // The judge's allow is still shown to the owner's hooks (#1939), which may only tighten it.
      if (outcome.allowed && (!opts.toolHooks || (await hookGate(judgedAllow)) === "allow")) {
        if (!live()) return refuse("judged:turn-ended", "the turn ended while the tool call was judged");
        record(title, "judged", permissionRuleRecord(judgedAllow));
        grantedBy = "judged";
        stillCovered = outcome.stillCovered;
        return gate;
      }
      notAllowed = outcome.judged;
      if (outcome.judged && !outcome.allowed)
        record(
          title,
          "judged:not-allowed",
          permissionRuleRecord({ decision: "ask", basis: "default", judged: outcome.judged }),
        );
      if (!live()) return refuse("turn-ended", "the turn ended before the tool call was decided");
    }
    // The ask lives only as long as the request: its deadline or cancellation retires it.
    const invocation: PermissionInvocation = {
      sessionId: id,
      turnId: turn.id,
      invocationId: randomUUID(),
      signal: AbortSignal.any([turn.abort.signal, request]),
    };
    const asked = await resolvePermission(policy, {
      request: {
        sessionId: acpSessionId,
        toolCall: toolCall(mcpCallId),
        options: [
          { optionId: "allow", name: "Allow once", kind: "allow_once" },
          { optionId: "reject", name: "Reject", kind: "reject_once" },
        ],
      },
      signal: invocation.signal,
      // Why the judge did not allow it goes with the ask (#701).
      ...askThrough(turn, invocation, notAllowed),
      scope: evalScope,
      // The hooks' answer when they were already asked about this call; otherwise they are asked there (#1939).
      ...(opts.toolHooks ? { toolHooks: opts.toolHooks } : {}),
      ...(hooked ? { toolPre: hooked } : {}),
    });
    if (asked.decision !== "ask:allow_once") return refuse(asked.decision, `not allowed: ${asked.decision}`);
    if (decide(await policyForAsk()) === "deny")
      return refuse("ask:allow_once:denied-since", "Orrery's policy denies it now");
    if (!live()) return refuse("ask:allow_once:turn-ended", "the turn ended while the tool call was asked");
    record(title, "ask:allow_once");
    grantedBy = "ask:allow_once";
    return gate;
  };

  /**
   * Refuse an `fs/*` request for one of Orrery's own files. These handlers read and write with
   * no permission ask at all, so this is the only check Orrery makes on them.
   */
  // Settled once, observed by every request: a rejection is an answer here, never unhandled.
  const admitted: Promise<boolean> = opts.admission
    ? opts.admission.then(
        () => true,
        () => false,
      )
    : Promise.resolve(true);
  const refuseUnadmitted = async (path: string): Promise<void> => {
    if (await admitted) return;
    logger.warn("agent file request refused: the session was not admitted", { path });
    throw acp.RequestError.invalidParams({ path, reason: "the session was not admitted" });
  };

  /**
   * Where an `fs/*` request really lands (#703): links followed, and inside a session root once
   * they are. On a remote host that is resolved on the host itself, over SFTP (#1032), and the
   * I/O is checked there but not bound to the file's identity; a remote host that cannot
   * resolve it (no SFTP subsystem) has its path used as written. The returned check runs in the
   * dispatch step and refuses when the path no longer resolves to the same file.
   */
  const localHost = opts.host.spec.type === "local";
  const refuseTarget = (path: string, target: OwnedFsTarget): never => {
    if (target.ok) throw new Error("not a refusal");
    throw acp.RequestError.invalidParams({
      path,
      reason:
        target.reason === "outside" ? "outside session roots once links are followed" : "the path cannot be resolved",
    });
  };
  const ownedTarget = async (
    path: string,
    access: FsAccess,
  ): Promise<{
    io: string;
    resolved?: string;
    binding?: OwnedFsBinding;
    /** The host-side checks of a remote host (#1032), when it resolved the path itself. */
    remote?: RemoteOwnedFs;
    /** What the remote host's helper bound the I/O to (#1032): it then goes through `remote.*Bound`. */
    remoteBinding?: OwnedFsBinding;
    /** How the I/O is carried out, decided before it is authorized and recorded with it. */
    mode: FsIoMode;
    unchanged: () => void | Promise<void>;
  }> => {
    if (!localHost) {
      const remote = opts.host.fs.remoteOwned;
      const target = remote ? await remote.resolve(path, roots) : undefined;
      if (!remote || target === undefined) return { io: path, mode: "unbound", unchanged: () => undefined };
      if (!target.ok) return refuseTarget(path, target);
      if (target.bound) {
        // The host's helper resolved it: bound to the file, or the directory it is created
        // under, by identity on the host, as on a local host. A new file whose directories must
        // be made first is still created by the helper, through descriptors from the checked
        // directory, but the directories it makes are checked only for type and device, which
        // does not show the tree stayed inside the roots: that I/O is recorded `unbound`, never
        // as proof of containment (#1032 review).
        const binding = target.bound.binding;
        if (!binding || !remote.stillBound || !remote.readBound || !remote.writeBound)
          throw acp.RequestError.invalidParams({
            path,
            reason: "not an ordinary file, or the file's identity cannot be established",
          });
        const stillBound = remote.stillBound.bind(remote);
        return {
          io: target.io,
          resolved: target.asWritten,
          remote,
          remoteBinding: binding,
          mode: binding.exists || posix.dirname(binding.io) === binding.anchor ? "bound" : "unbound",
          unchanged: async () => {
            if (!(await stillBound(path, binding)))
              throw acp.RequestError.invalidParams({ path, reason: "the path changed before the file I/O started" });
          },
        };
      }
      return {
        io: target.io,
        resolved: target.asWritten,
        remote,
        mode: "unbound",
        unchanged: async () => {
          const again = await remote.resolve(path, roots);
          if (again !== undefined && (!again.ok || again.io !== target.io))
            throw acp.RequestError.invalidParams({ path, reason: "the path changed before the file I/O started" });
        },
      };
    }
    const target = resolveOwnedFsTarget(path, roots);
    if (!target.ok) return refuseTarget(path, target);
    // The file it reaches, or the directory it would be created under, by identity: a path
    // string alone does not show the object behind it stayed the same (#703 review).
    if (!opts.host.fs.bound)
      throw acp.RequestError.invalidParams({ path, reason: "the file's identity cannot be established" });
    // Only an ordinary file is read or written; a directory, FIFO or device is refused here.
    const binding = bindOwnedFs(target.io);
    if (!binding)
      throw acp.RequestError.invalidParams({
        path,
        reason: "not an ordinary file, or the file's identity cannot be established",
      });
    // A new file the strict path cannot bind goes the compatibility way, as its own dispatch,
    // recorded as such; one neither can carry out is refused before anything (#1034).
    const mode = access === "read" ? "bound" : newFileMode(binding);
    if (mode === "refused")
      throw acp.RequestError.invalidParams({
        path,
        reason: "this new file cannot be created bound to the checked directory on this host",
      });
    return {
      io: target.io,
      resolved: target.asWritten,
      binding,
      mode,
      unchanged: () => {
        if (!stillBound(path, binding))
          throw acp.RequestError.invalidParams({ path, reason: "the path changed before the file I/O started" });
      },
    };
  };

  // Present whenever a binding was made: `ownedTarget` binds only on a host that has it.
  const bound = () => opts.host.fs.bound!;

  const refuseProtected = (path: string, access: "read" | "write"): void => {
    if (protectedPathFor(path, access, opts.protectedPaths) === undefined) return;
    logger.warn("agent file request refused: the path is Orrery's own", { path, access });
    throw acp.RequestError.invalidParams({ path, reason: "protected: Orrery's own files are not open to agents" });
  };

  const proc: AgentProcessHandle = await opts.host.spawnAgent(secretPlan.agent, {
    cwd: opts.cwd,
    ...(opts.env ? { env: opts.env } : {}),
    ...(opts.secretDelivery ?? ENV_SECRET_DELIVERY).spawnOptions(secretPlan),
  });
  const secretValues = proc.secretValues ?? new Map<string, string>();
  values.push(...secretValues.values());
  if (values.length) opts.onSecretValues?.([...values]);
  const mcpServers = fillMcpSecrets(secretPlan, secretValues);
  /** Orrery's own local servers the agent was actually given (#376), once `session/new` says. */
  let servedLocal: string[] = [];
  /** The stdio stand-ins asked for (#1855), until each is ready and served, or released. */
  const fallbacks: { name: string; fallback: LocalMcpStdioFallback }[] = [];
  // Only Orrery's own named servers over the relay, the configured ones in `session/new` (#376).
  const localOnly = !opts.relayMcpServers && opts.relayLocalOnly !== undefined;
  // A configured server keeps its name: Orrery's own server of that name is never served beside
  // it (the relay leaves it out too), so nothing is allowed or reported under a name it did not serve.
  const configuredNames = new Set(mcpServers.map((m) => m.name));
  const localServers = (
    localOnly
      ? (opts.localMcpServers ?? []).filter((server) => opts.relayLocalOnly!.servers.includes(server.name))
      : (opts.localMcpServers ?? [])
  ).filter((server) => !configuredNames.has(server.name));
  const relay: McpRelay | undefined =
    (opts.relayMcpServers && (mcpServers.length || localServers.length)) || (localOnly && localServers.length)
      ? createMcpRelay({
          host: opts.host,
          cwd: opts.cwd,
          env: opts.env,
          servers: localOnly
            ? []
            : mcpServers.map((m) => ({ name: m.name, command: m.command, args: m.args, env: literalEnv(m.env) })),
          local: localServers,
          withheldEnv: secretPlan.withheldEnv,
          redact: (text) => redactSecretValues(text, values),
          admitted,
          authorize: authorizeMcp,
          logger,
          clientInfo: { ...ORRERY_CLIENT_INFO },
          ...(opts.mcpStartTimeoutMs !== undefined ? { startTimeoutMs: opts.mcpStartTimeoutMs } : {}),
          ...(opts.mcpRequestTimeoutMs !== undefined ? { requestTimeoutMs: opts.mcpRequestTimeoutMs } : {}),
          exitGraceMs: opts.exitGraceMs,
        })
      : undefined;

  const app = acp
    .client({ name: ORRERY_CLIENT_INFO.name })
    .onNotification(acp.methods.client.session.update, (ctx) => {
      const p = ctx.params;
      if (p.sessionId !== acpSessionId && acpSessionId !== "") return;
      if (UNADVERTISED_UPDATES.has(p.update.sessionUpdate)) return;
      if (p.update.sessionUpdate === "config_option_update") {
        configOptions = p.update.configOptions.map(normalizeConfigOption);
      }
      const e = sessionUpdateEvent(p.sessionId, p.update, clock.now());
      for (const l of listeners) l(e);
    })
    .onRequest(acp.methods.client.session.requestPermission, async (ctx) => {
      // Nothing is asked of anybody for a session that has not been admitted.
      if (!(await admitted)) return { outcome: { outcome: "cancelled" } };
      const turn = activeTurn;
      // A session id alone is insufficient: asks outside this exact live prompt are stale.
      if (!turn || turn.abort.signal.aborted || ctx.params.sessionId !== acpSessionId)
        return { outcome: { outcome: "cancelled" } };
      // Claude Code asks for an MCP tool before it calls it, and so for Orrery's own memory tools:
      // allowed without a person where only the policy's default would decide, as at the relay
      // that serves the call and decides it again. Only a tool this session was offered, named exactly as Claude Code names it.
      const peerTools = servedLocal.includes(ORRERY_PEERS_SERVER) ? offeredPeerTools : new Set<string>();
      const memoryAsk = offeredMemoryToolAsk(ctx.params, memoryTools);
      const peerAsk = memoryAsk ? undefined : offeredMemoryToolAsk(ctx.params, peerTools, ORRERY_PEERS_SERVER);
      const memoryTool = memoryAsk ?? peerAsk;
      if (memoryTool) {
        const allow = ctx.params.options.find((o) => o.kind === "allow_once");
        // A rule that asks or denies is answered below, as for any tool.
        if (allow && (await memoryToolDecision(memoryTool.title, ctx.params.toolCall.rawInput)) === "allow") {
          opts.onPermission?.({
            ...(ctx.params.toolCall.toolCallId ? { toolCallId: ctx.params.toolCall.toolCallId } : {}),
            title: memoryTool.title,
            decision: peerAsk ? "allow:orrery-peers" : "allow:orrery-memory",
          });
          return { outcome: { outcome: "selected", optionId: allow.optionId } };
        }
      }
      const invocation: PermissionInvocation = {
        sessionId: id,
        turnId: turn.id,
        invocationId: randomUUID(),
        signal: turn.abort.signal,
      };
      const { response, decision, rule } = await resolvePermission(await policyForAsk(), {
        request: ctx.params,
        signal: invocation.signal,
        ...askThrough(turn, invocation),
        // Rules Orrery writes are workspace-relative, so that a grant made in one git worktree
        // still fires in the next one; without the workspace to resolve them against, none
        // of them could ever match the absolute paths an agent reports (ADR 0009).
        // Orrery's own files go ahead of every rule, so no policy can open them (C4-01).
        scope: evalScope,
        ...(judged ? { judged } : {}),
        ...(opts.toolHooks ? { toolHooks: opts.toolHooks } : {}),
      });
      opts.onPermission?.({
        ...(ctx.params.toolCall.toolCallId ? { toolCallId: ctx.params.toolCall.toolCallId } : {}),
        title: ctx.params.toolCall.title ?? "",
        decision,
        ...(rule ? { rule } : {}),
      });
      logger.debug("permission", { title: ctx.params.toolCall.title, decision });
      return response;
    })
    .onRequest(acp.methods.client.fs.readTextFile, async (ctx) => {
      const { path, line, limit } = ctx.params;
      await refuseUnadmitted(path);
      // Only this session's own agent session may ask Orrery for file I/O (#703 review).
      if (ctx.params.sessionId !== acpSessionId)
        throw acp.RequestError.invalidParams({ path, reason: "not this session" });
      if (!withinRoots(path, roots)) throw acp.RequestError.invalidParams({ path, reason: "outside session roots" });
      refuseProtected(path, "read");
      const target = await ownedTarget(path, "read");
      const authorized = await authorizeFs(path, "read", target.resolved, target.binding);
      let content: string;
      try {
        content = await executeOwnedFs(path, "read", target, authorized, (file) =>
          target.binding
            ? bound().read(target.binding, authorized.decision === "judged" ? { singleLink: true } : undefined)
            : target.remote
              ? target.remoteBinding
                ? target.remote.readBound!(target.remoteBinding)
                : target.remote.read(file)
              : opts.host.fs.readFile(file),
        );
      } catch (e) {
        // A missing file is an answer, not a failure: agents (Gemini CLI among them) find out
        // whether a file exists by reading it, and only "Resource not found" reads as missing.
        // This is past the policy gate, so a path the policy refuses never learns either way.
        if (isHostFileMissing(e)) throw acp.RequestError.resourceNotFound(path);
        throw e;
      }
      if (line !== undefined && line !== null) {
        const lines = content
          .split("\n")
          .slice(
            Math.max(0, line - 1),
            limit !== undefined && limit !== null ? Math.max(0, line - 1) + limit : undefined,
          );
        content = lines.join("\n");
      }
      return { content };
    })
    .onRequest(acp.methods.client.fs.writeTextFile, async (ctx) => {
      const { path, content } = ctx.params;
      await refuseUnadmitted(path);
      if (ctx.params.sessionId !== acpSessionId)
        throw acp.RequestError.invalidParams({ path, reason: "not this session" });
      if (!withinRoots(path, roots)) throw acp.RequestError.invalidParams({ path, reason: "outside session roots" });
      refuseProtected(path, "write");
      const target = await ownedTarget(path, "write");
      const authorized = await authorizeFs(path, "write", target.resolved);
      await executeOwnedFs(path, "write", target, authorized, (file) =>
        !target.binding
          ? target.remote
            ? target.remoteBinding
              ? target.remote.writeBound!(target.remoteBinding, content)
              : target.remote.write(file, content)
            : opts.host.fs.writeFile(file, content)
          : target.mode === "compatibility"
            ? bound().writeCompatibility(target.binding, content)
            : bound().write(target.binding, content),
      );
      return {};
    });

  // The stable builder has no MCP-over-ACP method of its own, so it takes the request as a
  // custom method with its own params check; the relay validates the rest.
  if (relay) app.onRequest(acpUnstable.methods.client.mcp.message, mcpMessageParams, relay.handleRequest);
  // An agent's question (#1133, #1169), only where the session advertised form elicitation.
  const askElicitation = opts.askElicitation;
  if (askElicitation)
    app.onRequest(acp.methods.client.elicitation.create, async (ctx): Promise<acp.CreateElicitationResponse> => {
      const p = ctx.params as acp.CreateElicitationRequest & { sessionId?: string; toolCallId?: string | null };
      // Nothing is asked of anybody for a session that has not been admitted.
      if (!(await admitted)) return { action: "cancel" };
      const turn = activeTurn;
      // Only this session's live prompt may ask; a request-scoped or stale question is not one.
      if (!turn || turn.abort.signal.aborted || p.sessionId !== acpSessionId) return { action: "cancel" };
      // URL elicitation is not advertised: a page Orrery would send a person to is not shown.
      if (p.mode !== "form" || !("requestedSchema" in p)) {
        logger.debug("elicitation declined", { mode: p.mode, reason: "not a form" });
        return { action: "decline" };
      }
      const checked = elicitationForm(typeof p.message === "string" ? p.message : "", p.requestedSchema);
      if ("refused" in checked) {
        logger.debug("elicitation declined", { reason: checked.refused });
        return { action: "decline" };
      }
      const invocation: PermissionInvocation = {
        sessionId: id,
        turnId: turn.id,
        invocationId: randomUUID(),
        // The agent withdrawing its question ($/cancel_request) retires the ask with the turn.
        signal: AbortSignal.any([turn.abort.signal, ctx.signal]),
      };
      let answer: ElicitationAnswer | undefined;
      try {
        answer = await askElicitation(
          checked.form,
          invocation,
          typeof p.toolCallId === "string" ? { toolCallId: p.toolCallId } : {},
        );
      } catch (error) {
        // As for a permission ask: a late rejection of a retired question fails nothing.
        if (activeTurn !== turn || invocation.signal.aborted) return { action: "cancel" };
        const failure =
          error instanceof Error
            ? error
            : new OrreryError("INTERNAL", "question callback failed", {}, { cause: error });
        turn.failure = failure;
        turn.fail(failure);
        requestCancel("question callback failed");
        throw error;
      }
      if (!answer || activeTurn !== turn || invocation.signal.aborted) return { action: "cancel" };
      logger.debug("elicitation answered", { action: answer.action });
      return answer.action === "decline" ? { action: "decline" } : { action: "accept", content: answer.content };
    });
  const conn = app.connect(proc.stream);
  const closed = conn.closed.then(() => undefined);
  // Losing the agent's transport ends everything the relay runs for it, not only the turn.
  void closed.then(() => {
    activeTurn?.abort.abort("agent connection closed");
    sessionLive.abort("agent connection closed");
    void relay?.close();
  });
  // A handle whose exit cannot be observed rejects; that ends no turn, and must not surface as
  // an unhandled rejection either.
  void proc.exited.then(
    () => {
      activeTurn?.abort.abort("agent process exited");
      sessionLive.abort("agent process exited");
      void relay?.close();
    },
    () => undefined,
  );
  const cleanupProcess = processCleanup(proc, opts.exitGraceMs);
  // Settles when the owned process's exit is observed. A rejection means the exit cannot be
  // observed at all, which is not evidence it is gone, so it stays a rejection for callers.
  const terminated: Promise<void> = proc.exited.then(() => undefined);
  void terminated.catch(() => undefined);
  /** Whether the agent said it is Codex's adapter, once it has. */
  let codexAdapter = false;
  /** Startup failure, close and cancellation all share one bounded cleanup. */
  let terminating: Promise<void> | undefined;
  const terminate = (reason?: unknown): Promise<void> => {
    if (terminating) return terminating;
    terminating = (async () => {
      activeTurn?.abort.abort("session closed");
      sessionLive.abort("session closed");
      if (activeTurn?.grace) clearTimeout(activeTurn.grace);
      listeners.clear();
      try {
        conn.close(reason);
      } catch {
        /* Still retain responsibility for the child if transport close fails. */
      }
      await Promise.all([cleanupProcess(), relay?.close()]);
      // With the adapter gone: what a killed command's sandbox left in the workspace (#1068).
      if (codexAdapter) await clearCodexSandboxLeftovers(opts.host, opts.cwd, logger);
    })();
    // Cancellation can initiate shutdown without an awaiting caller.
    void terminating.catch((error: unknown) =>
      logger.warn("agent session cleanup failed", { sessionId: id, error: describeError(error) }),
    );
    return terminating;
  };
  const handshakeTimeout = opts.handshakeTimeoutMs ?? 30_000;

  const withTimeout = <T>(p: Promise<T>, ms: number, what: string, timeoutFailure?: Error): Promise<T> =>
    new Promise<T>((resolve, reject) => {
      const t = setTimeout(
        () =>
          reject(
            timeoutFailure ??
              new OrreryError("AGENT_TRANSPORT", `${what} timed out after ${ms}ms`, { stderr: proc.stderrTail() }),
          ),
        ms,
      );
      // Forward settlement without adopting the still-pending request: adoption would
      // make the timeout's reject a no-op.
      void p.then(
        (value) => {
          clearTimeout(t);
          resolve(value);
        },
        (error: Error) => {
          clearTimeout(t);
          reject(error);
        },
      );
    });

  try {
    const init = await withTimeout(
      conn.agent.request(acp.methods.agent.initialize, {
        protocolVersion: acp.PROTOCOL_VERSION,
        clientCapabilities: {
          fs: { readTextFile: true, writeTextFile: true },
          terminal: false,
          // Form questions only, and only where somebody can be asked (#1133, #1169). URL
          // elicitation would have Orrery send a person to a page; it is not offered.
          ...(opts.askElicitation ? { elicitation: { form: {} } } : {}),
          // Orrery can set boolean config options as well as selects.
          session: { configOptions: { boolean: {} } },
        },
        clientInfo: { ...ORRERY_CLIENT_INFO },
      }),
      handshakeTimeout,
      "initialize",
    );
    logger.debug("initialized", { protocolVersion: init.protocolVersion, agentInfo: init.agentInfo });
    embeddedContext = init.agentCapabilities?.promptCapabilities?.embeddedContext === true;
    if (opts.requireEmbeddedContext && !embeddedContext) throw opts.requireEmbeddedContext();
    const agentInfo = init.agentInfo ? { name: init.agentInfo.name, version: init.agentInfo.version } : undefined;
    const mcpOverAcp = (init.agentCapabilities?.mcpCapabilities as { acp?: unknown } | undefined)?.acp === true;
    const relayed =
      relay !== undefined &&
      !localOnly &&
      (typeof opts.relayMcpServers === "function" ? opts.relayMcpServers(agentInfo) : true) &&
      // With only Orrery's own tools to give, an agent without MCP over ACP just goes without them.
      (mcpOverAcp || mcpServers.length > 0);
    if (relayed && !mcpOverAcp)
      throw new OrreryError(
        "AGENT_PROTOCOL",
        "the agent cannot be given its MCP servers through Orrery: it does not offer MCP over ACP",
        { agent: opts.agent.id },
      );
    // Orrery's own servers beside the configured ones, for an agent that can take them (#376).
    const relayedLocal = relay !== undefined && localOnly && mcpOverAcp && opts.relayLocalOnly!.agent(agentInfo);
    if (relayed) servedLocal = localServers.map((server) => server.name);
    else if (relayedLocal) servedLocal = localServers.map((server) => server.name);
    // An accepted agent without MCP over ACP gets the stdio stand-ins of Orrery's own servers that
    // name one (#1855: `orrery mcp --toolset peers`), on a local host only (the stand-in reaches the
    // daemon on loopback), and only where the caller opted in (`relayLocalOnly.stdioFallback`).
    // Their environment can hold a session token, so every value is redacted from what Orrery
    // records; the agent itself sees it (see `relayLocalOnly.stdioFallback`). A stand-in is said to
    // be served only once ready, after `session/new`; one that is not is released.
    const stdioLocal: acp.McpServer[] = [];
    if (
      localOnly &&
      !mcpOverAcp &&
      opts.relayLocalOnly!.stdioFallback === true &&
      opts.host.spec.type === "local" &&
      opts.relayLocalOnly!.agent(agentInfo)
    )
      for (const server of localServers) {
        const fallback = await server.stdioFallback?.();
        if (!fallback) continue;
        fallbacks.push({ name: server.name, fallback });
        const secrets = Object.values(fallback.env).filter((value) => value.length > 0);
        if (secrets.length) {
          values.push(...secrets);
          opts.onSecretValues?.(secrets);
        }
        stdioLocal.push({
          name: server.name,
          command: fallback.command,
          args: [...fallback.args],
          env: Object.entries(fallback.env).map(([name, value]) => ({ name, value })),
        });
      }
    const newSession: acp.NewSessionRequest = {
      cwd: opts.cwd,
      mcpServers: relayed
        ? relay.declare(conn.agent)
        : [
            ...mcpServers.map((m) => ({
              name: m.name,
              command: m.command,
              args: m.args,
              // Every reference was resolved above, so only literal values remain.
              env: Object.entries(literalEnv(m.env)).map(([name, value]) => ({ name, value })),
            })),
            ...(relayedLocal ? relay.declare(conn.agent) : []),
            ...stdioLocal,
          ],
    };
    if (opts.additionalDirectories) newSession.additionalDirectories = opts.additionalDirectories;
    const meta = await opts.sessionMeta?.(
      init.agentInfo ? { name: init.agentInfo.name, version: init.agentInfo.version } : undefined,
      (method, params) => withTimeout(conn.agent.request<unknown>(method, params), handshakeTimeout, method),
      proc.pid,
      sessionLive.signal,
    );
    if (meta) newSession._meta = meta;
    let loaded = false;
    let continuity: SessionContinuity = { mode: "fresh", reason: "new" };
    if (opts.resumeSessionId) {
      continuity = { mode: "fresh", reason: "load-unsupported" };
      if (init.agentCapabilities?.loadSession) {
        const timeoutFailure = opts.requireContextRecovery ? contextRecoveryFailure("load-timeout") : undefined;
        // Outside the `try`: a denial is the open's failure, never a failed load to fall back from.
        // Nothing waits between this and the request that delivers the servers.
        await opts.authorizeCapabilityDelivery?.();
        try {
          const restored = await withTimeout(
            conn.agent.request(acp.methods.agent.session.load, { ...newSession, sessionId: opts.resumeSessionId }),
            handshakeTimeout,
            "session/load",
            timeoutFailure,
          );
          acpSessionId = opts.resumeSessionId;
          configOptions = normalizeSessionConfig(restored);
          loaded = true;
          continuity = { mode: "loaded", reason: "load-supported" };
        } catch (error) {
          if (opts.requireContextRecovery) {
            if (timeoutFailure && error === timeoutFailure) throw timeoutFailure;
            throw contextRecoveryFailure("load-failed");
          }
          continuity = { mode: "fresh", reason: "load-failed" };
        }
      } else if (opts.requireContextRecovery) throw contextRecoveryFailure("load-unsupported");
    }
    if (!loaded) {
      // Asked again here: a `session/load` that failed or timed out may have taken a while.
      await opts.authorizeCapabilityDelivery?.();
      const created = await withTimeout(
        conn.agent.request(acp.methods.agent.session.new, newSession),
        handshakeTimeout,
        "session/new",
      );
      acpSessionId = created.sessionId;
      configOptions = normalizeSessionConfig(created);
    }
    // Before any prompt: Codex's adapter would otherwise title the session by itself (#2507).
    codexAdapter = agentInfo !== undefined && CODEX_ADAPTER_NAMES.includes(agentInfo.name);
    if (codexAdapter) {
      try {
        await withTimeout(
          conn.agent.request<unknown>(SESSION_SET_TITLE, {
            sessionId: acpSessionId,
            title: codexSessionTitle(opts.agent.id),
          }),
          handshakeTimeout,
          SESSION_SET_TITLE,
        );
      } catch (error) {
        // The title request's thread gets none of the session's settings, so it would break what
        // Orrery promised for this one: no Codex memories, or every call through Orrery's hook.
        // Any other session goes on, its title request made as the user's own Codex config says.
        const broken = opts.codexOwnMemoryOff
          ? "Codex's own memories stay off (`ownMemory: off`)"
          : nativeToolHookRequested(opts.agent)
            ? "every call passes Orrery's hook (`nativeToolHook`)"
            : undefined;
        if (broken !== undefined)
          throw new OrreryError(
            "NOT_SUPPORTED",
            `agent ${opts.agent.id}: this version of Codex's ACP adapter did not take a session title (${SESSION_SET_TITLE}), ` +
              `so it would ask a model for one in a thread of its own, and Orrery cannot promise that ${broken}. ` +
              `Install a version Orrery supports (docs/agent-support.md)`,
            { agentId: opts.agent.id, reason: "codex-session-title", cause: describeError(error) },
          );
        logger.warn("the Codex adapter did not take a session title, so it may ask a model for one", {
          agent: opts.agent.id,
          error: describeError(error),
        });
      }
    }
    // The agent took the session: a listing made with a stand-in's credential has come by now,
    // or comes within the wait. That is readiness (something holding the credential reached
    // Orrery), not proof the stand-in made it, nor isolation. Only a ready one is served; the
    // others' credentials are revoked.
    const confirmMs = opts.relayLocalOnly?.stdioFallbackConfirmMs ?? STDIO_FALLBACK_CONFIRM_MS;
    for (const { name, fallback } of fallbacks.splice(0)) {
      if ((await fallback.served?.(confirmMs)) === true) servedLocal.push(name);
      else fallback.release?.();
    }
    opts.onSessionContinuity?.(continuity);
  } catch (e) {
    // Setup failed or was cancelled: no stand-in it asked for will be served.
    for (const { fallback } of fallbacks.splice(0)) fallback.release?.();
    const failure =
      e instanceof OrreryError
        ? e
        : new OrreryError(
            "AGENT_PROTOCOL",
            `ACP handshake with '${opts.agent.id}' failed: ${(e as Error).message}`,
            { stderr: proc.stderrTail() },
            { cause: e },
          );
    try {
      await terminate(e);
    } catch (cleanupError) {
      // Keep the handshake as the primary failure and retain it as the cause. The process may
      // still be alive: carry its exit so a caller counting live processes can wait for it.
      throw withStartupTermination(
        new OrreryError(
          failure.code,
          failure.message,
          {
            ...failure.details,
            cleanup: describeError(cleanupError),
          },
          { cause: failure },
        ),
        proc.exited,
      );
    }
    throw withStartupTermination(failure, proc.exited);
  }

  const cancelGraceMs = opts.cancelGraceMs ?? opts.agent.cancelGraceMs;

  /** The in-flight prompt turn, if any. */
  interface ActiveTurn {
    id: string;
    abort: AbortController;
    failure?: Error;
    /** Why cancellation was requested; set once, by the first requester. */
    cancelReason?: string;
    /** The cancel was for the turn's own time limit. */
    timedOut?: true;
    /** Armed when `session/cancel` is sent; fires if the agent never ends the turn. */
    grace?: ReturnType<typeof setTimeout>;
    /** Rejects the turn from outside the ACP request (the agent is wedged). */
    fail: (e: Error) => void;
  }

  /**
   * Ask the agent to end the current turn, and stop waiting for it if it does not.
   * `session/cancel` is only a notification: a deadlocked agent (or a stalled
   * transport) never answers it, and the prompt request would otherwise hang
   * forever, taking the step, the run and `orchestrator.cancel()` with it.
   */
  const requestCancel = (reason: string, timedOut = false): void => {
    const turn = activeTurn;
    if (!turn || turn.cancelReason) return;
    turn.cancelReason = reason;
    if (timedOut) turn.timedOut = true;
    turn.abort.abort(reason);
    logger.debug("cancelling turn", { reason, graceMs: cancelGraceMs });
    void conn.agent
      .notify(acp.methods.agent.session.cancel, { sessionId: acpSessionId })
      .catch(() => undefined /* connection may already be gone */);
    turn.grace = setTimeout(() => {
      const err = new OrreryError(
        "AGENT_TRANSPORT",
        `agent '${opts.agent.id}' did not end its turn within ${cancelGraceMs}ms of session/cancel (${reason}); killing it`,
        { reason, stderr: proc.stderrTail() },
      );
      logger.warn("agent wedged after cancel; terminating", { reason });
      turn.fail(err);
      void terminate(err);
    }, cancelGraceMs);
  };

  const session: AgentSession = {
    id,
    agentId: opts.agent.id,
    hostId: opts.host.id,
    cwd: opts.cwd,
    acpSessionId,
    closed,
    terminated,
    promptCapabilities: { embeddedContext },
    servedLocalMcpServers: servedLocal,

    async prompt(input, options: PromptOptions = {}): Promise<TurnResult> {
      // Refused before anything is sent (`promptSent: false`): a caller holding a claim for this
      // prompt releases it untouched (#376).
      if (activeTurn)
        throw new OrreryError("RUN_STATE", "a prompt turn is already active on this session", { promptSent: false });
      if (options.signal?.aborted) throw new OrreryError("CANCELLED", String(options.signal.reason ?? "cancelled"));
      const blocks: acp.ContentBlock[] = typeof input === "string" ? [{ type: "text", text: input }] : input;
      const started = clock.now();
      // Settles the turn when the agent is wedged and the ACP request itself will never answer.
      let wedged: Error | undefined;
      const turn: ActiveTurn = { id: randomUUID(), abort: new AbortController(), fail: () => undefined };
      const failed = new Promise<never>((_, reject) => {
        turn.fail = (e) => {
          wedged = e;
          reject(e);
        };
      });
      failed.catch(() => undefined); // observed through the race below
      activeTurn = turn;
      const onAbort = () => requestCancel(`aborted: ${String(options.signal?.reason ?? "cancelled")}`);
      options.signal?.addEventListener("abort", onAbort, { once: true });
      const timer = options.timeoutMs
        ? setTimeout(() => requestCancel(`turn timed out after ${options.timeoutMs}ms`, true), options.timeoutMs)
        : undefined;
      try {
        const res = await Promise.race([
          conn.agent.request(acp.methods.agent.session.prompt, { sessionId: acpSessionId, prompt: blocks }),
          failed,
        ]);
        const durationMs = clock.now() - started;
        // An answer after the time limit is a stopped turn's, also one that says it ended normally.
        if (turn.timedOut) return { stopReason: "cancelled", durationMs, timedOut: true };
        return { stopReason: res.stopReason, durationMs };
      } catch (e) {
        if (turn.failure) throw turn.failure;
        if (wedged) throw wedged;
        throw new OrreryError(
          "AGENT_PROTOCOL",
          `prompt failed: ${(e as Error).message}`,
          { stderr: proc.stderrTail() },
          { cause: e },
        );
      } finally {
        turn.abort.abort("turn ended");
        if (timer) clearTimeout(timer);
        if (turn.grace) clearTimeout(turn.grace);
        options.signal?.removeEventListener("abort", onAbort);
        activeTurn = undefined;
      }
    },

    activeTurnId: () => activeTurn?.id,

    onUpdate(listener) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },

    get configOptions() {
      return configOptions;
    },

    async setConfigOption(configId, value) {
      const params: acp.SetSessionConfigOptionRequest =
        typeof value === "boolean"
          ? { sessionId: acpSessionId, configId, type: "boolean", value }
          : { sessionId: acpSessionId, configId, value };
      let res: acp.SetSessionConfigOptionResponse;
      try {
        res = await conn.agent.request(acp.methods.agent.session.setConfigOption, params);
      } catch (e) {
        throw new OrreryError(
          "AGENT_PROTOCOL",
          `agent '${opts.agent.id}' rejected session/set_config_option ${configId}=${String(value)}: ${(e as Error).message}`,
          { configId, value },
          { cause: e },
        );
      }
      configOptions = res.configOptions.map(normalizeConfigOption);
      return configOptions;
    },

    async cancel() {
      requestCancel("cancel requested");
    },

    close() {
      return terminate();
    },
  };
  return session;
}

/**
 * The Orrery memory tool a permission ask is for (#1398, #1401), when it is one `offered` to the
 * session: kind `other`, titled `orrery-memory: <tool>` as the Claude ACP adapter titles an MCP
 * tool, and named `mcp__orrery-memory__<tool>` in the adapter's Claude Code metadata. Anything
 * else, including a command or a file that happens to carry such a title, is not.
 */
export function offeredMemoryToolAsk(
  request: Pick<acp.RequestPermissionRequest, "toolCall">,
  offered: ReadonlySet<string>,
  server: string = ORRERY_MEMORY_SERVER,
): { tool: string; title: string } | undefined {
  const call = request.toolCall;
  if (call.kind !== "other") return undefined;
  const prefix = `${server}: `;
  const title = call.title ?? "";
  if (!title.startsWith(prefix)) return undefined;
  const tool = title.slice(prefix.length);
  if (!offered.has(tool)) return undefined;
  const meta = (call as { _meta?: unknown })._meta;
  const claudeCode =
    typeof meta === "object" && meta !== null ? (meta as Record<string, unknown>)["claudeCode"] : undefined;
  const toolName =
    typeof claudeCode === "object" && claudeCode !== null
      ? (claudeCode as Record<string, unknown>)["toolName"]
      : undefined;
  if (toolName !== `mcp__${server}__${tool}`) return undefined;
  return { tool, title };
}
