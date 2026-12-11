/**
 * The coordinator's tool gateway (#1881; incubating flag `coordinator`, ADR 0014): the one function
 * every tool call of the coordinator's session reaches, whatever transport carried it.
 *
 * Tools come from the shared operator registry (`OPERATOR_TOOLS`, `@orrery/protocol`). This phase
 * offers its `read` tools only, and only when `coordinator.approvals.read` allows them: a tool that
 * changes anything waits on the action gate (#1885), which has not landed, so it is not offered.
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
 */
import { createHash } from "node:crypto";
import { z } from "zod";
import { isOrreryError, COORDINATOR_REFS_MAX, type MutationActor } from "@orrery/core";
import {
  discoveredOperations,
  isProtocolFault,
  OperatorDiscoverySchema,
  OPERATOR_MAX_RESULT_BYTES,
  OPERATOR_TOOLS,
  type CoordinatorToolView,
  type OperatorDiscovery,
  type OperatorToolDefinition,
} from "@orrery/protocol";
import { OPERATIONS } from "../auth/operations.js";
import type { Permission } from "../auth/principal.js";
import { OPERATOR_COLLECTION_PERMISSIONS } from "../operator-read-model.js";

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
 * Where a gateway call came from, as the coordinator's service knows it and no caller says: the
 * thread whose hosted session made it. Carried to the method as verified request metadata
 * (`RequestMeta.coordinator`), never as a param.
 */
export interface CoordinatorCallOrigin {
  threadId: string;
}

/**
 * Calls one daemon method as `actor`'s current credential, narrowed to
 * `COORDINATOR_READ_PERMISSIONS`, through the guarded method table. Throws the method's refusal.
 */
export type CoordinatorInvoke = (
  actor: MutationActor,
  method: string,
  params: unknown,
  origin?: CoordinatorCallOrigin,
) => Promise<unknown>;

export interface CoordinatorApprovals {
  read: "allow" | "deny";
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
  /** The `coordinator.approvals` in force; `read: allow` when unset. */
  approvals?: () => CoordinatorApprovals | undefined;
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
  /** For `ok`: the method the result was read through, whose authority is asked again at delivery. */
  method?: string;
}

/** The most bytes of arguments one call may carry, as the MCP operator adapter bounds them. */
const MAX_ARGS_BYTES = 64 * 1024;

const REF = /^[^\s]{1,256}$/;
const ARG_REF_KEYS = ["runId", "stepRunId", "workflowId", "requestId", "artifactId", "workItemId", "operationId"];

/** The tool's arguments as the model gives them: the operator target is the gateway's to fill in. */
function modelInput(tool: OperatorToolDefinition): z.ZodType<object> {
  const input = tool.input;
  if (input instanceof z.ZodObject && "target" in input.shape) return input.omit({ target: true });
  return input;
}

function takesTarget(tool: OperatorToolDefinition): boolean {
  return tool.input instanceof z.ZodObject && "target" in tool.input.shape;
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

  private offered(discovery: OperatorDiscovery | undefined): OperatorToolDefinition[] {
    if (!discovery || !this.readAllowed()) return [];
    const methods = discoveredOperations(discovery);
    return OPERATOR_TOOLS.filter(
      (tool) =>
        (tool.audience === "all" || tool.audience === "coordinator") &&
        tool.effect === "read" &&
        CoordinatorGateway.withinReads(tool) &&
        methods.includes(tool.method) &&
        (!tool.collection || discovery.collections.includes(tool.collection)),
    );
  }

  /**
   * Whether `actor`'s credential is still in force and, narrowed, may still call `method`: asked
   * again when a result is about to be handed to the agent. True when no check is configured.
   */
  holds(actor: MutationActor, method: string): boolean {
    return this.options.current ? this.options.current(actor, method) : true;
  }

  /** The tools `actor`'s coordinator is offered now. */
  async list(actor: MutationActor): Promise<CoordinatorToolView[]> {
    return this.offered(await this.discover(actor)).map((tool) => ({
      name: tool.name,
      description: tool.description,
      effect: tool.effect,
      inputSchema: { ...z.toJSONSchema(modelInput(tool), { io: "input", unrepresentable: "any" }), type: "object" },
    }));
  }

  /**
   * One call of `tool`, as `actor`, narrowed. Never throws: every failure is an answer. `origin`
   * is the thread whose session made the call, from the service's own binding.
   */
  async call(
    actor: MutationActor,
    name: string,
    args: unknown,
    origin?: CoordinatorCallOrigin,
  ): Promise<GatewayAnswer> {
    const refuse = (outcome: "error" | "denied", code: string, message: string): GatewayAnswer => ({
      outcome,
      code,
      message,
      refs: [],
    });
    try {
      const discovery = await this.discover(actor);
      const tool = this.offered(discovery).find((t) => t.name === name);
      if (!tool || !discovery)
        return refuse(
          "denied",
          "NOT_SUPPORTED",
          `the coordinator offers no tool ${JSON.stringify(name).slice(0, 140)}`,
        );
      if (Buffer.byteLength(JSON.stringify(args ?? {})) > MAX_ARGS_BYTES)
        return refuse("error", "PROTOCOL_MESSAGE", "the arguments exceed 64 KiB");
      const parsed = modelInput(tool).safeParse(args ?? {});
      if (!parsed.success)
        return refuse("error", "PROTOCOL_MESSAGE", "invalid arguments; consult this tool's input schema");
      const input = {
        ...parsed.data,
        ...(tool.collection ? { collection: tool.collection } : {}),
        ...(takesTarget(tool) ? { target: discovery.target } : {}),
      };
      const raw =
        tool.operation === "discover" ? discovery : await this.options.invoke(actor, tool.method, input, origin);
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
}
