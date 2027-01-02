/**
 * What a Claude Agent SDK session reports about usage and limits (#1127), from what Claude Code
 * itself sends: each turn's token use and estimated cost, the subscription limit status it
 * reports for a claude.ai sign-in, and a limit that ended a turn. Orrery calls no usage endpoint
 * and reads no credentials for any of it (#1118), and keeps no CLI text: only numbers, known
 * limit names and times.
 */
import type * as acp from "@agentclientprotocol/sdk";
import type { SDKMessage, SDKRateLimitInfo } from "@anthropic-ai/claude-agent-sdk";
import { OrreryError } from "@orrery/core";

type ResultMessage = Extract<SDKMessage, { type: "result" }>;

/** A main-loop API call's usage, as an assistant message carries it. */
export interface CallUsage {
  input_tokens?: number | null;
  output_tokens?: number | null;
  cache_read_input_tokens?: number | null;
  cache_creation_input_tokens?: number | null;
}

const LIMIT_NAMES: Record<string, string> = {
  five_hour: "5-hour",
  seven_day: "weekly",
  seven_day_opus: "weekly Opus",
  seven_day_sonnet: "weekly Sonnet",
  seven_day_overage_included: "weekly",
  overage: "extra usage",
};

const count = (n: unknown): number => (typeof n === "number" && Number.isFinite(n) && n >= 0 ? Math.floor(n) : 0);

/** The limit's type when it is one Orrery knows; Claude Code's other text is never kept. */
export function limitType(info: SDKRateLimitInfo | undefined): string | undefined {
  const type = info?.rateLimitType;
  return typeof type === "string" && Object.hasOwn(LIMIT_NAMES, type) ? type : undefined;
}

/** A limit's name for people: `the 5-hour limit`, or `the usage limit` for one Orrery does not know. */
export function limitName(info: SDKRateLimitInfo | undefined): string {
  const type = limitType(info);
  return type ? `the ${LIMIT_NAMES[type]} limit` : "the usage limit";
}

/** When a limit resets, as an ISO time, from Claude Code's seconds (or milliseconds) since the epoch. */
export function resetTime(at: number | undefined): string | undefined {
  if (typeof at !== "number" || !Number.isFinite(at) || at <= 0) return undefined;
  const ms = at < 1e12 ? at * 1000 : at;
  const date = new Date(ms);
  return Number.isNaN(date.getTime()) ? undefined : date.toISOString();
}

/** The last main-loop call of a turn: its usage and the model that served it. */
export interface CallSample {
  usage: CallUsage;
  model: string;
}

/**
 * The turn's usage as an ACP `usage_update`: the context the turn's last main-loop call used
 * against that call's own model's window, the session's estimated cost so far, and its token
 * totals per kind. Undefined without a sample from this turn, or when the result reports no
 * window for the sample's model: nothing is measured against another model's window.
 */
export function usageUpdate(m: ResultMessage, sample: CallSample | undefined): acp.SessionUpdate | undefined {
  if (!sample) return undefined;
  const window = count(m.modelUsage?.[sample.model]?.contextWindow);
  if (window === 0) return undefined;
  const last = sample.usage;
  const used =
    count(last.input_tokens) +
    count(last.cache_read_input_tokens) +
    count(last.cache_creation_input_tokens) +
    count(last.output_tokens);
  const models = Object.entries(m.modelUsage ?? {});
  const totals = { input: 0, output: 0, cacheRead: 0, cacheCreation: 0 };
  for (const [, u] of models) {
    totals.input += count(u.inputTokens);
    totals.output += count(u.outputTokens);
    totals.cacheRead += count(u.cacheReadInputTokens);
    totals.cacheCreation += count(u.cacheCreationInputTokens);
  }
  const cost = typeof m.total_cost_usd === "number" && Number.isFinite(m.total_cost_usd) && m.total_cost_usd >= 0;
  return {
    sessionUpdate: "usage_update",
    used,
    size: window,
    ...(cost ? { cost: { amount: m.total_cost_usd, currency: "USD" } } : {}),
    _meta: { orrery: { tokens: totals, costIsEstimate: true } },
  };
}

/**
 * A notice for a limit Claude Code says is close or reached (`allowed_warning`, `rejected`);
 * nothing for `allowed`. Only for a claude.ai sign-in: API keys and cloud providers report none.
 */
