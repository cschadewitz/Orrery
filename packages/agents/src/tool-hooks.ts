/**
 * Hooks (#1939, incubating flag `hooks`; docs/hooks.md "Layering and coverage"): the seam through
 * which an owner's `tool.pre` and `permission.request` hooks reach the routes that decide tool calls
 * in Orrery's own process. This package runs no hook: a session is handed a `ToolHooks` (the engine's
 * `HookToolGate`, or a test's) and asks it here. Everything that makes the answer safe is enforced
 * on this side as well, whatever the gate does:
 *
 * - **After the policy and the judge, never instead of them.** `gateToolPre` is called with the
 *   decision Orrery already reached, and only when it is `allow` or `ask`: a deny runs no hook and
 *   discloses nothing to one.
 * - **Only stricter.** The answer is combined with Orrery's decision by strictness: `allow` can
 *   become `ask` or `deny`, `ask` only `deny`. There is no `allow` a gate can give, and an answer
 *   that is not one of `continue`, `ask`, `deny` is a failure.
 * - **Fixed fail-closed.** At `tool.pre` a gate that throws, rejects, answers something it may not,
 *   or does not answer within its deadline (`ToolHooks.deadlineMs`) counts as `deny`. At
 *   `permission.request` the same failures leave the ask as it was: it still reaches the person,
 *   and is never answered by a hook.
 * - **Ids only.** What a route records of a hook is its reference, id and `ask` or `deny`
 *   (`agent.permission.rule.hooks`), never a reason or note a hook wrote.
 */
import type * as acp from "@agentclientprotocol/sdk";
import type { PermissionDecision, PermissionExplanation } from "@orrery/core";
import { asPolicyCall, type PolicyCallInput } from "./policy-call.js";

/** What a gate may answer at `tool.pre`, weakest first. There is no `allow`. */
export type ToolHookDecision = "continue" | "ask" | "deny";

/** A hook that made a decision stricter, as `agent.permission.rule.hooks` records it. */
export interface ToolHookEntry {
  readonly hookRef: string;
  readonly hookId: string;
  readonly decision: "ask" | "deny";
}

/** A tool call as `tool.pre` and `permission.request` hooks are shown it (before redaction). */
export interface ToolHookCall {
  readonly toolCallId?: string | undefined;
  /** The tool's own name where the route knows it (`Bash`, `mcp__s__t`), else its title. */
  readonly tool: string;
  readonly kind: string;
  readonly title: string;
  /** As the agent gave them; the envelope builder makes them workspace-relative. */
  readonly paths: readonly string[];
  /** What decided Orrery's answer (`agent.permission.rule.basis`). */
  readonly basis: PermissionExplanation["basis"];
}

export interface ToolPreQuery extends ToolHookCall {
  /** Orrery's decision before any hook: never `deny`. */
  readonly decision: "allow" | "ask";
}

export interface ToolPreAnswer {
  readonly decision: ToolHookDecision;
  /** The hooks that answered `ask` or `deny`. */
  readonly hooks?: readonly ToolHookEntry[] | undefined;
}

export interface PermissionRequestQuery extends ToolHookCall {
  /** The one-time options the person is offered. */
  readonly options: readonly { readonly id: string; readonly label: string }[];
}

export interface PermissionRequestAnswer {
  readonly decision: "continue" | "deny";
  /** The hooks that answered `deny`. */
  readonly hooks?: readonly ToolHookEntry[] | undefined;
}

/** A hook named in a session refusal (`coverage: required`). */
export interface ToolHookName {
  readonly hookRef: string;
  readonly hookId: string;
}

/** The user hooks a session's tool calls are shown to. */
export interface ToolHooks {
  /**
   * The longest `toolPre` or `permissionRequest` may take, in milliseconds: every hook's timeout
   * that could run, plus grace. Past it the answer counts as the event's failure decision.
   */
  readonly deadlineMs: number;
  /** Hooks on `tool.pre` that set `coverage: required`: a route that cannot show them every call refuses the session. */
  readonly requiredCoverage?: readonly ToolHookName[] | undefined;
  toolPre(query: ToolPreQuery, signal: AbortSignal): Promise<ToolPreAnswer>;
  permissionRequest?(query: PermissionRequestQuery, signal: AbortSignal): Promise<PermissionRequestAnswer>;
}

/** What `gateToolPre` made of a decision. */
export interface ToolPreGated {
  /** Orrery's explanation, its decision raised to the hooks' when theirs is stricter. */
  readonly explained: PermissionExplanation;
  /** The hooks that raised it, when any did and the gate named them. */
  readonly hooks?: readonly ToolHookEntry[] | undefined;
  /** The gate failed (threw, timed out, answered what it may not): counted as `deny`. */
  readonly failed?: true | undefined;
  /** The decision before the hooks. */
  readonly before: PermissionDecision;
}

const STRICTNESS: Readonly<Record<PermissionDecision, number>> = { allow: 0, ask: 1, deny: 2 };

/** The stricter of two decisions. */
export function stricterDecision(a: PermissionDecision, b: PermissionDecision): PermissionDecision {
  return STRICTNESS[b] > STRICTNESS[a] ? b : a;
}

/** The call as a hook is shown it. */
export function toolHookCall(
  input: PolicyCallInput,
  basis: PermissionExplanation["basis"],
  toolCallId?: string,
): ToolHookCall {
  const call = asPolicyCall(input);
  const id = toolCallId !== undefined && toolCallId !== "" ? toolCallId : undefined;
  return {
    ...(id !== undefined ? { toolCallId: id } : {}),
    tool: call.toolName !== undefined && call.toolName !== "" ? call.toolName : call.title || call.kind,
    kind: call.kind,
    title: call.title,
    paths: [...call.locations],
    basis,
  };
}

