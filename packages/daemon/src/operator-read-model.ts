/** Authorized bounded projections; never accepts a caller-selected principal or raw config RPC. */
import { presentationRevision } from "./operator-commands.js";
import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import {
  OrreryError,
  elicitationOf,
  isOrreryError,
  SUBMISSION_CORRELATION_VAR,
  systemClock,
  reduceRunSummary,
  validateWorkflowInputs,
  redactWorkflowInputSchema,
  type OrreryEvent,
  type StepStatus,
  type WorkflowDefinition,
  type WorkflowInputDeclaration,
  type WorkflowInputSchema,
} from "@orrery/core";
import { RunMemo, lapsed, ofEachRun, redactExecutionValue, type EventStore, type LeaseStore } from "@orrery/store";
import {
  launchProvenance,
  configuredGenerationSecrets,
  submissionRequest,
  workflowRevision,
  type ConfigurationGenerations,
  type GenerationStatus,
} from "@orrery/engine";
import {
  OPERATOR_QUESTION_IN_APP,
  hostReadingMethodsOf,
  OPERATOR_ROW_BYTES,
  ProtocolFault,
  displayStatusForRun,
  displayStatusForStep,
  legacyOperations,
  legacyPermissions,
  legacyVersionField,
  type ArtifactsGetResult,
  type DisplayStatus,
} from "@orrery/protocol";
import {
  OperatorArtifactParamsSchema,
  OperatorConfigSchema,
  OperatorDiscoverySchema,
  OperatorPageParamsSchema,
  OperatorPreflightParamsSchema,
  OperatorPreflightResultSchema,
  OperatorRowSchema,
  OperatorBoundaryRowSchema,
  OperatorBoundaryProjectionSchema,
  OPERATOR_MAX_RESULT_BYTES,
  OPERATOR_PAGE_FILTERS_2_84,
  type OperatorCollection,
  type OperatorDiscovery,
  type OperatorPageParams,
  type OperatorBoundaryPageResult,
  type OperatorBoundaryRow,
  type OperatorRow,
  type OperatorTarget,
} from "@orrery/protocol";
import { EvalTrials } from "./eval-trials.js";
import { holds, holdsPlan, workflowAllowed, type Permission, type Principal } from "./auth/principal.js";

export interface OperatorSnapshot {
  /** An opaque revision, covering inserts, removals, sensitivity overlays and backup rewind. */
  revision: string;
  rows: AsyncIterable<OperatorRow>;
  currentRevision(): Promise<string>;
}
export interface OperatorReadOptions {
  target: OperatorTarget;
  orreryVersion: string;
  protocol: { major: number; minor: number };
  /** Must authenticate/current-check the original credential on every invocation. */
  current(): Promise<Principal>;
  allowsRun(principal: Principal, runId: string): Promise<boolean>;
  /** Implementations stream bounded store pages, never call runs.get/inputs.list then slice. */
  collections: Partial<
    Record<OperatorCollection, (params: OperatorPageParams, principal: Principal) => Promise<OperatorSnapshot>>
  >;
  /** Exact methods actually wired, intersected with current grants by the integrator. */
  operations(principal: Principal): string[];
  generations?: ConfigurationGenerations;
  configStatus?: () => Promise<GenerationStatus>;
  artifactRun?: (artifactId: string) => Promise<string | undefined>;
  artifact?: (runId: string, artifactId: string, maxBytes: number) => Promise<ArtifactsGetResult>;
  /** Per-invocation trusted projection, only after exact-run resource authorization. */
  boundaryRow?: (params: OperatorPageParams, row: OperatorRow) => Promise<OperatorBoundaryRow>;
  /** Read independently from the authoritative pinned declaration, never from boundaryRow output.
   * Undefined means confirmed absent. Unverifiable evidence must throw, not invent an action.
   */
  declaredRevisionActionId?: (params: OperatorPageParams, row: OperatorRow) => Promise<string | undefined>;
  /** Covers boundary publication/identity/state and pinned declaration changes, including uncertainty.
   * Must be stable across per-call model instances and change on every relevant publication.
   */
  boundaryRevision?: (params: OperatorPageParams) => Promise<string>;
  now?: () => Date;
  /** One random boot key, shared by per-call model instances; never serialized. */
  cursorKey?: Uint8Array;
  /**
   * The 2.84 reads (#1882), on with the incubating `coordinator` flag: the `agents`, `plans`,
   * `planItems` and `schedule` collections, the runs `status` filter and inputs across runs.
   * Off, they are refused as a 2.83 daemon refuses them, and discovery lists none of them.
   */
  coordinatorReads?: boolean;
}
/** The permission each operator collection needs (the coordinator's gateway reads it too, #1881). */
export const OPERATOR_COLLECTION_PERMISSIONS: Readonly<Record<OperatorCollection, Permission>> = {
  runs: "runs.read",
  steps: "runs.read",
  children: "runs.read",
  events: "runs.read",
  inputs: "runs.read",
  artifacts: "artifacts.read",
  workflows: "workflows.read",
  graph: "workflows.read",
  requests: "plan.read",
  items: "plan.read",
  provenance: "runs.read",
  choices: "config.read",
  agents: "agents.read",
  plans: "plan.read",
  planItems: "plan.read",
  schedule: "plan.read",
};
const permissions = OPERATOR_COLLECTION_PERMISSIONS;
const scoped = new Set<OperatorCollection>(["steps", "children", "events", "inputs", "artifacts", "provenance"]);
/**
 * The 2.84 plan collections, which a scope that names its plans (#366) also reads, for its own
 * plans: each checks the plan scope itself, as the plan methods do.
 */
const PLAN_COLLECTIONS = new Set<OperatorCollection>(["plans", "planItems", "schedule"]);
/** Whether the principal holds what a collection needs (`holdsPlan` for the plan collections). */
const mayRead = (p: Principal, collection: OperatorCollection): boolean =>
  (PLAN_COLLECTIONS.has(collection) ? holdsPlan : holds)(p, permissions[collection]) &&
  (collection !== "artifacts" || holds(p, "runs.read"));
/** The 2.84 collections (#1882), paged only with `coordinatorReads`. */
const COORDINATOR_COLLECTIONS = new Set<OperatorCollection>(["agents", "plans", "planItems", "schedule"]);
/** Run and workflow filters, which the workspace collections of 2.84 do not take. */
const RUN_FILTERS = ["runId", "workflowId", "workflowVersion", "stepRunId", "requestId"] as const;
const forbidden = () => new ProtocolFault("AUTH_FORBIDDEN", "Operation is not authorized");
const unsupported = () => new OrreryError("NOT_SUPPORTED", "Operator projection is not available");

