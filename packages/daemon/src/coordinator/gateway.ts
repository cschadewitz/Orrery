/**
 * The coordinator's tool gateway (#1881; incubating flag `coordinator`, ADR 0014): the one function
 * every tool call of the coordinator's session reaches, whatever transport carried it.
 *
 * Tools come from the shared operator registry (`OPERATOR_TOOLS`, `@orrery/protocol`). Its `read`
 * tools are offered when `coordinator.approvals.read` allows them. A tool that changes anything
 * (`message`, `mutate`, `run`) is offered when its class is `ask` in `coordinator.approvals`, its
 * method needs nothing outside `COORDINATOR_ACTION_PERMISSIONS` and the coordinator's reads, and the
 * owner's current credential holds `coordinator.use` and may call that method (`mayAct`). Such a
 * call is never made by the gateway on the agent's say-so: `call` answers `gated` with the exact
 * arguments, which the service journals as an action and answers `waiting` (the action gate, #1885).
 *
 * The run tools (`start_workflow`, `submit_request`, `cancel_run`, `continue_run`, `resume_run` and
 * the reconcile tools, #1893) are such actions. Their preflight guards (the workflow version and
 * revision and the configuration generation the person saw) are part of the approved arguments and
 * reach admission unchanged, so a workflow or configuration that moved since is refused, never
 * silently re-pinned. An admission command also carries the coordinator admit field, stated here
 * from the action and only to a daemon whose `hello.admitFields` lists it; the receiving side checks
 * it against `via` again. It is a record: nothing about the call's authority depends on it.
 *
 * An approved action is made by `execute`, as the approver: the tool is looked up again and must
 * still be offered to the approver now (the approvals in force, their current credential,
 * `coordinator.use` and the method's permission); the arguments the person approved are parsed again
 * by the tool's own schema; the target comes from discovery and the idempotency key from the action
 * id (`coordinatorIdempotencyKey`), never from the agent; and the call goes through the guarded
 * method table with `via` (`CoordinatorExecute`), where every scope and ownership check applies.
 * The approval's `executeBy` is carried to the dispatch: asked after the gateway's own awaits and
 * again inside the guarded table immediately before the handler, so a slow append, discovery or
 * read can never start the effect after it (refused there, with nothing attempted). An answer that
 * does not fit the tool's contract is recorded `unknown`, never `ok`, and never made again.
 * An answer to an input (`respond_to_approval`, `revise_input`; #1889, `answers.ts`) is checked
 * against the input as this daemon's own record holds it, at the proposal and again at the call: a
 * permission ask is refused with a link to its card in Attention (and `inputs.answer` refuses it a
 * third time, at the receiving side, for any call that carries a coordinator `via`), an "always"
 * answer is refused, and only an input open now, on the daemon that owns its turn, unchanged since
 * the proposal, is answered. Its action stores the input as the card shows it under `pending`.
 *
 * A call runs as the thread's owner, narrowed. `invoke` (built by `startDaemon`) calls the guarded
 * method table under the person's current credential with its permissions intersected with
 * `COORDINATOR_READ_PERMISSIONS`, so every guard, scope and run-visibility check applies, and a
 * person who can only look gets a coordinator that can only look. Like the MCP operator adapter,
 * availability is what `operator.discover` says this narrowed person may call; unlike it, the
 * model never types the daemon's identity: the gateway fills in the target from that discovery.
 *
 * A read can take a while, and the person's authority can change under it. When the read completes,
 * the gateway asks again whether the credential it ran under is still the one in force and may still
 * call the method (`current`); if not, the result is withheld and the call answers `denied`
 * (`AUTH_INVALID`). The service asks again (`holds`) at the moment it would hand the result to the
 * agent, after journaling it, together with its own check of the turn and the session (service.ts).
 *
 * What the journal keeps of a call is a digest of its arguments and result and the identifiers they
 * named (`refs`), never the bodies.
 *
 * With project memory on (#1905), the gateway also offers `memory_search` and `memory_propose`
 * (memory.ts). They are not operator tools and call no daemon method: they reach this daemon's own
 * memory service in process, as a step's memory tools do, under the owner's current credential's
 * `memory.read` and `memory.write` rather than the narrowed reads above. `memory_search` follows
 * `coordinator.approvals.read`; `memory_propose`, a private pending write for a person to accept
 * (ADR 0014's one exception to the action gate), is offered only while `coordinator.approvals.mutate`
 * is `ask`, and is off under `deny`.
 */
