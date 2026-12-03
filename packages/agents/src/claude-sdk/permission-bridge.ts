/**
 * ORCA's permission policy on a Claude Agent SDK session (#1122): every tool call Claude makes
 * is decided by the same rules, people and answerer as on the ACP route, and nothing Claude is
 * told lets it remember a grant.
 *
 * Two places in the SDK see a call, and both use them:
 *
 * - **The `PreToolUse` hook**, for every call, ahead of Claude's own rules. It never answers
 *   `allow`, which would skip Claude's permission check. A call ORCA's policy denies is denied
 *   there, before it runs. A call the policy would ask about is sent to Claude's ask
 *   (`permissionDecision: "ask"`), so that a call Claude would let through by itself (a read
 *   in its working directory) still reaches ORCA. A call the policy allows is left to Claude.
 * - **`canUseTool`**, for every ask Claude makes. The call is decided again, now, by the policy
 *   as it is now (`resolvePermission`): a typed rule, or the run's answerer (a person, or the
 *   upstream client). An allow is `{ behavior: "allow" }` for this call only, never with
 *   `updatedPermissions`, so the next identical call asks again. ORCA's own "always" answers go
 *   to ORCA's sidecar as on every route. A deny carries why to the model, and a person's
 *   decline carries their note with it (`declinedWith`, #1122).
 *
 * Recursive searches (`Glob`, `Grep`) stay denied: their starting path says nothing about what
 * the search visits below it (#1274 review). An ask that arrives outside a live turn, or after
 * the turn was cancelled, is denied and the tool does not run.
 *
 * Every call is described to the policy by `claudeToolPolicyCall`, which titles it the way
 * Claude's ACP adapter does and keeps any call it cannot describe exactly strict (#1119).
 *
 * The hook is ORCA's native tool hook for this route (#1123), run in process: the decision the
 * ACP route's hook program makes (`checkPreToolCall`'s order: ORCA's own files, then the
 * policy, then a call running outside the workspace asks), with every failure an explicit deny,
 * and, when the agent keeps tool-call telemetry, the same v1 line per decided call.
 */