export class OperatorReadModel {
  // A restart deliberately invalidates cursors. This key is not an admission ledger.
  private readonly cursorKey: Uint8Array;
  constructor(private readonly options: OperatorReadOptions) {
    if (options.boundaryRow && (!options.boundaryRevision || !options.declaredRevisionActionId))
      throw new OrreryError("CONFIG_INVALID", "Boundary projection requires pinned declaration and revision readers");
    this.cursorKey = options.cursorKey ?? randomBytes(32);
    if (this.cursorKey.byteLength < 32) throw new OrreryError("CONFIG_INVALID", "Operator cursor key is too short");
  }
  private stamp(): string {
    return (this.options.now?.() ?? new Date()).toISOString();
  }
  private async principal(permission?: Permission | ((p: Principal) => boolean)): Promise<Principal> {
    const principal = await this.options.current();
    if (principal.kind !== "credential" || !principal.credentialId)
      throw new ProtocolFault("AUTH_REQUIRED", "A verified credential is required");
    if (permission && !(typeof permission === "function" ? permission(principal) : holds(principal, permission)))
      throw forbidden();
    return principal;
  }
  private async unchanged(principal: Principal, permission: Permission | ((p: Principal) => boolean)): Promise<void> {
    const latest = await this.principal(permission);
    if (
      latest.id !== principal.id ||
      JSON.stringify(latest.scope) !== JSON.stringify(principal.scope) ||
      JSON.stringify([...latest.permissions].sort()) !== JSON.stringify([...principal.permissions].sort())
    )
      throw forbidden();
  }
  private target(target: OperatorTarget): void {
    if (target.workspaceId !== this.options.target.workspaceId || target.instanceId !== this.options.target.instanceId)
      throw new OrreryError("RUN_STATE", "Target changed; discover the deployment again");
  }
  async discover(): Promise<OperatorDiscovery> {
    const p = await this.principal();
    const all = this.options.operations(p);
    const hostReadings = hostReadingMethodsOf(all);
    const held = [...p.permissions].filter((x) => holds(p, x));
    return OperatorDiscoverySchema.parse({
      target: this.options.target,
      protocol: this.options.protocol,
      ...legacyVersionField(this.options.orreryVersion),
      orreryVersion: this.options.orreryVersion,
      principalId: p.id,
      authentication: "credential",
      // As the operations below: what an earlier client has room for, and the full set beside it (#2539).
      scope: { ...p.scope, permissions: legacyPermissions(held), allPermissions: held },
      // A complete legacy set for clients before 2.37, and the full set beside it (#1378).
      operations: legacyOperations(all),
      allOperations: all,
      ...(hostReadings.length > 0 ? { hostReadingMethods: hostReadings } : {}),
      asOf: this.stamp(),
      collections: Object.keys(this.options.collections).filter(
        (c) =>
          mayRead(p, c as OperatorCollection) &&
          (this.options.coordinatorReads || !COORDINATOR_COLLECTIONS.has(c as OperatorCollection)),
      ),
    });
  }
  async page(raw: OperatorPageParams): Promise<OperatorBoundaryPageResult> {
    // Operation authorization precedes schema diagnostics; collection is a closed routing discriminant.
    const p = await this.principal();
    const collection = raw?.collection;
    if (!permissions[collection] || !mayRead(p, collection)) throw forbidden();
    const permission = (latest: Principal) => mayRead(latest, collection);
    // A plan collection's rows are its plan's, which the principal may read (`mayRead` above).
    const seesPlan = PLAN_COLLECTIONS.has(collection) || holds(p, "plan.read");
    const params = OperatorPageParamsSchema.parse(raw);
    this.target(params.target);
    this.filters(params);
    // Inputs across every run the caller can see are a 2.84 read (#1882).
    if (scoped.has(params.collection) && !params.runId && !(params.collection === "inputs" && this.coordinator))
      throw new ProtocolFault("PROTOCOL_MESSAGE", "This collection requires runId");
    if (params.runId && !(await this.options.allowsRun(p, params.runId)))
      throw new OrreryError("RUN_NOT_FOUND", "Run is unavailable");
    if (params.workflowId && !workflowAllowed(p.scope, params.workflowId))
      throw new OrreryError("WORKFLOW_NOT_FOUND", "Workflow is unavailable");
    if (
      ["graph", "workflows"].includes(params.collection) &&
      !params.workflowId &&
      !params.runId &&
      p.scope.workflows !== "*"
    )
      throw new ProtocolFault("PROTOCOL_MESSAGE", "A scoped workflow read requires workflowId");
    const open = this.options.collections[params.collection];
    if (!open) throw unsupported();
    const { cursor: _cursor, limit: _limit, ...filter } = params;
    const binding = this.sign(
      JSON.stringify({ principal: p.id, scope: p.scope, permissions: [...p.permissions].sort(), filter }),
    );
    const enrich = !!this.options.boundaryRow && !!params.runId && ["runs", "inputs"].includes(params.collection);
    const boundaryRevision = enrich ? await this.options.boundaryRevision!(params) : undefined;
    const snapshot = await open(params, p);
    const revision = enrich ? this.sign(JSON.stringify([snapshot.revision, boundaryRevision])) : snapshot.revision;
    const result: OperatorBoundaryPageResult = {
      target: this.options.target,
      items: [],
      asOf: this.stamp(),
      revision,
      truncated: false,
      restartRequired: false,
    };
    let after = -1;
    if (params.cursor) {
      const decoded = this.decode(params.cursor);
      if (!decoded || decoded.binding !== binding || decoded.revision !== revision) {
        await this.unchanged(p, permission);
        return { ...result, restartRequired: true };
      }
      after = decoded.offset;
    }
    const projected: { before: OperatorRow; after: string }[] = [];
    let visible = -1;
    for await (const original of snapshot.rows) {
      const before = await this.project(p, original, seesPlan);
      if (!before) continue;
      const afterRow = enrich ? await this.boundary(params, before, p) : OperatorBoundaryRowSchema.parse(before);
      const row = this.boundRow(afterRow);
      visible++;
      if (visible <= after) continue;
      // Budget includes JSON escaping and worst-case MCP text/structured duplication.
      const candidate = { ...result, items: [...result.items, row] };
      if (
        result.items.length === params.limit ||
        Buffer.byteLength(JSON.stringify(candidate)) > (OPERATOR_MAX_RESULT_BYTES - 4096) / 3
      ) {
        result.nextCursor = this.encode({ binding, revision, offset: visible - 1 });
        result.truncated = true;
        break;
      }
      result.items.push(row);
      projected.push({ before, after: this.sign(JSON.stringify(afterRow)) });
    }
    // Recheck original public rows and the independently pinned projection after awaited work.
    let changed = false;
    for (const { before, after: previous } of projected) {
      const current = await this.project(p, before, seesPlan);
      if (JSON.stringify(current) !== JSON.stringify(before)) throw forbidden();
      if (enrich && this.sign(JSON.stringify(await this.boundary(params, before, p))) !== previous) changed = true;
    }
    if (enrich && (await this.options.boundaryRevision!(params)) !== boundaryRevision) changed = true;
    if ((await snapshot.currentRevision()) !== snapshot.revision) changed = true;
    await this.unchanged(p, permission); // also covers revocation during final awaited checks
    if (changed)
      return {
        target: result.target,
        items: [],
        asOf: result.asOf,
        revision: result.revision,
        truncated: false,
        restartRequired: true,
      };
    return result;
  }
  private get coordinator(): boolean {
    return this.options.coordinatorReads === true;
  }
  /** The 2.84 collections and filters: each only where it applies, and none with the flag off. */
  private filters(params: OperatorPageParams): void {
    const refuse = (message: string) => new ProtocolFault("PROTOCOL_MESSAGE", message);
    if (COORDINATOR_COLLECTIONS.has(params.collection)) {
      if (!this.coordinator) throw unsupported();
      for (const key of RUN_FILTERS)
        if (params[key] !== undefined) throw refuse(`This collection does not take ${key}`);
      if ((params.collection === "planItems" || params.collection === "schedule") && !params.planId)
        throw refuse("This collection requires planId");
    }
    for (const [key, collections] of Object.entries(OPERATOR_PAGE_FILTERS_2_84) as [
      keyof typeof OPERATOR_PAGE_FILTERS_2_84,
      readonly OperatorCollection[],
    ][])
      if (params[key] !== undefined && (!this.coordinator || !collections.includes(params.collection)))
        throw refuse(`This collection does not take ${key}`);
  }
  private async boundary(params: OperatorPageParams, before: OperatorRow, p: Principal): Promise<OperatorBoundaryRow> {
    const declaration = await this.options.declaredRevisionActionId!(params, structuredClone(before));
    const after = await this.options.boundaryRow!(params, structuredClone(before));
    const parsed = OperatorBoundaryProjectionSchema.safeParse({
      params,
      before,
      after,
      declaredRevisionActionId: declaration,
    });
    if (!parsed.success) throw new ProtocolFault("PROTOCOL_MESSAGE", "Invalid operator boundary projection");
    // Strong views are never released to an input-only viewer, even if a provider misbehaves.
    if (parsed.data.after.revisionState && (!holds(p, "inputs.answer") || !holds(p, "runs.control"))) throw forbidden();
    return parsed.data.after;
  }
  private boundRow(row: OperatorBoundaryRow): OperatorBoundaryRow {
    if (Buffer.byteLength(JSON.stringify(row)) <= OPERATOR_ROW_BYTES) return row;
    return { id: row.id, kind: row.kind, ...(row.runId ? { runId: row.runId } : {}), omitted: ["oversized-item"] };
  }
  private async project(
    p: Principal,
    input: OperatorRow,
    seesPlan = holds(p, "plan.read"),
  ): Promise<OperatorRow | undefined> {
    // Strip future/raw fields first. This is an allowlist, never ad-hoc config redaction.
    const row = OperatorRowSchema.parse(input);
    delete row.expectedBoundary;
    if (
      row.live &&
      (row.live.target.runId !== row.runId ||
        row.live.target.stepRunId !== row.stepRunId ||
        row.live.target.requestId !== row.id)
    )
      throw new OrreryError("RUN_STATE", "Input projection has inconsistent identity");
    if (row.runId && !(await this.options.allowsRun(p, row.runId))) return undefined;
    if (!row.runId && row.workflowId && !workflowAllowed(p.scope, row.workflowId)) return undefined;
    if (row.kind === "item-workflow-default" && row.workflowId && !workflowAllowed(p.scope, row.workflowId))
      return undefined;
    for (const key of ["parentRunId", "childRunId"] as const)
      if (row[key] && !(await this.options.allowsRun(p, row[key]))) delete row[key];
    if (!seesPlan) {
      if (!["decision", "permission", "question", "human.requested", "human.answered"].includes(row.kind))
        delete row.requestId;
      delete row.workItemId;
    }
    if (!holds(p, "artifacts.read")) {
      if (row.kind === "artifact.recorded" || row.artifactId) return undefined;
    }
    if (Buffer.byteLength(JSON.stringify(row)) > OPERATOR_ROW_BYTES)
      return {
        id: row.id,
        kind: row.kind,
        ...(row.runId ? { runId: row.runId } : {}),
        // An agent question loses its form and live target here, so it is answered in the app,
        // and says so, rather than reading as a question the operator could answer (#1133).
        omitted: row.form ? ["oversized-item", OPERATOR_QUESTION_IN_APP] : ["oversized-item"],
      };
    return row;
  }
  async config(target: OperatorTarget) {
    const p = await this.principal("config.read");
    this.target(target);
    if (!this.options.configStatus) throw unsupported();
    const status = await this.options.configStatus();
    await this.unchanged(p, "config.read");
    return OperatorConfigSchema.parse({ ...status, target: this.options.target, asOf: this.stamp() });
  }
  async preflight(raw: import("zod").input<typeof OperatorPreflightParamsSchema>) {
    const p = await this.principal("runs.start");
    const params = OperatorPreflightParamsSchema.parse(raw);
    this.target(params.target);
    const generations = this.options.generations;
    if (!generations) throw unsupported();
    const material = generations.current;
    const workflowId =
      params.workflowId ?? (params.purpose === "request" ? material.snapshot.config.program.workflow : undefined);
    if (!workflowId || !workflowAllowed(p.scope, workflowId))
      throw new OrreryError("WORKFLOW_NOT_FOUND", "Workflow is unavailable");
    if ((params.request || params.overrides) && params.purpose !== "request")
      throw new ProtocolFault("PROTOCOL_MESSAGE", "Request drafts and overrides require Request preflight");
    const selectedItemWorkflow = params.overrides?.itemWorkflow ?? params.vars.itemWorkflow;
    if (typeof selectedItemWorkflow === "string" && !workflowAllowed(p.scope, selectedItemWorkflow))
      throw new OrreryError("WORKFLOW_NOT_FOUND", "Workflow is unavailable");
    // Capture may select stored content before the active definition for an explicit version.
    // The generation guard alone therefore does not prove that our validation uses that content.
    const launch = await generations.captureLaunch({
      purpose: params.purpose,
      workflowId,
      expectedConfigGeneration: params.expectedConfigGeneration ?? material.snapshot.id,
      ...(params.workflowVersion ? { workflowVersion: params.workflowVersion } : {}),
      ...(params.expectedWorkflowRevision ? { expectedWorkflowRevision: params.expectedWorkflowRevision } : {}),
    });
    const definition = material.snapshot.workflowDefinitions?.find(
      (d) => d.id === launch.workflow.id && d.version === launch.workflow.version,
    );
    if (!definition || workflowRevision(definition) !== launch.workflow.revision)
      throw new OrreryError(
        "NOT_SUPPORTED",
        "The captured workflow definition is unavailable for preflight validation",
      );
    const request = params.request
      ? submissionRequest(
          params.request,
          this.options.now ? { now: () => this.options.now!().getTime(), isoNow: () => this.stamp() } : systemClock,
        )
      : undefined;
    const supplied: Record<string, unknown> = request ? { ...params.vars, request } : params.vars;
    // Match the captured Request launch's configuration default beneath caller vars.
    const injectItemWorkflow =
      params.purpose === "request" &&
      (definition.inputSchema?.unknown !== "reject" ||
        Object.hasOwn(definition.inputSchema.fields, "itemWorkflow") ||
        Object.hasOwn(definition.vars, "itemWorkflow"));
    const boundVars: Record<string, unknown> = injectItemWorkflow
      ? { itemWorkflow: material.snapshot.config.program.itemWorkflow, ...supplied }
      : supplied;
    const effectiveItemWorkflow =
      params.overrides?.itemWorkflow ??
      boundVars.itemWorkflow ??
      definition.vars.itemWorkflow ??
      definition.inputSchema?.fields.itemWorkflow?.default;
    if (
      params.purpose === "request" &&
      typeof effectiveItemWorkflow === "string" &&
      !workflowAllowed(p.scope, effectiveItemWorkflow)
    )
      throw new OrreryError("WORKFLOW_NOT_FOUND", "Workflow is unavailable");
    const { validation, vars } = validateWorkflowInputs(definition, boundVars);
    if (params.purpose === "request")
      for (const name of ["request", SUBMISSION_CORRELATION_VAR])
        if (Object.hasOwn(params.vars, name))
          validation.errors.push({ path: `vars.${name}`, message: "is supplied by Request submission" });
    // Guided choices are declared configuration reads. Dynamic ACP model discovery remains
    // the existing session admission contract; this read must never contact an agent.
    if (params.overrides?.model && typeof params.overrides.model === "object")
      for (const [agentId, modelId] of Object.entries(params.overrides.model)) {
        const agent = material.agents.listAgents().find((candidate) => candidate.id === agentId);
        if (!agent?.models?.some((model) => model.id === modelId))
          validation.errors.push({ path: `overrides.model.${agentId}`, message: "is not a declared model choice" });
      }
    validation.ok = validation.errors.length === 0;
    if (validation.ok) {
      try {
        await launch.validateStartRun({ vars: supplied, ...(params.overrides ? { overrides: params.overrides } : {}) });
      } catch (error) {
        // A step whose MCP servers or skills do not resolve (#335) names its own fields.
        const capabilityIssues = isOrreryError(error, "CONFIG_INVALID")
          ? (error.details as { nodeId?: unknown; errors?: unknown } | undefined)
          : undefined;
        if (capabilityIssues?.nodeId !== undefined && Array.isArray(capabilityIssues.errors)) {
          validation.ok = false;
          for (const issue of capabilityIssues.errors as { path: string; message: string }[])
            validation.errors.push({ path: issue.path, message: issue.message });
        } else {
          const path = isOrreryError(error, "AGENT_NOT_FOUND")
            ? "overrides.roles"
            : isOrreryError(error, "AGENT_MODEL_NOT_FOUND")
              ? "overrides.model"
              : isOrreryError(error, "TEMPLATE_NOT_FOUND")
                ? "overrides.templatePack"
                : isOrreryError(error, "WORKFLOW_NOT_FOUND")
                  ? params.overrides?.itemWorkflow !== undefined
                    ? "overrides.itemWorkflow"
                    : Object.hasOwn(params.vars, "itemWorkflow")
                      ? "vars.itemWorkflow"
                      : "program.itemWorkflow"
                  : undefined;
          if (!path) throw error;
          validation.ok = false;
          validation.errors.push({ path, message: "selection is unavailable or invalid" });
        }
      }
    }
    const resolved = validation.ok
      ? launchProvenance(
          material,
          definition,
          vars,
          boundVars,
          params.overrides,
          injectItemWorkflow && !Object.hasOwn(params.vars, "itemWorkflow") ? "config.program.itemWorkflow" : undefined,
        )
      : undefined;
    const globalModel = params.overrides?.model;
    if (resolved && typeof globalModel === "string") {
      const effectiveAgents = new Set(resolved.selections.map((selection) => selection.agent.value));
      for (const agent of material.agents.listAgents())
        if (
          effectiveAgents.has(agent.id) &&
          agent.models?.length &&
          !agent.models.some((model) => model.id === globalModel)
        )
          validation.errors.push({
            path: "overrides.model",
            message: "is not a declared model choice for an effective agent",
          });
      validation.ok = validation.errors.length === 0;
    }
    const detailedChoices = holds(p, "config.read");
    const provenance = validation.ok && detailedChoices ? resolved : undefined;
    await this.unchanged(p, "runs.start");
    if (detailedChoices) await this.unchanged(p, "config.read");
    if (generations.current.snapshot.id !== material.snapshot.id)
      throw new OrreryError("CONFIG_STALE", "Active configuration changed; refresh before launching");
    const secrets = configuredGenerationSecrets(material);
    const result = OperatorPreflightResultSchema.parse({
      target: this.options.target,
      workflowId,
      workflowVersion: launch.workflow.version,
      expectedWorkflowRevision: launch.workflow.revision,
      expectedConfigGeneration: launch.generationId,
      validation: redactExecutionValue(validation, secrets),
      inputSchema: definition.inputSchema ? operatorInputSchema(definition.inputSchema, secrets) : null,
      ...(provenance ? { selections: provenance.selections, templatePack: provenance.templatePack } : {}),
      ...(provenance?.itemWorkflow &&
      params.purpose === "request" &&
      workflowAllowed(p.scope, provenance.itemWorkflow.value)
        ? { itemWorkflow: provenance.itemWorkflow }
        : {}),
      asOf: this.stamp(),
    });
    if (Buffer.byteLength(JSON.stringify(result)) > OPERATOR_MAX_RESULT_BYTES / 3)
      throw new OrreryError("NOT_SUPPORTED", "Preflight projection exceeds the operator read limit");
    return result;
  }
  async artifact(raw: import("zod").input<typeof OperatorArtifactParamsSchema>) {
    const p = await this.principal("artifacts.read");
    const params = OperatorArtifactParamsSchema.parse(raw);
    this.target(params.target);
    if (!holds(p, "runs.read") || !(await this.options.allowsRun(p, params.runId)))
      throw new OrreryError("ARTIFACT_MISSING", "Artifact is unavailable");
    if (!this.options.artifact || !this.options.artifactRun) throw unsupported();
    if ((await this.options.artifactRun(params.artifactId)) !== params.runId)
      throw new OrreryError("ARTIFACT_MISSING", "Artifact is unavailable");
    // The injected shared read must check exact artifact -> run before reading content and
    // apply the existing protected-artifact sensitivity policy. Never use ArtifactStore.content.
    const result = await this.options.artifact(params.runId, params.artifactId, params.maxBytes);
    const a = result.artifact;
    const row: OperatorRow = {
      id: a.id,
      kind: "artifact",
      runId: params.runId,
      version: a.version,
      size: a.size,
      mediaType: a.mediaType,
    };
    await this.unchanged(p, "artifacts.read");
    if (
      !(await this.options.allowsRun(p, params.runId)) ||
      (await this.options.artifactRun(params.artifactId)) !== params.runId
    )
      throw new OrreryError("ARTIFACT_MISSING", "Artifact is unavailable");
    return {
      target: this.options.target,
      artifact: row,
      ...(result.text !== undefined && Buffer.byteLength(result.text) <= params.maxBytes
        ? { text: result.text }
        : { omitted: result.omitted?.reason ?? ("tooLarge" as const) }),
      asOf: this.stamp(),
    };
  }
  private sign(value: string): string {
    return createHmac("sha256", this.cursorKey).update(value).digest("base64url");
  }
  private encode(value: Cursor): string {
    const body = Buffer.from(JSON.stringify(value)).toString("base64url");
    return `${body}.${this.sign(body)}`;
  }
  private decode(value: string): Cursor | undefined {
    try {
      const parts = value.split(".");
      if (parts.length !== 2) return undefined;
      const [body, signature] = parts;
      const expected = Buffer.from(this.sign(body!));
      const actual = Buffer.from(signature!);
      if (expected.length !== actual.length || !timingSafeEqual(expected, actual)) return undefined;
      const parsed = JSON.parse(Buffer.from(body!, "base64url").toString()) as Cursor;
      return Number.isSafeInteger(parsed.offset) && parsed.offset >= -1 ? parsed : undefined;
    } catch {
      return undefined;
    }
  }
}

