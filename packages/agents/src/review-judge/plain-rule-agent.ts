/**
 * A plain-language rule judge on an agent the person already has (#701): the question goes to Claude Code, Codex or an
 * ACP agent on its own sign-in, instead of to an https destination with a key (plain-rule-connection.ts).
 *
 *   review.plainRules.judge:
 *     provider: { kind: claude-agent-sdk, agent: claude, model: claude-haiku-5-5 }   # or codex-app-server, acp
 *     limits: { timeoutMs: 5000, maxCallsPerDay: 200 }
 *
 * `kind` must be the named agent's `driver`, and the Claude and Codex kinds need their experimental feature on: it is
 * checked at preparation and again in the turn the question is handed to the agent.
 *
 * Whose bill: a Claude or Codex question goes only to a session that says it is on the person's plan. ACP cannot say,
 * so an ACP judge must accept that in its config (`billing: unverified`).
 *
 * What an answer can do:
 * - Claude, for reads and searches: what the hosted judge may. The session a question goes to must say it has no tools
 *   of its own, or it is sent nothing.
 * - Everything else is advice, and the person answers: Codex and ACP agents keep their tools, so a poisoned question
 *   might have made one act before Orrery dropped the answer, and the other classes on Claude are not proven.
 *
 * Consent and limits are the hosted judge's. The grant names the route and agent (`agent:<kind>:<id>`) in place of the
 * destination, and its provider version covers the prompt, schema, model, effort and how the agent is started
 * (command, arguments, `env`). The daily budget is reserved before a question, and the grant is rechecked before it
 * and again, synchronously, as it is handed over.
 */
import { createHash } from "node:crypto";
import { featureEnabled, type AgentSpec } from "@orrery/core";
import { askableAgent, askRoute, type AgentAskRoute } from "../ask-agent/agent.js";
import type { AskedSession } from "../ask-agent/asker.js";
import { JUDGE_DISCLOSURE_PURPOSE } from "./connection.js";
import { judgeBudgetKey, type JudgeBudget } from "./judge-budget.js";
import {
  PlainRuleSendRefused,
  type PlainRuleDisclosureQuery,
  type PlainRuleDisclosureService,
  type PreparedPlainRuleJudge,
} from "./plain-rule-connection.js";
import { approvedGrant, grantUnchanged } from "./plain-rule-grant.js";
import {
  PLAIN_RULE_OUTPUT_SCHEMA,
  PLAIN_RULE_PROMPT_VERSION,
  plainRuleSystemPrompt,
  plainRuleVerdictText,
} from "./plain-rule-providers.js";
import {
  createPlainRuleJudge,
  DEFAULT_PLAIN_RULE_LIMITS,
  PLAIN_RULE_REQUEST_SCHEMAS,
  plainRuleJudgeConfigRef,
  type PlainRuleActionClass,
  type PlainRuleTransport,
} from "./plain-rule.js";

const AGENT_ASK_VERSION = "plain-rule-agent/v1";
const KINDS: ReadonlySet<unknown> = new Set<AgentAskRoute>(["claude-agent-sdk", "codex-app-server", "acp"]);
/** The routes that also need an experimental feature on, and which one. */
const ROUTE_FEATURE: Readonly<Partial<Record<AgentAskRoute, string>>> = Object.freeze({
  "claude-agent-sdk": "claude-agent-sdk",
  "codex-app-server": "codex-app-server",
});
/** These agents take no output format, or only a hint of one, and like to dress an answer up. */
const JUST_JSON = "Reply with the JSON object alone: no other words, and no code fence.";

/** `review.plainRules.judge.provider`, naming one of the configuration's own agents. */
export interface PlainRuleAgentProviderConfig {
  readonly kind: AgentAskRoute;
  readonly agent: string;
  /** By the id the agent offers it under. Required except for `acp`, where an agent may offer no choice. */
  readonly model?: string;
  /** By the id the agent offers it under. Default: the agent's own. */
  readonly effort?: string;
  /**
   * `acp` only, and required there: the person accepts that Orrery cannot tell whether a question goes on a plan or on
   * an API key. The other kinds are asked only on a plan.
   */
  readonly billing?: "unverified";
}

export interface ResolvedPlainRuleAgent extends PlainRuleAgentProviderConfig {
  readonly spec: AgentSpec;
}

/** One question's fixed part: what a running agent can be kept ready for. */
export interface PlainRuleAgentSetup {
  readonly spec: AgentSpec;
  readonly model?: string | undefined;
  readonly effort?: string | undefined;
  readonly system: string;
  readonly schema: Record<string, unknown>;
  /** The agent must be on the person's plan: one that is not is stopped as it starts. */
  readonly account?: "plan" | undefined;
}

/** How the agents are asked: the daemon's pool of running ones. */
export interface PlainRuleAgentService {
  /** Starts the agent ahead of a first question. Never throws. */
  readonly warm: (setup: PlainRuleAgentSetup) => void;
  /** `beforeSend` gets the very session the question is handed to, in that turn; a throw there sends nothing. */
  readonly ask: (
    setup: PlainRuleAgentSetup,
    text: string,
    options: { readonly signal: AbortSignal; readonly beforeSend: (session: AskedSession) => void },
  ) => Promise<string>;
}