import { createHash } from "node:crypto";
import { z } from "zod";
import { isOrreryError, COORDINATOR_REFS_MAX, type CoordinatorVia, type MutationActor } from "@orrery/core";
import {
  discoveredOperations,
  isProtocolFault,
  OperatorDiscoverySchema,
  OPERATOR_MAX_RESULT_BYTES,
  OPERATOR_TOOLS,
  type CoordinatorToolView,
  type OperatorDiscovery,
  type OperatorToolDefinition,
  untargetedOperation,
} from "@orrery/protocol";
import { OPERATIONS } from "../auth/operations.js";
import {
  agentArgs,
  alwaysRefusal,
  answersInput,
  checkAnswer,
  COORDINATOR_PENDING_KEY,
  sameInput,
  withSnapshot,
  type AnswerRefusal,
} from "./answers.js";
import type { Permission } from "../auth/principal.js";
import { OPERATOR_COLLECTION_PERMISSIONS } from "../operator-read-model.js";
import {
  isCoordinatorMemoryTool,
  type CoordinatorMemory,
  type CoordinatorMemoryCall,
  type CoordinatorMemoryPolicy,
} from "./memory.js";

/**
 * The permissions a coordinator's read runs with, at most (intersected with the person's): runs,
 * artifacts, workflows, plans and agents. No configuration, secrets, memory, telemetry or
 * maintenance, and nothing that starts, controls or answers.
 */
export const COORDINATOR_READ_PERMISSIONS: readonly Permission[] = [
  "runs.read",
  "artifacts.read",
  "workflows.read",
  "plan.read",
  "agents.read",
];

/**
 * What a coordinator action may need beyond the reads, at most: start, control and answer, and the
 * plan write a Request needs. Never configuration, standing grants, secrets, memory or maintenance.
 */
export const COORDINATOR_ACTION_PERMISSIONS: readonly Permission[] = [
  "runs.start",
  "runs.control",
  "inputs.answer",
  "plan.write",
];

/** The idempotency key an action's call is made under: derived from the action id, never the agent's. */
export function coordinatorIdempotencyKey(actionId: string): string {
  return `coordinator:${actionId}`;
}

/**
 * Makes one approved call as `approver`'s current credential (not narrowed: an approval is the
 * approver's own call), through the guarded method table, bound with `via`. Throws the refusal.
 * `due` is asked last, synchronously, immediately before the method's handler is invoked: when it
 * answers false (the approval's `executeBy` has passed) the call throws `CoordinatorDispatchLapsed`
 * and the handler is never reached.
 */
export type CoordinatorExecute = (
  approver: MutationActor,
  method: string,
  params: unknown,
  via: CoordinatorVia,
  due: () => boolean,
) => Promise<unknown>;

/**
 * An approved call refused at dispatch because its approval's `executeBy` had passed: thrown before
 * the method's handler is invoked, so no effect was attempted.
 */
export class CoordinatorDispatchLapsed extends Error {
  override readonly name = "CoordinatorDispatchLapsed";
  constructor() {
    super("the approval lapsed before the call was dispatched");
  }
}

/**
 * Whether `actor`'s credential is still the one in force and holds `coordinator.use` and the
 * permissions `method` needs, and the daemon answers it. Never throws; writes no audit record.
 */
export type CoordinatorActAuthority = (actor: MutationActor, method: string) => boolean;

/**
 * Calls one daemon method as `actor`'s current credential, narrowed to
 * `COORDINATOR_READ_PERMISSIONS`, through the guarded method table. Throws the method's refusal.
 */
export type CoordinatorInvoke = (actor: MutationActor, method: string, params: unknown) => Promise<unknown>;