/** Concealed configured defaults are declarations of sensitivity, never usable placeholder values. */
function operatorInputSchema(schema: WorkflowInputSchema, secrets: readonly string[]): WorkflowInputSchema {
  const declaration = (field: WorkflowInputDeclaration): WorkflowInputDeclaration => {
    const concealed = [field.default, field.enum].some(
      (value) => !isDeepStrictEqual(value, redactExecutionValue(value, secrets)),
    );
    return {
      ...field,
      ...(concealed ? { sensitive: true } : {}),
      ...(field.items ? { items: declaration(field.items) } : {}),
      ...(field.properties
        ? {
            properties: Object.fromEntries(
              Object.entries(field.properties).map(([name, child]) => [name, declaration(child)]),
            ),
          }
        : {}),
    };
  };
  const marked = {
    ...schema,
    fields: Object.fromEntries(Object.entries(schema.fields).map(([name, field]) => [name, declaration(field)])),
  };
  return redactExecutionValue(redactWorkflowInputSchema(marked), secrets, true);
}
interface Cursor {
  binding: string;
  revision: string;
  offset: number;
}

/** Public events only. Bounded reads at the store, including for multi-megabyte histories. */
export async function eventSnapshot(events: EventStore, params: OperatorPageParams): Promise<OperatorSnapshot> {
  const runId = params.runId!;
  const revision = await eventRevision(events, runId);
  const endSeq = (await events.lastSeq(runId)) ?? -1;
  const types =
    params.collection === "steps"
      ? ["step.scheduled", "step.started", "step.completed", "step.failed", "step.waiting"]
      : params.collection === "children"
        ? ["child.spawned", "child.finished"]
        : params.collection === "artifacts"
          ? ["artifact.recorded"]
          : params.collection === "provenance"
            ? ["run.created"]
            : undefined;
  return {
    revision,
    currentRevision: async () => eventRevision(events, runId),
    rows: (async function* () {
      let after = -1;
      for (;;) {
        const page = await events.readRange(runId, {
          after,
          limit: 100,
          types,
          match: (e) =>
            e.seq <= endSeq &&
            (!params.stepRunId || ("stepRunId" in e.payload && e.payload.stepRunId === params.stepRunId)),
        });
        if (!page.length) return;
        for (const event of page) {
          yield* eventRows(event);
          after = event.seq;
        }
      }
    })(),
  };
}
function* eventRows(event: OrreryEvent): Generator<OperatorRow> {
  const base: OperatorRow = { id: event.id, kind: event.type, runId: event.runId, seq: event.seq, at: event.at };
  const p = event.payload;
  for (const key of [
    "stepRunId",
    "nodeId",
    "childRunId",
    "parentRunId",
    "workflowId",
    "workflowVersion",
    "requestId",
    "workItemId",
    "agentId",
  ] as const)
    if (key in p && typeof p[key as keyof typeof p] === "string")
      Object.assign(base, { [key]: p[key as keyof typeof p] });
  if ("attempt" in p && typeof p.attempt === "number") base.attempt = p.attempt;
  if ("error" in p && p.error) base.errorCode = p.error.code;
  if (event.type === "agent.update") {
    // Public sensitivity projection can still contain workspace paths in prose.
    // Preserve closed event metadata, never infer arbitrary text is path-free.
    base.omitted = ["agent-text", "tool-arguments", "tool-results", "paths"];
  }
  if (event.type === "artifact.recorded") {
    const a = event.payload.artifact;
    Object.assign(base, {
      artifactId: a.id,
      version: a.version,
      size: a.size,
      mediaType: a.mediaType,
      contentHash: a.contentHash,
    });
  }
  if (event.type === "run.created" && event.payload.provenance) {
    const prov = event.payload.provenance;
    Object.assign(base, { configGeneration: prov.configGeneration, workflowRevision: prov.workflow.revision });
    for (const [index, choice] of prov.selections.entries())
      yield {
        id: `${event.id}:selection:${index}`,
        kind: "selection",
        runId: event.runId,
        nodeId: choice.nodeId,
        agentId: choice.agent.value,
        source: choice.agent.source,
        ...(choice.model ? { modelId: choice.model.value } : {}),
        ...(choice.template ? { templateId: choice.template.value } : {}),
      };
    // The program's dispatch default can still be superseded by a workflow node's own pin.
    if (prov.itemWorkflow)
      yield {
        id: `${event.id}:item-workflow`,
        kind: "item-workflow-default",
        runId: event.runId,
        workflowId: prov.itemWorkflow.value,
        source: prov.itemWorkflow.source,
        configGeneration: prov.configGeneration,
      };
    if (prov.templatePack)
      yield {
        id: `${event.id}:template-pack`,
        kind: "template-pack-selection",
        runId: event.runId,
        templatePack: prov.templatePack.value,
        source: prov.templatePack.source,
        configGeneration: prov.configGeneration,
      };
  }
  yield base;
}

