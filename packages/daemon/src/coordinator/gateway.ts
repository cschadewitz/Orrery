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
 * An answer to an input is refused when that input is a permission ask, read from this daemon's own
 * record, at the proposal and again at the call (and `inputs.answer` refuses it a third time,
 * at the receiving side, for any call that carries a coordinator `via`).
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
 * Workflow drafts (#1891) take one approval per draft. `create_workflow_draft` and
 * `open_workflow_draft` are asked like any action; once one was approved and its call made the
 * person's own draft, its approval covers that draft (`CoordinatorDraftGrant`, which the service
 * reads from the thread's journal): open, edit, review and dry run of it in the same thread are made
 * at once, as the person's current credential through the same execute path with `via` naming the
 * covering action. The call carries a check (`CoordinatorDraftCheck`) that the draft service asks at
 * the effect boundary, inside the draft's own lock and after its last await before the write (for
 * a dry run, again just before its run is made): the turn has not ended, no draft action of the
 * workflow (a discard, another create or open) has started since the approval was read, the
 * person's current credential may still make the call and the approvals still offer it, and the
 * draft is still the person's and the very draft the approval made or opened (its `createdAt`).
 * So a draft discarded
 * and opened again by hand, another's, or one replaced while the call waited is not covered, and
 * nothing is written. Edit, review and dry run are refused without a covering approval; discard
 * always asks.
 * The draft methods are the only ones a coordinator action may reach with the configuration grants,
 * and publishing, deleting and renaming are not among them.
 *
 * What the journal keeps of a call is a digest of its arguments and result and the identifiers they
 * named (`refs`), never the bodies.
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
  untargetedOperation,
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
 * What a coordinator action may need beyond the reads, at most: start, control and answer, and the
 * plan write a Request needs. Never configuration, standing grants, secrets, memory or maintenance.
 */
export const COORDINATOR_ACTION_PERMISSIONS: readonly Permission[] = [
  "runs.start",
  "runs.control",
  "inputs.answer",
  "plan.write",
];

/**
 * The only methods a coordinator action may reach with the configuration grants (`config.read`,
 * `config.write`), which are the only grants that cover workflow drafts today: the person's own
 * draft, read, made, opened, edited, reviewed, dry-run and discarded (#1891). Never publish, delete
 * or rename a workflow, and never any other configuration method.
 */
export const COORDINATOR_DRAFT_METHODS: readonly string[] = [
  "workflowDrafts.get",
  "workflowDrafts.create",
  "workflowDrafts.open",
  "workflowDrafts.apply",
  "workflowDrafts.review",
  "workflowDrafts.dryRun",
  "workflowDrafts.discard",
];
const COORDINATOR_DRAFT_PERMISSIONS: readonly Permission[] = ["config.read", "config.write"];

/**
 * The draft methods that honour a covered call's effect-boundary check (`CoordinatorDraftCheck`):
 * the execute path refuses the check on any other method, so a covered call is never made unbound.
 */
export const COORDINATOR_DRAFT_BOUND_METHODS: readonly string[] = [
  "workflowDrafts.create",
  "workflowDrafts.open",
  "workflowDrafts.apply",
  "workflowDrafts.review",
  "workflowDrafts.dryRun",
  "workflowDrafts.discard",
];

/**
 * The approval that covers a workflow draft in one thread (#1891): the executed `create` or `open`
 * action that made or opened it, and the draft's `createdAt` its call answered with. Read from the
 * journal by the service at each call; the gateway checks it against the draft as it is now.
 */
export interface CoordinatorDraftGrant {
  actionId: string;
  workflowId: string;
  createdAt: string;
}

/** What a call needs to know of the thread it is made in: its id, and the draft approvals in it. */
export interface CoordinatorCallScope {
  threadId: string;
  /** The approval in force for `workflowId`'s draft, as the journal has it while no action can run. */
  draftGrant: (workflowId: string) => CoordinatorDraftGrant | undefined;
  /**
   * Whether the approval `draftGrant` answered is still in force: no draft action of the workflow
   * (a discard, another create or open) has started since it was read. Synchronous: asked at the
   * effect boundary. Absent: nothing has started.
   */
  inForce?: (grant: CoordinatorDraftGrant) => boolean;
  /**
   * Why a covered call must not be made now (its turn or session ended, or the turn's end took the
   * call), or undefined. Synchronous: asked again at the effect boundary. Absent: nothing has ended.
   */
  ended?: () => string | undefined;
  /** Told, synchronously, once a covered call passed its last check and its effect may be made. */
  begin?: () => void;
}