class Deadline extends Error {}

/** `run` within `ms`, abandoned with `outer`; rejects on either. */
async function within<T>(
  ms: number,
  outer: AbortSignal | undefined,
  run: (signal: AbortSignal) => Promise<T>,
): Promise<T> {
  const controller = new AbortController();
  const stop = () => controller.abort(outer?.reason);
  if (outer?.aborted) throw new Deadline();
  outer?.addEventListener("abort", stop, { once: true });
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      Promise.resolve().then(() => run(controller.signal)),
      new Promise<never>((_, reject) => {
        timer = setTimeout(
          () => {
            controller.abort(new Deadline());
            reject(new Deadline());
          },
          Math.max(0, ms),
        );
        controller.signal.addEventListener("abort", () => reject(new Deadline()), { once: true });
      }),
    ]);
  } finally {
    clearTimeout(timer);
    outer?.removeEventListener("abort", stop);
  }
}

function entriesOf(value: unknown, allowed: readonly ("ask" | "deny")[]): ToolHookEntry[] | undefined {
  if (value === undefined) return [];
  if (!Array.isArray(value)) return undefined;
  const out: ToolHookEntry[] = [];
  for (const entry of value as unknown[]) {
    if (entry === null || typeof entry !== "object") return undefined;
    const { hookRef, hookId, decision } = entry as Record<string, unknown>;
    if (typeof hookRef !== "string" || typeof hookId !== "string") return undefined;
    if (decision !== "ask" && decision !== "deny") return undefined;
    if (!allowed.includes(decision)) return undefined;
    out.push({ hookRef, hookId, decision });
  }
  return out;
}

/**
 * Ask `hooks` about a call Orrery decided `explained`, and make the decision stricter by their
 * answer. A deny is returned as it is, and no hook is asked. Never weaker than `explained`.
 */
export async function gateToolPre(
  hooks: ToolHooks | undefined,
  explained: PermissionExplanation,
  input: { readonly call: PolicyCallInput; readonly toolCallId?: string | undefined },
  signal?: AbortSignal,
): Promise<ToolPreGated> {
  const before = explained.decision;
  if (!hooks || before === "deny") return { explained, before };
  const failed = (): ToolPreGated => ({ explained: { ...explained, decision: "deny" }, failed: true, before });
  let answer: unknown;
  try {
    const query: ToolPreQuery = { ...toolHookCall(input.call, explained.basis, input.toolCallId), decision: before };
    answer = await within(hooks.deadlineMs, signal, (s) => hooks.toolPre(query, s));
  } catch {
    // What the gate threw is dropped: it may hold anything a hook wrote.
    return failed();
  }
  if (answer === null || typeof answer !== "object") return failed();
  const { decision, hooks: named } = answer as Record<string, unknown>;
  if (decision !== "continue" && decision !== "ask" && decision !== "deny") return failed();
  const entries = entriesOf(named, ["ask", "deny"]);
  if (entries === undefined) return failed();
  const next = decision === "continue" ? before : stricterDecision(before, decision);
  if (next === before) return { explained, before };
  // Only the hooks whose answer is stricter than Orrery's own decision made it stricter.
  const raised = entries.filter((e) => STRICTNESS[e.decision] > STRICTNESS[before]).slice(0, 8);
  return { explained: { ...explained, decision: next }, ...(raised.length ? { hooks: raised } : {}), before };
}

/** What `gatePermissionRequest` made of an ask. */
export interface PermissionRequestGated {
  readonly decision: "continue" | "deny";
  readonly hooks?: readonly ToolHookEntry[] | undefined;
}

/**
 * Ask `hooks`' `permission.request` about an ask before it reaches a person. Only `deny` changes
 * anything; every failure leaves the ask as it was (`continue`), and nothing here ever answers it.
 */
export async function gatePermissionRequest(
  hooks: ToolHooks | undefined,
  input: {
    readonly call: PolicyCallInput;
    readonly toolCallId?: string | undefined;
    readonly basis: PermissionExplanation["basis"];
    readonly options: readonly acp.PermissionOption[];
  },
  signal?: AbortSignal,
): Promise<PermissionRequestGated> {
  const ask = hooks?.permissionRequest?.bind(hooks);
  if (!hooks || !ask) return { decision: "continue" };
  let answer: unknown;
  try {
    const query: PermissionRequestQuery = {
      ...toolHookCall(input.call, input.basis, input.toolCallId),
      options: input.options.map((o) => ({ id: o.optionId, label: o.name })),
    };
    answer = await within(hooks.deadlineMs, signal, (s) => ask(query, s));
  } catch {
    return { decision: "continue" };
  }
  if (answer === null || typeof answer !== "object") return { decision: "continue" };
  const { decision, hooks: named } = answer as Record<string, unknown>;
  if (decision !== "deny") return { decision: "continue" };
  const entries = entriesOf(named, ["deny"]) ?? [];
  return { decision: "deny", ...(entries.length ? { hooks: entries.slice(0, 8) } : {}) };
}

/**
 * Whether a route shows a `tool.pre` hook every call an agent makes (docs/agent-hook-coverage.md,
 * "User `tool.pre` hooks"). Only the Claude Agent SDK route decides every call in Orrery's process;
 * on every other route an agent can run calls without asking Orrery, so a hook with
 * `coverage: required` refuses the session there.
 */
export function toolHooksSeeEveryCall(agent: { readonly driver?: string | undefined }): boolean {
  return agent.driver === "claude-agent-sdk";
}
