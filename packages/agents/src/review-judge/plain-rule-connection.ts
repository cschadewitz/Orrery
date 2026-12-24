/**
 * Assembling a plain-language rule judge from configuration (#701): the configured provider, the HTTPS sender for
 * its pinned destination, and the person's own key through the #336 secret lease, composed into one
 * `JudgePermission`. Inactive: nothing here reads Orrery's config, registers the judge or calls it. The evaluation
 * slot and its activation are separate, reviewed steps.
 *
 *   review.plainRules.judge:
 *     provider: { kind: anthropic }                 # or { kind: openai-compatible, model: ... }
 *     destination: https://api.anthropic.com/v1/messages
 *     credential: judge-key                         # a `secrets:` entry pinned to that destination
 *     limits: { timeoutMs: 5000, maxCallsPerDay: 200 }
 *
 * Preparation is fail-closed and contacts only two metadata lookups: the credential binding (`describe`) and the
 * disclosure grant (`find`). No key is read and nothing is sent until the judge is called. At every call:
 * - the daily budget is reserved first and never refunded (over it the call fails, which the judge reports as
 *   `unavailable`, so the person is asked). It comes from the injected `JudgeBudget`: `daemonJudgeBudget` is shared
 *   by every judge using the same key and destination and survives restarts; `memoryJudgeBudget` (tests) does
 *   not. `durableBudget` is true only for a budget qualified by a reviewed daemon integration (none yet), and
 *   activation requires it;
 * - the key is leased for that one request only, for purpose `review-judge` and the pinned destination;
 * - the disclosure grant is rechecked as the lease's last awaited step, and again synchronously at the dispatch
 *   itself (`currentNow`), with the call's cancellation, in the turn that calls the sender. The send happens only
 *   after both pass; a revoked, expired or changed grant, or a cancelled call, stops it.
 *
 * A judge whose provider names one of the person's own agents instead has no destination or key: plain-rule-agent.ts.
 *
 * The provider is resolved once into one frozen object. The disclosure query names its version, and the sender's
 * key placement and headers and every request body come from that same object.
 * Every refusal is a fixed code, never a value or provider text.
 */
import { createHash } from "node:crypto";
import type { AgentSpec } from "@orrery/core";
import {
  JUDGE_DISCLOSURE_PURPOSE,
  REQUIRED_SENDER_CAPABILITIES,
  type JudgeCredentialService,
  type JudgeEndpointSender,
} from "./connection.js";
import { createHttpsJudgeSender, type HttpsRequestFn } from "./https-sender.js";
import {
  createPlainRuleJudge,
  DEFAULT_PLAIN_RULE_LIMITS,
  PLAIN_RULE_REQUEST_SCHEMAS,
  plainRuleJudgeConfigRef,
  type JudgePermission,
  type PlainRuleActionClass,
  type PlainRuleRequestSchema,
  type PlainRuleJudgeLimits,
  type PlainRuleTransport,
} from "./plain-rule.js";
import {
  createPlainRuleProviderTransport,
  plainRuleProviderSenderOptions,
  plainRuleProviderVersion,
  resolvePlainRuleProvider,
  type PlainRuleProviderConfig,
  type ResolvedPlainRuleProvider,
} from "./plain-rule-providers.js";
import { judgeBudgetKey, type JudgeBudget } from "./judge-budget.js";
import {
  isPlainRuleAgentConfig,
  plainRuleAgentDisclosureQuery,
  preparePlainRuleAgentJudge,
  type PlainRuleAgentRefusal,
  type PlainRuleAgentService,
  type ResolvedPlainRuleAgent,
} from "./plain-rule-agent.js";
import { approvedGrant, grantUnchanged } from "./plain-rule-grant.js";
import { judgeSecretRef } from "./secret-credentials.js";

export const PLAIN_RULE_CONNECTION_SCHEMA = "orrery-701-plain-rule-connection/v1";