/** A pinned, already-authorized definition; no prompts, vars, paths or executable metadata. */
export async function* workflowRows(definition: WorkflowDefinition): AsyncGenerator<OperatorRow> {
  for (const [id, node] of Object.entries(definition.nodes))
    yield { id, kind: node.type, workflowId: definition.id, workflowVersion: definition.version };
  for (const [index, edge] of definition.edges.entries())
    yield { id: `edge:${index}`, kind: "edge", from: edge.from, to: edge.to };
  const schema = definition.inputSchema && redactWorkflowInputSchema(definition.inputSchema);
  for (const [id, field] of Object.entries(schema?.fields ?? {}))
    yield { id, kind: "input-declaration", text: JSON.stringify(field) };
}

/** Concrete store projections; only run ID metadata is enumerated, never whole run bodies. */
export function operatorEventCollections(options: {
  events: EventStore;
  leases?: LeaseStore;
  allowsRun(principal: Principal, runId: string): Promise<boolean>;
  /** The owning live input coordinator. Without it, callback identities are owner-unavailable. */
  liveRevision?: () => string;
  liveState?: (
    target: import("@orrery/protocol").LiveDecisionTarget,
  ) => import("@orrery/protocol").LiveInputView["state"];
}): OperatorReadOptions["collections"] {
  const { events } = options;
  // An eval trial (#2465) is in no store-wide page, so on neither the phone nor its alerts.
  const trials = new EvalTrials((runId) => events.readRange(runId, { limit: 1 }));
  const trial = (runId: string) => trials.has(runId);
  // What a page over every run asks of each, while its log is unchanged (#2683).
  const listed = new RunMemo<ListedRun | undefined>(() => events);
  const asking = new RunMemo<boolean>(() => events);
  const leaseLapsed = async (id: string) => {
    const lease = await options.leases?.get(`run:${id}`);
    return !lease || lapsed(lease, options.leases?.clock?.now());
  };
  if (options.liveState && !options.liveRevision)
    throw new OrreryError("CONFIG_INVALID", "Live input projection requires an invalidation revision");
  /** The inputs still open in one run, read up to `endSeq`. */
  async function* openInputs(runId: string, endSeq: number, params: OperatorPageParams): AsyncGenerator<OperatorRow> {
    let after = -1;
    for (;;) {
      const page = await events.readRange(runId, {
        after,
        types: ["human.requested"],
        limit: 100,
        match: (e) => e.seq <= endSeq,
      });
      if (!page.length) return;
      for (const event of page) {
        after = event.seq;
        if (event.type !== "human.requested") continue;
        const p = event.payload;
        if (params.stepRunId && p.stepRunId !== params.stepRunId) continue;
        const answered = await events.readRange(runId, {
          after: event.seq,
          limit: 1,
          types: ["human.answered", "run.completed", "run.cancelled", "run.failed"],
          match: (e) => e.type !== "human.answered" || e.payload.requestId === p.requestId,
        });
        if (answered.length) continue;
        const live = p.liveDecision
          ? { runId, stepRunId: p.stepRunId, requestId: p.requestId, ...p.liveDecision }
          : undefined;
        // A legacy permission has no living invocation. Never advertise it as a durable gate.
        // Nor an agent's question (#1133): only its live turn can take the answer.
        const form = elicitationOf(p.context);
        if ((p.kind === "permission" || form) && !live) continue;
        // Two records suffice to disprove uniqueness; never hydrate the whole run.
        // Do not infer a node from question text, active workflow defaults or another step.
        const scheduled = await events.readRange(runId, {
          types: ["step.scheduled"],
          limit: 2,
          match: (e) =>
            e.type === "step.scheduled" && e.runId === runId && e.seq <= endSeq && e.payload.stepRunId === p.stepRunId,
        });
        const step = scheduled.length === 1 ? scheduled[0] : undefined;
        const nodeId =
          step?.type === "step.scheduled" && step.seq < event.seq && step.payload.nodeId
            ? step.payload.nodeId
            : undefined;
        yield {
          id: p.requestId,
          kind: p.kind,
          runId,
          stepRunId: p.stepRunId,
          requestId: p.requestId,
          ...(nodeId ? { nodeId } : {}),
          text: p.question,
          options: p.options,
          at: event.at,
          ...(live ? { live: { target: live, state: options.liveState?.(live) ?? "owner-unavailable" } } : {}),
          ...(live
            ? {}
            : {
                presentationRevision: presentationRevision({
                  runId,
                  stepRunId: p.stepRunId,
                  id: p.requestId,
                  kind: p.kind,
                  requestedAt: event.at,
                }),
              }),
          // An agent's question is answered with content that fits its form, so the form
          // is shown (as recorded, redactions included); the rest of the context is not.
          ...(form ? { form } : {}),
          omitted: ["context", "artifact-links"],
        };
      }
    }
  }
  // Of the whole log, not of what a page took of it: the answer is kept for the log as it is now,
  // which may hold a request that came after the page began. The page's own rows still end with it.
  const asks = (runId: string, revision: string) =>
    asking.at(runId, revision, async () => {
      const open = openInputs(runId, Number.MAX_SAFE_INTEGER, {} as OperatorPageParams);
      const asked = !(await open.next()).done;
      await open.return(undefined);
      return asked;
    });
  return {
    events: (p) => eventSnapshot(events, p),
    steps: (p) => eventSnapshot(events, p),
    children: (p) => eventSnapshot(events, p),
    artifacts: (p) => eventSnapshot(events, p),
    provenance: (p) => eventSnapshot(events, p),
    inputs: async (params, principal) => {
      const liveRevision = () => options.liveRevision?.() ?? "unavailable";
      if (params.runId) {
        const runId = params.runId;
        const base = await eventSnapshot(events, params);
        const endSeq = (await events.lastSeq(runId)) ?? -1;
        const revision = liveRevision();
        return {
          ...base,
          revision: `${base.revision}:${revision}`,
          currentRevision: async () => `${await base.currentRevision()}:${liveRevision()}`,
          rows: openInputs(runId, endSeq, params),
        };
      }
      // Every run the caller can see (2.84, #1882): a client credential sees its own runs' inputs.
      const visible = async () => {
        const rows = await ofEachRun(await events.listRuns(), async (id): Promise<[string, string, number][]> => {
          if (await trial(id)) return [];
          if (!(await options.allowsRun(principal, id))) return [];
          return [[id, await logRevision(events, id), (await events.lastSeq(id)) ?? -1]];
        });
        return rows.flat();
      };
      const revisionOf = (rows: [string, string, number][], live: string) =>
        createHmac("sha256", "operator-input-revision")
          .update(JSON.stringify([rows.map(([id, revision]) => [id, revision]), live]))
          .digest("hex");
      const records = await visible();
      return {
        revision: revisionOf(records, liveRevision()),
        currentRevision: async () => revisionOf(await visible(), liveRevision()),
        rows: (async function* () {
          for (const [runId, revision, endSeq] of records)
            if (await asks(runId, revision)) yield* openInputs(runId, endSeq, params);
        })(),
      };
    },
    runs: async (params, principal) => {
      const visible = async () => {
        const ids = params.runId ? [params.runId] : await events.listRuns();
        const rows = await ofEachRun(ids, async (id) => {
          if (params.runId === undefined && (await trial(id))) return [];
          if (!(await options.allowsRun(principal, id))) return [];
          const log = await logRevision(events, id);
          return [{ id, log, revision: `${log}:${options.leases ? await leaseLapsed(id) : "unknown"}` }];
        });
        return rows.flat();
      };
      const records = await visible();
      const revisionOf = (rows: { id: string; revision: string }[]) =>
        createHmac("sha256", "operator-run-revision")
          .update(JSON.stringify(rows.map(({ id, revision }) => ({ id, revision }))))
          .digest("hex");
      return {
        revision: revisionOf(records),
        currentRevision: async () => revisionOf(await visible()),
        rows: (async function* () {
          for (const { id, log } of records) {
            const run = await listed.at(id, log, () => listedRun(events, id));
            if (!run) continue;
            const { summary, waitingOn, row } = run;
            if (params.workflowId && params.workflowId !== row.workflowId) continue;
            if (params.requestId && params.requestId !== row.requestId) continue;
            const status = options.leases
              ? displayStatusForRun(summary, {
                  waitingOn,
                  leaseLapsed:
                    (summary.status === "running" || summary.status === "waiting") && (await leaseLapsed(id)),
                })
              : summary.status;
            // The 2.84 filter (#1882) matches the display status: the row's own, or, without a
            // lease store, the fold of the status the row shows with no lease to lapse.
            const shown = options.leases ? status : displayStatusForRun(summary, { waitingOn });
            if (params.status && !(params.status as readonly string[]).includes(shown)) continue;
            yield {
              ...row,
              status,
              ...(options.leases ? {} : { omitted: ["lease-derived-status"] }),
            };
          }
        })(),
      };
    },
  };
}
/** What a page of runs shows of one, but for what its lease adds. */
interface ListedRun {
  summary: ReturnType<typeof reduceRunSummary>;
  waitingOn: Extract<OrreryEvent, { type: "step.waiting" }>["payload"]["on"] | undefined;
  row: OperatorRow;
}
async function listedRun(events: EventStore, id: string): Promise<ListedRun | undefined> {
  const [first] = await events.readRange(id, { limit: 1 });
  if (first?.type !== "run.created") return undefined;
  const p = first.payload;
  const [last] = await events.readRange(id, {
    before: Number.MAX_SAFE_INTEGER,
    limit: 1,
    types: ["run.created", "run.started", "run.resumed", "run.paused", "run.completed", "run.failed", "run.cancelled"],
  });
  const [step] = await events.readRange(id, {
    before: Number.MAX_SAFE_INTEGER,
    limit: 1,
    match: (e) => e.seq > (last?.seq ?? first.seq),
    types: ["step.waiting", "step.completed", "step.failed"],
  });
  return {
    summary: reduceRunSummary([first, ...(last && last.id !== first.id ? [last] : []), ...(step ? [step] : [])]),
    waitingOn: step?.type === "step.waiting" ? step.payload.on : undefined,
    row: {
      id,
      kind: "run",
      runId: id,
      workflowId: p.workflowId,
      workflowVersion: p.workflowVersion,
      at: first.at,
      ...(p.parentRunId ? { parentRunId: p.parentRunId } : {}),
      ...(p.requestId ? { requestId: p.requestId } : {}),
      ...(p.workItemId ? { workItemId: p.workItemId } : {}),
      ...(p.provenance
        ? { configGeneration: p.provenance.configGeneration, workflowRevision: p.provenance.workflow.revision }
        : {}),
    },
  };
}
/** Whether a run's log changed, for a page over every run: without reading it where the store can tell. */
async function logRevision(events: EventStore, runId: string): Promise<string> {
  return (await events.revision?.(runId)) ?? eventRevision(events, runId);
}
async function eventRevision(events: EventStore, runId: string): Promise<string> {
  const [last] = await events.readRange(runId, { before: Number.MAX_SAFE_INTEGER, limit: 1 });
  return last ? `${last.id}:${last.seq}` : "empty";
}

