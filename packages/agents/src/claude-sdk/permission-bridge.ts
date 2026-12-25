/**
 * Orrery's permission policy on a Claude Agent SDK session (#1122): every tool call Claude makes
 * is decided by the same rules, people and answerer as on the ACP route, and nothing Claude is
 * told lets it remember a grant.
 *
 * Two places in the SDK see a call, and both use them:
 *
 * - **The `PreToolUse` hook**, for every call, ahead of Claude's own rules. It never answers
 *   `allow`, which would skip Claude's permission check. A call Orrery's policy denies is denied
 *   there, before it runs. A call the policy would ask about is sent to Claude's ask
 *   (`permissionDecision: "ask"`), so that a call Claude would let through by itself (a read
 *   in its working directory) still reaches Orrery. A call the policy allows is left to Claude.
 * - **`canUseTool`**, for every ask Claude makes. The call is decided again, now, by the policy
 *   as it is now (`resolvePermission`): a typed rule, or the run's answerer (a person, or the
 *   upstream client). An allow is `{ behavior: "allow" }` for this call only, never with
 *   `updatedPermissions`, so the next identical call asks again. Orrery's own "always" answers go
 *   to Orrery's sidecar as on every route. A deny carries why to the model, and a person's
 *   decline carries their note with it (`declinedWith`, #1122).
 *
 * Recursive searches (`Glob`, `Grep`) stay denied: their starting path says nothing about what
 * the search visits below it (#1274 review). An ask that arrives outside a live turn, or after
 * the turn was cancelled, is denied and the tool does not run.
 *
 * Every call is described to the policy by `claudeToolPolicyCall`, which titles it the way
 * Claude's ACP adapter does and keeps any call it cannot describe exactly strict (#1119).
 *
 * The hook is Orrery's native tool hook for this route (#1123), run in process: the decision the
 * ACP route's hook program makes (`checkPreToolCall`'s order: Orrery's own files, then the
 * policy, then a call running outside the workspace asks), with every failure an explicit deny,
 * and, when the agent keeps tool-call telemetry, the same v1 line per decided call.
 */
import { randomUUID } from "node:crypto";
import { isAbsolute, relative } from "node:path";
import type * as acp from "@agentclientprotocol/sdk";
import type {
  CanUseTool,
  HookCallback,
  HookJSONOutput,
  OnUserDialog,
  UserDialogResult,
} from "@anthropic-ai/claude-agent-sdk";
import {
  HOOK_TELEMETRY_LINE_VERSION,
  describeError,
  elicitationForm,
  type ElicitationAnswer,
  type ElicitationForm,
  type ConfiguredPermissionPolicy,
  type HookTelemetryLine,
  type JudgedDecision,
  type Logger,
  type PermissionPolicy,
} from "@orrery/core";
import type { PermissionInvocation } from "../acp-session.js";
import type {
  McpRelayCall,
  McpRelayContext,
  McpRelayDispatch,
  McpRelayElicitation,
  McpRelayElicitationResult,
} from "../mcp-relay.js";
import { claudeToolPolicyCall } from "../claude-pre-tool-hook.js";
import {
  existingDirectoryWithin,
  explainPermission,
  loadEffectivePermissionPolicy,
  permissionRuleRecord,
  resolvePermission,
  withHooks,
  type PermissionEvalContext,
  type PermissionRuleRecord,
  type ProtectedPaths,
} from "../permissions.js";
import { gateToolPre, type ToolHookEntry, type ToolHooks, type ToolPreGated } from "../tool-hooks.js";
import type { PolicyCall } from "../policy-call.js";
import type { TurnDeliverable } from "../session.js";
import { explainFsCall, fsToolCall, stricterExplanation } from "../owned-fs-gate.js";
import { OrreryReadRefused, type OrreryReadAuthorization } from "./orrery-tools.js";
import { windowsPathCheckable, windowsSessionShares } from "./windows-paths.js";
import {
  judgedAllowStillHolds,
  judgedEditAdvice,
  judgedLane,
  judgedMcpLane,
  judgedAdvice,
  judgedNetworkLane,
  type JudgedOperation,
} from "../judged-lane.js";
import type { JudgePermission } from "../review-judge/plain-rule.js";
import { claudeLabel } from "./config-options.js";
import { CLAUDE_ASK_USER_QUESTION, answeredAskUserQuestion, askUserQuestionForm } from "./questions.js";
import { ORRERY_MEMORY_SERVER } from "../memory-tool-names.js";
import { MEMORY_TOOL_POLICY_REFUSALS } from "../memory-tools-in-process.js";
import {
  decidePeerToolCall,
  PEER_TOOL_POLICY_REFUSALS,
  peerToolPolicyTitle,
  type PeerToolPolicyRefusal,
} from "../peer-tool-policy.js";
import { ORRERY_PEERS_SERVER } from "../peer-tools.js";
import {
  CLAUDE_REFUSAL_FALLBACK_DIALOG,
  refusalFallbackChoice,
  refusalFallbackForm,
  refusalFallbackOptInChoice,
  refusalFallbackOptInForm,
  type ClaudeSdkFallbackOfferSetting,
} from "./refusal-fallback.js";

/** How many tool uses' workspace records a session keeps; past it the oldest is forgotten. */
const WORKSPACE_SCOPE_LIMIT = 1024;

/** Searches that stay denied: what they visit is not what their path names. */
export const CLAUDE_SDK_SEARCH_TOOLS: ReadonlySet<string> = new Set(["Glob", "Grep"]);
/** The most of a person's decline note the model is told (#1122). */
export const CLAUDE_SDK_DECLINE_NOTE_LIMIT = 2000;

/**
 * What the model is told when the person declines: the fixed text, then their own note, if they
 * wrote one, marked as theirs and cut to `CLAUDE_SDK_DECLINE_NOTE_LIMIT` characters.
 */
export function declinedWith(note: string | undefined): string {
  const text = note?.trim();
  if (!text) return CLAUDE_SDK_DENIALS.declined;
  const cut = text.length > CLAUDE_SDK_DECLINE_NOTE_LIMIT ? `${text.slice(0, CLAUDE_SDK_DECLINE_NOTE_LIMIT)}…` : text;
  return `${CLAUDE_SDK_DENIALS.declined} Their note: ${cut}`;
}

/**
 * Claude Code's sandbox asking whether a sandboxed command may reach a host off its allowlist
 * (#1136). Claude Code keeps a host it was allowed for the rest of its session, past any later
 * change to Orrery's policy, so no person is asked and nothing answers yes but the judge's
 * session grant (#1150, `hostGrants`): with the session's `networkHosts` judge on, a host the
 * judge covers is allowed for this Claude Code process, and the grant is checked again against
 * the policy as it is now at every call, every ask and before every prompt; once it no longer
 * holds, the session stops Claude Code. Without that judge Orrery sets a strict allowlist, so
 * Claude Code never asks, and an ask that comes anyway is denied unasked.
 *
 * This is the one place on this route where a judge's yes allows anything; its fetch and MCP
 * verdicts are advice to a person (#1146, #1149). The difference is the bound: what the judge
 * allows here is exactly what the sandbox's proxy then enforces, connections to that one host,
 * which the rule's `network.hosts` names; any other host, a redirect's included, is a new ask,
 * judged again. What a command sends to the host is not bounded, as with any host on the
 * agent's own allowlist: a judged host rule says that host may be reached, nothing more.
 */
export const CLAUDE_SANDBOX_NETWORK_ASK = "SandboxNetworkAccess";

/**
 * The protocol the judge is shown for a sandbox host ask (#1150): the ask names a host only, and
 * the sandbox's proxy carries any traffic to it once it is allowed.
 */
export const CLAUDE_SANDBOX_HOST_PROTOCOL = "any";

/**
 * What a person's yes to a sandbox host ask is called (#1150): what it really grants, since
 * Claude Code keeps an allowed host for the rest of its session.
 */
export const CLAUDE_SANDBOX_HOST_ALLOW = "Allow for this Claude session";