const DRAFT_RECEIPT = /^workflow-draft:([a-z0-9][a-z0-9-]{0,127})@(\S{1,64})$/;

/** The receipt an approved create or open answers with when it made or opened the approver's own draft. */
export function draftReceipt(workflowId: string, createdAt: string): string {
  return `workflow-draft:${workflowId}@${createdAt}`;
}

/** The draft a `draftReceipt` names, or undefined for any other receipt. */
export function parseDraftReceipt(receipt: string | undefined): { workflowId: string; createdAt: string } | undefined {
  const m = receipt === undefined ? null : DRAFT_RECEIPT.exec(receipt);
  return m ? { workflowId: m[1]!, createdAt: m[2]! } : undefined;
}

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
  /** For a covered draft call (#1891) alone: asked at the effect boundary; any other method refuses it. */
  draftInstance?: CoordinatorDraftCheck,
) => Promise<unknown>;

/** A workflow draft as the draft service has it at the effect boundary: which draft it is. */
export interface CoordinatorDraftInstance {
  workflowId: string;
  owner: string;
  createdAt: string;
}

/**
 * The check a covered draft call carries (#1891): asked synchronously by the draft service at the
 * effect boundary with the caller's draft as it is then (undefined: none). Throws to refuse.
 */
export type CoordinatorDraftCheck = (draft: CoordinatorDraftInstance | undefined) => void;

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
  /** Each side-effect class: offered as an action (`ask`) or not at all (`deny`). Absent: `deny`. */
  message?: "ask" | "deny";
  mutate?: "ask" | "deny";
  run?: "ask" | "deny";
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
  /** Absent: no tool that changes anything is offered. */
  mayAct?: CoordinatorActAuthority;
  /** Absent: no approved call can be made. */
  execute?: CoordinatorExecute;
}

/** A call the agent asked for that changes something: an action to journal, never made by `call`. */
export interface GatedCall {
  outcome: "gated";
  tool: string;
  effect: "message" | "mutate" | "run";
  method: string;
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
  /** For `ok`: the method the result was read through, whose authority is asked again at delivery. */
  method?: string;
  /**
   * Which authority the delivery check asks of `method`: `read` (the person narrowed to the
   * coordinator's reads, the default) or `act` (a covered draft call, made as the person).
   */
  authority?: "read" | "act";
  /** The executed action whose approval covered this call (a workflow draft's, #1891). */
  coveredBy?: string;
}

/** The most bytes of arguments one call may carry, as the MCP operator adapter bounds them. */
const MAX_ARGS_BYTES = 64 * 1024;

const REF = /^[^\s]{1,256}$/;
const ARG_REF_KEYS = ["runId", "stepRunId", "workflowId", "requestId", "artifactId", "workItemId", "operationId"];

/**
 * The tool's arguments as the model gives them: the operator target is the gateway's to fill in, and
 * so is an action's retry key (derived from the action id).
 */
function modelInput(tool: OperatorToolDefinition): z.ZodType<object> {
  const input = tool.input;
  if (!(input instanceof z.ZodObject)) return input;
  const omit: Record<string, true> = {};
  if ("target" in input.shape) omit.target = true;
  if (tool.effect !== "read" && "retry" in input.shape) omit.retry = true;
  return Object.keys(omit).length ? input.omit(omit) : input;
}

function takesRetry(tool: OperatorToolDefinition): boolean {
  return tool.effect !== "read" && tool.input instanceof z.ZodObject && "retry" in tool.input.shape;
}

/** What the permission-ask check reads of `inputs.list`: each open input's id and kind, nothing else. */
const OPEN_INPUT_KINDS = z.object({ inputs: z.array(z.object({ id: z.string(), kind: z.string() })) });

/** The run and input an answer names, for the permission-ask check. */
function answerTarget(args: object): { runId: string; requestId: string } | undefined {
  const decision = (args as { decision?: { lifetime?: unknown; live?: unknown; runId?: unknown; requestId?: unknown } })
    .decision;
  const target = (decision?.lifetime === "live" ? decision.live : decision) as
    { runId?: unknown; requestId?: unknown } | undefined;
  return typeof target?.runId === "string" && typeof target.requestId === "string"
    ? { runId: target.runId, requestId: target.requestId }
    : undefined;
}