/** `review.plainRules.judge` for a hosted provider, as the person writes it. */
export interface PlainRuleJudgeConfig {
  readonly provider: PlainRuleProviderConfig;
  /** The exact URL the key is pinned to (the secret's `destination`). */
  readonly destination: string;
  /** The id of a `secrets:` entry pinned to `destination`. */
  readonly credential: string;
  readonly limits?: {
    /** Default 5000. */
    readonly timeoutMs?: number;
    /**
     * Default 200. Counted per UTC day, reserved per call and never refunded, in the injected budget: committed and
     * shared per key and destination with `daemonJudgeBudget`.
     */
    readonly maxCallsPerDay?: number;
  };
}

/** What a disclosure grant for plain-rule judging is asked for: this destination, this provider and wire format. */
export interface PlainRuleDisclosureQuery {
  readonly purpose: typeof JUDGE_DISCLOSURE_PURPOSE;
  readonly destination: string;
  readonly providerVersion: string;
  /** The class's wire format (`PLAIN_RULE_REQUEST_SCHEMAS`): each class is its own grant (#701 per-kind switches). */
  readonly requestSchema: PlainRuleRequestSchema;
}

export interface PlainRuleDisclosureGrant extends PlainRuleDisclosureQuery {
  readonly grantRef: string;
  readonly revision: string;
  readonly expiresAt: string;
}

/**
 * The disclosure query a judge prepared from `config` will ask for, or `undefined` when the config is incomplete, its
 * provider invalid, or its destination not one the HTTPS sender accepts. An owner grants exactly this: the
 * destination, the provider version (kind, model, the provider's request settings, prompt, output schema and API
 * version) and the wire format. Preparation asks for the same query from the same normalized provider.
 *
 * The judge's own `limits` (per-call timeout and calls per day) are not part of it: they change neither what is sent
 * nor where, so changing them needs no new grant. Every other change to the judge config does.
 */
export function plainRuleDisclosureQuery(
  config: unknown,
  actionClass: PlainRuleActionClass = "read",
  /** The configuration's agents, which a judge on an agent's own sign-in (plain-rule-agent.ts) names one of. */
  agents: readonly AgentSpec[] = [],
): PlainRuleDisclosureQuery | undefined {
  if (!Object.hasOwn(PLAIN_RULE_REQUEST_SCHEMAS, actionClass)) return undefined;
  const written = snapshotOf(config);
  if (isPlainRuleAgentConfig(written)) return plainRuleAgentDisclosureQuery(written, actionClass, agents);
  const selected = selectConfig(written);
  if (selected === undefined) return undefined;
  const provider = resolvePlainRuleProvider(selected.provider);
  if (provider === null) return undefined;
  // The destination must pass the sender's endpoint rules before it can be granted, shown or audited. Nothing is
  // sent: building the sender only validates.
  const sender = createHttpsJudgeSender({
    destination: selected.destination,
    ...plainRuleProviderSenderOptions(provider.kind),
  });
  if (sender.status !== "ready" || sender.sender.destination !== selected.destination) return undefined;
  return Object.freeze({
    purpose: JUDGE_DISCLOSURE_PURPOSE,
    destination: selected.destination,
    providerVersion: plainRuleProviderVersion(provider, actionClass),
    requestSchema: PLAIN_RULE_REQUEST_SCHEMAS[actionClass],
  });
}

/** Lookup only: it can neither create nor widen a grant. Null means no approved grant. */
export interface PlainRuleDisclosureService {
  readonly find: (query: PlainRuleDisclosureQuery, signal: AbortSignal) => Promise<PlainRuleDisclosureGrant | null>;
  /** The grant's current state, rechecked before every send; null once it is revoked or unknown. */
  readonly current: (
    grantRef: string,
    signal: AbortSignal,
  ) => Promise<{ readonly revision: string; readonly expiresAt: string } | null>;
  /**
   * The same answer, synchronously, from the grant store as it is at that moment. Asked at the dispatch itself,
   * after every awaited step, in the turn that calls the sender: a grant revoked while anything was awaited stops it.
   */
  readonly currentNow: (grantRef: string) => { readonly revision: string; readonly expiresAt: string } | null;
}