/** A host as a sandbox ask names it: a DNS name or IPv4 address, lower-cased; nothing else is judged. */
const SANDBOX_HOST = /^(?=.{1,253}$)[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*$/;

/** The host a `SandboxNetworkAccess` ask names, lower-cased, or undefined when it is not one. */
export function sandboxAskHost(input: unknown): string | undefined {
  const raw = typeof input === "object" && input !== null ? (input as { host?: unknown }).host : undefined;
  if (typeof raw !== "string") return undefined;
  const host = raw.toLowerCase();
  return SANDBOX_HOST.test(host) ? host : undefined;
}

/** Why a session's host grants (#1150) no longer hold: the session stops Claude Code for it. */
export interface ClaudeSdkHostGrantRevoked {
  readonly host: string;
  /** `changed`: the policy no longer lets the judge allow it; `unreadable`: it could not be checked. */
  readonly reason: "changed" | "unreadable";
}

/** Tools that touch nothing outside Claude's own session state. */
const STATE_ONLY_TOOLS: ReadonlySet<string> = new Set(["TodoWrite"]);
/**
 * The tool Claude Code gives Claude on a session with an output schema (#1137): calling it is
 * how Claude hands in its typed answer, which touches nothing and which Orrery checks itself.
 */
export const CLAUDE_STRUCTURED_OUTPUT_TOOL = "StructuredOutput";

/** What Claude (and so the model) is told. Fixed text: nothing a person or the CLI wrote. */
/**
 * The most of Claude's plan a person is shown on the permission card (#1135), the app's
 * `PERMISSION_DETAIL_LIMIT`. A longer plan is refused before anyone is asked: nobody approves a
 * plan they could not read whole, and Claude stays in plan mode to shorten it.
 */
export const CLAUDE_PLAN_REVIEW_LIMIT = 20_000;

export const CLAUDE_SDK_DENIALS = {
  search:
    "Orrery does not run recursive searches (Glob, Grep) for a Claude Agent SDK session: what they visit cannot be checked. Read the files instead.",
  /** On Windows only (`windows-paths.ts`, #1803). */
  pathForm:
    "Orrery cannot check a path written this way. Use the file's full Windows path, with its drive letter (C:\\folder\\file.txt).",
  protected: "Orrery keeps this path from agents; the tool call was denied before it ran.",
  policy: "Orrery's permission policy denies this tool call.",
  declined: "The person declined this tool call.",
  unanswered: "Nobody answered Orrery's ask about this tool call; it was denied.",
  noAnswerer: "Orrery's permission policy asks a person about this tool call, and nobody can answer in this run.",
  noTurn: "Orrery answers tool permission asks only during a live turn; this one was denied.",
  cancelled: "The turn was cancelled; the tool call was denied.",
  changed: "Orrery's permission policy denies this tool call now.",
  askedSince:
    "Orrery's permission policy now asks a person about this tool call, and nobody has answered it; it was denied.",
  failed: "Orrery could not decide this tool call; it was denied.",
  /** An owner's `tool.pre` or `permission.request` hook (#1939) denied it, or failed, which counts as a deny. */
  hook: "An owner's hook denies this tool call.",
  /** Claude's question (#1135): nobody in this run answers questions. */
  noQuestion: "Nobody can answer questions in this run; the question was not asked.",
  /** Claude's question is beyond the form Orrery shows. */
  questionRefused: "Orrery could not show this question to a person; it was not asked.",
  /** Claude's question, asked, with no answer (the run went unattended, or the ask was retired). */
  questionUnanswered: "Nobody answered the question.",
  /** Claude's plan (#1135) is longer than a person is shown whole. */
  sandboxNetwork:
    "Orrery allows sandboxed commands only the hosts on the agent's sandbox allowlist; this host is not on it, and nobody is asked.",
  /** A judged host grant (#1150) no longer holds: Claude Code is being stopped. */
  hostGrantRevoked:
    "A host Orrery's judge allowed for this session is no longer allowed by Orrery's permission policy; the session is being restarted, and this tool call was denied.",
  toolOnly:
    "This session has no tools of its own: only the tools Orrery serves it run. The tool call was denied before it ran.",
  planTooLong: `The plan is longer than Orrery shows a person whole (${CLAUDE_PLAN_REVIEW_LIMIT} characters), so nobody was asked to approve it. Keep planning, and ask again with a shorter plan.`,
} as const;

/** The turn an ask belongs to, while it is live (not ended, not cancelled). */
export interface ClaudeSdkLiveTurn {
  readonly id: string;
  readonly signal: AbortSignal;
  /**
   * The workflow step's task and deliverables, when a step started the turn (#1151, #1152: plan
   * and incoming-prompt advice). `sensitive`: the task holds a value the run keeps protected
   * (#363), so none of it is shown to the judge. `followUp`: 0 for the step's first turn.
   */
  readonly step?:
    | {
        readonly task: string;
        readonly deliverables: readonly TurnDeliverable[];
        readonly sensitive: boolean;
        readonly followUp: number;
      }
    | undefined;
}

export interface ClaudeSdkPermissionBridgeOptions {
  /** The agent and its configured rules; none configured is the defaults alone. */
  agent: { id: string; permissions?: ConfiguredPermissionPolicy | undefined };
  /** Orrery's session id, which a person's ask is filed under. */
  sessionId: string;
  cwd: string;
  protectedPaths?: ProtectedPaths | undefined;
  /** Permission sidecars layered under the agent's configured rules, read again on every call. */
  permissionFiles?: readonly string[] | undefined;
  /** The run's answerer for a call the policy asks about; absent, such a call is denied. */
  askPermission?:
    | ((
        req: acp.RequestPermissionRequest,
        invocation?: PermissionInvocation,
        judged?: JudgedDecision,
      ) => Promise<string | undefined>)
    | undefined;
  /**
   * Puts Claude's question (`AskUserQuestion`, #1135) to a person, as the ACP route does an
   * agent's form (#1133); undefined is no answer. Absent, Claude's questions are refused unasked.
   * The policy, its rules and the judge never answer a question.
   */
  askElicitation?:
    | ((
        form: ElicitationForm,
        invocation: PermissionInvocation,
        about: { toolCallId?: string; judged?: JudgedDecision },
      ) => Promise<ElicitationAnswer | undefined>)
    | undefined;
  /**
   * Which of Claude Code's offers to retry a refused turn on another model may be put to a
   * person (#1135): `eligible` says whether the offer's models are the session's own model and
   * one it offers, and `approved` records the retry a person picked, so the session can check
   * the retry Claude Code then reports against it. Absent, every offer ends without a retry.
   */
  modelFallback?:
    | {
        eligible: (originalModel: string, fallbackModel: string) => boolean;
        approved: (originalModel: string, fallbackModel: string) => void;
        /** The agent's retry-offer setting; absent, it is off. */
        setting?: ClaudeSdkFallbackOfferSetting | undefined;
      }
    | undefined;
  /** The agent's id, for the first-occurrence question about retry offers. */
  agentId?: string | undefined;
  /** Each decision, for the run log; `subagent` names the role subagent that made the call (#1141). */
  onPermission?:
    | ((info: {
        toolCallId?: string;
        title: string;
        decision: string;
        rule?: PermissionRuleRecord;
        subagent?: string;
      }) => void)
    | undefined;
  /** The live turn now, or undefined between turns and once a turn is cancelled. */
  liveTurn: () => ClaudeSdkLiveTurn | undefined;
  /** The tool call that started the subagent making this call, when one did. */
  parentOf: (toolUseId: string) => string | undefined;
  /** An answerer that failed: the turn is failed with it, as on the ACP route. */
  onAskFailed?: ((turnId: string, error: unknown) => void) | undefined;
  /**
   * How long reading and evaluating the policy may take before the call is denied: well inside
   * the SDK's own callback timeout, so Orrery's denial is the answer Claude gets. A person's
   * answer is not bounded by it.
   */
  decisionTimeoutMs?: number | undefined;
  /** Reads the effective policy; the agent's rules over `permissionFiles` when left out (tests replace it). */
  loadPolicy?: (() => Promise<PermissionPolicy>) | undefined;
  /** Aborts when the session ends: no MCP request is served after it (#1125). */
  sessionSignal?: AbortSignal | undefined;
  /** Other directories the session may work in; a call running in none of these and not the cwd asks. */
  additionalDirectories?: readonly string[] | undefined;
  /**
   * Claude runs on another machine (#1130), where Orrery cannot check a directory: no call is
   * taken to run inside the workspace, so each one the policy allows is a person's to allow.
   */
  remoteWorkspace?: boolean | undefined;
  /**
   * The session was opened with an output schema (#1137): Claude's `StructuredOutput` call, its
   * typed answer, is left to Claude Code like `TodoWrite`. Without one, it is decided as any
   * other tool.
   */
  typedResult?: boolean | undefined;
  /** One line per call the hook decided, when the agent keeps tool-call telemetry (#1123, #1000). */
  onToolCallTelemetry?: ((line: HookTelemetryLine) => void) | undefined;
  /**
   * Orrery's own tools Claude is given (#1142, `orrery-tools.ts`), by Claude's name for them. Each
   * decides what it does itself when it runs (the read by `authorizeRead`), so Claude's use of
   * one is not a call the policy is asked about: in a live turn it goes ahead.
   */
  orreryTools?: ReadonlySet<string> | undefined;
  /**
   * A tool-only session's tools (#1904, `tool-only.ts`), by Claude's name for them: every other
   * tool is denied, in the hook and at Claude's ask, before anything else decides it.
   */
  toolOnly?: ReadonlySet<string> | undefined;
  /**
   * The judge for this agent's plain-language rules (#701), as on the ACP route: the `read`
   * class: it may allow one read Orrery performs itself (`authorizeRead`, #1148), once, of the very
   * file Orrery bound and then reads, on Orrery's own machine only (not `remoteWorkspace`). It also
   * stands for "a judge was prepared for this session"; every class below is used only alongside
   * it, as on the ACP route. Omitted, no judge is asked anything.
   */
  judgePermission?: JudgePermission | undefined;
  /**
   * The owner's `tool.pre` and `permission.request` hooks (#1939, experimental flag `hooks`): asked in
   * the `PreToolUse` callback after Orrery's policy, only when it did not deny, and only ever to make
   * the decision stricter; their answer stands when Claude then asks through `canUseTool`.
   */
  toolHooks?: ToolHooks | undefined;
  /**
   * The experimental classes (#701 per-kind switches) on this route (#1146, #1147), each its own
   * judge with its own disclosure grant, each off unless the owner turned it on:
   * - `edit`: advice on Claude's ask to write an existing file in the workspace; a person answers.
   * - `command`: advice on Claude's ask to run a command; a person answers.
   * - `network`: advice on Claude's ask to `WebFetch` an http(s) URL (#1146, #1147), by a judged
   *   rule about network hosts; the judge is shown the host and protocol, nothing else. A person
   *   answers: a host alone bounds neither what is sent nor where a redirect leads.
   * - `outsidePath`: advice on Claude's ask to reach a path outside the workspace (#1151).
   * - `plan`: advice on the plan Claude asks a person to approve, beside the step's task and its
   *   required deliverables (#1151).
   * - `elicitation`: advice on an MCP server's form, shown on the form (#1152).
   * - `prompt`: advice on a prompt from elsewhere (`incomingPrompts`), recorded in the run (#1152).
   * - `mcp`: advice on a call to a tool on one of Orrery's own in-process servers (#1149), by a
   *   judged rule naming that server and tool; only when Claude reports the server's source as
   *   `sdk` under one of `mcpServerNames`, never by a name alone. A person answers.
   */
  judgeKinds?:
    | {
        edit?: JudgePermission | undefined;
        mcp?: JudgePermission | undefined;
        command?: JudgePermission | undefined;
        network?: JudgePermission | undefined;
        outsidePath?: JudgePermission | undefined;
        plan?: JudgePermission | undefined;
        elicitation?: JudgePermission | undefined;
        prompt?: JudgePermission | undefined;
      }
    | undefined;
  /**
   * Where this session's prompts come from, when not from this daemon's own steps (#1152): a
   * delegated run's prompts arrive from another daemon. With the `prompt` judge, each one is
   * judged for advice, recorded in the run, and never held up or stopped.
   */
  incomingPrompts?: "delegation" | undefined;
  /** The names of the in-process MCP servers Orrery registered with Claude for this session (#1125). */
  mcpServerNames?: readonly string[] | undefined;
  /**
   * Replaces the session's secret values in a text; a change means the text held one. Required
   * for any judge: a call holding a secret is never sent to one (`disclosable`).
   */
  redact?: ((text: string) => string) | undefined;
  /**
   * Sandbox host asks (#1150): when set, a `SandboxNetworkAccess` ask is put to the `network`
   * judge class (`judgeKinds.network`), and a covered host is allowed for the rest of this
   * Claude Code process (a session grant; see `hostGrants`). The session sets it only with the
   * sandbox on, that judge class on and Claude Code on Orrery's own machine, and then turns the
   * sandbox's strict allowlist off so that Claude Code asks.
   */
  sandboxHostGrants?: boolean | undefined;
  /** A host grant no longer holds (#1150): the session stops Claude Code. Called once. */
  onHostGrantRevoked?: ((revoked: ClaudeSdkHostGrantRevoked) => void) | undefined;
  /**
   * Orrery roles defined as Claude subagents (#1141): a tool call a role's subagent makes is
   * decided by that role's agent's rules as well as the session agent's, the stricter of the two
   * winning, and its ask names the role. `taskType` maps a subagent's id (Claude Code's task id)
   * to the subagent type it was started as (a role's name for a role). A call from a subagent of
   * another known type is decided by the session agent's rules alone. A call whose caller Orrery
   * cannot place (a subagent id of no known task, an id and a type that disagree, or no id while a
   * role subagent is running) is held to the session agent's and every role's rules, the
   * strictest winning: uncertain attribution never gets the broader policy.
   */
  subagents?:
    | {
        roles: ReadonlyMap<string, ClaudeSdkSubagentPolicy>;
        taskType: (agentId: string) => string | undefined;
        roleRunning: () => boolean;
      }
    | undefined;
  logger: Logger;
}

/** What the run log and an ask call a caller Orrery could not place among the session's roles (#1141). */
export const CLAUDE_SDK_UNATTRIBUTED = "unattributed";

/** The roles one call is held to (#1141), and the name its records carry. */
interface Held {
  name: string;
  roles: readonly ClaudeSdkSubagentPolicy[];
}

/** The rules a role subagent's calls are held to (#1141): those of the agent that fills the role. */
export interface ClaudeSdkSubagentPolicy {
  role: string;
  /** The Orrery agent that fills the role, whose configured rules and sidecar rules apply. */
  agentId: string;
  permissions: ConfiguredPermissionPolicy;
}

/** What Claude's ask decided for one MCP tool use, so the relayed call is not asked twice (#1125). */
interface McpGrant {
  turnId: string;
  server: string;
  tool: string;
  arguments: string;
  grantedBy: "allow" | "ask:allow_once";
}

/** The SDK's `canUseTool` context, as far as the ask card shows it. */
type AskContext = Parameters<CanUseTool>[2];

const MAX_CONTEXT = 300;

export function claudeSdkPermissionBridge(o: ClaudeSdkPermissionBridgeOptions): {
  preToolUse: HookCallback;
  canUseTool: CanUseTool;
  /** The relay's `authorize` for the session's Orrery-run MCP servers (#1125). */
  authorizeMcp: (call: McpRelayCall, request: AbortSignal, context?: McpRelayContext) => Promise<McpRelayDispatch>;
  /** The relay's `elicit`: a form one of those servers asks for during a tool call (#1135). */
  elicitMcp: (
    request: McpRelayElicitation,
    signal: AbortSignal,
    context?: McpRelayContext,
  ) => Promise<McpRelayElicitationResult>;
  /** Claude Code's `onUserDialog`: only its offer to retry a refused turn on another model (#1135). */
  userDialog: OnUserDialog;
  /**
   * The judge's session grants of sandbox hosts (#1150): `check` reads the policy as it is now
   * and tells whether every grant still holds (true with none); a grant that does not, or a
   * policy that cannot be read, revokes them all and calls `onHostGrantRevoked` once.
   */
  hostGrants: { check: () => Promise<boolean>; size: () => number };
  /**
   * A `UserPromptSubmit` hook that judges an incoming prompt for advice (#1152), when this session
   * has one to judge; it answers nothing and never waits for the judge.
   */
  promptSubmitted?: HookCallback;
  /** Orrery's read (#1142): one read decided by the policy and its people; throws `OrreryReadRefused`. */
  authorizeRead: (
    path: string,
    resolved: string,
    toolUseId: string | undefined,
    signal: AbortSignal,
    binding?: { readonly identity: string; readonly exists: boolean },
  ) => Promise<OrreryReadAuthorization>;
  /**
   * Orrery's peer tools (#376): one call decided by the policy as `orrery-peers: <tool>`, the
   * grant standing in for the default only (`decidePeerToolCall`). The refusal's fixed text, or
   * undefined when it may run.
   */
  authorizePeerTool: (tool: string, toolUseId: string | undefined, signal: AbortSignal) => Promise<string | undefined>;
  /**
   * Orrery's project memory tools (#1815): one call decided as `orrery-memory: <tool>`, the owner's
   * opt-in standing in for the default only. The refusal's fixed text, or undefined when it may run.
   */
  authorizeMemoryTool: (
    tool: string,
    args: unknown,
    toolUseId: string | undefined,
    signal: AbortSignal,
  ) => Promise<string | undefined>;
  /** The effective policy as it is now, bounded as every decision's read of it is. */
  currentPolicy: () => Promise<PermissionPolicy>;
} {
  /** Claude's tool uses of Orrery-run MCP tools that Orrery allowed, by tool use id; each is used once. */
  const mcpGrants = new Map<string, McpGrant>();
  /**
   * Where the hook found each tool use running, for `canUseTool`: by tool use id, bound to the
   * turn, the tool and the exact input. Only a use the hook saw inside the workspace, in this
   * turn, for this tool, with this input, may be allowed by a rule, and only by the first ask
   * that draws on it; any other (outside, cwd not reported, unknown, forgotten, from another
   * turn, another tool, other input, a second ask) is decided by a person only.
   */
  const workspaceScope = new Map<string, { turnId: string; tool: string; input: string; inside: boolean }>();
  /**
   * What the owner's `tool.pre` hooks said about each call in `PreToolUse` (#1939), by tool use id:
   * Claude's ask through `canUseTool` is then never decided more loosely, and the hooks are not
   * asked twice about one call. Only the current turn's, bounded like `workspaceScope`.
   */
  const hookedByToolUse = new Map<string, { turnId: string; gated: ToolPreGated }>();
  const scope: PermissionEvalContext = {
    workspaceCwd: o.cwd,
    ...(o.protectedPaths ? { protectedPaths: o.protectedPaths } : {}),
  };
  const agent = { id: o.agent.id, permissions: o.agent.permissions ?? { rules: [] } };
  const warned = new Set<string>();
  const decisionTimeoutMs = o.decisionTimeoutMs ?? CLAUDE_SDK_DECISION_TIMEOUT_MS;
  // A policy that cannot be read in time decides nothing: the caller denies (#1306 review).
  const policy = (seen?: { unreadable: boolean }, role?: ClaudeSdkSubagentPolicy) =>
    bounded(
      (role ? undefined : o.loadPolicy?.()) ??
        loadEffectivePermissionPolicy(
          role ? { id: role.agentId, permissions: role.permissions } : agent,
          o.permissionFiles ?? [],
          (file) => {
            if (seen) seen.unreadable = true;
            if (warned.has(file)) return;
            warned.add(file);
            o.logger.warn("permission sidecar unreadable; asking instead of allowing anything it could have refused", {
              file,
            });
          },
        ),
      decisionTimeoutMs,
    );
  /**
   * The roles each tool use is held to, as the hook or Claude's ask placed it (#1141); bounded
   * like `workspaceScope`. With roles defined, a use is only ever held to the session agent's
   * rules alone when one of them positively placed its caller (`UNRESTRICTED`): a use with no
   * entry here is held to every role's rules.
   */
  const roleByToolUse = new Map<string, Held>();
  const UNRESTRICTED: Held = { name: "", roles: [] };
  const bind = (toolUseId: string | undefined, held: Held | undefined) => {
    if (!toolUseId || !o.subagents) return;
    roleByToolUse.delete(toolUseId);
    while (roleByToolUse.size >= WORKSPACE_SCOPE_LIMIT) roleByToolUse.delete(roleByToolUse.keys().next().value!);
    roleByToolUse.set(toolUseId, held ?? UNRESTRICTED);
  };
  /** The roles a use was bound to; with roles defined and nothing bound, every role. */
  const boundRoles = (toolUseId: string | undefined): Held | undefined => {
    if (!o.subagents) return undefined;
    const held = toolUseId === undefined ? undefined : roleByToolUse.get(toolUseId);
    if (held === UNRESTRICTED) return undefined;
    return held ?? { name: CLAUDE_SDK_UNATTRIBUTED, roles: [...o.subagents.roles.values()] };
  };
  /**
   * The roles a call is held to (#1141): one for a role subagent's call, none for the session
   * agent's own or a known other subagent's, and every role when Orrery cannot place the caller.
   */
  const roleOf = (agentId: unknown, agentType: unknown): Held | undefined => {
    const s = o.subagents;
    if (!s) return undefined;
    const unplaced: Held = { name: CLAUDE_SDK_UNATTRIBUTED, roles: [...s.roles.values()] };
    const type = typeof agentType === "string" && agentType !== "" ? agentType : undefined;
    if (typeof agentId !== "string" || agentId === "") {
      // No caller named: the session agent's own call, unless a role subagent is running and
      // this could be one of its calls that Claude Code did not attribute.
      if (type !== undefined) return unplaced;
      return s.roleRunning() ? unplaced : undefined;
    }
    const started = s.taskType(agentId);
    if (started === undefined || (type !== undefined && type !== started)) return unplaced;
    const role = s.roles.get(started);
    return role ? { name: role.role, roles: [role] } : undefined;
  };
  const STRICTNESS = { allow: 0, ask: 1, deny: 2 } as const;
  /**
   * What the policy says about `call`: the session agent's rules, and for a role subagent's call
   * also the role's, the stricter of the two winning (#1141): a role never widens the session.
   */
  const explain = async (call: PolicyCall, held?: Held, seen?: { unreadable: boolean }) => {
    let strictest = explainPermission(await policy(seen), call, scope);
    for (const role of held?.roles ?? []) {
      const theirs = explainPermission(await policy(seen, role), call, scope);
      if (STRICTNESS[theirs.decision] > STRICTNESS[strictest.decision]) strictest = theirs;
    }
    return strictest;
  };
  const record = (call: PolicyCall, toolUseId: string | undefined, decision: string, rule?: PermissionRuleRecord) => {
    // A call with roles active and no caller bound to it is logged as unattributed (#1141 review).
    const role = boundRoles(toolUseId);
    o.onPermission?.({
      ...(toolUseId ? { toolCallId: toolUseId } : {}),
      title: call.title,
      decision,
      ...(rule ? { rule } : {}),
      ...(role ? { subagent: role.name } : {}),
    });
  };
  const describe = (toolName: string, toolInput: unknown, extra: Partial<PolicyCall> = {}): PolicyCall => ({
    ...claudeToolPolicyCall({ toolName, toolInput: asInput(toolInput), cwd: o.cwd }),
    ...extra,
  });

  /**
   * The judge's advice on Claude's ask (#701 per-kind switches, #1146): for a command, and for a
   * write to an existing file in the workspace. Advice only: the person still answers, and it is
   * shown with the ask. Only on Orrery's own machine, where the workspace is the one Orrery checks.
   */
  const judged = o.judgePermission && o.redact ? { judge: o.judgePermission, redact: o.redact } : undefined;
  const localHost = o.remoteWorkspace !== true;
  const commandAdvice =
    judged && o.judgeKinds?.command
      ? judgedLane({
          judge: judged.judge,
          command: o.judgeKinds.command,
          // Advice never allows: nothing reloaded after it decides anything.
          reload: () => policy(),
          localHost,
          redact: judged.redact,
          // Claude carries out what it asks for itself: no read is allowed through this lane.
          reads: false,
        })
      : undefined;
  const editJudge = judged && o.judgeKinds?.edit ? o.judgeKinds.edit : undefined;
  const ownServers = new Set(o.mcpServerNames ?? []);
  /**
   * The MCP class (#1149): advice on a call to a tool on one of Orrery's own in-process servers, by
   * a judged rule naming that server and tool. Asked only when Claude says the server is the
   * host's (`source: "sdk"`) and its name is one Orrery registered. Advice only: that the call is
   * routed to Orrery's server says nothing of what the tool does, so a person still decides.
   */
  const mcpJudge = judged && o.judgeKinds?.mcp ? o.judgeKinds.mcp : undefined;
  const judgeMcp = async (
    call: PolicyCall,
    server: { server: string; tool: string },
    toolInput: unknown,
    source: AskContext["mcpServer"],
    signal: AbortSignal,
  ): Promise<JudgedOperation | undefined> => {
    if (!mcpJudge || !judged) return undefined;
    if (source?.source !== "sdk" || source.name !== server.server || !ownServers.has(server.server)) return undefined;
    const explain = (p: PermissionPolicy) => explainPermission(p, call, scope);
    return judgedMcpLane({ judge: mcpJudge, reload: () => policy(), explain, redact: judged.redact })(
      await policy(),
      { ...server, arguments: toolInput, request: call, ctx: scope },
      signal,
    );
  };
  const outsideJudge = judged && o.judgeKinds?.outsidePath ? o.judgeKinds.outsidePath : undefined;
  const planJudge = judged && o.judgeKinds?.plan ? o.judgeKinds.plan : undefined;
  const elicitationJudge = judged && o.judgeKinds?.elicitation ? o.judgeKinds.elicitation : undefined;
  const promptJudge = judged && o.judgeKinds?.prompt ? o.judgeKinds.prompt : undefined;
  const advise = async (
    loaded: PermissionPolicy,
    call: PolicyCall,
    signal: AbortSignal,
    ask: { toolInput: unknown; ctx: AskContext; inside: boolean; outside: boolean; turn: ClaudeSdkLiveTurn },
  ): Promise<JudgedDecision | undefined> => {
    if (!judged) return undefined;
    // A plan put to a person for approval (#1151): compared with the step's task and deliverables.
    if (call.toolName === "ExitPlanMode") {
      const plan = planOf(call.toolName, ask.toolInput);
      // A turn whose task holds a protected value (#363) shows the judge nothing of it.
      if (!planJudge || plan === undefined || ask.turn.step?.sensitive) return undefined;
      return judgedAdvice({ judge: planJudge, redact: judged.redact })(
        loaded,
        {
          about: "plans",
          title: "Approve a plan before starting work",
          evidence: {
            ...(ask.turn.step ? { task: ask.turn.step.task } : {}),
            ...(ask.turn.step
              ? {
                  deliverables: ask.turn.step.deliverables
                    .filter((d) => d.required)
                    .map((d) => ({
                      kind: d.kind,
                      ...(d.name ? { name: d.name } : {}),
                      path: shownPath(o.cwd, d.path),
                    })),
                }
              : {}),
            plan,
          },
        },
        signal,
      );
    }
    // A call that reaches outside the workspace (#1151): the path Claude was blocked on, or where
    // the call runs, and any directories Claude suggests adding.
    if (outsideJudge && (ask.outside || typeof ask.ctx.blockedPath === "string")) {
      const directories = (ask.ctx.suggestions ?? []).flatMap((s) =>
        s.type === "addDirectories" ? [...s.directories] : [],
      );
      return judgedAdvice({ judge: outsideJudge, redact: judged.redact })(
        loaded,
        {
          about: "outsidePaths",
          title: "Reach a path outside the workspace",
          evidence: {
            tool: call.toolName ?? call.title,
            kind: call.kind,
            ...(typeof ask.ctx.blockedPath === "string" ? { blockedPath: ask.ctx.blockedPath } : {}),
            ...(call.locations.length > 0 ? { paths: [...call.locations] } : {}),
            ...(directories.length > 0 ? { addDirectories: directories } : {}),
          },
        },
        signal,
      );
    }
    // A fetch (#1146) or a call to Orrery's own MCP server (#1149): the lane's verdict, shown as
    // advice. A verdict about a host, or about where a call is routed, bounds neither what is sent
    // nor where a redirect leads, nor what the tool does: it never allows on this route.
    if (ask.inside && fetchTarget(call)) {
      const operation = await judgeOperation(call, signal);
      return operation?.judged ? { ...operation.judged, advisory: true } : undefined;
    }
    const mcp = mcpToolName(call.toolName ?? "");
    if (ask.inside && mcp) {
      const operation = await judgeMcp(call, mcp, ask.toolInput, ask.ctx.mcpServer, signal);
      return operation?.judged ? { ...operation.judged, advisory: true } : undefined;
    }
    if (call.kind === "execute" && commandAdvice) {
      const lane = await commandAdvice(loaded, call, scope, signal);
      return lane.judged?.kind === "command" ? lane.judged : undefined;
    }
    if (call.kind === "edit" && editJudge)
      return judgedEditAdvice({
        judge: editJudge,
        localHost,
        explain: (p) => explainPermission(p, call, scope),
        redact: judged.redact,
      })(loaded, { request: call, ctx: scope }, signal);
    return undefined;
  };

  /**
   * The network class's advice on one call the typed policy asks about only by default (#1146):
   * off unless the owner turned it on. Undefined when the class does not apply to the call;
   * otherwise what the lane decided. The lane itself closes on any typed deny or ask rule that
   * holds for the call, and sends nothing holding a session secret.
   */
  const networkJudge = judged && o.judgeKinds?.network ? o.judgeKinds.network : undefined;
  /** The network class (#1146): Claude's `WebFetch` of one http(s) URL, judged by its host alone. */
  const fetchTarget = (call: PolicyCall): { host: string; protocol: string } | undefined => {
    if (call.toolName !== "WebFetch" || call.kind !== "fetch") return undefined;
    return webFetchTarget(call.input);
  };
  const judgeOperation = async (call: PolicyCall, signal: AbortSignal): Promise<JudgedOperation | undefined> => {
    const target = fetchTarget(call);
    if (!judged || !localHost || !networkJudge || !target) return undefined;
    const explain = (p: PermissionPolicy) => explainPermission(p, call, scope);
    return judgedNetworkLane({ judge: networkJudge, reload: () => policy(), explain, redact: judged.redact })(
      await policy(),
      { ...target, request: call, ctx: scope },
      signal,
    );
  };

  /**
   * The sandbox hosts the judge allowed for this Claude Code process (#1150), by host. Claude
   * Code keeps each one for the rest of its session whatever Orrery later decides, so a grant is
   * only as good as the check that it still holds: the typed policy, with its allows taken away,
   * still asks about the host, and the lane's `stillCovered` still holds (the same rule at the
   * same revision, still matching, no typed restriction). Once one does not, or the policy cannot
   * be read, every grant is dropped, `onHostGrantRevoked` stops Claude Code, and every later call
   * and ask is denied. Nothing here is ever written down.
   */
  const hostGrants = new Map<
    string,
    {
      call: PolicyCall;
      /** The judge's verdict, for a judged grant; a person's has none. */
      judged?: JudgedDecision;
      stillCovered: (policy: PermissionPolicy) => boolean;
    }
  >();
  let hostsRevoked: ClaudeSdkHostGrantRevoked | undefined;
  /** The typed answer for a host ask: a rule's allow never grants a host, so allows are taken away. */
  const hostAnswer = (loaded: PermissionPolicy, call: PolicyCall) =>
    explainPermission(withoutAllows(loaded), call, scope);
  const revokeHosts = (revoked: ClaudeSdkHostGrantRevoked) => {
    if (hostsRevoked) return;
    hostsRevoked = revoked;
    hostGrants.clear();
    o.logger.warn("a judged sandbox host grant no longer holds; stopping Claude Code", { ...revoked });
    try {
      o.onHostGrantRevoked?.(revoked);
    } catch {
      // The session's own failure to stop is its to report; the grants are gone either way.
    }
  };
  const checkHostGrants = async (): Promise<boolean> => {
    if (hostsRevoked) return false;
    if (hostGrants.size === 0) return true;
    const seen = { unreadable: false };
    let now: PermissionPolicy;
    try {
      now = await policy(seen);
    } catch {
      revokeHosts({ host: hostGrants.keys().next().value!, reason: "unreadable" });
      return false;
    }
    if (seen.unreadable) {
      revokeHosts({ host: hostGrants.keys().next().value!, reason: "unreadable" });
      return false;
    }
    for (const [host, grant] of hostGrants) {
      let holds: boolean;
      try {
        holds = hostAnswer(now, grant.call).decision === "ask" && grant.stillCovered(now);
      } catch {
        holds = false;
      }
      if (!holds) {
        revokeHosts({ host, reason: "changed" });
        return false;
      }
    }
    return hostsRevoked === undefined;
  };

  /**
   * A person's answer to a sandbox host ask (#1150), when no judged rule allowed it: asked with
   * the judge's view, if it gave one, and with options that say what a yes grants (one-time
   * kinds only reach a person: the agent remembers nothing of Orrery's). A yes holds only if the
   * policy, read again after the answer, still asks about the host and the turn is still live.
   */
  const personHostAsk = async (
    call: PolicyCall,
    host: string,
    toolInput: unknown,
    toolUseId: string,
    signal: AbortSignal,
    turn: { id: string; signal: AbortSignal },
    loaded: PermissionPolicy,
    advice: JudgedDecision | undefined,
    refuse: (
      decision: string,
      message: string,
      interrupt?: boolean,
      rule?: PermissionRuleRecord,
    ) => {
      behavior: "deny";
      message: string;
      toolUseID: string;
    },
  ): Promise<Awaited<ReturnType<CanUseTool>>> => {
    const live = () => o.liveTurn()?.id === turn.id && !turn.signal.aborted && !signal.aborted && !hostsRevoked;
    const typed = hostAnswer(loaded, call);
    const rule = advice ? permissionRuleRecord({ ...typed, judged: advice }) : ruleOf(typed);
    if (advice) record(call, toolUseId, "judged:advisory", rule);
    let answerNote: string | undefined;
    const invocation: PermissionInvocation = {
      sessionId: o.sessionId,
      turnId: turn.id,
      invocationId: randomUUID(),
      signal: AbortSignal.any([turn.signal, signal]),
      onAnswerNote: (n) => {
        answerNote = n;
      },
    };
    let asked: Awaited<ReturnType<typeof resolvePermission>>;
    try {
      asked = await resolvePermission(withoutAllows(loaded), {
        request: {
          sessionId: o.sessionId,
          toolCall: {
            toolCallId: toolUseId,
            title: `Let sandboxed commands reach ${host} for the rest of this Claude session`,
            kind: "fetch",
            locations: [],
            rawInput: toolInput,
            _meta: { claudeAgentSdk: { toolName: CLAUDE_SANDBOX_NETWORK_ASK, sandboxHost: host } },
          },
          options: [
            { optionId: "allow-session", name: CLAUDE_SANDBOX_HOST_ALLOW, kind: "allow_once" },
            { optionId: "reject", name: "Reject", kind: "reject_once" },
          ],
        },
        call,
        signal: invocation.signal,
        scope,
        ...(o.askPermission
          ? {
              ask: async (request: acp.RequestPermissionRequest) => {
                try {
                  return await (advice
                    ? o.askPermission!(request, invocation, advice)
                    : o.askPermission!(request, invocation));
                } catch (error) {
                  // A retired ask has nothing left to fail; a live one fails its turn.
                  if (live()) o.onAskFailed?.(turn.id, error);
                  throw error;
                }
              },
            }
          : {}),
      });
    } catch {
      return refuse("ask:failed", CLAUDE_SDK_DENIALS.failed, false, rule);
    }
    if (!live()) return refuse(`${asked.decision}:turn-ended`, CLAUDE_SDK_DENIALS.cancelled, false, rule);
    if (asked.decision !== "ask:allow_once")
      return refuse(
        asked.decision === "deny" ? "deny:sandbox-network" : asked.decision,
        asked.decision === "ask:no-answerer" || asked.decision === "deny"
          ? CLAUDE_SDK_DENIALS.sandboxNetwork
          : asked.decision.startsWith("ask:reject")
            ? declinedWith(answerNote)
            : CLAUDE_SDK_DENIALS.unanswered,
        false,
        asked.rule ?? rule,
      );
    // The wait may have been long: the policy as it is now must still only ask about the host.
    const seen = { unreadable: false };
    let now: PermissionPolicy;
    try {
      now = await policy(seen);
    } catch {
      return refuse("ask:host-session:failed", CLAUDE_SDK_DENIALS.failed, false, rule);
    }
    if (seen.unreadable || hostAnswer(now, call).decision !== "ask" || !live())
      return refuse("ask:host-session:changed-since", CLAUDE_SDK_DENIALS.changed, false, rule);
    hostGrants.set(host, { call, stillCovered: () => true });
    record(call, toolUseId, "ask:host-session", asked.rule ?? rule);
    // Claude Code keeps the host for its session; `hostGrants` is what Orrery keeps checking.
    return { behavior: "allow", updatedInput: asInput(toolInput), toolUseID: toolUseId };
  };

  /**
   * A sandbox host ask (#1150): allowed for the rest of this Claude Code process, and only while
   * the turn that made it is live, by
   * - a judged network rule that covers the host, through the network lane (#1184's checks: a
   *   typed deny or ask for it closes the lane, a description holding a session secret is not
   *   sent, the policy is read again after the verdict); or else
   * - a person, asked with what the answer really grants: "Allow for this Claude session". A
   *   rule's allow never grants a host, so the person is asked unless a typed deny refuses it.
   * Either grant is checked again like any other (`hostGrants`): a typed deny for the host later
   * revokes a person's, and the session restarts Claude Code without it.
   */
  const sandboxHostAsk = async (
    call: PolicyCall,
    toolInput: unknown,
    toolUseId: string,
    signal: AbortSignal,
    refuse: (
      decision: string,
      message: string,
      interrupt?: boolean,
      rule?: PermissionRuleRecord,
    ) => {
      behavior: "deny";
      message: string;
      toolUseID: string;
    },
  ): Promise<Awaited<ReturnType<CanUseTool>>> => {
    const host = sandboxAskHost(toolInput);
    // Never with role subagents (#1141): a grant is Claude Code's whole process's, so a role held
    // to stricter rules would reach the host through it unasked (`claudeSdkHostGrantsOn`).
    if (!o.sandboxHostGrants || o.subagents !== undefined || !localHost || host === undefined)
      return refuse("deny:sandbox-network", CLAUDE_SDK_DENIALS.sandboxNetwork);
    const turn = o.liveTurn();
    if (!turn || signal.aborted) return refuse("ask:no-turn", CLAUDE_SDK_DENIALS.noTurn);
    const live = () => o.liveTurn()?.id === turn.id && !signal.aborted && !hostsRevoked;
    const seen = { unreadable: false };
    const loaded = await policy(seen);
    // A layer that could not be read may hold the restriction that would close the lane.
    if (seen.unreadable) return refuse("deny:sandbox-network:unreadable", CLAUDE_SDK_DENIALS.sandboxNetwork);
    const explain = (p: PermissionPolicy) => hostAnswer(p, call);
    const operation =
      judged && networkJudge
        ? await judgedNetworkLane({
            judge: networkJudge,
            reload: () => policy(),
            explain,
            redact: judged.redact,
          })(
            loaded,
            { host, protocol: CLAUDE_SANDBOX_HOST_PROTOCOL, request: call, ctx: scope },
            AbortSignal.any([turn.signal, signal]),
          ).catch(() => undefined)
        : undefined;
    if (!operation?.allowed)
      return personHostAsk(call, host, toolInput, toolUseId, signal, turn, loaded, operation?.judged, refuse);
    // The policy as it is now, at the handoff: still asking only, the allowing rule still there.
    const now = await policy(seen);
    if (seen.unreadable || explain(now).decision !== "ask" || !operation.stillCovered(now) || !live())
      return refuse("judged:changed-since", CLAUDE_SDK_DENIALS.sandboxNetwork, false, judgedRecord(operation.judged));
    hostGrants.set(host, { call, judged: operation.judged, stillCovered: operation.stillCovered });
    record(call, toolUseId, "judged:host-session", judgedRecord(operation.judged));
    // Claude Code keeps the host for its session; `hostGrants` is what Orrery keeps checking.
    return { behavior: "allow", updatedInput: asInput(toolInput), toolUseID: toolUseId };
  };

  const deny = (reason: string): HookJSONOutput => ({
    hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: "deny", permissionDecisionReason: reason },
  });

  // A file named in a way Orrery's checks would read as another file (#1803), on Windows only.
  const shares =
    process.platform === "win32" ? windowsSessionShares([o.cwd, ...(o.additionalDirectories ?? [])]) : undefined;
  const unplainPath = (call: PolicyCall): boolean =>
    shares !== undefined && (call.locations ?? []).some((path) => !windowsPathCheckable(path, shares));

  const askClaude = (reason: string): HookJSONOutput => ({
    hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: "ask", permissionDecisionReason: reason },
  });

  /** The hook's answer, and what the telemetry line says it decided and why. */
  type Gated = { out: HookJSONOutput; decision: "allow" | "ask" | "deny"; rule: string; call: PolicyCall };

  // Every failure on the way to a verdict is an explicit deny: a rejected callback is not one
  // (#1306 review), and nothing here relies on how the SDK treats it.
  const preToolUse: HookCallback = async (hookInput) => {
    if (hookInput.hook_event_name !== "PreToolUse") return {};
    const started = performance.now();
    const at = new Date().toISOString();
    let gated: Gated | undefined;
    let out: HookJSONOutput;
    try {
      gated = await gate(hookInput);
      out = gated.out;
    } catch (error) {
      o.logger.warn("Orrery could not decide a Claude tool call; denying it", { error: errorName(error) });
      out = deny(CLAUDE_SDK_DENIALS.failed);
    }
    // The answer is settled; recording is beside it and can never replace it.
    if (o.onToolCallTelemetry)
      try {
        o.onToolCallTelemetry(telemetryLine(hookInput, gated, at, Math.max(0, performance.now() - started)));
      } catch {
        // A line that cannot be built or kept is dropped, never the answer.
      }
    return out;
  };

  const gate = async (hookInput: PreToolUseInput): Promise<Gated> => {
    const toolName = hookInput.tool_name;
    const call = describe(toolName, hookInput.tool_input);
    const toolUseId = hookInput.tool_use_id;
    // A tool-only session (#1904): no tool but its own runs, whatever would decide it below.
    if (o.toolOnly && !o.toolOnly.has(toolName)) {
      record(call, toolUseId, "gate:deny:tool-only");
      return { out: deny(CLAUDE_SDK_DENIALS.toolOnly), decision: "deny", rule: "tool-only", call };
    }
    // Which role subagent makes this call (#1141), settled first so every record names it.
    const role = roleOf(hookInput.agent_id, hookInput.agent_type);
    bind(toolUseId, role);
    const gated = (out: HookJSONOutput, decision: Gated["decision"], rule: string): Gated => ({
      out,
      decision,
      rule,
      call,
    });
    // A host grant that no longer holds stops the session (#1150): nothing runs meanwhile.
    if (!(await checkHostGrants())) {
      record(call, toolUseId, "gate:deny:host-grant-revoked");
      return gated(deny(CLAUDE_SDK_DENIALS.hostGrantRevoked), "deny", "host-grant-revoked");
    }
    if (STATE_ONLY_TOOLS.has(toolName)) return gated({}, "allow", "state-only");
    if (o.typedResult === true && toolName === CLAUDE_STRUCTURED_OUTPUT_TOOL) return gated({}, "allow", "typed-result");
    // Orrery's own tool (#1142) decides at run time what it does; outside a live turn it is refused here.
    if (o.orreryTools?.has(toolName)) {
      if (!o.liveTurn()) {
        record(call, toolUseId, "gate:no-turn");
        return gated(deny(CLAUDE_SDK_DENIALS.noTurn), "deny", "no-turn");
      }
      return gated({}, "allow", "orrery-tool");
    }
    // Claude's question (#1135) is a person's to answer, never the policy's: it goes to Claude's
    // ask, where `canUseTool` puts it to a person, in a live turn only.
    if (toolName === CLAUDE_ASK_USER_QUESTION) {
      if (!o.liveTurn()) {
        record(call, toolUseId, "gate:no-turn");
        return gated(deny(CLAUDE_SDK_DENIALS.noTurn), "deny", "no-turn");
      }
      return gated(askClaude("Orrery puts this question to a person."), "ask", "question");
    }
    if (CLAUDE_SDK_SEARCH_TOOLS.has(toolName)) {
      record(call, toolUseId, "gate:deny:search");
      return gated(deny(CLAUDE_SDK_DENIALS.search), "deny", "search");
    }
    if (unplainPath(call)) {
      record(call, toolUseId, "gate:deny:path-form");
      return gated(deny(CLAUDE_SDK_DENIALS.pathForm), "deny", "path-form");
    }
    const turn = o.liveTurn();
    if (!turn) {
      record(call, toolUseId, "gate:no-turn");
      return gated(deny(CLAUDE_SDK_DENIALS.noTurn), "deny", "no-turn");
    }
    // Where the call runs is settled before the policy is read, for every call, so whatever the
    // policy says now or when Claude asks, a call outside the workspace is a person's to allow.
    // A rule is relative to the workspace: a call running somewhere else is not the call it granted.
    const roots = [o.cwd, ...(o.additionalDirectories ?? [])];
    // A call that does not say where it runs is not known to run in the workspace.
    const where = typeof hookInput.cwd === "string" && hookInput.cwd !== "" ? hookInput.cwd : undefined;
    const inside =
      o.remoteWorkspace !== true && where !== undefined && roots.some((root) => existingDirectoryWithin(where, root));
    if (toolUseId) {
      for (const [id, entry] of workspaceScope) if (entry.turnId !== turn.id) workspaceScope.delete(id);
      // Forgetting the oldest only makes its call a person's to decide.
      while (workspaceScope.size >= WORKSPACE_SCOPE_LIMIT) workspaceScope.delete(workspaceScope.keys().next().value!);
      workspaceScope.set(toolUseId, {
        turnId: turn.id,
        tool: toolName,
        input: JSON.stringify(hookInput.tool_input ?? null),
        inside,
      });
    }
    const seen = { unreadable: false };
    const explained = await explain(call, role, seen);
    if (o.liveTurn()?.id !== turn.id) {
      record(call, toolUseId, "gate:turn-ended");
      return gated(deny(CLAUDE_SDK_DENIALS.noTurn), "deny", "no-turn");
    }
    if (explained.decision === "deny") {
      const isProtected = explained.basis === "protected";
      record(call, toolUseId, isProtected ? "gate:deny:protected" : "gate:deny", ruleOf(explained));
      return gated(
        deny(isProtected ? CLAUDE_SDK_DENIALS.protected : CLAUDE_SDK_DENIALS.policy),
        "deny",
        isProtected ? "protected" : seen.unreadable ? "sidecar-unreadable" : "policy",
      );
    }
    // The owner's `tool.pre` hooks (#1939): after the policy, on what it allowed or asks about
    // (a call outside the workspace is an ask), and only ever stricter.
    if (o.toolHooks) {
      const before = explained.decision === "ask" || !inside ? "ask" : "allow";
      const hooked = await gateToolPre(
        o.toolHooks,
        { ...explained, decision: before },
        { call, toolCallId: toolUseId },
        turn.signal,
      );
      if (o.liveTurn()?.id !== turn.id) {
        record(call, toolUseId, "gate:turn-ended");
        return gated(deny(CLAUDE_SDK_DENIALS.noTurn), "deny", "no-turn");
      }
      if (toolUseId) {
        for (const [id, entry] of hookedByToolUse) if (entry.turnId !== turn.id) hookedByToolUse.delete(id);
        while (hookedByToolUse.size >= WORKSPACE_SCOPE_LIMIT)
          hookedByToolUse.delete(hookedByToolUse.keys().next().value!);
        hookedByToolUse.set(toolUseId, { turnId: turn.id, gated: hooked });
      }
      if (hooked.explained.decision === "deny") {
        record(
          call,
          toolUseId,
          hooked.failed ? "gate:deny:hook-failed" : "gate:deny:hook",
          withHooks(ruleOf(explained), hooked.hooks),
        );
        return gated(deny(hookDenial(hooked.hooks)), "deny", "hook");
      }
      if (hooked.explained.decision === "ask" && before === "allow") {
        record(call, toolUseId, "gate:ask:hook", withHooks(ruleOf(explained), hooked.hooks));
        return gated(askClaude("An owner's hook asks a person about this tool call."), "ask", "hook");
      }
    }
    // To Claude's ask, so `canUseTool` decides it: a call Claude would let through by itself
    // still reaches Orrery's answerer.
    if (explained.decision === "ask") {
      return gated(
        askClaude("Orrery's permission policy asks about this tool call."),
        "ask",
        seen.unreadable ? "sidecar-unreadable" : "policy",
      );
    }
    // Allowed, but running outside the workspace: asked about, as by the ACP route's hook.
    if (!inside) {
      record(call, toolUseId, "gate:ask:cwd-outside-workspace");
      return gated(
        askClaude("This tool call runs outside the run's workspace, so no workspace grant covers it."),
        "ask",
        "cwd-outside-workspace",
      );
    }
    // Allowed by Orrery: Claude's own check still runs, and any ask it makes comes to `canUseTool`.
    return gated({}, "allow", "policy");
  };

  const canUseTool: CanUseTool = async (toolName, toolInput, ctx) => {
    try {
      return await answer(toolName, toolInput, ctx);
    } catch (error) {
      o.logger.warn("Orrery could not answer a Claude permission ask; denying it", { error: errorName(error) });
      return { behavior: "deny", message: CLAUDE_SDK_DENIALS.failed, toolUseID: ctx.toolUseID };
    }
  };

  const answer: CanUseTool = async (toolName, toolInput, ctx) => {
    const toolUseId = ctx.toolUseID;
    // Taken before anything is awaited, so no other ask for this use can draw on it.
    const where = workspaceScope.get(toolUseId);
    workspaceScope.delete(toolUseId);
    // What the owner's hooks said about this very call in `PreToolUse` (#1939), taken once like `where`.
    const hookedEntry = hookedByToolUse.get(toolUseId);
    hookedByToolUse.delete(toolUseId);
    const parent = o.parentOf(toolUseId);
    // The roles this call is held to (#1141): as the hook found this very call, and from the id
    // Claude Code gives here. Two answers that differ place the caller nowhere: every role.
    const bound = roleByToolUse.get(toolUseId);
    const hooked = bound === UNRESTRICTED ? undefined : bound;
    const asked = typeof ctx.agentID === "string" && ctx.agentID !== "" ? roleOf(ctx.agentID, undefined) : hooked;
    const role =
      hooked !== undefined && asked !== undefined && hooked.name !== asked.name
        ? roleOf(undefined, CLAUDE_SDK_UNATTRIBUTED)
        : (asked ?? hooked ?? roleOf(undefined, undefined));
    bind(toolUseId, role);
    const reason = claudeLabel(ctx.decisionReason, MAX_CONTEXT);
    const call = describe(toolName, toolInput, {
      ...(parent ? { caller: { parentToolCallId: parent } } : {}),
      ...(reason ? { reason } : {}),
    });
    const refuse = (decision: string, message: string, interrupt = false, rule?: PermissionRuleRecord) => {
      record(call, toolUseId, decision, rule);
      return { behavior: "deny" as const, message, ...(interrupt ? { interrupt: true } : {}), toolUseID: toolUseId };
    };
    // A tool-only session (#1904): no tool but its own runs, a sandbox's host ask included.
    if (o.toolOnly && !o.toolOnly.has(toolName)) return refuse("ask:deny:tool-only", CLAUDE_SDK_DENIALS.toolOnly);
    if (!(await checkHostGrants()))
      return refuse("ask:deny:host-grant-revoked", CLAUDE_SDK_DENIALS.hostGrantRevoked, true);
    if (CLAUDE_SDK_SEARCH_TOOLS.has(toolName)) return refuse("ask:deny:search", CLAUDE_SDK_DENIALS.search);
    if (unplainPath(call)) return refuse("ask:deny:path-form", CLAUDE_SDK_DENIALS.pathForm);
    // A grant for the whole Claude session, the judge's or a person's (#1150); see `sandboxHostAsk`.
    if (toolName === CLAUDE_SANDBOX_NETWORK_ASK) return sandboxHostAsk(call, toolInput, toolUseId, ctx.signal, refuse);
    const turn = o.liveTurn();
    if (!turn || ctx.signal.aborted) return refuse("ask:no-turn", CLAUDE_SDK_DENIALS.noTurn);
    if (toolName === CLAUDE_ASK_USER_QUESTION) return question(toolInput, toolUseId, turn, ctx.signal, refuse);
    // Orrery's own tool (#1142): this call only, and the tool decides what it does when it runs.
    if (o.orreryTools?.has(toolName)) {
      record(call, toolUseId, "orrery-tool");
      return { behavior: "allow", updatedInput: asInput(toolInput), toolUseID: toolUseId };
    }
    // Before any rule or person: a plan nobody could read whole is not approved by anyone.
    if ((planOf(toolName, toolInput)?.length ?? 0) > CLAUDE_PLAN_REVIEW_LIMIT)
      return refuse("plan:too-long", CLAUDE_SDK_DENIALS.planTooLong);
    // A person's note with their answer (#1122): told to the model only with their decline.
    let answerNote: string | undefined;
    const invocation: PermissionInvocation = {
      sessionId: o.sessionId,
      turnId: turn.id,
      invocationId: randomUUID(),
      signal: AbortSignal.any([turn.signal, ctx.signal]),
      onAnswerNote: (note) => {
        answerNote = note;
      },
    };
    const live = () => o.liveTurn()?.id === turn.id && !invocation.signal.aborted;
    // Unless the hook saw this very call inside the workspace in this turn, no rule's allow
    // covers it: a person decides.
    const personOnly = !(
      where?.inside &&
      where.turnId === turn.id &&
      where.tool === toolName &&
      where.input === JSON.stringify(toolInput ?? null)
    );
    const mcp = mcpToolName(toolName);
    let resolved: Awaited<ReturnType<typeof resolvePermission>>;
    try {
      // A role subagent's call (#1141) is resolved on the role's rules, never more widely than the
      // session agent's: what the session agent denies is refused, and what it does not allow
      // outright no rule of the role's allows either.
      // With more than one role (a caller Orrery cannot place), the session agent's rules are
      // the base and every role can only take allows away or refuse.
      const single = role?.roles.length === 1 ? role.roles[0] : undefined;
      let loaded = await policy(undefined, single);
      const others = single ? [undefined] : (role?.roles ?? []);
      for (const other of others) {
        const own = explainPermission(await policy(undefined, other), call, scope);
        if (own.decision === "deny")
          return refuse(
            own.basis === "protected" ? "deny:protected" : "deny",
            own.basis === "protected" ? CLAUDE_SDK_DENIALS.protected : CLAUDE_SDK_DENIALS.policy,
            false,
            ruleOf(own),
          );
        if (own.decision !== "allow") loaded = withoutAllows(loaded);
      }
      const decided = personOnly ? withoutAllows(loaded) : loaded;
      // Only for a call a person will be asked about: advice decides nothing (#1146).
      const typed = explainPermission(decided, call, scope);
      const advice =
        o.askPermission && typed.decision === "ask"
          ? await advise(decided, call, invocation.signal, {
              toolInput,
              ctx,
              inside: !personOnly,
              outside: where !== undefined && !where.inside,
              turn,
            }).catch(() => undefined)
          : undefined;
      if (advice) record(call, toolUseId, "judged:advisory", permissionRuleRecord({ ...typed, judged: advice }));
      resolved = await resolvePermission(decided, {
        request: askRequest(o.sessionId, toolUseId, call, toolInput, ctx, role?.name),
        call,
        signal: invocation.signal,
        scope,
        // The hooks' answer from `PreToolUse` for this turn's call stands; without one they are asked here (#1939).
        ...(o.toolHooks ? { toolHooks: o.toolHooks } : {}),
        ...(hookedEntry && hookedEntry.turnId === turn.id ? { toolPre: hookedEntry.gated } : {}),
        ...(o.askPermission
          ? {
              ask: async (request: acp.RequestPermissionRequest, judged?: JudgedDecision) => {
                const said = judged ?? advice;
                try {
                  return await (said
                    ? o.askPermission!(request, invocation, said)
                    : o.askPermission!(request, invocation));
                } catch (error) {
                  // A retired ask has nothing left to fail; a live one fails its turn.
                  if (live()) o.onAskFailed?.(turn.id, error);
                  throw error;
                }
              },
            }
          : {}),
      });
    } catch {
      return refuse("ask:failed", CLAUDE_SDK_DENIALS.failed, !live());
    }
    const { decision, rule } = resolved;
    // The person stopped the turn while it was asked: Claude stops too.
    if (!live())
      return refuse(
        decision === "ask:expired" ? decision : `${decision}:turn-ended`,
        CLAUDE_SDK_DENIALS.cancelled,
        true,
        rule,
      );
    if (decision === "allow" || decision === "ask:allow_once") {
      // The policy may have changed meanwhile. A deny always wins. An automatic allow stands only
      // while the policy still allows: if it now asks, nobody answered this call, so it is refused.
      // A person's one-time allow stands while the policy still asks (or allows).
      const now = await explain(call, role);
      if (now.decision === "deny") return refuse(`${decision}:denied-since`, CLAUDE_SDK_DENIALS.changed, false, rule);
      if (decision === "allow" && now.decision !== "allow")
        return refuse("allow:ask-since", CLAUDE_SDK_DENIALS.askedSince, false, rule);
      if (!live()) return refuse(`${decision}:turn-ended`, CLAUDE_SDK_DENIALS.cancelled, true, rule);
      record(call, toolUseId, decision, rule);
      // An answer from an earlier turn can no longer be used: dropped, so the map stays small.
      for (const [id, g] of mcpGrants) if (g.turnId !== turn.id) mcpGrants.delete(id);
      if (mcp)
        mcpGrants.set(toolUseId, {
          turnId: turn.id,
          ...mcp,
          arguments: JSON.stringify(toolInput ?? null),
          grantedBy: decision,
        });
      // This call only. No `updatedPermissions`: Claude remembers nothing, and asks again.
      return { behavior: "allow", updatedInput: asInput(toolInput), toolUseID: toolUseId };
    }
    const message = decision.startsWith("deny:hook")
      ? hookDenial(rule?.hooks)
      : decision === "deny:protected"
        ? CLAUDE_SDK_DENIALS.protected
        : decision === "deny"
          ? CLAUDE_SDK_DENIALS.policy
          : decision === "ask:no-answerer"
            ? CLAUDE_SDK_DENIALS.noAnswerer
            : decision.startsWith("ask:reject")
              ? declinedWith(answerNote)
              : // No answer, or one that was not an offered option (#1128): an ask, not a failure.
                decision === "ask:cancelled"
                ? CLAUDE_SDK_DENIALS.unanswered
                : CLAUDE_SDK_DENIALS.failed;
    return refuse(decision, message, false, rule);
  };

  /**
   * Claude's question (#1135), put to a person as the ACP route puts an agent's form. Answered,
   * the tool runs with the person's answer in its input, this call only; anything else denies it.
   */
  const question = async (
    toolInput: unknown,
    toolUseId: string,
    turn: ClaudeSdkLiveTurn,
    signal: AbortSignal,
    refuse: (decision: string, message: string, interrupt?: boolean) => Awaited<ReturnType<CanUseTool>>,
  ): Promise<Awaited<ReturnType<CanUseTool>>> => {
    if (!o.askElicitation) return refuse("question:no-answerer", CLAUDE_SDK_DENIALS.noQuestion);
    const shown = askUserQuestionForm(toolInput);
    if ("refused" in shown) {
      o.logger.debug("Claude's question not shown", { reason: shown.refused });
      return refuse("question:refused", CLAUDE_SDK_DENIALS.questionRefused);
    }
    const invocation: PermissionInvocation = {
      sessionId: o.sessionId,
      turnId: turn.id,
      invocationId: randomUUID(),
      signal: AbortSignal.any([turn.signal, signal]),
    };
    const live = () => o.liveTurn()?.id === turn.id && !invocation.signal.aborted;
    let answer: ElicitationAnswer | undefined;
    try {
      answer = await o.askElicitation(shown.form, invocation, { toolCallId: toolUseId });
    } catch (error) {
      // As for a permission ask: a retired question has nothing left to fail; a live one fails its turn.
      if (live()) o.onAskFailed?.(turn.id, error);
      return refuse("question:failed", CLAUDE_SDK_DENIALS.failed, !live());
    }
    if (!live()) return refuse("question:turn-ended", CLAUDE_SDK_DENIALS.cancelled, true);
    if (!answer) return refuse("question:unanswered", CLAUDE_SDK_DENIALS.questionUnanswered);
    o.onPermission?.({
      toolCallId: toolUseId,
      title: describe(CLAUDE_ASK_USER_QUESTION, toolInput).title,
      decision: `question:${answer.action}`,
    });
    return {
      behavior: "allow",
      updatedInput: answeredAskUserQuestion(asInput(toolInput), shown.questions, answer),
      toolUseID: toolUseId,
    };
  };

  /**
   * A request to one of the session's Orrery-run MCP servers (#1125), as the relay checks it at
   * dispatch, with the ACP route's rules: a listing needs a live session; a tool call needs the
   * live turn and Orrery's policy for `"<server>: <tool>"`, read now and again at the handoff.
   *
   * Claude asks Orrery about the tool use first (the hook, then `canUseTool`), so the relay asks
   * nobody: a call Claude's ask allowed for this tool use, in this turn, with these arguments,
   * stands as that answer did (a deny since wins; an automatic allow needs the policy still to
   * allow). Any other call is served only while the policy allows it outright. Each answer is
   * used once.
   */
  const authorizeMcp = async (
    call: McpRelayCall,
    request: AbortSignal,
    context?: McpRelayContext,
  ): Promise<McpRelayDispatch> => {
    const sessionSignal = o.sessionSignal ?? new AbortController().signal;
    if (sessionSignal.aborted) throw new Error("the session has ended");
    if (call.method !== "tools/call") {
      const check = () => {
        if (sessionSignal.aborted) throw new Error("the session ended before the request was sent");
      };
      return { signal: sessionSignal, dispatch: check, recheck: async () => check() };
    }
    const toolName = `mcp__${call.server}__${call.tool}`;
    const policyCall = describe(toolName, call.arguments);
    const refuse = (decision: string, reason: string): never => {
      record(policyCall, context?.toolUseId, `mcp:${decision}`);
      throw new Error(reason);
    };
    const turn = o.liveTurn();
    if (!turn) return refuse("no-turn", "no live turn: Orrery relays tool calls only in one");
    const live = () => o.liveTurn()?.id === turn.id && !sessionSignal.aborted && !request.aborted;
    let grantedBy: McpGrant["grantedBy"] | undefined;
    if (context?.toolUseId !== undefined) {
      const grant = mcpGrants.get(context.toolUseId);
      mcpGrants.delete(context.toolUseId);
      if (
        grant &&
        grant.turnId === turn.id &&
        grant.server === call.server &&
        grant.tool === call.tool &&
        grant.arguments === JSON.stringify(call.arguments ?? null)
      ) {
        grantedBy = grant.grantedBy;
      }
    }
    // Only a use the hook or Claude's ask placed is held to fewer than every role (#1141 review).
    const role = boundRoles(context?.toolUseId);
    const decide = async (stage: string) => {
      const now = (await explain(policyCall, role)).decision;
      if (now === "deny") return refuse(`${stage}denied`, "Orrery's policy denies it");
      if (now === "ask" && grantedBy !== "ask:allow_once")
        return refuse(`${stage}asks`, "Orrery's policy asks about it, and nobody was asked for this call");
      if (!live()) return refuse(`${stage}turn-ended`, "the turn ended before the tool call was sent");
    };
    await decide("");
    record(policyCall, context?.toolUseId, `mcp:${grantedBy ?? "allow"}`);
    return {
      signal: turn.signal,
      dispatch: () => {
        if (!live()) refuse("dispatch:turn-ended", "the turn ended before the tool call was sent");
      },
      // At the handoff to the server: the policy as it is now, the same turn.
      recheck: () => decide("recheck:"),
    };
  };

  /**
   * A form an Orrery-run MCP server asks a person to fill in during one of Claude's tool calls
   * (#1135), put to a person as an agent's form is on the ACP route (#1133): Orrery's checked
   * subset of the server's schema, in this live turn only, answered only by a person. A form
   * Orrery cannot show whole is declined, nobody asked; no answer, or a turn that ended, is a
   * cancel. The server gets the person's answer, checked against the form, and nothing else.
   */
  const elicitMcp = async (
    request: McpRelayElicitation,
    signal: AbortSignal,
    context?: McpRelayContext,
  ): Promise<McpRelayElicitationResult> => {
    const title = `${request.server}: form`;
    const note = (decision: string) =>
      o.onPermission?.({ ...(context?.toolUseId ? { toolCallId: context.toolUseId } : {}), title, decision });
    const turn = o.liveTurn();
    if (!turn || signal.aborted) {
      note("mcp-question:no-turn");
      return { action: "cancel" };
    }
    if (!o.askElicitation) {
      note("mcp-question:no-answerer");
      return { action: "cancel" };
    }
    // Whose form it is, in Orrery's words, ahead of what the server wrote; checked as shown, so a
    // message that no longer fits whole with it is declined rather than cut.
    const checked = elicitationForm(`${request.server} asks: ${request.message}`, request.requestedSchema);
    if ("refused" in checked) {
      o.logger.debug("MCP server's form not shown", { server: request.server, reason: checked.refused });
      note("mcp-question:refused");
      return { action: "decline" };
    }
    const form = checked.form;
    // The judge's advice on this form (#1152), shown on it: the person still fills it in or not.
    let judgedForm: JudgedDecision | undefined;
    if (elicitationJudge && judged)
      judgedForm = await judgedAdvice({ judge: elicitationJudge, redact: judged.redact })(
        await policy(),
        {
          about: "elicitations",
          title: `A form from MCP server ${request.server}`,
          evidence: {
            server: request.server,
            message: request.message,
            fields: form.fields.map((f) => ({
              key: f.key,
              ...(f.title ? { title: f.title } : {}),
              kind: f.kind,
              ...("format" in f && f.format ? { format: f.format } : {}),
            })),
          },
        },
        signal,
      ).catch(() => undefined);
    if (judgedForm) note("mcp-question:judged:advisory");
    const invocation: PermissionInvocation = {
      sessionId: o.sessionId,
      turnId: turn.id,
      invocationId: randomUUID(),
      signal: AbortSignal.any([turn.signal, signal]),
    };
    const live = () => o.liveTurn()?.id === turn.id && !invocation.signal.aborted;
    let answer: ElicitationAnswer | undefined;
    try {
      answer = await o.askElicitation(form, invocation, {
        ...(context?.toolUseId ? { toolCallId: context.toolUseId } : {}),
        ...(judgedForm ? { judged: judgedForm } : {}),
      });
    } catch (error) {
      if (live()) o.onAskFailed?.(turn.id, error);
      note("mcp-question:failed");
      return { action: "cancel" };
    }
    if (!answer || !live()) {
      note("mcp-question:unanswered");
      return { action: "cancel" };
    }
    note(`mcp-question:${answer.action}`);
    return answer.action === "accept" ? { action: "accept", content: answer.content } : { action: "decline" };
  };

  /**
   * Claude Code's offer to retry a refused turn on its fallback model (#1135,
   * `refusal-fallback.ts`), put to a person in the live turn as Claude's questions are. Only a
   * person's pick of "retry" retries; any other answer, none, a turn that ended, an offer Orrery
   * cannot show or another dialog kind is `cancelled`, and the turn ends with the refusal.
   */
  const userDialog: OnUserDialog = async (request, { signal }): Promise<UserDialogResult> => {
    const toolCallId = typeof request.toolUseID === "string" ? request.toolUseID : undefined;
    const note = (decision: string) =>
      o.onPermission?.({ ...(toolCallId ? { toolCallId } : {}), title: "Claude: retry on another model", decision });
    const cancelled = (decision: string): UserDialogResult => {
      note(decision);
      return { behavior: "cancelled" };
    };
    if (request.dialogKind !== CLAUDE_REFUSAL_FALLBACK_DIALOG) {
      o.logger.debug("Claude Code dialog not shown", { kind: String(request.dialogKind).slice(0, 100) });
      return cancelled("fallback:unknown-dialog");
    }
    const turn = o.liveTurn();
    if (!turn || signal.aborted) return cancelled("fallback:no-turn");
    if (!o.askElicitation) return cancelled("fallback:no-answerer");
    const shown = refusalFallbackForm(request.payload);
    if ("refused" in shown) {
      o.logger.debug("Claude Code's model fallback offer not shown", { reason: shown.refused });
      return cancelled("fallback:refused");
    }
    // Only an offer from the session's own model to one it offers is put to anybody; whatever
    // cannot be established ends without a retry.
    const { originalModel, fallbackModel } = request.payload as { originalModel: unknown; fallbackModel: unknown };
    const eligible = () =>
      typeof originalModel === "string" &&
      typeof fallbackModel === "string" &&
      o.modelFallback?.eligible(originalModel, fallbackModel) === true;
    if (!eligible()) return cancelled("fallback:ineligible");
    const invocation: PermissionInvocation = {
      sessionId: o.sessionId,
      turnId: turn.id,
      invocationId: randomUUID(),
      signal: AbortSignal.any([turn.signal, signal]),
    };
    const live = () => o.liveTurn()?.id === turn.id && !invocation.signal.aborted;
    const about = toolCallId ? { toolCallId } : {};
    // The agent's setting, read now: off shows nothing; at its default with nobody asked yet,
    // a person is first asked, once, whether to turn retry offers on.
    const setting = o.modelFallback?.setting;
    let state: Awaited<ReturnType<ClaudeSdkFallbackOfferSetting["state"]>>;
    try {
      state = setting ? await setting.state() : "off";
    } catch (error) {
      o.logger.warn("the retry-offer setting could not be read; treating it as off", {
        error: describeError(error),
      });
      state = "off";
    }
    if (state === "off") return cancelled("fallback:off");
    if (state === "ask-first") {
      let optIn: ElicitationAnswer | undefined;
      try {
        optIn = await o.askElicitation(
          refusalFallbackOptInForm(o.agentId ?? "this agent", shown.fallback),
          { ...invocation, invocationId: randomUUID() },
          about,
        );
      } catch (error) {
        if (live()) o.onAskFailed?.(turn.id, error);
        return cancelled("fallback:failed");
      }
      const picked = live() ? refusalFallbackOptInChoice(optIn) : undefined;
      // Nobody answered: nothing is remembered, and the question can come again.
      if (picked === undefined) return cancelled("fallback:opt-in-unanswered");
      try {
        await setting!.answered(picked === "on");
      } catch (error) {
        // The answer holds for this offer even when it could not be kept for the next one.
        o.logger.warn("the retry-offer setting could not be saved", { error: describeError(error) });
      }
      note(`fallback:opt-in-${picked}`);
      if (picked === "off") return cancelled("fallback:off");
      if (!live() || !eligible()) return cancelled("fallback:ineligible");
    }
    let answer: ElicitationAnswer | undefined;
    try {
      answer = await o.askElicitation(shown.form, invocation, about);
    } catch (error) {
      if (live()) o.onAskFailed?.(turn.id, error);
      return cancelled("fallback:failed");
    }
    if (!answer || !live()) return cancelled("fallback:unanswered");
    const choice = refusalFallbackChoice(answer);
    if (choice === "cancelled") return cancelled(`fallback:${answer.action === "accept" ? "stop" : answer.action}`);
    // The session may have moved while the person read the offer.
    if (!eligible()) return cancelled("fallback:ineligible");
    o.modelFallback!.approved(originalModel as string, fallbackModel as string);
    note("fallback:retry");
    return { behavior: "completed", result: choice };
  };

  /**
   * An incoming prompt (#1152): the delegated step's task, judged for advice off the prompt's
   * path, and the verdict recorded in the run. Only the task the other daemon asked for, as its
   * template rendered it: never the assembled prompt Claude receives (Orrery's instructions,
   * deliverable paths, revision material), and nothing at all of a turn whose task holds a value
   * the run keeps protected (#363). Once per step, at its first turn. The hook answers nothing, so
   * the turn goes ahead whatever the judge says, and a typed rule is what would stop a tool call
   * that follows.
   */
  const promptSubmitted: HookCallback | undefined =
    promptJudge && judged && o.incomingPrompts
      ? async (hookInput) => {
          if (hookInput.hook_event_name !== "UserPromptSubmit") return {};
          const turn = o.liveTurn();
          const step = turn?.step;
          if (!turn || !step || step.sensitive || step.followUp !== 0 || step.task === "") return {};
          const from = o.incomingPrompts!;
          void (async () => {
            const said = await judgedAdvice({ judge: promptJudge, redact: judged.redact })(
              await policy(),
              { about: "incomingPrompts", title: "A task from another daemon", evidence: { from, task: step.task } },
              turn.signal,
            );
            if (said)
              o.onPermission?.({
                title: "Incoming prompt",
                decision: "prompt:judged:advisory",
                rule: permissionRuleRecord({ decision: "ask", basis: "default", judged: said }),
              });
          })().catch(() => undefined);
          return {};
        }
      : undefined;

  /**
   * One read Orrery performs itself (#1142), decided as the ACP route decides `fs/read_text_file`
   * (`authorizeFs` in `acp-session.ts`): the path as written and the file it reaches, the
   * stricter answer standing; an allow reads it while the policy still allows it; an ask goes to
   * a person with one-time options only, and after the answer the policy is read again and a
   * deny since wins; anything else refuses. An answer Claude got for any earlier ask is not
   * reused. Each decision is logged prefixed `fs:`.
   */
  /** The judged lane on reads Orrery performs (#1148), as the ACP route's `judgedRead`; re-reads the policy after a verdict. */
  const judgedRead =
    judged && localHost
      ? judgedLane({
          judge: judged.judge,
          reload: () => policy(),
          // Targets are checked on this machine's file system: only a local session's are its own.
          localHost: true,
          redact: judged.redact,
        })
      : undefined;
  const authorizeRead = async (
    path: string,
    resolved: string,
    toolUseId: string | undefined,
    signal: AbortSignal,
    binding?: { readonly identity: string; readonly exists: boolean },
  ): Promise<OrreryReadAuthorization> => {
    const title = fsToolCall(path, "read").title ?? path;
    const note = (decision: string, rule?: PermissionRuleRecord) =>
      o.onPermission?.({
        ...(toolUseId ? { toolCallId: toolUseId } : {}),
        title,
        decision: `fs:${decision}`,
        ...(rule ? { rule } : {}),
      });
    const refuse = (decision: string, message: string, rule?: PermissionRuleRecord): never => {
      note(decision, rule);
      throw new OrreryReadRefused(message);
    };
    const explain = (policy: PermissionPolicy) => {
      const written = explainFsCall(policy, path, "read", scope);
      return resolved === path ? written : stricterExplanation(written, explainFsCall(policy, resolved, "read", scope));
    };
    const turn = o.liveTurn();
    if (!turn || signal.aborted) return refuse("no-turn", CLAUDE_SDK_DENIALS.noTurn);
    const live = () => o.liveTurn()?.id === turn.id && !turn.signal.aborted && !signal.aborted;
    let loaded: PermissionPolicy;
    try {
      loaded = await policy();
    } catch {
      return refuse("failed", CLAUDE_SDK_DENIALS.failed);
    }
    if (!live()) return refuse("turn-ended", CLAUDE_SDK_DENIALS.cancelled);
    const explained = explain(loaded);
    const rule = ruleOf(explained);
    if (explained.decision === "allow") {
      note("allow", rule);
      return {
        turnId: turn.id,
        decision: "allow",
        rule,
        // A rule's allow holds only while the policy still allows it.
        stillAllowed: (now) => explain(now).decision === "allow",
        live,
      };
    }
    if (explained.decision !== "ask")
      return refuse(
        explained.decision,
        explained.basis === "protected" ? CLAUDE_SDK_DENIALS.protected : CLAUDE_SDK_DENIALS.policy,
        rule,
      );
    let advice: JudgedDecision | undefined;
    // A plain-language rule may allow this one read, once (#1148, as #701 on the ACP route): only of a path that is
    // the file it reaches (no link), and only of the existing file the read is bound to, by identity. The read then
    // opens that file and checks identity and a single link on the descriptor, so the file judged and the file read
    // are one.
    if (judgedRead && binding?.exists === true && resolved === path) {
      // One canonical request for every policy check of this read, at decision and at I/O (`explainFsCall`'s).
      const canonical: acp.RequestPermissionRequest = {
        sessionId: o.sessionId,
        toolCall: fsToolCall(path, "read"),
        options: [],
      };
      let lane: Awaited<ReturnType<typeof judgedRead>>;
      try {
        lane = await judgedRead(loaded, canonical, scope, AbortSignal.any([turn.signal, signal]), [binding.identity]);
      } catch {
        return refuse("judged:failed", CLAUDE_SDK_DENIALS.failed, rule);
      }
      if (!live()) return refuse("turn-ended", CLAUDE_SDK_DENIALS.cancelled, rule);
      if (
        lane.decision === "allow" &&
        lane.basis === "judged" &&
        lane.judged?.ruleId !== undefined &&
        lane.judged.ruleRevision !== undefined
      ) {
        const by = { ruleId: lane.judged.ruleId, ruleRevision: lane.judged.ruleRevision };
        const judgedRule = permissionRuleRecord(lane);
        note("judged", judgedRule);
        const identity = binding.identity;
        return {
          turnId: turn.id,
          decision: "judged",
          rule: judgedRule,
          singleLink: true,
          // The lane's whole check again, against the policy as it is then, on the same request and file.
          stillAllowed: (now) => judgedAllowStillHolds(now, canonical, scope, by, [identity]),
          live,
        };
      }
      // Why the judge did not allow it goes with the ask.
      advice = lane.judged;
    }
    let answerNote: string | undefined;
    const invocation: PermissionInvocation = {
      sessionId: o.sessionId,
      turnId: turn.id,
      invocationId: randomUUID(),
      signal: AbortSignal.any([turn.signal, signal]),
      onAnswerNote: (n) => {
        answerNote = n;
      },
    };
    let asked: Awaited<ReturnType<typeof resolvePermission>>;
    try {
      asked = await resolvePermission(loaded, {
        request: {
          sessionId: o.sessionId,
          toolCall: fsToolCall(resolved, "read", toolUseId ?? `orrery-fs-${randomUUID()}`),
          options: [
            { optionId: "allow", name: "Allow once", kind: "allow_once" },
            { optionId: "reject", name: "Reject", kind: "reject_once" },
          ],
        },
        signal: invocation.signal,
        scope,
        ...(o.askPermission
          ? {
              ask: async (request: acp.RequestPermissionRequest) => {
                try {
                  // The judge's recommendation goes with the ask, so the person sees it where they answer.
                  return await (advice
                    ? o.askPermission!(request, invocation, advice)
                    : o.askPermission!(request, invocation));
                } catch (error) {
                  // A retired ask has nothing left to fail; a live one fails its turn.
                  if (live()) o.onAskFailed?.(turn.id, error);
                  throw error;
                }
              },
            }
          : {}),
      });
    } catch {
      return refuse("ask:failed", CLAUDE_SDK_DENIALS.failed, rule);
    }
    if (!live()) return refuse(`${asked.decision}:turn-ended`, CLAUDE_SDK_DENIALS.cancelled, rule);
    // Only a person's one-time allow for this very read.
    if (asked.decision !== "ask:allow_once")
      return refuse(
        asked.decision,
        asked.decision === "ask:no-answerer"
          ? CLAUDE_SDK_DENIALS.noAnswerer
          : asked.decision.startsWith("ask:reject")
            ? declinedWith(answerNote)
            : asked.decision === "deny" || asked.decision === "deny:protected"
              ? CLAUDE_SDK_DENIALS.policy
              : CLAUDE_SDK_DENIALS.unanswered,
        asked.rule ?? rule,
      );
    // The wait may have been long: the policy again, and the turn must still be live.
    let after: PermissionPolicy;
    try {
      after = await policy();
    } catch {
      return refuse("ask:allow_once:failed", CLAUDE_SDK_DENIALS.failed, rule);
    }
    const now = explain(after);
    if (now.decision === "deny") return refuse("ask:allow_once:denied-since", CLAUDE_SDK_DENIALS.changed, ruleOf(now));
    if (!live()) return refuse("ask:allow_once:turn-ended", CLAUDE_SDK_DENIALS.cancelled, rule);
    note("ask:allow_once", rule);
    return {
      turnId: turn.id,
      decision: "ask:allow_once",
      rule,
      // A person's one-time answer holds unless the policy now denies it.
      stillAllowed: (later) => explain(later).decision !== "deny",
      live,
    };
  };

  const authorizeOwnTool = async (
    server: string,
    refusals: Readonly<Record<PeerToolPolicyRefusal, string>>,
    tool: string,
    rawInput: unknown,
    toolUseId: string | undefined,
    signal: AbortSignal,
  ): Promise<string | undefined> => {
    const turn = o.liveTurn();
    const title = peerToolPolicyTitle(tool, server);
    const note = (decision: string, rule?: PermissionRuleRecord) =>
      o.onPermission?.({ ...(toolUseId ? { toolCallId: toolUseId } : {}), title, decision, ...(rule ? { rule } : {}) });
    if (!turn || signal.aborted) {
      note("orrery:no-turn");
      return refusals["no-turn"];
    }
    const callSignal = AbortSignal.any([turn.signal, signal]);
    const decided = await decidePeerToolCall({
      server,
      tool,
      rawInput,
      toolCallId: toolUseId,
      sessionId: o.sessionId,
      policy,
      scope,
      turn: { id: turn.id, signal: callSignal },
      live: () => o.liveTurn()?.id === turn.id && !callSignal.aborted,
      ask: o.askPermission ? (request, invocation) => o.askPermission!(request, invocation) : undefined,
      onAskFailed: o.onAskFailed,
      note,
    });
    return decided.allowed ? undefined : refusals[decided.refusal];
  };
  const authorizePeerTool = (tool: string, toolUseId: string | undefined, signal: AbortSignal) =>
    authorizeOwnTool(ORRERY_PEERS_SERVER, PEER_TOOL_POLICY_REFUSALS, tool, undefined, toolUseId, signal);
  const authorizeMemoryTool = (tool: string, args: unknown, toolUseId: string | undefined, signal: AbortSignal) =>
    authorizeOwnTool(ORRERY_MEMORY_SERVER, MEMORY_TOOL_POLICY_REFUSALS, tool, args, toolUseId, signal);

  return {
    preToolUse,
    canUseTool,
    authorizeMcp,
    elicitMcp,
    userDialog,
    hostGrants: { check: checkHostGrants, size: () => hostGrants.size },
    ...(promptSubmitted ? { promptSubmitted } : {}),
    authorizeRead,
    authorizePeerTool,
    authorizeMemoryTool,
    currentPolicy: () => policy(),
  };
}