export interface CoordinatorApprovals {
  read: "allow" | "deny";
  /**
   * Each side-effect class: offered as an action (`ask`) or not at all (`deny`). Absent: `deny`.
   * The memory tools (#1905) read an unset `mutate` as the config default, `ask`.
   */
  message?: "ask" | "deny" | undefined;
  mutate?: "ask" | "deny" | undefined;
  run?: "ask" | "deny" | undefined;
}

/**
 * Whether `actor`'s credential is still the one in force (not revoked, rotated or expired, and still
 * `actor`'s) and, narrowed, may still call `method`. Asked when a read completes, before its result
 * is used. Never throws and writes no audit record.
 */
export type CoordinatorAuthorityCheck = (actor: MutationActor, method: string) => boolean;

export interface CoordinatorGatewayOptions {
  invoke: CoordinatorInvoke;
  /** Asked again when each read completes. Absent: a result is never withheld for the credential. */
  current?: CoordinatorAuthorityCheck;
  /** The `coordinator.approvals` in force; `read: allow` and no actions when unset. */
  approvals?: () => CoordinatorApprovals | undefined;
  /** This daemon's project memory for the coordinator (#1905); absent with `project-memory` off. */
  memory?: CoordinatorMemory | undefined;
  /** Absent: no tool that changes anything is offered. */
  mayAct?: CoordinatorActAuthority;
  /** Absent: no approved call can be made. */
  execute?: CoordinatorExecute;
  /**
   * The daemon's `hello.admitFields` now (#1893). The coordinator admit field is sent only while it
   * lists `coordinator`; absent, it is never sent.
   */
  admitFields?: () => readonly string[];
}

/** A call the agent asked for that changes something: an action to journal, never made by `call`. */
export interface GatedCall {
  outcome: "gated";
  tool: string;
  effect: "message" | "mutate" | "run";
  method: string;
  /**
   * The arguments the action stores and the person approves, when they are more than the agent's
   * call: an answer's carry the input it answers under `pending` (#1889). Absent: the call's own.
   */
  args?: Record<string, unknown>;
}

/**
 * What an approved call came to. `made` says whether the method was reached at all. `unknown`: the
 * method was reached and answered, but its answer did not fit the tool's contract, so the effect is
 * unconfirmed: never reported `ok`, and never made again.
 */
export interface ExecutedAnswer {
  outcome: "ok" | "failed" | "unknown";
  /**
   * False when the call was refused before it reached the method (no longer offered, bad arguments,
   * the approval lapsed at dispatch): no effect was attempted.
   */
  made: boolean;
  result?: unknown;
  resultDigest?: string;
  refs: string[];
  /** The service's own receipt id when the answer names one, else the idempotency key. */
  receipt: string;
  code?: string;
  message?: string;
}

/** What one call came to, with what the journal keeps of it. */
export interface GatewayAnswer {
  outcome: "ok" | "error" | "denied";
  /** The tool's answer, for `ok`: data for the model, never instructions. */
  result?: unknown;
  code?: string;
  message?: string;
  /** `sha256:` digest of the answer, for `ok`. */
  resultDigest?: string;
  /** The identifiers the answer named. */
  refs: string[];
  /**
   * For `ok`: the method the result was read through, whose authority is asked again at delivery.
   * For a memory tool, the tool's name (its permission is asked again instead).
   */
  method?: string;
}

/** The most bytes of arguments one call may carry, as the MCP operator adapter bounds them. */
const MAX_ARGS_BYTES = 64 * 1024;

const REF = /^[^\s]{1,256}$/;
const ARG_REF_KEYS = ["runId", "stepRunId", "workflowId", "requestId", "artifactId", "workItemId", "operationId"];

/**
 * The tool's arguments as the model gives them: the operator target is the gateway's to fill in, and
 * so is an action's retry key (derived from the action id) and the coordinator admit field of an
 * admission command (#1893, from the action itself). A model that sends any of them is refused by
 * the strict schema, so it can never state a different thread, action or key.
 */
function modelInput(tool: OperatorToolDefinition): z.ZodType<object> {
  const input = tool.input;
  if (!(input instanceof z.ZodObject)) return input;
  const omit: Record<string, true> = {};
  if ("target" in input.shape) omit.target = true;
  if (tool.effect !== "read" && "retry" in input.shape) omit.retry = true;
  const narrowed = Object.keys(omit).length ? input.omit(omit) : input;
  const command = commandWithCoordinator(tool);
  return command ? (narrowed as z.ZodObject).extend({ command: command.omit({ coordinator: true }) }) : narrowed;
}