export type PlainRuleConnectionRefusal =
  | "cancelled"
  | "incomplete-config"
  | "provider-invalid"
  | "destination-invalid"
  | "capability-unsupported"
  | "credential-binding-missing"
  | "credential-destination-mismatch"
  | "credential-unavailable"
  | "disclosure-unavailable"
  | "disclosure-grant-missing"
  | "disclosure-grant-mismatch"
  | "disclosure-grant-expired"
  | PlainRuleAgentRefusal;

export type PreparedPlainRuleJudge =
  | {
      readonly status: "prepared";
      readonly judge: JudgePermission;
      /** The ref every decision records: changes with the provider, sender, key binding, grant and limits. */
      readonly judgeConfigRef: string;
      readonly provider: ResolvedPlainRuleProvider | ResolvedPlainRuleAgent;
      /** Whether the daily budget is shared and survives restarts. Activation requires `true`. */
      readonly durableBudget: boolean;
    }
  | { readonly status: "unavailable"; readonly reason: PlainRuleConnectionRefusal };

/** Why one call failed before or at the send. The judge reports each as `unavailable`. */
export class PlainRuleSendRefused extends Error {
  constructor(readonly code: "daily-budget" | "disclosure-revoked" | "agent-has-tools" | "agent-not-on-a-plan") {
    super(`plain-rule send refused: ${code}`);
    this.name = "PlainRuleSendRefused";
  }
}

/** A provider envelope around a verdict is larger than the verdict; still bounded. */
const MAX_PROVIDER_RESPONSE_BYTES = 65_536;

const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value);
const text = (value: unknown): value is string => typeof value === "string" && value.length > 0;
const positiveInt = (value: unknown, max: number) =>
  Number.isSafeInteger(value) && (value as number) > 0 && (value as number) <= max;

/** One snapshot of what the caller passed: later mutation, or a getter answering twice, cannot change it. */
function snapshotOf(config: unknown): unknown {
  try {
    return structuredClone(config);
  } catch {
    return undefined;
  }
}

function selectConfig(snapshot: unknown):
  | {
      readonly provider: unknown;
      readonly destination: string;
      readonly credential: string;
      readonly timeoutMs: number;
      readonly maxCallsPerDay: number;
    }
  | undefined {
  if (!record(snapshot)) return undefined;
  const { provider, destination, credential, limits } = snapshot;
  if (!text(destination) || !text(credential) || !/^[A-Za-z0-9_.-]{1,128}$/.test(credential)) return undefined;
  if (limits !== undefined && !record(limits)) return undefined;
  const timeoutMs = limits?.timeoutMs ?? DEFAULT_PLAIN_RULE_LIMITS.timeoutMs;
  const maxCallsPerDay = limits?.maxCallsPerDay ?? DEFAULT_PLAIN_RULE_LIMITS.maxCalls;
  if (!positiveInt(timeoutMs, 60_000) || !positiveInt(maxCallsPerDay, 100_000)) return undefined;
  if (limits && Object.keys(limits).some((key) => key !== "timeoutMs" && key !== "maxCallsPerDay")) return undefined;
  if (Object.keys(snapshot).some((key) => !["provider", "destination", "credential", "limits"].includes(key)))
    return undefined;
  return Object.freeze({
    provider,
    destination,
    credential,
    timeoutMs: timeoutMs as number,
    maxCallsPerDay: maxCallsPerDay as number,
  });
}

/**
 * Explicit owner preparation of a plain-rule judge. Every missing or mismatched piece is `unavailable`, with no
 * permissive fallback. The returned judge is not registered anywhere.
 */