/** One step of a run, as identity, status and time: nothing a step read, said or failed with. */
export interface RunStepIndexRow {
  stepRunId: string;
  nodeId: string;
  status: DisplayStatus;
  updatedAt: string;
}
/** One artifact a run recorded, as a reference: never its name, its path or its body. */
export interface RunArtifactIndexRow {
  artifactId: string;
  stepRunId: string;
  mediaType: string;
  version: number;
  contentHash?: string;
}
export interface RunDetailIndex {
  /** The run's last event when the index was read: its position and its time. */
  observedSeq: number;
  updatedAt: string;
  /** In the order the steps were scheduled. The most recently changed, when there are too many. */
  steps: RunStepIndexRow[];
  stepsTruncated: boolean;
  /** In the order they were recorded. The latest, when there are too many. */
  artifacts: RunArtifactIndexRow[];
  artifactsTruncated: boolean;
}

/** A run's last event, as its position and time. `undefined` for a run with no log. */
export async function runHead(
  events: EventStore,
  runId: string,
): Promise<{ observedSeq: number; updatedAt: string } | undefined> {
  const [last] = await events.readRange(runId, { before: Number.MAX_SAFE_INTEGER, limit: 1 });
  return last ? { observedSeq: last.seq, updatedAt: last.at } : undefined;
}