import { randomUUID } from "node:crypto";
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
} from "@orca/core";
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
  type PermissionEvalContext,
  type PermissionRuleRecord,
  type ProtectedPaths,
} from "../permissions.js";
import type { PolicyCall } from "../policy-call.js";
import {
  judgedEditAdvice,
  judgedLane,
  judgedMcpLane,
  judgedNetworkLane,
  type JudgedOperation,
} from "../judged-lane.js";
import type { JudgePermission } from "../review-judge/plain-rule.js";
import { claudeLabel } from "./config-options.js";
import { CLAUDE_ASK_USER_QUESTION, answeredAskUserQuestion, askUserQuestionForm } from "./questions.js";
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
 * change to ORCA's policy, so no person is asked and nothing answers yes but the judge's
 * session grant (#1150, `hostGrants`): with the session's `networkHosts` judge on, a host the
 * judge covers is allowed for this Claude Code process, and the grant is checked again against
 * the policy as it is now at every call, every ask and before every prompt; once it no longer
 * holds, the session stops Claude Code. Without that judge ORCA sets a strict allowlist, so
 * Claude Code never asks, and an ask that comes anyway is denied unasked.
 */
export const CLAUDE_SANDBOX_NETWORK_ASK = "SandboxNetworkAccess";

/**
 * The protocol the judge is shown for a sandbox host ask (#1150): the ask names a host only, and
 * the sandbox's proxy carries any traffic to it once it is allowed.
 */
export const CLAUDE_SANDBOX_HOST_PROTOCOL = "any";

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

/** What Claude (and so the model) is told. Fixed text: nothing a person or the CLI wrote. */
/**
 * The most of Claude's plan a person is shown on the permission card (#1135), the app's
 * `PERMISSION_DETAIL_LIMIT`. A longer plan is refused before anyone is asked: nobody approves a
 * plan they could not read whole, and Claude stays in plan mode to shorten it.
 */
export const CLAUDE_PLAN_REVIEW_LIMIT = 20_000;

export const CLAUDE_SDK_DENIALS = {
  search:
    "ORCA does not run recursive searches (Glob, Grep) for a Claude Agent SDK session: what they visit cannot be checked. Read the files instead.",
  protected: "ORCA keeps this path from agents; the tool call was denied before it ran.",
  policy: "ORCA's permission policy denies this tool call.",
  declined: "The person declined this tool call.",
  unanswered: "Nobody answered ORCA's ask about this tool call; it was denied.",
  noAnswerer: "ORCA's permission policy asks a person about this tool call, and nobody can answer in this run.",
  noTurn: "ORCA answers tool permission asks only during a live turn; this one was denied.",
  cancelled: "The turn was cancelled; the tool call was denied.",
  changed: "ORCA's permission policy denies this tool call now.",
  askedSince:
    "ORCA's permission policy now asks a person about this tool call, and nobody has answered it; it was denied.",
  failed: "ORCA could not decide this tool call; it was denied.",
  /** Claude's question (#1135): nobody in this run answers questions. */
  noQuestion: "Nobody can answer questions in this run; the question was not asked.",
  /** Claude's question is beyond the form ORCA shows. */
  questionRefused: "ORCA could not show this question to a person; it was not asked.",
  /** Claude's question, asked, with no answer (the run went unattended, or the ask was retired). */
  questionUnanswered: "Nobody answered the question.",
  /** Claude's plan (#1135) is longer than a person is shown whole. */
  sandboxNetwork:
    "ORCA allows sandboxed commands only the hosts on the agent's sandbox allowlist; this host is not on it, and nobody is asked.",
  /** A judged host grant (#1150) no longer holds: Claude Code is being stopped. */
  hostGrantRevoked:
    "A host ORCA's judge allowed for this session is no longer allowed by ORCA's permission policy; the session is being restarted, and this tool call was denied.",
  planTooLong: `The plan is longer than ORCA shows a person whole (${CLAUDE_PLAN_REVIEW_LIMIT} characters), so nobody was asked to approve it. Keep planning, and ask again with a shorter plan.`,
} as const;

/** The turn an ask belongs to, while it is live (not ended, not cancelled). */
export interface ClaudeSdkLiveTurn {
  readonly id: string;
  readonly signal: AbortSignal;
}

export interface ClaudeSdkPermissionBridgeOptions {
  /** The agent and its configured rules; none configured is the defaults alone. */
  agent: { id: string; permissions?: ConfiguredPermissionPolicy | undefined };
  /** ORCA's session id, which a person's ask is filed under. */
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
        about: { toolCallId?: string },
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
  /** Each decision, for the run log. */
  onPermission?:
    ((info: { toolCallId?: string; title: string; decision: string; rule?: PermissionRuleRecord }) => void) | undefined;
  /** The live turn now, or undefined between turns and once a turn is cancelled. */
  liveTurn: () => ClaudeSdkLiveTurn | undefined;
  /** The tool call that started the subagent making this call, when one did. */
  parentOf: (toolUseId: string) => string | undefined;
  /** An answerer that failed: the turn is failed with it, as on the ACP route. */
  onAskFailed?: ((turnId: string, error: unknown) => void) | undefined;
  /**
   * How long reading and evaluating the policy may take before the call is denied: well inside
   * the SDK's own callback timeout, so ORCA's denial is the answer Claude gets. A person's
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
   * Claude runs on another machine (#1130), where ORCA cannot check a directory: no call is
   * taken to run inside the workspace, so each one the policy allows is a person's to allow.
   */
  remoteWorkspace?: boolean | undefined;
  /** One line per call the hook decided, when the agent keeps tool-call telemetry (#1123, #1000). */
  onToolCallTelemetry?: ((line: HookTelemetryLine) => void) | undefined;
  /**
   * The judge for this agent's plain-language rules (#701), as on the ACP route: the `read`
   * class. Here it only stands for "a judge was prepared for this session"; every class below is
   * used only alongside it, as on the ACP route. Omitted, no judge is asked anything.
   */
  judgePermission?: JudgePermission | undefined;
  /**
   * The experimental classes (#701 per-kind switches) on this route (#1146, #1147), each its own
   * judge with its own disclosure grant, each off unless the owner turned it on:
   * - `edit`: advice on Claude's ask to write an existing file in the workspace; a person answers.
   * - `command`: advice on Claude's ask to run a command; a person answers.
   * - `network`: allow once Claude's `WebFetch` of an http(s) URL (#1146, #1147), by a judged rule
   *   about network hosts; the judge is shown the host and protocol, nothing else. The hook asks
   *   the judge, and leaves an allowed call to Claude's own check.
   * - `mcp`: allow once a call to a tool on one of ORCA's own in-process servers (#1149), by a
   *   judged rule naming that server and tool; only when Claude reports the server's source as
   *   `sdk` under one of `mcpServerNames`, never by a name alone.
   */
  judgeKinds?:
    | {
        edit?: JudgePermission | undefined;
        mcp?: JudgePermission | undefined;
        command?: JudgePermission | undefined;
        network?: JudgePermission | undefined;
      }
    | undefined;
  /** The names of the in-process MCP servers ORCA registered with Claude for this session (#1125). */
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
   * sandbox on, that judge class on and Claude Code on ORCA's own machine, and then turns the
   * sandbox's strict allowlist off so that Claude Code asks.
   */
  sandboxHostGrants?: boolean | undefined;
  /** A host grant no longer holds (#1150): the session stops Claude Code. Called once. */
  onHostGrantRevoked?: ((revoked: ClaudeSdkHostGrantRevoked) => void) | undefined;
  logger: Logger;
}

/** What Claude's ask decided for one MCP tool use, so the relayed call is not asked twice (#1125). */
interface McpGrant {
  turnId: string;
  server: string;
  tool: string;
  arguments: string;
  grantedBy: "allow" | "ask:allow_once" | "judged";
  /** With a judge's allow (#1149): whether the call is still eligible under a policy, at the handoff. */
  stillCovered?: ((policy: PermissionPolicy) => boolean) | undefined;
}

/** The SDK's `canUseTool` context, as far as the ask card shows it. */
type AskContext = Parameters<CanUseTool>[2];

const MAX_CONTEXT = 300;

export function claudeSdkPermissionBridge(o: ClaudeSdkPermissionBridgeOptions): {
  preToolUse: HookCallback;
  canUseTool: CanUseTool;
  /** The relay's `authorize` for the session's ORCA-run MCP servers (#1125). */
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
} {
  /** Claude's tool uses of ORCA-run MCP tools that ORCA allowed, by tool use id; each is used once. */
  const mcpGrants = new Map<string, McpGrant>();
  /**
   * Where the hook found each tool use running, for `canUseTool`: by tool use id, bound to the
   * turn, the tool and the exact input. Only a use the hook saw inside the workspace, in this
   * turn, for this tool, with this input, may be allowed by a rule, and only by the first ask
   * that draws on it; any other (outside, cwd not reported, unknown, forgotten, from another
   * turn, another tool, other input, a second ask) is decided by a person only.
   */
  const workspaceScope = new Map<string, { turnId: string; tool: string; input: string; inside: boolean }>();
  const scope: PermissionEvalContext = {
    workspaceCwd: o.cwd,
    ...(o.protectedPaths ? { protectedPaths: o.protectedPaths } : {}),
  };
  const agent = { id: o.agent.id, permissions: o.agent.permissions ?? { rules: [] } };
  const warned = new Set<string>();
  const decisionTimeoutMs = o.decisionTimeoutMs ?? CLAUDE_SDK_DECISION_TIMEOUT_MS;
  // A policy that cannot be read in time decides nothing: the caller denies (#1306 review).
  const policy = (seen?: { unreadable: boolean }) =>
    bounded(
      o.loadPolicy?.() ??
        loadEffectivePermissionPolicy(agent, o.permissionFiles ?? [], (file) => {
          if (seen) seen.unreadable = true;
          if (warned.has(file)) return;
          warned.add(file);
          o.logger.warn("permission sidecar unreadable; asking instead of allowing anything it could have refused", {
            file,
          });
        }),
      decisionTimeoutMs,
    );
  const record = (call: PolicyCall, toolUseId: string | undefined, decision: string, rule?: PermissionRuleRecord) =>
    o.onPermission?.({
      ...(toolUseId ? { toolCallId: toolUseId } : {}),
      title: call.title,
      decision,
      ...(rule ? { rule } : {}),
    });
  const describe = (toolName: string, toolInput: unknown, extra: Partial<PolicyCall> = {}): PolicyCall => ({
    ...claudeToolPolicyCall({ toolName, toolInput: asInput(toolInput), cwd: o.cwd }),
    ...extra,
  });

  /**
   * The judge's advice on Claude's ask (#701 per-kind switches, #1146): for a command, and for a
   * write to an existing file in the workspace. Advice only: the person still answers, and it is
   * shown with the ask. Only on ORCA's own machine, where the workspace is the one ORCA checks.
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
   * The MCP class (#1149): a call to a tool on one of ORCA's own in-process servers, by a judged
   * rule naming that server and tool. Eligible only when Claude says the server is the host's
   * (`source: "sdk"`) and its name is one ORCA registered: a server from any other source keeps
   * its call a person's to decide, whatever it is called.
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
  const advise = async (
    loaded: PermissionPolicy,
    call: PolicyCall,
    signal: AbortSignal,
  ): Promise<JudgedDecision | undefined> => {
    if (!judged) return undefined;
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
   * A judge's allow-once for one call the typed policy asks about only by default (#1146, #1147):
   * the classes that may allow, each off unless the owner turned it on. Undefined when no class
   * applies to the call; otherwise what the lane decided. The lane itself closes on any typed deny
   * or ask rule that holds for the call, sends nothing holding a session secret, and reads the
   * policy again after the verdict.
   */
  const networkJudge = judged && o.judgeKinds?.network ? o.judgeKinds.network : undefined;
  /** The network class (#1146): Claude's `WebFetch` of one http(s) URL, judged by its host alone. */
  const fetchTarget = (call: PolicyCall): { host: string; protocol: string } | undefined => {
    if (call.toolName !== "WebFetch" || call.kind !== "fetch") return undefined;
    return webFetchTarget(call.input);
  };
  const operationJudged = (call: PolicyCall): boolean =>
    judged !== undefined && localHost && networkJudge !== undefined && fetchTarget(call) !== undefined;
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
   * What the hook's judge decided for one tool use (#1147), for `canUseTool` when Claude then
   * asks: bound to the turn, the tool and the exact input, used once. An allow lets the hook leave
   * the call to Claude's own check, and answers Claude's ask for it while the policy still asks
   * only by default and the allowing rule still holds; anything else is the judge's note on the
   * person's ask.
   */
  const judgedUses = new Map<string, { turnId: string; tool: string; input: string; operation: JudgedOperation }>();

  /**
   * The sandbox hosts the judge allowed for this Claude Code process (#1150), by host. Claude
   * Code keeps each one for the rest of its session whatever ORCA later decides, so a grant is
   * only as good as the check that it still holds: the typed policy, with its allows taken away,
   * still asks about the host, and the lane's `stillCovered` still holds (the same rule at the
   * same revision, still matching, no typed restriction). Once one does not, or the policy cannot
   * be read, every grant is dropped, `onHostGrantRevoked` stops Claude Code, and every later call
   * and ask is denied. Nothing here is ever written down.
   */
  const hostGrants = new Map<
    string,
    { call: PolicyCall; judged: JudgedDecision; stillCovered: (policy: PermissionPolicy) => boolean }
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
   * A sandbox host ask (#1150): allowed for the rest of this Claude Code process only by a judged
   * network rule that covers the host, through the network lane (#1184's checks: a typed deny or
   * ask for it closes the lane, a description holding a session secret is not sent, the policy is
   * read again after the verdict), and only while the turn that made it is live. Anything else is
   * denied, and no person is asked.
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
    if (!o.sandboxHostGrants || !judged || !networkJudge || !localHost || host === undefined)
      return refuse("deny:sandbox-network", CLAUDE_SDK_DENIALS.sandboxNetwork);
    const turn = o.liveTurn();
    if (!turn || signal.aborted) return refuse("ask:no-turn", CLAUDE_SDK_DENIALS.noTurn);
    const live = () => o.liveTurn()?.id === turn.id && !signal.aborted && !hostsRevoked;
    const seen = { unreadable: false };
    const loaded = await policy(seen);
    // A layer that could not be read may hold the restriction that would close the lane.
    if (seen.unreadable) return refuse("deny:sandbox-network:unreadable", CLAUDE_SDK_DENIALS.sandboxNetwork);
    const explain = (p: PermissionPolicy) => hostAnswer(p, call);
    const operation = await judgedNetworkLane({
      judge: networkJudge,
      reload: () => policy(),
      explain,
      redact: judged.redact,
    })(
      loaded,
      { host, protocol: CLAUDE_SANDBOX_HOST_PROTOCOL, request: call, ctx: scope },
      AbortSignal.any([turn.signal, signal]),
    ).catch(() => undefined);
    if (!operation?.allowed) {
      const note = operation?.judged
        ? permissionRuleRecord({ ...explain(loaded), judged: operation.judged })
        : ruleOf(explain(loaded));
      return refuse("deny:sandbox-network", CLAUDE_SDK_DENIALS.sandboxNetwork, false, note);
    }
    // The policy as it is now, at the handoff: still asking only, the allowing rule still there.
    const now = await policy(seen);
    if (seen.unreadable || explain(now).decision !== "ask" || !operation.stillCovered(now) || !live())
      return refuse("judged:changed-since", CLAUDE_SDK_DENIALS.sandboxNetwork, false, judgedRecord(operation.judged));
    hostGrants.set(host, { call, judged: operation.judged, stillCovered: operation.stillCovered });
    record(call, toolUseId, "judged:host-session", judgedRecord(operation.judged));
    // Claude Code keeps the host for its session; `hostGrants` is what ORCA keeps checking.
    return { behavior: "allow", updatedInput: asInput(toolInput), toolUseID: toolUseId };
  };

  const deny = (reason: string): HookJSONOutput => ({
    hookSpecificOutput: { hookEventName: "PreToolUse", permissionDecision: "deny", permissionDecisionReason: reason },
  });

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
      o.logger.warn("ORCA could not decide a Claude tool call; denying it", { error: errorName(error) });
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
    // Claude's question (#1135) is a person's to answer, never the policy's: it goes to Claude's
    // ask, where `canUseTool` puts it to a person, in a live turn only.
    if (toolName === CLAUDE_ASK_USER_QUESTION) {
      if (!o.liveTurn()) {
        record(call, toolUseId, "gate:no-turn");
        return gated(deny(CLAUDE_SDK_DENIALS.noTurn), "deny", "no-turn");
      }
      return gated(askClaude("ORCA puts this question to a person."), "ask", "question");
    }
    if (CLAUDE_SDK_SEARCH_TOOLS.has(toolName)) {
      record(call, toolUseId, "gate:deny:search");
      return gated(deny(CLAUDE_SDK_DENIALS.search), "deny", "search");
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
    const explained = explainPermission(await policy(seen), call, scope);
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
    // To Claude's ask, so `canUseTool` decides it: a call Claude would let through by itself
    // still reaches ORCA's answerer.
    if (explained.decision === "ask") {
      // A judge may allow this one call (#1147), and only one the hook saw running in the
      // workspace, under a policy it could read whole: then the hook leaves it to Claude's own
      // check, never answering `allow` itself, and Claude's ask, if it makes one, is answered by
      // the same allow.
      const operation =
        toolUseId && inside && !seen.unreadable && operationJudged(call)
          ? await judgeOperation(call, turn.signal).catch(() => undefined)
          : undefined;
      if (operation && toolUseId) {
        for (const [id, entry] of judgedUses) if (entry.turnId !== turn.id) judgedUses.delete(id);
        while (judgedUses.size >= WORKSPACE_SCOPE_LIMIT) judgedUses.delete(judgedUses.keys().next().value!);
        judgedUses.set(toolUseId, {
          turnId: turn.id,
          tool: toolName,
          input: JSON.stringify(hookInput.tool_input ?? null),
          operation,
        });
      }
      if (operation?.allowed && o.liveTurn()?.id === turn.id) {
        record(call, toolUseId, "gate:judged", judgedRecord(operation.judged));
        return gated({}, "allow", "judged");
      }
      return gated(
        askClaude("ORCA's permission policy asks about this tool call."),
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
    // Allowed by ORCA: Claude's own check still runs, and any ask it makes comes to `canUseTool`.
    return gated({}, "allow", "policy");
  };

  const canUseTool: CanUseTool = async (toolName, toolInput, ctx) => {
    try {
      return await answer(toolName, toolInput, ctx);
    } catch (error) {
      o.logger.warn("ORCA could not answer a Claude permission ask; denying it", { error: errorName(error) });
      return { behavior: "deny", message: CLAUDE_SDK_DENIALS.failed, toolUseID: ctx.toolUseID };
    }
  };

  const answer: CanUseTool = async (toolName, toolInput, ctx) => {
    const toolUseId = ctx.toolUseID;
    // Taken before anything is awaited, so no other ask for this use can draw on it.
    const where = workspaceScope.get(toolUseId);
    workspaceScope.delete(toolUseId);
    const judgedUse = judgedUses.get(toolUseId);
    judgedUses.delete(toolUseId);
    const parent = o.parentOf(toolUseId);
    const reason = claudeLabel(ctx.decisionReason, MAX_CONTEXT);
    const call = describe(toolName, toolInput, {
      ...(parent ? { caller: { parentToolCallId: parent } } : {}),
      ...(reason ? { reason } : {}),
    });
    const refuse = (decision: string, message: string, interrupt = false, rule?: PermissionRuleRecord) => {
      record(call, toolUseId, decision, rule);
      return { behavior: "deny" as const, message, ...(interrupt ? { interrupt: true } : {}), toolUseID: toolUseId };
    };
    if (!(await checkHostGrants()))
      return refuse("ask:deny:host-grant-revoked", CLAUDE_SDK_DENIALS.hostGrantRevoked, true);
    if (CLAUDE_SDK_SEARCH_TOOLS.has(toolName)) return refuse("ask:deny:search", CLAUDE_SDK_DENIALS.search);
    // Never a person's to allow (#1136 review); only the judge's session grant (#1150).
    if (toolName === CLAUDE_SANDBOX_NETWORK_ASK) return sandboxHostAsk(call, toolInput, toolUseId, ctx.signal, refuse);
    const turn = o.liveTurn();
    if (!turn || ctx.signal.aborted) return refuse("ask:no-turn", CLAUDE_SDK_DENIALS.noTurn);
    if (toolName === CLAUDE_ASK_USER_QUESTION) return question(toolInput, toolUseId, turn, ctx.signal, refuse);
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
    // What the hook's judge said about this very use (#1147): its allow, or its note for the ask.
    const sameUse =
      judgedUse !== undefined &&
      judgedUse.turnId === turn.id &&
      judgedUse.tool === toolName &&
      judgedUse.input === JSON.stringify(toolInput ?? null);
    let judgedNote = sameUse ? judgedUse.operation.judged : undefined;
    if (sameUse && judgedUse.operation.allowed) {
      const allowed = judgedUse.operation;
      // The policy as it is now: still asking, and asking only by default, with the allowing rule
      // still there at the same revision. A deny wins; anything else goes to the person.
      const now = await policy();
      const typed = explainPermission(now, call, scope);
      if (typed.decision === "deny")
        return refuse("judged:denied-since", CLAUDE_SDK_DENIALS.changed, false, ruleOf(typed));
      if (!personOnly && typed.decision === "ask" && allowed.stillCovered(now) && live()) {
        record(call, toolUseId, "judged", judgedRecord(allowed.judged));
        // This call only. No `updatedPermissions`: Claude remembers nothing, and asks again.
        return { behavior: "allow", updatedInput: asInput(toolInput), toolUseID: toolUseId };
      }
      // The allow no longer holds: the person decides, told only that it changed.
      judgedNote = { ...allowed.judged, verdict: "changed-since" };
    }
    const mcp = mcpToolName(toolName);
    // A call to a tool on ORCA's own server (#1149): a judge may allow this one call, while the
    // policy asks about it only by default. The relay checks the same allow again at the handoff.
    if (mcp && !personOnly && !judgedNote) {
      const operation = await judgeMcp(call, mcp, toolInput, ctx.mcpServer, invocation.signal).catch(() => undefined);
      if (operation?.allowed && live()) {
        const now = await policy();
        const typed = explainPermission(now, call, scope);
        if (typed.decision === "deny")
          return refuse("judged:denied-since", CLAUDE_SDK_DENIALS.changed, false, ruleOf(typed));
        if (typed.decision === "ask" && operation.stillCovered(now) && live()) {
          record(call, toolUseId, "judged", judgedRecord(operation.judged));
          for (const [id, g] of mcpGrants) if (g.turnId !== turn.id) mcpGrants.delete(id);
          mcpGrants.set(toolUseId, {
            turnId: turn.id,
            ...mcp,
            arguments: JSON.stringify(toolInput ?? null),
            grantedBy: "judged",
            stillCovered: operation.stillCovered,
          });
          return { behavior: "allow", updatedInput: asInput(toolInput), toolUseID: toolUseId };
        }
        judgedNote = { ...operation.judged, verdict: "changed-since" };
      } else if (operation?.judged) judgedNote = operation.judged;
    }
    let resolved: Awaited<ReturnType<typeof resolvePermission>>;
    try {
      const loaded = await policy();
      const decided = personOnly ? withoutAllows(loaded) : loaded;
      // Only for a call a person will be asked about: advice decides nothing (#1146).
      const typed = explainPermission(decided, call, scope);
      const advice =
        judgedNote ??
        (o.askPermission && typed.decision === "ask"
          ? await advise(decided, call, invocation.signal).catch(() => undefined)
          : undefined);
      if (advice && !judgedNote)
        record(call, toolUseId, "judged:advisory", permissionRuleRecord({ ...typed, judged: advice }));
      resolved = await resolvePermission(decided, {
        request: askRequest(o.sessionId, toolUseId, call, toolInput, ctx),
        call,
        signal: invocation.signal,
        scope,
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
      const now = explainPermission(await policy(), call, scope);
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
    const message =
      decision === "deny:protected"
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
   * A request to one of the session's ORCA-run MCP servers (#1125), as the relay checks it at
   * dispatch, with the ACP route's rules: a listing needs a live session; a tool call needs the
   * live turn and ORCA's policy for `"<server>: <tool>"`, read now and again at the handoff.
   *
   * Claude asks ORCA about the tool use first (the hook, then `canUseTool`), so the relay asks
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
    if (!turn) return refuse("no-turn", "no live turn: ORCA relays tool calls only in one");
    const live = () => o.liveTurn()?.id === turn.id && !sessionSignal.aborted && !request.aborted;
    let grantedBy: McpGrant["grantedBy"] | undefined;
    let stillCovered: McpGrant["stillCovered"];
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
        stillCovered = grant.stillCovered;
      }
    }
    const decide = async (stage: string) => {
      const loaded = await policy();
      const now = explainPermission(loaded, policyCall, scope).decision;
      if (now === "deny") return refuse(`${stage}denied`, "ORCA's policy denies it");
      // A judge's allow (#1149) holds only while the call passes its lane's whole first check again.
      if (now === "ask" && grantedBy === "judged" && stillCovered?.(loaded) !== true)
        return refuse(`${stage}judged-changed`, "ORCA's policy no longer lets the judge allow it");
      if (now === "ask" && grantedBy !== "ask:allow_once" && grantedBy !== "judged")
        return refuse(`${stage}asks`, "ORCA's policy asks about it, and nobody was asked for this call");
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
   * A form an ORCA-run MCP server asks a person to fill in during one of Claude's tool calls
   * (#1135), put to a person as an agent's form is on the ACP route (#1133): ORCA's checked
   * subset of the server's schema, in this live turn only, answered only by a person. A form
   * ORCA cannot show whole is declined, nobody asked; no answer, or a turn that ended, is a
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
    // Whose form it is, in ORCA's words, ahead of what the server wrote; checked as shown, so a
    // message that no longer fits whole with it is declined rather than cut.
    const checked = elicitationForm(`${request.server} asks: ${request.message}`, request.requestedSchema);
    if ("refused" in checked) {
      o.logger.debug("MCP server's form not shown", { server: request.server, reason: checked.refused });
      note("mcp-question:refused");
      return { action: "decline" };
    }
    const form = checked.form;
    const invocation: PermissionInvocation = {
      sessionId: o.sessionId,
      turnId: turn.id,
      invocationId: randomUUID(),
      signal: AbortSignal.any([turn.signal, signal]),
    };
    const live = () => o.liveTurn()?.id === turn.id && !invocation.signal.aborted;
    let answer: ElicitationAnswer | undefined;
    try {
      answer = await o.askElicitation(form, invocation, context?.toolUseId ? { toolCallId: context.toolUseId } : {});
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
   * person's pick of "retry" retries; any other answer, none, a turn that ended, an offer ORCA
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

  return {
    preToolUse,
    canUseTool,
    authorizeMcp,
    elicitMcp,
    userDialog,
    hostGrants: { check: checkHostGrants, size: () => hostGrants.size },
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
 * Where Claude's `WebFetch` goes, as ORCA reads its `url`: the lower-cased host and the scheme,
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

/** What decided a judge's allow (#701): the judged rule, as the ACP route records it. */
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
 * The ask as a person sees it: the call as ORCA's policy read it, with what Claude said about
 * why it asks, cleaned (CLI text, never instructions). One-time options only; with
 * `defaultToNo` the decline comes first.
 */
function askRequest(
  sessionId: string,
  toolUseId: string,
  call: PolicyCall,
  toolInput: unknown,
  ctx: AskContext,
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
      title: call.title,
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