export async function preparePlainRuleJudge(
  config: unknown,
  services: {
    readonly credentials: JudgeCredentialService;
    readonly disclosure: PlainRuleDisclosureService;
    /**
     * The daily call budget. Activation requires a qualified durable one, which only a reviewed daemon integration
     * provides; `daemonJudgeBudget` alone is shared and committed but reports `durable: false`.
     */
    readonly budget: JudgeBudget;
    /** Needed only by a judge on an agent's own sign-in: the configuration's agents, and how one is asked. */
    readonly agents?: { readonly specs: readonly AgentSpec[]; readonly service: PlainRuleAgentService };
    /** Tests inject the HTTPS request function and the clock. */
    readonly request?: HttpsRequestFn;
    readonly now?: () => number;
  },
  signal: AbortSignal,
  /**
   * The one class this judge decides (default `read`). Each class has its own prompt, wire format and disclosure
   * grant, so a judge prepared for one is never used for another (#701 per-kind switches).
   */
  actionClass: PlainRuleActionClass = "read",
): Promise<PreparedPlainRuleJudge> {
  const refuse = (reason: PlainRuleConnectionRefusal): PreparedPlainRuleJudge =>
    Object.freeze({ status: "unavailable" as const, reason });
  if (signal.aborted) return refuse("cancelled");
  if (!Object.hasOwn(PLAIN_RULE_REQUEST_SCHEMAS, actionClass)) return refuse("incomplete-config");
  const written = snapshotOf(config);
  if (isPlainRuleAgentConfig(written)) {
    const { agents, disclosure: grants, budget: calls, now: clock } = services ?? {};
    return preparePlainRuleAgentJudge(
      written,
      { agents, disclosure: grants, budget: calls, now: clock ?? Date.now },
      signal,
      actionClass,
    );
  }
  const selected = selectConfig(written);
  if (selected === undefined) return refuse("incomplete-config");
  // Capture each injected function once; later caller mutation cannot redirect delivery.
  const { credentials, disclosure } = services ?? {};
  const describe = credentials?.describe;
  const withCredential = credentials?.withCredential;
  const find = disclosure?.find;
  const current = disclosure?.current;
  const currentNow = disclosure?.currentNow;
  const budget = services?.budget;
  const now = services?.now ?? Date.now;
  if (
    typeof describe !== "function" ||
    typeof withCredential !== "function" ||
    typeof find !== "function" ||
    typeof current !== "function" ||
    typeof currentNow !== "function" ||
    typeof budget?.reserve !== "function" ||
    typeof now !== "function"
  )
    return refuse("incomplete-config");

  // One normalized provider, resolved once and frozen. The disclosure query, the sender's key placement and headers,
  // and every request body all come from this same object, so the choice approved is the choice used.
  const destination = selected.destination;
  const maxCallsPerDay = selected.maxCallsPerDay;
  const made = createPlainRuleProviderTransport({
    config: selected.provider,
    post: (body, s) => post(body, s),
    actionClass,
  });
  if (made.status !== "ready") return refuse("provider-invalid");
  const provider = made.provider;
  const providerTransport = made.transport;
  const senderResult = createHttpsJudgeSender({
    destination: selected.destination,
    ...plainRuleProviderSenderOptions(provider.kind),
    ...(services.request ? { request: services.request } : {}),
  });
  if (senderResult.status !== "ready") return refuse("destination-invalid");
  const sender: JudgeEndpointSender = senderResult.sender;
  const send = sender.send;
  const senderVersion = sender.version;
  if (sender.destination !== selected.destination) return refuse("destination-invalid");
  if (!REQUIRED_SENDER_CAPABILITIES.every((capability) => sender.capabilities.includes(capability)))
    return refuse("capability-unsupported");

  // The key's binding: it must name this destination and be usable here. No value is read.
  const ref = judgeSecretRef(selected.credential);
  let binding: unknown;
  try {
    binding = await describe(ref, signal);
  } catch {
    return refuse(signal.aborted ? "cancelled" : "credential-unavailable");
  }
  if (signal.aborted) return refuse("cancelled");
  if (!record(binding) || binding.refId !== ref.id) return refuse("credential-binding-missing");
  if (binding.destination !== selected.destination) return refuse("credential-destination-mismatch");
  if (binding.available !== true) return refuse("credential-unavailable");

  // The disclosure grant: the person's approval that actions may be sent to this destination for judging.
  const query: PlainRuleDisclosureQuery = Object.freeze({
    purpose: JUDGE_DISCLOSURE_PURPOSE,
    destination: selected.destination,
    providerVersion: providerTransport.version,
    requestSchema: PLAIN_RULE_REQUEST_SCHEMAS[actionClass],
  });
  const approved = await approvedGrant(find, query, now, signal);
  if (typeof approved === "string") return refuse(approved);
  const grant = approved;

  // The call budget, per UTC day, reserved before the key is leased and never refunded. Shared by every judge using
  // this key for this destination when the budget is durable (`daemonJudgeBudget`).
  const budgetKey = judgeBudgetKey(destination, ref.id);
  const reserve = budget.reserve;
  async function post(body: string, callSignal: AbortSignal): Promise<string> {
    // Only ever called after preparation finished, so the approved grant below is set.
    const use = grant;
    const unchanged = (state: unknown) => grantUnchanged(use, state, now());
    if (!(await reserve(budgetKey, maxCallsPerDay))) throw new PlainRuleSendRefused("daily-budget");
    let handedOff = false;
    return withCredential(
      ref,
      Object.freeze({ purpose: JUDGE_DISCLOSURE_PURPOSE, destination, grantRef: use.ref }),
      callSignal,
      (credential) => {
        // The dispatch boundary, synchronous and in the turn that calls the sender: the awaited recheck must have
        // passed, the call must still be live, and the grant must still be the approved, unexpired revision now.
        if (!handedOff || callSignal.aborted) throw new PlainRuleSendRefused("disclosure-revoked");
        let state: unknown;
        try {
          state = currentNow(use.ref);
        } catch {
          throw new PlainRuleSendRefused("disclosure-revoked");
        }
        if (!unchanged(state)) throw new PlainRuleSendRefused("disclosure-revoked");
        return send({ frame: body, credential, signal: callSignal, maxResponseBytes: MAX_PROVIDER_RESPONSE_BYTES });
      },
      async () => {
        const state = await current(use.ref, callSignal);
        if (callSignal.aborted || !unchanged(state)) throw new PlainRuleSendRefused("disclosure-revoked");
        handedOff = true;
      },
    );
  }

  // The sender, key binding, grant and budget fold into the transport version, which the judge's config ref covers.
  const transport: PlainRuleTransport = Object.freeze({
    version: `${PLAIN_RULE_CONNECTION_SCHEMA}:sha256:${createHash("sha256")
      .update(
        JSON.stringify([
          PLAIN_RULE_CONNECTION_SCHEMA,
          providerTransport.version,
          senderVersion,
          selected.destination,
          ref.id,
          grant.ref,
          grant.revision,
          selected.maxCallsPerDay,
          budgetKey,
          budget.durable === true,
        ]),
      )
      .digest("hex")}`,
    send: providerTransport.send,
  });
  const limits: PlainRuleJudgeLimits = Object.freeze({
    ...DEFAULT_PLAIN_RULE_LIMITS,
    timeoutMs: selected.timeoutMs,
    // The per-day budget above is the call limit; this only bounds one prepared judge's lifetime.
    maxCalls: Number.MAX_SAFE_INTEGER,
  });
  return Object.freeze({
    status: "prepared" as const,
    judge: createPlainRuleJudge({ transport, limits, actionClass }),
    judgeConfigRef: plainRuleJudgeConfigRef(transport.version, limits, actionClass),
    provider,
    durableBudget: budget.durable === true,
  });
}