/**
 * The receipt an answer names: a retry operation, an admission, a continuation or a run. A draft
 * tool that grants (create, open) answers with the draft it made or opened, and only when that draft
 * is the approver's own: that receipt is what lets its approval cover the draft.
 */
function receiptOf(tool: OperatorToolDefinition, result: unknown, key: string, approver: string): string {
  if (tool.draftApproval === "grants") {
    const view = result as {
      workflowId?: unknown;
      createdAt?: unknown;
      owner?: { principalId?: unknown; you?: unknown };
    };
    if (
      view &&
      typeof view.workflowId === "string" &&
      typeof view.createdAt === "string" &&
      view.owner?.you === true &&
      view.owner.principalId === approver
    ) {
      const receipt = draftReceipt(view.workflowId, view.createdAt);
      if (parseDraftReceipt(receipt)) return receipt;
    }
    return key;
  }
  if (result && typeof result === "object") {
    const r = result as Record<string, unknown>;
    const nested = r.result && typeof r.result === "object" ? (r.result as Record<string, unknown>) : {};
    for (const v of [r.operationId, r.continuationId, nested.admissionId, r.admissionId, nested.runId, r.runId])
      if (typeof v === "string" && REF.test(v)) return v;
  }
  return key;
}

/** Whether the daemon method takes the operator target the gateway fills in (an `untargeted` one does not). */
function takesTarget(tool: OperatorToolDefinition): boolean {
  return tool.input instanceof z.ZodObject && "target" in tool.input.shape && !untargetedOperation(tool.operation);
}

/** A refusal's own message, one line and bounded, for a covered draft call the agent must correct. */
function refusalMessage(error: unknown): string | undefined {
  const message = error && typeof error === "object" ? (error as { message?: unknown }).message : undefined;
  return typeof message === "string" && message.length > 0 ? clipLine(message, 500) : undefined;
}