const STEP_INDEX_TYPES = [
  "step.scheduled",
  "step.started",
  "step.waiting",
  "step.completed",
  "step.failed",
  "step.cancelled",
  "step.skipped",
  "artifact.recorded",
] as const;

/**
 * The step and artifact index of one run for the mobile read facade (#472): at most `limit` of
 * each, folded from bounded store pages of the step lifecycle and `artifact.recorded` events up
 * to the run's last event at the time of the call. It copies identifiers, a media type and
 * times, and folds each step's status with the protocol's one mapping. A step's inputs, result,
 * error, waiting detail and skip reason, and an artifact's name, kind, path and data, are never
 * read into it.
 */
export async function runDetailIndex(
  events: EventStore,
  runId: string,
  limit: number,
): Promise<RunDetailIndex | undefined> {
  const head = await runHead(events, runId);
  if (!head) return undefined;
  const steps = new Map<string, { nodeId: string; status: StepStatus; waitingOn?: string; updatedAt: string }>();
  const artifacts: RunArtifactIndexRow[] = [];
  let artifactsTruncated = false;
  let after = -1;
  for (;;) {
    const page = await events.readRange(runId, {
      after,
      limit: 100,
      types: [...STEP_INDEX_TYPES],
      match: (e) => e.seq <= head.observedSeq,
    });
    if (!page.length) break;
    for (const event of page) {
      after = event.seq;
      if (event.type === "artifact.recorded") {
        const a = event.payload.artifact;
        artifacts.push({
          artifactId: a.id,
          stepRunId: event.payload.stepRunId,
          mediaType: a.mediaType,
          version: a.version,
          ...(a.contentHash !== undefined ? { contentHash: a.contentHash } : {}),
        });
        if (artifacts.length > limit) {
          artifacts.shift();
          artifactsTruncated = true;
        }
        continue;
      }
      if (event.type === "step.scheduled") {
        steps.set(event.payload.stepRunId, {
          nodeId: event.payload.nodeId,
          status: "scheduled",
          updatedAt: event.at,
        });
        continue;
      }
      // Some events carry an optional step id (main's later event types): without one, no step.
      const stepRunId = "stepRunId" in event.payload ? event.payload.stepRunId : undefined;
      const step = stepRunId ? steps.get(stepRunId) : undefined;
      if (!step) continue;
      delete step.waitingOn;
      step.updatedAt = event.at;
      switch (event.type) {
        case "step.started":
          step.status = "running";
          break;
        case "step.waiting":
          step.status = "waiting";
          step.waitingOn = event.payload.on;
          break;
        case "step.completed":
          step.status = "completed";
          break;
        case "step.failed":
          step.status = "failed";
          break;
        case "step.cancelled":
          step.status = "cancelled";
          break;
        case "step.skipped":
          step.status = "skipped";
          break;
        default:
          break;
      }
    }
  }
  const all = [...steps].map(([stepRunId, step], order) => ({ stepRunId, order, ...step }));
  const kept =
    all.length > limit
      ? [...all]
          .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || b.order - a.order)
          .slice(0, limit)
          .sort((a, b) => a.order - b.order)
      : all;
  return {
    ...head,
    steps: kept.map((step) => ({
      stepRunId: step.stepRunId,
      nodeId: step.nodeId,
      status: displayStatusForStep(step),
      updatedAt: step.updatedAt,
    })),
    stepsTruncated: all.length > limit,
    artifacts,
    artifactsTruncated,
  };
}

