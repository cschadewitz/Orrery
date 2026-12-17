/**
 * Hooks (#1939, experimental flag `hooks`; docs/hooks.md "Layering and coverage"): the seam through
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
  /**
   * Hooks on `tool.pre` that set `coverage: required`: a session is refused unless its route shows
   * them every class of call in `TOOL_CALL_CLASSES` or proves the class absent (`toolHookCoverage`).
   */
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
 * Every class of tool call an agent session can make (docs/agent-hook-coverage.md, "User `tool.pre`
 * hooks"), by who runs it and where it is decided. `coverage: required` is a claim about all of
 * them: a session is admitted only when each is either shown to the hooks or proven not to occur.
 *
 * - `agent-builtin`: the agent's own tools, run by the agent (shell, edits, reads, fetches, its
 *   subagents' calls).
 * - `agent-mcp`: MCP tools on servers the agent is configured with and calls itself.
 * - `orrery-mcp-relay`: MCP tools on servers Orrery runs and relays the calls to (#1125).
 * - `orrery-file-gate`: file reads and writes the agent asks Orrery to perform (ACP `fs/*`).
 * - `orrery-tools`: Orrery's own tools: project memory tools (#1398), the Claude route's step and
 *   read tools (#1142), the Codex app-server's Orrery tools. Each decides what it does when it
 *   runs; no hook is asked.
 * - `state-only`: tools that change only the agent's own state (`TodoWrite`, a typed result's
 *   `StructuredOutput`, plan updates). Allowed without the policy or a hook.
 * - `user-question`: the agent's question to a person (`AskUserQuestion`): a person answers it, never
 *   the policy or a hook.
 * - `provider-hosted`: tools the model provider runs on its own side (hosted web search).
 */
export const TOOL_CALL_CLASSES = [
  "agent-builtin",
  "agent-mcp",
  "orrery-mcp-relay",
  "orrery-file-gate",
  "orrery-tools",
  "state-only",
  "user-question",
  "provider-hosted",
] as const;
export type ToolCallClass = (typeof TOOL_CALL_CLASSES)[number];

/**
 * How a session's route treats one class of call, as far as its configuration proves:
 * - `routed`: every call of it that Orrery's policy does not deny is shown to `tool.pre` hooks;
 * - `not-routed`: some calls of it run, or may run, without any hook being shown them;
 * - `absent`: the configuration proves no call of it runs (none is offered, or Orrery denies every
 *   one before anything runs).
 * Anything not proven `routed` or `absent` is `not-routed`.
 */
export type ToolCallClassRouting = "routed" | "not-routed" | "absent";
export type ToolHookCoverage = Readonly<Record<ToolCallClass, ToolCallClassRouting>>;

/** The parts of a session's configuration that decide which classes reach the hooks. */
export interface ToolHookRouteConfig {
  /** The agent's driver (`acp` when unset). */
  readonly driver?: string | undefined;
  /** The step is delegated to another Orrery daemon (`type: orrery-daemon`): no call reaches these hooks. */
  readonly delegated?: boolean | undefined;
  /** Orrery's project memory tools may be offered to the session. */
  readonly memoryTools?: boolean | undefined;
  /** The session is opened read-only (the Codex app-server is then given no Orrery tools). */
  readonly readOnly?: boolean | undefined;
}

/**
 * Which classes of tool call a session configured as `config` shows its `tool.pre` hooks
 * (docs/agent-hook-coverage.md). Read from the session's configuration, class by class; a class the
 * route may run without asking Orrery is `not-routed`, however the route is named.
 */
export function toolHookCoverage(config: ToolHookRouteConfig): ToolHookCoverage {
  const all = (routing: ToolCallClassRouting) =>
    Object.fromEntries(TOOL_CALL_CLASSES.map((c) => [c, routing])) as Record<ToolCallClass, ToolCallClassRouting>;
  if (config.delegated === true) return all("not-routed");
  const memory: ToolCallClassRouting = config.memoryTools === true ? "not-routed" : "absent";
  switch (config.driver ?? "acp") {
    case "claude-agent-sdk":
      return {
        ...all("not-routed"),
        // Every call Claude makes reaches the `PreToolUse` callback, subagents' and MCP calls included.
        "agent-builtin": "routed",
        // `strictMcpConfig`: Claude is given only Orrery's relayed servers and its own tools.
        "agent-mcp": "absent",
        // A relayed server's tool is a `mcp__…` call to Claude, seen in `PreToolUse` like any other.
        "orrery-mcp-relay": "routed",
        // Claude reads and writes files itself; there is no `fs/*` request on this route.
        "orrery-file-gate": "absent",
        // The step tools are offered wherever there is a host (#1142), and allowed without a hook.
        "orrery-tools": "not-routed",
        // `TodoWrite` (and a typed result's `StructuredOutput`) are allowed before any hook.
        "state-only": "not-routed",
        // `AskUserQuestion` goes to a person, never to a hook.
        "user-question": "not-routed",
        // Orrery denies Claude's hosted search tools before any hook, so none of them runs.
        "provider-hosted": "absent",
      };
    case "codex-app-server":
      // Codex runs what its sandbox policy allows without asking; only its asks reach the hooks.
      return {
        ...all("not-routed"),
        "orrery-mcp-relay": "absent",
        "orrery-file-gate": "absent",
        "orrery-tools": config.readOnly === true ? memory : "not-routed",
      };
    case "acp":
      // The agent runs what its own hook or settings let through without asking Orrery; Orrery's
      // file gate and MCP relay are decided in Orrery's process and always reach the hooks.
      return {
        ...all("not-routed"),
        "orrery-mcp-relay": "routed",
        "orrery-file-gate": "routed",
        "orrery-tools": memory,
      };
    default:
      return all("not-routed");
  }
}

/** The classes `coverage` does not show its hooks: what refuses a `coverage: required` hook. */
export function uncoveredToolCallClasses(coverage: ToolHookCoverage): ToolCallClass[] {
  return TOOL_CALL_CLASSES.filter((c) => coverage[c] === "not-routed");
}