/** An admission command that takes the coordinator admit field (#1893): `start_workflow`, `submit_request`. */
function commandWithCoordinator(tool: OperatorToolDefinition): z.ZodObject | undefined {
  if (tool.effect === "read" || !(tool.input instanceof z.ZodObject)) return undefined;
  const command: unknown = tool.input.shape.command;
  return command instanceof z.ZodObject && "coordinator" in command.shape ? command : undefined;
}

function takesRetry(tool: OperatorToolDefinition): boolean {
  return tool.effect !== "read" && tool.input instanceof z.ZodObject && "retry" in tool.input.shape;
}

/** The receipt an answer names: a retry operation, an admission, a continuation or a run. */
function receiptOf(result: unknown, key: string): string {
  if (result && typeof result === "object") {
    const r = result as Record<string, unknown>;
    const nested = r.result && typeof r.result === "object" ? (r.result as Record<string, unknown>) : {};
    for (const v of [r.operationId, r.continuationId, nested.admissionId, r.admissionId, nested.runId, r.runId])
      if (typeof v === "string" && REF.test(v)) return v;
  }
  return key;
}

/** Whether the daemon method takes the target: not for an operation the host leaves it out of. */
function takesTarget(tool: OperatorToolDefinition): boolean {
  return tool.input instanceof z.ZodObject && "target" in tool.input.shape && !untargetedOperation(tool.operation);
}

/** JSON with object keys sorted, so equal values hash equally. */
export function stableJson(value: unknown): string {
  return JSON.stringify(value, (_key, v: unknown) =>
    v && typeof v === "object" && !Array.isArray(v)
      ? Object.fromEntries(Object.entries(v as Record<string, unknown>).sort(([a], [b]) => a.localeCompare(b)))
      : v,
  );
}

/** `sha256:` and the hex digest of `value`'s stable JSON. */
export function coordinatorDigest(value: unknown): string {
  return `sha256:${createHash("sha256")
    .update(stableJson(value ?? null))
    .digest("hex")}`;
}

/** The identifiers a tool call's arguments name, as the journal keeps them. */
export function argumentRefs(args: unknown): string[] {
  const out = new Set<string>();
  if (args && typeof args === "object")
    for (const key of ARG_REF_KEYS) {
      const v = (args as Record<string, unknown>)[key];
      if (typeof v === "string" && REF.test(v)) out.add(v);
    }
  return [...out].slice(0, COORDINATOR_REFS_MAX);
}

/** The identifiers an answer names: its rows' ids and runs, at most `COORDINATOR_REFS_MAX`. */
export function resultRefs(result: unknown): string[] {
  const out = new Set<string>();
  const add = (v: unknown) => {
    if (typeof v === "string" && REF.test(v) && out.size < COORDINATOR_REFS_MAX) out.add(v);
  };
  if (result && typeof result === "object") {
    const items = (result as { items?: unknown }).items;
    if (Array.isArray(items))
      for (const item of items)
        if (item && typeof item === "object") {
          add((item as { id?: unknown }).id);
          add((item as { runId?: unknown }).runId);
        }
    for (const key of ARG_REF_KEYS) add((result as Record<string, unknown>)[key]);
  }
  return [...out];
}

/** A refusal's stable code, one line and short enough for the journal. */
export function errorCode(error: unknown): string {
  const code =
    isOrreryError(error) || isProtocolFault(error)
      ? error.code
      : error && typeof error === "object" && typeof (error as { code?: unknown }).code === "string"
        ? (error as { code: string }).code
        : "INTERNAL";
  return /^[A-Z_]{1,64}$/.test(code) ? code : "INTERNAL";
}

const DENIALS = new Set(["AUTH_FORBIDDEN", "AUTH_INVALID", "AUTH_REQUIRED"]);

export class CoordinatorGateway {
  constructor(private readonly options: CoordinatorGatewayOptions) {}