export type PlainRuleAgentRefusal =
  /** The configuration has no such agent, it uses another driver, or it cannot be asked (another machine). */
  | "agent-unusable"
  /** The route's experimental feature is off. */
  | "agent-route-off";

const NAME = /^[A-Za-z0-9][A-Za-z0-9._:/@[\]-]{0,127}$/;
const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value);
const positiveInt = (value: unknown, max: number): value is number =>
  Number.isSafeInteger(value) && (value as number) > 0 && (value as number) <= max;
const only = (value: Record<string, unknown>, keys: readonly string[]) =>
  Object.keys(value).every((key) => keys.includes(key));

/** Whether a judge config asks for one of these kinds, valid or not. */
export function isPlainRuleAgentConfig(config: unknown): boolean {
  return record(config) && record(config.provider) && KINDS.has(config.provider.kind);
}

/** Whether the route's experimental feature is on in this process; ACP has none, so naming it is the setting. */
export function plainRuleAgentRouteOn(kind: AgentAskRoute): boolean {
  const feature = ROUTE_FEATURE[kind];
  return feature === undefined || featureEnabled(feature);
}

/** Whether a covered verdict may allow a call, rather than advise the person. */
export function plainRuleAgentMayAllow(kind: AgentAskRoute, actionClass: PlainRuleActionClass): boolean {
  return kind === "claude-agent-sdk" && actionClass === "read";
}

interface Selected {
  readonly provider: ResolvedPlainRuleAgent;
  readonly timeoutMs: number;
  readonly maxCallsPerDay: number;
}

/** `c` is the caller's own copy of the config. */
function select(
  c: unknown,
  agents: readonly AgentSpec[],
): Selected | "incomplete-config" | "provider-invalid" | "agent-unusable" {
  if (!record(c) || !record(c.provider) || !only(c, ["provider", "limits"])) return "incomplete-config";
  const limits = c.limits ?? {};
  if (!record(limits) || !only(limits, ["timeoutMs", "maxCallsPerDay"])) return "incomplete-config";
  const timeoutMs = limits.timeoutMs ?? DEFAULT_PLAIN_RULE_LIMITS.timeoutMs;
  const maxCallsPerDay = limits.maxCallsPerDay ?? DEFAULT_PLAIN_RULE_LIMITS.maxCalls;
  if (!positiveInt(timeoutMs, 60_000) || !positiveInt(maxCallsPerDay, 100_000)) return "incomplete-config";

  const { kind, agent, model, effort, billing } = c.provider;
  const name = (value: unknown): value is string => typeof value === "string" && NAME.test(value);
  if (!only(c.provider, ["kind", "agent", "model", "effort", "billing"]) || !KINDS.has(kind)) return "provider-invalid";
  if (typeof agent !== "string" || agent === "") return "provider-invalid";
  // Left to the agent, the model could change to any other without a new grant.
  if (model === undefined && kind !== "acp") return "provider-invalid";
  if (model !== undefined && !name(model)) return "provider-invalid";
  if (effort !== undefined && !name(effort)) return "provider-invalid";
  if (billing !== (kind === "acp" ? "unverified" : undefined)) return "provider-invalid";

  const named = agents.find((a) => a.id === agent);
  if (named === undefined || askRoute(named) !== kind) return "agent-unusable";
  let spec: AgentSpec;
  try {
    spec = askableAgent(named);
  } catch {
    return "agent-unusable";
  }
  return {
    provider: Object.freeze({
      kind: kind as AgentAskRoute,
      agent,
      ...(model !== undefined ? { model } : {}),
      ...(effort !== undefined ? { effort } : {}),
      ...(kind === "acp" ? { billing: "unverified" as const } : {}),
      spec,
    }),
    timeoutMs,
    maxCallsPerDay,
  };
}

const systemFor = (actionClass: PlainRuleActionClass) => `${plainRuleSystemPrompt(actionClass)}\n${JUST_JSON}`;
const sha256 = (value: unknown) => createHash("sha256").update(JSON.stringify(value)).digest("hex");

function providerVersion(p: ResolvedPlainRuleAgent, actionClass: PlainRuleActionClass): string {
  const env = Object.entries(p.spec.env).sort(([a], [b]) => (a < b ? -1 : 1));
  return `plain-rule-provider/v1:sha256:${sha256([
    AGENT_ASK_VERSION,
    PLAIN_RULE_PROMPT_VERSION,
    systemFor(actionClass),
    PLAIN_RULE_OUTPUT_SCHEMA,
    plainRuleAgentMayAllow(p.kind, actionClass) ? "may-allow" : "advice",
    [p.kind, p.agent, p.model ?? null, p.effort ?? null, p.billing ?? "plan"],
    // The program the question goes to, and what points it at an account or an endpoint.
    [p.spec.command, p.spec.args, env],
  ])}`;
}