/** Claude's split of `mcp__<server>__<tool>` for a server name without `__` (`mcp-servers.ts`). */
function mcpToolName(name: string): { server: string; tool: string } | undefined {
  if (!name.startsWith("mcp__")) return undefined;
  const rest = name.slice("mcp__".length);
  const separator = rest.indexOf("__");
  if (separator <= 0) return undefined;
  const tool = rest.slice(separator + 2);
  return tool ? { server: rest.slice(0, separator), tool } : undefined;
}

/**
 * Where Claude's `WebFetch` goes, as Orrery reads its `url`: the lower-cased host and the scheme,
 * for an absolute http(s) URL only. Anything else (no URL, another scheme, no host, a URL that
 * does not parse) is undefined, and no judge is asked about it.
 */
export function webFetchTarget(input: unknown): { host: string; protocol: string } | undefined {
  const raw = typeof input === "object" && input !== null ? (input as { url?: unknown }).url : undefined;
  if (typeof raw !== "string" || raw === "" || raw.length > 8_192) return undefined;
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return undefined;
  }
  if (url.protocol !== "https:" && url.protocol !== "http:") return undefined;
  if (url.hostname === "") return undefined;
  return { host: url.hostname.toLowerCase(), protocol: url.protocol.slice(0, -1) };
}