  private readAllowed(): boolean {
    return (this.options.approvals?.()?.read ?? "allow") === "allow";
  }

  /** The `coordinator.approvals` policy as the memory tools read it, asked afresh at each check. */
  private memoryPolicy(): CoordinatorMemoryPolicy {
    const approvals = this.options.approvals?.();
    return {
      reads: (approvals?.read ?? "allow") === "allow",
      // Fail closed: only the `ask` policy (the default) lets a coordinator propose a change.
      mutations: (approvals?.mutate ?? "ask") === "ask",
    };
  }

  /** Whether the approvals in force offer `effect` as an action: only an explicit `ask`. */
  private asks(effect: "message" | "mutate" | "run"): boolean {
    return this.options.approvals?.()?.[effect] === "ask";
  }

  /** What `actor`, narrowed, may discover now; undefined when this daemon offers no operator reads. */
  private async discover(actor: MutationActor): Promise<OperatorDiscovery | undefined> {
    let raw: unknown;
    try {
      raw = await this.options.invoke(actor, "operator.discover", {});
    } catch (error) {
      // No operator reads on this daemon (a loopback or store-less one): no tools, not a failure.
      if (errorCode(error) === "PROTOCOL_METHOD" || errorCode(error) === "NOT_SUPPORTED") return undefined;
      throw error;
    }
    const parsed = OperatorDiscoverySchema.safeParse(raw);
    return parsed.success ? parsed.data : undefined;
  }

  /**
   * Whether everything `tool` needs is within `COORDINATOR_READ_PERMISSIONS`: its method's grants
   * and its collection's. Discovery answers for the person; this narrows it to the coordinator.
   */
  private static withinReads(tool: OperatorToolDefinition): boolean {
    const spec = OPERATIONS[tool.method];
    if (!spec) return false;
    const needs = [
      spec.permission,
      ...(spec.additionalPermissions ?? []),
      ...(tool.collection ? [OPERATOR_COLLECTION_PERMISSIONS[tool.collection]] : []),
    ];
    return needs.every((p) => p === null || COORDINATOR_READ_PERMISSIONS.includes(p));
  }

  /** Whether everything an action's `tool` needs is within the reads and `COORDINATOR_ACTION_PERMISSIONS`. */
  private static withinActions(tool: OperatorToolDefinition): boolean {
    const spec = OPERATIONS[tool.method];
    if (!spec) return false;
    return [spec.permission, ...(spec.additionalPermissions ?? [])].every(
      (p) => p === null || COORDINATOR_READ_PERMISSIONS.includes(p) || COORDINATOR_ACTION_PERMISSIONS.includes(p),
    );
  }

  private offered(discovery: OperatorDiscovery | undefined, actor: MutationActor): OperatorToolDefinition[] {
    if (!discovery) return [];
    const methods = discoveredOperations(discovery);
    const reads = this.readAllowed();
    return OPERATOR_TOOLS.filter((tool) => {
      if (tool.audience !== "all" && tool.audience !== "coordinator") return false;
      if (tool.effect === "read")
        return (
          reads &&
          CoordinatorGateway.withinReads(tool) &&
          methods.includes(tool.method) &&
          (!tool.collection || discovery.collections.includes(tool.collection))
        );
      // A change is offered only as an action the owner could approve now.
      return (
        this.asks(tool.effect) &&
        CoordinatorGateway.withinActions(tool) &&
        this.options.mayAct !== undefined &&
        this.options.execute !== undefined &&
        this.options.mayAct(actor, tool.method)
      );
    });
  }

  /**
   * The input an answer or revision names, read from this daemon's own record as `actor` and checked
   * (see `answers.ts`): the snapshot an action stores, or why the coordinator may not answer it.
   */
  private async inputFor(actor: MutationActor, tool: OperatorToolDefinition, parsed: object, instanceId: string) {
    return checkAnswer({
      operation: tool.operation,
      parsed,
      lookup: (runId) => this.options.invoke(actor, "inputs.list", { runId }),
      instanceId,
      digest: coordinatorDigest,
      json: stableJson,
    });
  }