/** All choices in a page come from the same immutable generation; no executable config escapes. */
export function operatorGenerationCollections(
  generations: ConfigurationGenerations,
): OperatorReadOptions["collections"] {
  return {
    workflows: async (params) => {
      const generation = generations.current;
      return {
        revision: generation.snapshot.id,
        currentRevision: async () => generations.current.snapshot.id,
        rows: (async function* () {
          for (const wf of generation.snapshot.workflows)
            if (!params.workflowId || params.workflowId === wf.id)
              yield {
                id: wf.id,
                kind: "workflow",
                workflowId: wf.id,
                workflowVersion: wf.version,
                workflowRevision: wf.revision,
                configGeneration: generation.snapshot.id,
              };
        })(),
      };
    },
    graph: async (params) => {
      const generation = generations.current;
      const def = generation.snapshot.workflowDefinitions?.find(
        (d) => d.id === params.workflowId && (!params.workflowVersion || d.version === params.workflowVersion),
      );
      if (!def)
        throw new OrreryError(
          "WORKFLOW_VERSION_NOT_FOUND",
          "Selected workflow is not available in the active generation",
        );
      return {
        revision: generation.snapshot.id,
        currentRevision: async () => generations.current.snapshot.id,
        rows: workflowRows(def),
      };
    },
    choices: async (_params, principal) => {
      const generation = generations.current;
      return {
        revision: generation.snapshot.id,
        currentRevision: async () => generations.current.snapshot.id,
        rows: (async function* () {
          for (const agent of generation.agents.listAgents()) {
            yield { id: agent.id, kind: "agent", agentId: agent.id, configGeneration: generation.snapshot.id };
            for (const [index, model] of (agent.models ?? []).entries())
              yield {
                id: `${agent.id}:model:${index}`,
                kind: "model",
                agentId: agent.id,
                modelId: model.id,
                source: "declared",
                configGeneration: generation.snapshot.id,
              };
          }
          const configuredRoles = generation.agents.listRoles();
          const roles = new Set([
            ...Object.keys(configuredRoles),
            ...generation.agents.listAgents().flatMap((agent) => agent.roles),
          ]);
          for (const role of roles)
            yield {
              id: role,
              kind: "role",
              agentId: generation.agents.resolve({ role }).agent.id,
              source: Object.hasOwn(configuredRoles, role) ? "configuration" : "agent.roles",
              configGeneration: generation.snapshot.id,
            };
          for (const template of generation.snapshot.templates)
            yield {
              id: template.id,
              kind: "template",
              templateId: template.id,
              configGeneration: generation.snapshot.id,
            };
          for (const pack of generation.templates.packs())
            yield {
              id: pack,
              kind: "template-pack",
              templatePack: pack,
              configGeneration: generation.snapshot.id,
            };
          for (const workflow of generation.snapshot.workflows)
            if (holds(principal, "workflows.read") && workflowAllowed(principal.scope, workflow.id))
              yield {
                id: workflow.id,
                kind: "item-workflow",
                workflowId: workflow.id,
                workflowVersion: workflow.version,
                workflowRevision: workflow.revision,
                source: workflow.id === generation.snapshot.config.program.itemWorkflow ? "configuration" : "available",
                configGeneration: generation.snapshot.id,
              };
        })(),
      };
    },
  };
}