/** The default for `decisionTimeoutMs`: the SDK waits far longer for a callback. */
export const CLAUDE_SDK_DECISION_TIMEOUT_MS = 10_000;

/** `p`, or a rejection once `ms` pass. */
function bounded<T>(p: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  return Promise.race([
    p,
    new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error("the permission policy was not read in time")), ms);
    }),
  ]).finally(() => clearTimeout(timer));
}

function errorName(e: unknown): string {
  return e instanceof Error ? e.name : typeof e;
}

/** What a judge's allow records: the sandbox host session grant (#1150) is its only use here. */
function judgedRecord(judged: JudgedDecision): PermissionRuleRecord {
  return permissionRuleRecord({ decision: "allow", basis: "judged", judged });
}

function ruleOf(explained: ReturnType<typeof explainPermission>): PermissionRuleRecord {
  return {
    basis: explained.basis,
    ...(explained.origin
      ? {
          layer: explained.origin.layer,
          index: explained.origin.index,
          ...(explained.origin.file !== undefined ? { file: explained.origin.file } : {}),
          ...(explained.origin.capped ? { capped: true } : {}),
        }
      : {}),
  };
}

function asInput(toolInput: unknown): Record<string, unknown> {
  return typeof toolInput === "object" && toolInput !== null && !Array.isArray(toolInput)
    ? (toolInput as Record<string, unknown>)
    : {};
}