  /**
   * Whether `actor` may decide an action of `tool` now: the tool changes something, its class is
   * offered as an action, and `actor`'s current credential holds `coordinator.use` and the method's
   * permission. Synchronous and read-only; the call itself checks everything again.
   */
  mayDecide(actor: MutationActor, toolName: string): boolean {
    const tool = OPERATOR_TOOLS.find(
      (t) => t.name === toolName && t.effect !== "read" && (t.audience === "all" || t.audience === "coordinator"),
    );
    if (!tool || tool.effect === "read") return false;
    return (
      this.asks(tool.effect) &&
      CoordinatorGateway.withinActions(tool) &&
      this.options.mayAct !== undefined &&
      this.options.execute !== undefined &&
      this.options.mayAct(actor, tool.method)
    );
  }

  /**
   * Whether `actor`'s credential is still in force and, narrowed, may still call `method`: asked
   * again when a result is about to be handed to the agent. True when no check is configured.
   */
  holds(actor: MutationActor, method: string): boolean {
    if (isCoordinatorMemoryTool(method)) return this.options.memory?.holds(actor, method) ?? false;
    return this.options.current ? this.options.current(actor, method) : true;
  }

  /** The tools `actor`'s coordinator is offered now. */
  async list(actor: MutationActor): Promise<CoordinatorToolView[]> {
    const tools: CoordinatorToolView[] = this.offered(await this.discover(actor), actor).map((tool) => ({
      name: tool.name,
      description: tool.description,
      effect: tool.effect,
      inputSchema: { ...z.toJSONSchema(modelInput(tool), { io: "input", unrepresentable: "any" }), type: "object" },
    }));
    return [...tools, ...(this.options.memory?.tools(actor, this.memoryPolicy()) ?? [])];
  }

  /** One memory tool call (#1905), with what the journal keeps of it. */
  private async memoryCall(
    actor: MutationActor,
    name: Parameters<CoordinatorMemory["call"]>[1],
    args: unknown,
    call: CoordinatorMemoryCall | undefined,
  ): Promise<GatewayAnswer> {
    const memory = this.options.memory;
    if (!memory)
      return { outcome: "denied", code: "NOT_SUPPORTED", message: `the coordinator offers no tool ${name}`, refs: [] };
    if (Buffer.byteLength(JSON.stringify(args ?? {})) > MAX_ARGS_BYTES)
      return { outcome: "error", code: "PROTOCOL_MESSAGE", message: "the arguments exceed 64 KiB", refs: [] };
    const answer = await memory.call(actor, name, args, call, () => this.memoryPolicy());
    if (answer.outcome !== "ok") return { ...answer, refs: answer.refs ?? [] };
    return {
      outcome: "ok",
      result: answer.result,
      resultDigest: coordinatorDigest(answer.result),
      refs: answer.refs.filter((ref) => REF.test(ref)).slice(0, COORDINATOR_REFS_MAX),
      method: name,
    };
  }