export function rateLimitNotice(info: SDKRateLimitInfo): acp.SessionUpdate | undefined {
  if (info.status !== "allowed_warning" && info.status !== "rejected") return undefined;
  const resets = resetTime(info.resetsAt);
  const used =
    typeof info.utilization === "number" && Number.isFinite(info.utilization)
      ? ` (${Math.round(info.utilization <= 1 ? info.utilization * 100 : info.utilization)}% used)`
      : "";
  const title =
    info.status === "rejected"
      ? `Claude reached ${limitName(info)} of its subscription`
      : `Claude is close to ${limitName(info)} of its subscription${used}`;
  return {
    sessionUpdate: "notice",
    severity: info.status === "rejected" ? "error" : "warning",
    title,
    description: resets ? `It resets at ${resets}.` : "Claude Code did not say when it resets.",
    _meta: {
      orrery: {
        rateLimit: {
          status: info.status,
          ...(limitType(info) ? { type: limitType(info) } : {}),
          ...(resets ? { resetsAt: resets } : {}),
        },
      },
    },
  };
}

/**
 * The step failure for a turn a limit ended. A subscription limit: its latest status is still
 * reached (not lifted since, reset not passed) and this turn has evidence of it (Claude Code
 * reported it reached during the turn, or a call failed on a rate limit). An API rate limit (an
 * API key's): a call failed on a rate limit, or the result is HTTP 429. Undefined otherwise.
 */
export function usageLimitFailure(
  agentId: string,
  m: ResultMessage,
  o: { rateLimit: SDKRateLimitInfo | undefined; rateLimitedCall: boolean; rejectedInTurn: boolean; now: number },
): OrreryError | undefined {
  const failed = m.is_error || m.subtype !== "success";
  if (!failed) return undefined;
  const status = "api_error_status" in m ? m.api_error_status : undefined;
  const apiEvidence = o.rateLimitedCall || status === 429;
  // The latest limit status Claude Code reported, while its reset has not passed.
  const resetsAt = resetTime(o.rateLimit?.resetsAt);
  const reached = o.rateLimit?.status === "rejected" && (resetsAt === undefined || Date.parse(resetsAt) > o.now);
  // A subscription limit needs it still reached and this turn's evidence of it; an earlier or
  // since-lifted status stays advisory.
  if (reached && (o.rejectedInTurn || apiEvidence)) {
    const limit = limitType(o.rateLimit);
    return new OrreryError(
      "AGENT_TRANSPORT",
      `agent ${agentId}: Claude reached ${limitName(o.rateLimit)} of its subscription, so the step ended. ` +
        (resetsAt
          ? `It resets at ${resetsAt}; run the step again after that.`
          : "Claude Code did not say when it resets; check `/usage` in Claude Code."),
      { agentId, reason: "usage-limit", ...(limit ? { limit } : {}), ...(resetsAt ? { resetsAt } : {}) },
    );
  }
  if (!apiEvidence) return undefined;
  return new OrreryError(
    "AGENT_TRANSPORT",
    `agent ${agentId}: Claude's API rate limit was hit (HTTP 429) and Claude Code stopped retrying, so the step ended. ` +
      `Wait a little and run it again.`,
    { agentId, reason: "rate-limit" },
  );
}

const SIGN_IN = "Claude did not accept the agent's sign-in or API key";
const BILLING = "the Claude account has no credit left or a billing problem";
const MODEL = "Claude does not offer the agent's model to this account, or there is no such model";
const SIGN_IN_AGAIN = "Sign in to Claude Code again, or check the agent's API key, then run the step again.";
const CHECK_ACCOUNT = "Check the Claude account and its organization, then run the step again.";

/**
 * What to say of each kind of failed model call Claude Code names (`SDKAssistantMessageError`,
 * #2672): a reason, what happened and what to do. Fixed text: Claude Code's own stays out.
 */
const CALL_FAILURES: ReadonlyMap<string, readonly [reason: string, what: string, next: string]> = new Map([
  ["authentication_failed", ["sign-in", SIGN_IN, SIGN_IN_AGAIN]],
  [
    "cloud_credential_error",
    ["sign-in", "the cloud provider's credentials for Claude did not work", "Check them, then run the step again."],
  ],
  ["oauth_org_not_allowed", ["account", "the organization does not allow this Claude sign-in", CHECK_ACCOUNT]],
  ["account_on_hold", ["account", "the Claude account is on hold", CHECK_ACCOUNT]],
  ["verification_required", ["account", "the Claude account has to be verified first", CHECK_ACCOUNT]],
  ["billing_error", ["billing", BILLING, "Check its billing, then run the step again."]],
  ["model_not_found", ["model", MODEL, "Choose another model for the agent."]],
  ["overloaded", ["server", "Claude's API is overloaded", "This is usually temporary; run the step again in a while."]],
  [
    "server_error",
    ["server", "Claude's API had a server error", "This is usually temporary; run the step again in a while."],
  ],
  [
    "invalid_request",
    [
      "request",
      "Claude's API refused the request",
      "Check that the Claude account's organization is active, and the agent's model and settings.",
    ],
  ],
  [
    "max_output_tokens",
    ["output-limit", "Claude's answer was longer than the model's output limit", "Ask for less in one step."],
  ],
]);