/** Request/work-item links discovered from public run headers, not whole document dumps. */
export function operatorLinkedDocumentCollections(options: {
  events: EventStore;
  requests: import("@orrery/store").DocumentStore<import("@orrery/core").Request>;
  items: import("@orrery/store").DocumentStore<import("@orrery/core").WorkItem>;
}): OperatorReadOptions["collections"] {
  const open = async (params: OperatorPageParams): Promise<OperatorSnapshot> => {
    const documents = params.collection === "requests" ? options.requests : options.items;
    const index = async () => {
      const ids = new Set<string>();
      if (params.collection === "requests" && params.requestId) ids.add(params.requestId);
      else
        for (const runId of params.runId ? [params.runId] : await options.events.listRuns()) {
          const [first] = await options.events.readRange(runId, { limit: 1 });
          if (first?.type !== "run.created") continue;
          if (params.runId === undefined && first.payload.evalTrial) continue;
          if (params.requestId && params.requestId !== first.payload.requestId) continue;
          const id = params.collection === "requests" ? first.payload.requestId : first.payload.workItemId;
          if (id) ids.add(id);
        }
      const revisions: [string, string][] = [];
      for (const id of ids) {
        const doc = await documents.get(id);
        if (doc) revisions.push([id, doc.updatedAt]);
      }
      return revisions;
    };
    const records = await index();
    const digest = (rows: [string, string][]) =>
      createHmac("sha256", "operator-document-revision").update(JSON.stringify(rows)).digest("hex");
    return {
      revision: digest(records),
      currentRevision: async () => digest(await index()),
      rows: (async function* () {
        for (const [id] of records) {
          const doc = await documents.get(id);
          if (!doc) continue;
          yield {
            id,
            kind: params.collection === "requests" ? "request" : "work-item",
            status: doc.status,
            ...("programRunId" in doc && doc.programRunId ? { runId: doc.programRunId } : {}),
            ...("runId" in doc && doc.runId ? { runId: doc.runId } : {}),
            ...("requestId" in doc ? { requestId: doc.requestId } : {}),
            at: doc.updatedAt,
            omitted: ["body", "title", "paths", "unlinked-documents"],
          };
        }
      })(),
    };
  };
  return { requests: open, items: open };
}

/** Resolve exactly the workflow pinned by an authorized run, even after active config changes. */
export function operatorPinnedGraph(options: {
  events: EventStore;
  definitionFor(workflowId: string, version: string, stored: boolean): Promise<WorkflowDefinition>;
  active?: NonNullable<OperatorReadOptions["collections"]["graph"]>;
}): NonNullable<OperatorReadOptions["collections"]["graph"]> {
  return async (params, principal) => {
    if (!params.runId) {
      if (!options.active) throw unsupported();
      return options.active(params, principal);
    }
    const [first] = await options.events.readRange(params.runId, { limit: 1 });
    if (first?.type !== "run.created") throw new OrreryError("RUN_NOT_FOUND", "Run is unavailable");
    const p = first.payload;
    if (!workflowAllowed(principal.scope, p.workflowId))
      throw new OrreryError("WORKFLOW_NOT_FOUND", "Workflow is unavailable");
    if (
      (params.workflowId && params.workflowId !== p.workflowId) ||
      (params.workflowVersion && params.workflowVersion !== p.workflowVersion)
    )
      throw new OrreryError("WORKFLOW_VERSION_NOT_FOUND", "Selection differs from the run's pinned workflow");
    const definition = await options.definitionFor(p.workflowId, p.workflowVersion, p.workflowStored ?? false);
    const revision = `${first.id}:${p.provenance?.workflow.revision ?? p.workflowVersion}`;
    return {
      revision,
      currentRevision: async () => {
        const [current] = await options.events.readRange(params.runId!, { limit: 1 });
        return current?.id === first.id ? revision : "changed";
      },
      rows: workflowRows(definition),
    };
  };
}