const queryFor = (p: ResolvedPlainRuleAgent, actionClass: PlainRuleActionClass): PlainRuleDisclosureQuery =>
  Object.freeze({
    purpose: JUDGE_DISCLOSURE_PURPOSE,
    destination: `agent:${p.kind}:${p.agent}`,
    providerVersion: providerVersion(p, actionClass),
    requestSchema: PLAIN_RULE_REQUEST_SCHEMAS[actionClass],
  });

/** What `plainRuleDisclosureQuery` answers for these kinds. */
export function plainRuleAgentDisclosureQuery(
  config: unknown,
  actionClass: PlainRuleActionClass,
  agents: readonly AgentSpec[],
): PlainRuleDisclosureQuery | undefined {
  const selected = select(config, agents);
  return typeof selected === "string" ? undefined : queryFor(selected.provider, actionClass);
}

/** The agent a valid config names, for a person to read; undefined when it names none that can be asked. */
export function plainRuleAgentOf(config: unknown, agents: readonly AgentSpec[]): ResolvedPlainRuleAgent | undefined {
  const selected = isPlainRuleAgentConfig(config) ? select(config, agents) : "incomplete-config";
  return typeof selected === "string" ? undefined : selected.provider;
}

/** What `preparePlainRuleJudge` does for these kinds. Every missing piece is `unavailable`. */
export async function preparePlainRuleAgentJudge(
  config: unknown,
  services: {
    readonly agents: { readonly specs: readonly AgentSpec[]; readonly service: PlainRuleAgentService } | undefined;
    readonly disclosure: PlainRuleDisclosureService | undefined;
    readonly budget: JudgeBudget | undefined;
    readonly now: () => number;
  },
  signal: AbortSignal,
  actionClass: PlainRuleActionClass,
): Promise<PreparedPlainRuleJudge> {
  const { agents, disclosure, budget, now } = services;
  if (!agents || !disclosure || !budget) return { status: "unavailable", reason: "incomplete-config" };
  const selected = select(config, agents.specs);
  if (typeof selected === "string") return { status: "unavailable", reason: selected };
  const { provider, timeoutMs, maxCallsPerDay } = selected;
  if (!plainRuleAgentRouteOn(provider.kind)) return { status: "unavailable", reason: "agent-route-off" };

  const query = queryFor(provider, actionClass);
  const grant = await approvedGrant(disclosure.find, query, now, signal);
  if (typeof grant === "string") return { status: "unavailable", reason: grant };

  const mayAllow = plainRuleAgentMayAllow(provider.kind, actionClass);
  const { service } = agents;
  const { current, currentNow } = disclosure;
  const { reserve } = budget;
  const budgetKey = judgeBudgetKey(query.destination, "agent-sign-in");
  const setup: PlainRuleAgentSetup = Object.freeze({
    spec: provider.spec,
    model: provider.model,
    effort: provider.effort,
    system: systemFor(actionClass),
    schema: PLAIN_RULE_OUTPUT_SCHEMA,
    account: provider.billing === "unverified" ? undefined : "plan",
  });

  const send = async (frame: string, callSignal: AbortSignal): Promise<string> => {
    const check = (state: unknown) => {
      if (callSignal.aborted || !plainRuleAgentRouteOn(provider.kind) || !grantUnchanged(grant, state, now()))
        throw new PlainRuleSendRefused("disclosure-revoked");
    };
    if (!(await reserve(budgetKey, maxCallsPerDay))) throw new PlainRuleSendRefused("daily-budget");
    check(await current(grant.ref, callSignal));
    const answer = await service.ask(setup, frame, {
      signal: callSignal,
      beforeSend: (session) => {
        if (provider.billing !== "unverified" && session.account !== "plan")
          throw new PlainRuleSendRefused("agent-not-on-a-plan");
        if (mayAllow && session.ownTools !== "none") throw new PlainRuleSendRefused("agent-has-tools");
        // Again: the agent may still have been starting since the check above.
        check(currentNow(grant.ref));
      },
    });
    return plainRuleVerdictText(answer.trim());
  };

  const durable = budget.durable === true;
  const transport: PlainRuleTransport = Object.freeze({
    version: `${AGENT_ASK_VERSION}:sha256:${sha256([
      query.destination,
      query.providerVersion,
      grant.ref,
      grant.revision,
      maxCallsPerDay,
      budgetKey,
      durable,
    ])}`,
    send,
  });
  const limits = Object.freeze({ ...DEFAULT_PLAIN_RULE_LIMITS, timeoutMs, maxCalls: Number.MAX_SAFE_INTEGER });
  service.warm(setup);
  return Object.freeze({
    status: "prepared" as const,
    judge: createPlainRuleJudge({ transport, limits, actionClass, adviceOnly: !mayAllow }),
    judgeConfigRef: plainRuleJudgeConfigRef(transport.version, limits, actionClass),
    provider,
    durableBudget: durable,
  });
}