/**
 * The ask as a person sees it: the call as Orrery's policy read it, with what Claude said about
 * why it asks, cleaned (CLI text, never instructions). One-time options only; with
 * `defaultToNo` the decline comes first.
 */
function askRequest(
  sessionId: string,
  toolUseId: string,
  call: PolicyCall,
  toolInput: unknown,
  ctx: AskContext,
  role?: string,
): acp.RequestPermissionRequest {
  const text = (v: unknown) => claudeLabel(v, MAX_CONTEXT);
  const sdk = {
    ...(call.toolName ? { toolName: call.toolName } : {}),
    ...(text(ctx.title) ? { title: text(ctx.title) } : {}),
    ...(text(ctx.description) ? { description: text(ctx.description) } : {}),
    ...(text(ctx.displayName) ? { displayName: text(ctx.displayName) } : {}),
    ...(call.reason ? { decisionReason: call.reason } : {}),
    ...(text(ctx.blockedPath) ? { blockedPath: text(ctx.blockedPath) } : {}),
    ...(ctx.mcpServer
      ? { mcpServer: { name: text(ctx.mcpServer.name) ?? "", source: text(ctx.mcpServer.source) ?? "" } }
      : {}),
    ...(text(ctx.agentID) ? { agentId: text(ctx.agentID) } : {}),
    ...(role ? { subagentRole: role } : {}),
    ...(call.caller ? { parentToolCallId: call.caller.parentToolCallId } : {}),
    ...(ctx.suppressAlwaysAllowRule ? { suppressAlwaysAllowRule: true } : {}),
    ...(ctx.defaultToNo ? { defaultToNo: true } : {}),
  };
  const allow: acp.PermissionOption = { optionId: "allow", name: "Allow once", kind: "allow_once" };
  const reject: acp.PermissionOption = { optionId: "reject", name: "Reject", kind: "reject_once" };
  return {
    sessionId,
    toolCall: {
      toolCallId: toolUseId,
      // A role subagent's call (#1141) says whose it is where the person reads it.
      title: role ? `${role}: ${call.title}` : call.title,
      kind: call.kind as acp.ToolKind,
      locations: call.locations.map((path) => ({ path })),
      rawInput: toolInput,
      // The plan Claude asks to start on (#1135), as text the card shows, as Claude's ACP adapter
      // sends it: a person approves the plan they read, not a bare tool name.
      ...(planOf(call.toolName, toolInput) ? { content: [planContent(planOf(call.toolName, toolInput)!)] } : {}),
      _meta: { claudeAgentSdk: sdk },
    },
    options: ctx.defaultToNo ? [reject, allow] : [allow, reject],
  };
}