/** The kind an HTTP status stands for, when Claude Code named none. */
function kindOfStatus(status: number | undefined): string | undefined {
  if (status === undefined) return undefined;
  if (status === 401) return "authentication_failed";
  if (status === 402) return "billing_error";
  if (status === 404) return "model_not_found";
  if (status === 529) return "overloaded";
  return status >= 500 ? "server_error" : "invalid_request";
}

/**
 * The step failure for a turn that ended because a model call failed for another reason than a limit
 * (#2672): the sign-in, the account, its billing, the model or Claude's servers. Claude Code reports
 * these as `success` with `is_error`. `callError` is what it named the turn's last main-loop call's
 * error. Undefined when neither it nor the result's HTTP status says what failed.
 */
export function callFailure(agentId: string, m: ResultMessage, callError: string | undefined): OrreryError | undefined {
  if (m.subtype !== "success" || !m.is_error) return undefined;
  const given = m.api_error_status;
  const status =
    typeof given === "number" && Number.isInteger(given) && given >= 400 && given < 600 ? given : undefined;
  // A 403 is the account's: Claude Code calls it a failed sign-in, and signing in again does not help.
  const named = CALL_FAILURES.get(callError ?? "") ?? CALL_FAILURES.get(kindOfStatus(status) ?? "");
  const failure =
    status === 403 && (named?.[0] === "sign-in" || named?.[0] === "request")
      ? (["account", "Claude does not let this account or organization in", CHECK_ACCOUNT] as const)
      : named;
  if (!failure) return undefined;
  const [reason, what, next] = failure;
  return new OrreryError(
    "AGENT_TRANSPORT",
    `agent ${agentId}: ${what}${status === undefined ? "" : ` (HTTP ${status})`}, so the step ended. ${next}`,
    { agentId, reason, ...(status === undefined ? {} : { status }) },
  );
}

/** The hard caps a session runs under (#1138): the agent's, with a step's lower ones folded in. */
export interface ClaudeSdkCaps {
  maxTurns?: number | undefined;
  maxBudgetUsd?: number | undefined;
}

const dollars = (n: number): string => `$${n.toFixed(n < 1 ? 4 : 2)}`;

/**
 * The step failure for a turn that a cap Orrery set ended (#1138): `turn-cap` for Claude Code's
 * `error_max_turns`, `budget-cap` for `error_max_budget_usd`, each with the cap and the usage so
 * far (the prompt's turns, the session's estimated spend). Undefined for any other result, and
 * for a cap Orrery did not set.
 */
export function capFailure(agentId: string, m: ResultMessage, caps: ClaudeSdkCaps): OrreryError | undefined {
  // On `error_max_turns` the pinned Claude Code counts the turn it refused to start (2.1.340
  // reports 3 for a cap of 2 after two model calls), so the turns taken are the cap.
  const turns =
    m.subtype === "error_max_turns" && caps.maxTurns !== undefined
      ? Math.min(count(m.num_turns), caps.maxTurns)
      : count(m.num_turns);
  const spent = typeof m.total_cost_usd === "number" && Number.isFinite(m.total_cost_usd) && m.total_cost_usd >= 0;
  const usage = { turns, ...(spent ? { costUsd: m.total_cost_usd } : {}) };
  if (m.subtype === "error_max_turns" && caps.maxTurns !== undefined)
    return new OrreryError(
      "AGENT_CAP_REACHED",
      `agent ${agentId}: Claude reached the turn cap (${caps.maxTurns} turns), so the step ended` +
        (spent ? `; estimated spend so far ${dollars(m.total_cost_usd)}.` : "."),
      { agentId, reason: "turn-cap", maxTurns: caps.maxTurns, ...usage },
    );
  if (m.subtype === "error_max_budget_usd" && caps.maxBudgetUsd !== undefined)
    return new OrreryError(
      "AGENT_CAP_REACHED",
      `agent ${agentId}: Claude reached the budget cap (${dollars(caps.maxBudgetUsd)}), so the step ended` +
        (spent ? `; estimated spend ${dollars(m.total_cost_usd)}.` : "."),
      { agentId, reason: "budget-cap", maxBudgetUsd: caps.maxBudgetUsd, ...usage },
    );
  return undefined;
}