function clipLine(text: string, max: number): string {
  const line = text.replace(/\s+/g, " ").trim();
  return line.length <= max ? line : `${line.slice(0, max - 1)}…`;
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

  /**
   * Whether everything an action's `tool` needs is within the reads and `COORDINATOR_ACTION_PERMISSIONS`,
   * and, for a workflow draft method alone, the configuration grants (`COORDINATOR_DRAFT_METHODS`).
   */
  private static withinActions(tool: OperatorToolDefinition): boolean {
    const spec = OPERATIONS[tool.method];
    if (!spec) return false;
    const draft = COORDINATOR_DRAFT_METHODS.includes(tool.method);
    return [spec.permission, ...(spec.additionalPermissions ?? [])].every(
      (p) =>
        p === null ||
        COORDINATOR_READ_PERMISSIONS.includes(p) ||
        COORDINATOR_ACTION_PERMISSIONS.includes(p) ||
        (draft && COORDINATOR_DRAFT_PERMISSIONS.includes(p)),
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
   * Whether the input an answer names is a permission ask, from this daemon's own record, read as the
   * owner. Fails closed: a read that does not answer counts as one.
   */
  private async permissionAsk(actor: MutationActor, args: object): Promise<boolean> {
    const target = answerTarget(args);
    if (!target) return true;
    try {
      const listed = OPEN_INPUT_KINDS.safeParse(
        await this.options.invoke(actor, "inputs.list", { runId: target.runId, kind: ["permission"] }),
      );
      if (!listed.success) return true;
      return listed.data.inputs.some((input) => input.kind === "permission" && input.id === target.requestId);
    } catch {
      return true;
    }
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
    // A covered draft tool is never an action of its own: nothing to decide.
    if (!tool || tool.effect === "read" || tool.draftApproval === "covered") return false;
    return (
      this.asks(tool.effect) &&
      CoordinatorGateway.withinActions(tool) &&
      this.options.mayAct !== undefined &&
      this.options.execute !== undefined &&
      this.options.mayAct(actor, tool.method)
    );
  }

  /**
   * Whether a covered draft `tool` may still be made as `actor` now, synchronously: its class is
   * still offered as an action by the approvals in force, and `actor`'s current credential holds
   * `coordinator.use` and the method's permission. Asked at the effect boundary.
   */
  private mayCover(actor: MutationActor, tool: OperatorToolDefinition): boolean {
    return (
      tool.effect !== "read" &&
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
  holds(actor: MutationActor, method: string, authority: "read" | "act" = "read"): boolean {
    if (authority === "act") return this.options.mayAct?.(actor, method) ?? false;
    return this.options.current ? this.options.current(actor, method) : true;
  }

  /** The tools `actor`'s coordinator is offered now. */
  async list(actor: MutationActor): Promise<CoordinatorToolView[]> {
    return this.offered(await this.discover(actor), actor).map((tool) => ({
      name: tool.name,
      description: tool.description,
      effect: tool.effect,
      inputSchema: { ...z.toJSONSchema(modelInput(tool), { io: "input", unrepresentable: "any" }), type: "object" },
    }));
  }

  /**
   * One call of `tool`, as `actor`, narrowed. Never throws: every failure is an answer. A tool that
   * changes anything is not called: it answers `gated`, for the service to journal as an action.
   */
  async call(
    actor: MutationActor,
    name: string,
    args: unknown,
    scope?: CoordinatorCallScope,
  ): Promise<GatewayAnswer | GatedCall> {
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
      const parsed = modelInput(tool).safeParse(args ?? {});
      if (!parsed.success)
        return refuse("error", "PROTOCOL_MESSAGE", "invalid arguments; consult this tool's input schema");
      if (tool.effect !== "read") {
        if (!args || typeof args !== "object" || Array.isArray(args))
          return refuse("error", "PROTOCOL_MESSAGE", "an action's arguments are an object");
        // The coordinator never answers a permission ask: not even proposed.
        if (tool.operation === "answer" && (await this.permissionAsk(actor, parsed.data)))
          return refuse(
            "denied",
            "AUTH_FORBIDDEN",
            "the coordinator never answers a permission ask; answer it in Orrery",
          );
        if (tool.draftApproval) {
          const covered = await this.coveredDraftCall(actor, tool, parsed.data, scope);
          if (covered) return covered;
          if (tool.draftApproval === "covered")
            return refuse(
              "denied",
              "AUTH_FORBIDDEN",
              "no approved draft of this workflow in this thread, or the draft was discarded or replaced since: open_workflow_draft (or create_workflow_draft) asks the person first",
            );
        }
        return { outcome: "gated", tool: tool.name, effect: tool.effect, method: tool.method };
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
   * A workflow draft call covered by the draft's one approval (#1891), made now as `actor`'s current
   * credential with `via` naming the covering action, or undefined when nothing covers it: no approval
   * for this workflow in the thread, or (for create and open, which then ask) the draft is not the one
   * it made or opened. The call carries a check the draft service asks at the effect boundary, inside
   * the draft's lock: the turn has not ended, the person may still make the call, and the draft is
   * still the approved one (theirs, same `createdAt`). A refused check writes nothing. The caller has
   * checked the tool is offered to `actor` now and parsed the arguments. Never throws: a refusal is an
   * answer, its message the daemon's own.
   */
  private async coveredDraftCall(
    actor: MutationActor,
    tool: OperatorToolDefinition,
    args: object,
    scope: CoordinatorCallScope | undefined,
  ): Promise<GatewayAnswer | undefined> {
    const execute = this.options.execute;
    const workflowId = (args as { workflowId?: unknown }).workflowId;
    if (!execute || !scope || typeof workflowId !== "string") return undefined;
    const grant = scope.draftGrant(workflowId);
    if (!grant || grant.workflowId !== workflowId) return undefined;
    const via: CoordinatorVia = { coordinator: scope.threadId, action: grant.actionId };
    // Why the effect-boundary check refused, if it did: then nothing was written.
    let refused:
      { kind: "ended"; why: string } | { kind: "revoked" } | { kind: "authority" } | { kind: "instance" } | undefined;
    let checked = false;
    const check: CoordinatorDraftCheck = (draft) => {
      checked = true;
      const why = scope.ended?.();
      if (why !== undefined) {
        refused = { kind: "ended", why };
        throw new Error("the turn ended before the call was made");
      }
      if (scope.inForce && !scope.inForce(grant)) {
        refused = { kind: "revoked" };
        throw new Error("the approval covering the draft ended");
      }
      if (!this.mayCover(actor, tool)) {
        refused = { kind: "authority" };
        throw new Error("the person may no longer make this call");
      }
      if (
        !draft ||
        draft.workflowId !== workflowId ||
        draft.owner !== actor.principalId ||
        draft.createdAt !== grant.createdAt
      ) {
        refused = { kind: "instance" };
        throw new Error("the draft is not the one the approval covers");
      }
      scope.begin?.();
    };
    let raw: unknown;
    try {
      // A covered call has no approval deadline of its own (it is made at once, in the turn that
      // asked it); its effect-boundary check is the draft check above.
      raw = await execute(actor, tool.method, args, via, () => true, check);
    } catch (error) {
      // The check refused: nothing was written. Create and open ask instead; the rest are refused.
      const why = refused;
      if (why?.kind === "instance") {
        if (tool.draftApproval === "grants") return undefined;
        return {
          outcome: "denied",
          code: "AUTH_FORBIDDEN",
          message:
            "no approved draft of this workflow in this thread, or the draft was discarded or replaced since: open_workflow_draft (or create_workflow_draft) asks the person first",
          refs: [workflowId],
        };
      }
      if (why?.kind === "ended")
        return {
          outcome: "denied",
          code: "RUN_STATE",
          message: `${why.why}: the call was not made`,
          refs: [workflowId],
        };
      if (why?.kind === "revoked")
        return {
          outcome: "denied",
          code: "AUTH_FORBIDDEN",
          message:
            "the approval covering this draft ended while the call waited (the draft was discarded, or opened or created again): the call was not made",
          refs: [workflowId],
        };
      if (why?.kind === "authority")
        return {
          outcome: "denied",
          code: "AUTH_FORBIDDEN",
          message: "the person may no longer make this call; it was not made",
          refs: [workflowId],
        };
      const code = errorCode(error);
      const message = DENIALS.has(code)
        ? "Orrery refused the call for the person"
        : code === "CONFIG_STALE"
          ? `CONFIG_STALE: ${refusalMessage(error) ?? "the draft changed since that revision"} Open the draft again to read its current revision, then redo the change on it.`
          : (refusalMessage(error) ?? "Orrery refused the call");
      return {
        outcome: DENIALS.has(code) ? "denied" : "error",
        code,
        message: clipLine(message, 700),
        refs: [workflowId],
        coveredBy: grant.actionId,
      };
    }
    // Fail closed: a method that answered without asking the check was not bound to the draft.
    if (!checked)
      return {
        outcome: "error",
        code: "INTERNAL",
        message: "the call was not bound to the approved draft; its result is withheld",
        refs: [workflowId],
        coveredBy: grant.actionId,
      };
    const safe = tool.output.safeParse(raw);
    if (!safe.success)
      return {
        outcome: "error",
        code: "PROTOCOL_MESSAGE",
        message: "the daemon returned an invalid result",
        refs: [workflowId],
        coveredBy: grant.actionId,
      };
    if (Buffer.byteLength(JSON.stringify(safe.data)) > OPERATOR_MAX_RESULT_BYTES)
      return {
        outcome: "error",
        code: "PROTOCOL_MESSAGE",
        message: "the result exceeds the bounded result contract",
        refs: [workflowId],
        coveredBy: grant.actionId,
      };
    return {
      outcome: "ok",
      result: safe.data,
      resultDigest: coordinatorDigest(safe.data),
      refs: [...new Set([workflowId, ...resultRefs(safe.data)])].slice(0, COORDINATOR_REFS_MAX),
      method: tool.method,
      authority: "act",
      coveredBy: grant.actionId,
    };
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
    const execute = this.options.execute;
    if (!execute) return refused("NOT_SUPPORTED", "this daemon makes no coordinator calls");
    let made = false;
    try {
      const discovery = await this.discover(approver);
      // A covered draft tool is never an action of its own, so never made as one.
      const tool = this.offered(discovery, approver).find(
        (t) => t.name === name && t.effect !== "read" && t.draftApproval !== "covered",
      );
      if (!tool || !discovery)
        return refused("AUTH_FORBIDDEN", "the approver may no longer make this call, or it is no longer offered");
      const parsed = modelInput(tool).safeParse(args ?? {});
      if (!parsed.success) return refused("PROTOCOL_MESSAGE", "the approved arguments no longer fit the tool");
      if (tool.operation === "answer" && (await this.permissionAsk(approver, parsed.data)))
        return refused("AUTH_FORBIDDEN", "the coordinator never answers a permission ask");
      const input = {
        ...parsed.data,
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
        receipt: receiptOf(tool, raw, key, approver.principalId),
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