/** A path as the judge is shown it: workspace-relative inside the workspace, else as given. */
function shownPath(cwd: string, path: string): string {
  const rel = relative(cwd, path);
  return rel !== "" && !rel.startsWith("..") && !isAbsolute(rel) ? rel : path;
}

/** The plan of an `ExitPlanMode` call, when it carries one as text. */
function planOf(toolName: string | undefined, toolInput: unknown): string | undefined {
  if (toolName !== "ExitPlanMode" || typeof toolInput !== "object" || toolInput === null) return undefined;
  const plan = (toolInput as { plan?: unknown }).plan;
  return typeof plan === "string" && plan.trim() !== "" ? plan : undefined;
}

const planContent = (plan: string): acp.ToolCallContent => ({ type: "content", content: { type: "text", text: plan } });

type PreToolUseInput = Extract<Parameters<HookCallback>[0], { hook_event_name: "PreToolUse" }>;

/**
 * The telemetry line for one call the hook decided, in the ACP route's hook's v1 shape
 * (`preToolTelemetryLine`): the tool, its id and input as Claude sent them, the kind, the hook's
 * title, the decision and its reason. A failure is `block`, `hook-error`.
 */
function telemetryLine(
  hookInput: PreToolUseInput,
  gated: { decision: "allow" | "ask" | "deny"; rule: string; call: PolicyCall } | undefined,
  at: string,
  latencyMs: number,
): HookTelemetryLine {
  const base = {
    v: HOOK_TELEMETRY_LINE_VERSION,
    at,
    tool: hookInput.tool_name || "(unreadable)",
    ...(hookInput.tool_use_id ? { toolUseId: hookInput.tool_use_id } : {}),
    input: asInput(hookInput.tool_input),
    latencyMs,
  } as const;
  if (!gated) return { ...base, decision: "block", rule: "hook-error", hookError: "internal error" };
  // The hook's own form of the title, as the ACP route's hook records it (its deny and ask
  // title rules match it here too), so one call reads the same in telemetry on both routes.
  const title = gated.call.titleForms?.[0] ?? gated.call.title;
  return { ...base, kind: gated.call.kind, title, decision: gated.decision, rule: gated.rule };
}

/** The policy with every grant taken away: what would allow asks instead; denies still deny. */
function withoutAllows(policy: PermissionPolicy): PermissionPolicy {
  return {
    ...policy,
    default: policy.default === "allow" ? "ask" : policy.default,
    rules: policy.rules.filter((rule) => rule.decision !== "allow"),
  };
}

/** What Claude is told when an owner's hook denies a call (#1939): the hooks by id, never their own text. */
function hookDenial(hooks: readonly ToolHookEntry[] | undefined): string {
  const named = (hooks ?? []).filter((h) => h.decision === "deny").map((h) => h.hookId);
  return named.length ? `${CLAUDE_SDK_DENIALS.hook} (hook ${named.join(", ")})` : CLAUDE_SDK_DENIALS.hook;
}