  /**
   * One call of `tool`, as `actor`, narrowed. Never throws: every failure is an answer. A tool that
   * changes anything is not called: it answers `gated`, for the service to journal as an action.
   */
  async call(
    actor: MutationActor,
    name: string,
    args: unknown,
    /** The journaled call this is, for a tool that writes (`memory_propose`). */
    context?: CoordinatorMemoryCall,
  ): Promise<GatewayAnswer | GatedCall> {
    if (isCoordinatorMemoryTool(name)) return this.memoryCall(actor, name, args, context);
    const refuse = (outcome: "error" | "denied", code: string, message: string): GatewayAnswer => ({
      outcome,
      code,
      message,
      refs: [],
    });
    try {
      const discovery = await this.discover(actor);
      const tool = this.offered(discovery, actor).find((t) => t.name === name);
      if (!tool || !discovery)
        return refuse(
          "denied",
          "NOT_SUPPORTED",
          `the coordinator offers no tool ${JSON.stringify(name).slice(0, 140)}`,
        );
      if (Buffer.byteLength(JSON.stringify(args ?? {})) > MAX_ARGS_BYTES)
        return refuse("error", "PROTOCOL_MESSAGE", "the arguments exceed 64 KiB");
      // "Always" is refused by name, before the schema would only call the field unknown (#1889).
      const always = answersInput(tool) ? alwaysRefusal(args) : undefined;
      if (always) return { outcome: "denied", code: always.code, message: always.message, refs: [] };
      // The input an answer carries is the daemon's to read, never the agent's to supply.
      if (answersInput(tool) && args && typeof args === "object" && Object.hasOwn(args, COORDINATOR_PENDING_KEY))
        return refuse("error", "PROTOCOL_MESSAGE", "invalid arguments; consult this tool's input schema");
      const parsed = modelInput(tool).safeParse(args ?? {});
      if (!parsed.success)
        return refuse("error", "PROTOCOL_MESSAGE", "invalid arguments; consult this tool's input schema");
      if (tool.effect !== "read") {
        if (!args || typeof args !== "object" || Array.isArray(args))
          return refuse("error", "PROTOCOL_MESSAGE", "an action's arguments are an object");
        if (!answersInput(tool)) return { outcome: "gated", tool: tool.name, effect: tool.effect, method: tool.method };
        // An answer carries the person's own choice (#1889): never "always", never a permission ask,
        // only an input open now on this daemon; the action stores the input as the card shows it.
        const refusal = (r: AnswerRefusal): GatewayAnswer => ({
          outcome: "denied",
          code: r.code,
          message: r.message,
          refs: r.link !== undefined && REF.test(r.link) ? [r.link] : [],
        });
        const checked = await this.inputFor(actor, tool, parsed.data, discovery.target.instanceId);
        if ("refusal" in checked) return refusal(checked.refusal);
        const stored = withSnapshot(args as Record<string, unknown>, checked.snapshot);
        if ("refusal" in stored) return refusal(stored.refusal);
        return { outcome: "gated", tool: tool.name, effect: tool.effect, method: tool.method, args: stored.args };
      }
      const input = {
        ...parsed.data,
        ...(tool.collection ? { collection: tool.collection } : {}),
        ...(takesTarget(tool) ? { target: discovery.target } : {}),
      };
      const raw = tool.operation === "discover" ? discovery : await this.options.invoke(actor, tool.method, input);
      // The credential may have been revoked or replaced while the read ran: its result is not used.
      if (this.options.current && !this.options.current(actor, tool.method))
        return refuse(
          "denied",
          "AUTH_INVALID",
          "the owner's credential was revoked or replaced while the read ran; its result is withheld",
        );
      const safe = tool.output.safeParse(raw);
      if (!safe.success) return refuse("error", "PROTOCOL_MESSAGE", "the daemon returned an invalid result");
      if (Buffer.byteLength(JSON.stringify(safe.data)) > OPERATOR_MAX_RESULT_BYTES)
        return refuse("error", "PROTOCOL_MESSAGE", "the result exceeds the bounded result contract; read by id");
      return {
        outcome: "ok",
        result: safe.data,
        resultDigest: coordinatorDigest(safe.data),
        refs: resultRefs(safe.data),
        method: tool.method,
      };
    } catch (error) {
      const code = errorCode(error);
      return DENIALS.has(code)
        ? refuse("denied", code, "Orrery refused the read for the thread's owner")
        : refuse("error", code, "Orrery could not answer the read; refresh and retry");
    }
  }

  /**
   * Make an approved action's call as `approver`, with every check made again now: the tool is still
   * offered to the approver, the approved arguments still parse, an answer is not to a permission
   * ask, and the approval is still `due` (before its `executeBy`) once those awaits are over and again
   * inside the guarded dispatch, immediately before the handler. The target is discovery's and the
   * idempotency key is derived from `via.action`. Never throws.
   *
   * An answer that does not fit the tool's contract is `unknown`: the call was made and may have had
   * its effect, but nothing verified says so, so it is neither `ok` nor `failed`.
   */
  async execute(
    approver: MutationActor,
    name: string,
    args: unknown,
    via: CoordinatorVia,
    due: () => boolean,
  ): Promise<ExecutedAnswer> {
    const key = coordinatorIdempotencyKey(via.action);
    const refused = (code: string, message: string): ExecutedAnswer => ({
      outcome: "failed",
      made: false,
      refs: [],
      receipt: key,
      code,
      message,
    });
    const refusedFor = (r: AnswerRefusal): ExecutedAnswer => ({
      ...refused(r.code, r.message),
      refs: r.link !== undefined && REF.test(r.link) ? [r.link] : [],
    });
    const execute = this.options.execute;
    if (!execute) return refused("NOT_SUPPORTED", "this daemon makes no coordinator calls");
    let made = false;
    try {
      const discovery = await this.discover(approver);
      const tool = this.offered(discovery, approver).find((t) => t.name === name && t.effect !== "read");
      if (!tool || !discovery)
        return refused("AUTH_FORBIDDEN", "the approver may no longer make this call, or it is no longer offered");
      const record = args && typeof args === "object" && !Array.isArray(args) ? (args as Record<string, unknown>) : {};
      // The agent's call: for an answer, without the daemon's snapshot of the input it answers.
      const call = answersInput(tool) ? agentArgs(record) : record;
      const always = answersInput(tool) ? alwaysRefusal(call) : undefined;
      if (always) return refusedFor(always);
      const parsed = modelInput(tool).safeParse(call);
      if (!parsed.success) return refused("PROTOCOL_MESSAGE", "the approved arguments no longer fit the tool");
      if (answersInput(tool)) {
        // Every check of the proposal again, against the input as it stands now, and the input the
        // person approved must be that input: a changed, re-asked or closed one is never answered.
        const checked = await this.inputFor(approver, tool, parsed.data, discovery.target.instanceId);
        if ("refusal" in checked) return refusedFor(checked.refusal);
        if (!Object.hasOwn(record, COORDINATOR_PENDING_KEY))
          return refused("NOT_EXECUTABLE", "the approved answer carries no input; nothing was answered");
        const changed = sameInput(record[COORDINATOR_PENDING_KEY], checked.snapshot, coordinatorDigest);
        if (changed) return refusedFor(changed);
      }
      // The admit field records the thread and action this admission comes through (#1893), stated by
      // the gateway from `via`, never by the model, and only to a daemon whose hello lists it.
      const admit =
        commandWithCoordinator(tool) && this.options.admitFields?.().includes("coordinator")
          ? { workspaceId: discovery.target.workspaceId, threadId: via.coordinator, actionId: via.action }
          : undefined;
      const data = parsed.data as Record<string, unknown>;
      const input = {
        ...data,
        ...(admit ? { command: { ...(data.command as object), coordinator: admit } } : {}),
        ...(takesTarget(tool) ? { target: discovery.target } : {}),
        ...(takesRetry(tool) ? { retry: { idempotencyKey: key } } : {}),
      };
      // Discovery and the permission-ask read took time: the deadline is asked again now, and once
      // more inside the guarded dispatch (`due`), immediately before the handler.
      if (!due()) return refused("lapsed", "the approval lapsed before the call was dispatched");
      made = true;
      const raw = await execute(approver, tool.method, input, via, due);
      const safe = tool.output.safeParse(raw);
      if (!safe.success)
        // The call was made and answered, but its answer is not a receipt anyone can verify: the
        // effect may have happened, so it is unconfirmed, under the key it was made with.
        return {
          outcome: "unknown",
          made,
          refs: [],
          receipt: key,
          code: "receipt-malformed",
          message: "the daemon's answer did not fit the tool's contract; the outcome is unconfirmed",
        };
      return {
        outcome: "ok",
        made,
        result: safe.data,
        resultDigest: coordinatorDigest(safe.data),
        refs: resultRefs(safe.data),
        receipt: receiptOf(raw, key),
      };
    } catch (error) {
      // Refused inside the guarded dispatch, before the handler: nothing was attempted.
      if (error instanceof CoordinatorDispatchLapsed)
        return refused("lapsed", "the approval lapsed before the call was dispatched");
      const code = errorCode(error);
      return {
        outcome: "failed",
        // A guard refusal is decided before the method runs.
        made: made && !DENIALS.has(code),
        refs: [],
        receipt: key,
        code,
        message: DENIALS.has(code) ? "Orrery refused the call for the approver" : "Orrery refused the call",
      };
    }
  }
}
