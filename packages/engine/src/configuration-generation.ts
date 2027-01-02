/** Immutable launch generations. Persistence uses the existing protected execution store. */
import { collaborationChecker } from "./peers/collaboration.js";
import { capabilityChecker } from "./capabilities.js";
import type { StartProblem } from "./configuration-start.js";
import { randomUUID } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import { z } from "zod";
import { AgentRegistry } from "@orrery/agents";
import {
  AgentSpecSchema,
  EVAL_GIVEN_NODE,
  OrreryConfigSchema,
  OrreryError,
  PromptTemplateSchema,
  TemplateRegistry,
  WorkflowRegistry,
  WorkflowDefinitionSchema,
  daemonHooks,
  hookLoadIssues,
  validateWorkflow,
  workflowHooks,
  validateWorkflowInputs,
  type OneOffCheckContext,
  type OrreryConfig,
  type PromptTemplate,
  type RunCoordinator,
  type WorkflowDefinition,
} from "@orrery/core";
import type { WorkflowVersionStore } from "@orrery/store";
import { workflowRevision, type StartRunOptions } from "./orchestrator.js";
import type { NodeExecutorRegistry } from "./executors/types.js";
import { PluginRestorationRecordsSchema, pluginRestorationRefusal, type PluginRestorationRecord } from "./plugin.js";

export interface LaunchSelection {
  purpose: "workflow" | "request";
  workflowId?: string;
  workflowVersion?: string;
  expectedWorkflowRevision?: string;
  expectedConfigGeneration?: string;
  /**
   * `expectedConfigGeneration` may be from before a restart of this daemon, when nothing it recorded
   * changed (#2677). Only for a start the coordinator proposed and a person approved: anyone else names
   * the generation they read from this daemon, and is refused one that is not in use.
   */
  acrossRestart?: boolean;
}
/**
 * Whether this daemon's own coordinator makes a start, for an action a person approved: what
 * `LaunchSelection.acrossRestart` is for. Only the daemon records `verified`, never a caller.
 */
export const byOwnCoordinator = (coordinator: RunCoordinator | undefined): boolean =>
  coordinator?.attribution === "verified";
export type BoundLaunchOptions = Omit<
  StartRunOptions,
  "workflowId" | "workflowVersion" | "expectedWorkflowRevision" | "inline" | "unrecorded"
>;
export interface CapturedLaunch {
  readonly requestAdmissionCorrelation: true;
  readonly admissionRunIds?: true;
  readonly generationId: string;
  readonly workflow: Readonly<{ id: string; version: string; revision: string }>;
  /** Resolves to what admission pinned: for a `gitRef`, the object it named when checked (#883). */
  validateStartRun(options: BoundLaunchOptions): Promise<LaunchCheck | void>;
  startRun(options: BoundLaunchOptions): Promise<string>;
}
export interface LaunchCheck {
  gitRefObject?: string;
}
export type CaptureLaunch = (selection: LaunchSelection) => Promise<CapturedLaunch>;
/** Trusted recovery only: values must come from the authorized, durable Request admission. */
export interface RecordedRequestLaunch {
  requestId: string;
  generationId: string;
  workflow: { id: string; version: string; revision: string };
}
export type RestoreLaunch = (recorded: RecordedRequestLaunch) => Promise<CapturedLaunch>;

const WorkflowIdentitySchema = z.object({ id: z.string(), version: z.string(), revision: z.string() });
export const GenerationSnapshotSchema = z.object({
  id: z.string(),
  savedRevision: z.string(),
  config: OrreryConfigSchema,
  workflows: z.array(WorkflowIdentitySchema),
  /** Protected definitions avoid reserving every loaded version merely by booting. */
  workflowDefinitions: z.array(WorkflowDefinitionSchema).optional(),
  templates: z.array(PromptTemplateSchema),
  workspaceInputs: z.object({ configDir: z.string(), keplerTaskDir: z.string().optional() }).optional(),
  runtimeBinding: z.string().optional(),
  runtimeFingerprint: z.string().optional(),
  runtimeBootstrapBound: z.boolean().optional(),
  runtimeHosts: z.array(z.string()).optional(),
  effectiveAgents: z.array(AgentSpecSchema).optional(),
  effectiveRoles: z.record(z.string(), z.string()).optional(),
  /** Protected inputs only. No descriptor fields are included in public provenance. */
  pluginRestoration: PluginRestorationRecordsSchema.optional(),
});
export type GenerationSnapshot = z.infer<typeof GenerationSnapshotSchema>;
export interface GenerationStore {
  getGeneration(id: string): Promise<unknown>;
  putGeneration(id: string, snapshot: GenerationSnapshot): Promise<void>;
}
export interface GenerationAssets {
  executors?: NodeExecutorRegistry;
  pluginRestoration?: PluginRestorationRecord[];
  /** Resolved built-in provider inputs, kept only in the protected generation. */
  workspaceInputs?: { configDir: string; keplerTaskDir?: string };
  /** Executable plugin hosts are held by this provider, never written to the snapshot. */
  agents?: AgentRegistry;
  /**
   * The trusted loader's digest of the executable runtime behind `agents` (plugin modules,
   * plugin-supplied ports). A later provider stands in for this one's hosts only when its own
   * boot reports the same digest; absent, plugin-bound material never outlives this provider.
   */
  runtimeFingerprint?: string;
  /** Current executable mutations must also reject older unbound generations. */
  runtimeBootstrapBound?: boolean;
  workflows: WorkflowDefinition[];
  templates: PromptTemplate[];
}
export interface GenerationMaterial {
  readonly snapshot: GenerationSnapshot;
  readonly agents: AgentRegistry;
  readonly workflows: WorkflowRegistry;
  readonly templates: TemplateRegistry;
  readonly executors?: NodeExecutorRegistry;
}
/** The integration binds these operations to the existing orchestrator, never to an RPC caller. */
export interface GenerationAdmission {
  validateStartRun(options: StartRunOptions, generation: GenerationMaterial): Promise<unknown>;
  startRun(options: StartRunOptions, generation: GenerationMaterial): Promise<string>;
}
export interface GenerationStatus {
  savedRevision: string;
  activeGeneration: string;
  activeRevision: string;
  state: "active" | "pending" | "restart-required" | "invalid";
  restartRequired: string[];
}
export interface GenerationApplyResult {
  outcome: "applied" | "unchanged" | "validated" | "restart-required" | "invalid";
  status: GenerationStatus;
  validation: { errors: { path: string; message: string }[] };
}

/**
 * Exhaustive allow-list. Every other setting, including newly introduced ones, requires restart.
 * `hooks` (#1933): an edit makes a new generation that new runs use; admitted runs keep theirs.
 */
export const RELOADABLE_CONFIG_FIELDS = ["roles", "program", "workflows", "templates", "hooks"] as const;
export function restartRequired(active: unknown, candidate: unknown): string[] {
  const before = record(active),
    after = record(candidate);
  return [...new Set([...Object.keys(before), ...Object.keys(after)])]
    .filter((key) => !RELOADABLE_CONFIG_FIELDS.some((field) => field === key))
    .filter((key) => !isDeepStrictEqual(before[key], after[key]))
    .sort();
}
function record(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}
function frozen<T>(value: T): T {
  if (value && typeof value === "object") {
    for (const item of Object.values(value)) frozen(item);
    Object.freeze(value);
  }
  return value;
}
const unavailable = () => new OrreryError("RUN_STATE", "recorded configuration generation is missing or invalid");

export class ConfigurationGenerations {
  private active: GenerationMaterial | undefined;
  private boot: GenerationSnapshot | undefined;
  private readonly runtimeBindings = new Map<string, AgentRegistry>();
  private readonly runtimeExecutors = new Map<string, NodeExecutorRegistry>();
  private readonly listeners = new Set<(status: GenerationStatus, workflows: WorkflowChange[]) => void>();
  constructor(
    private readonly options: {
      store: GenerationStore;
      workflows: WorkflowVersionStore;
      loadAssets(config: OrreryConfig): Promise<GenerationAssets>;
      admission: GenerationAdmission;
      validateCustomNode?: NonNullable<Parameters<typeof validateWorkflow>[1]>["validateCustomNode"];
      /**
       * The node types the runtime has executors for when a generation carries none of its own
       * (no plugins), as `validateCustomNode` stands in for its checks (#1376).
       */
      nodeTypes?: () => readonly string[];
      /** What would stop a daemon from starting with a configuration (#2603); absent, nothing is checked. */
      startProblem?: (config: OrreryConfig) => Promise<StartProblem | undefined>;
      /** Trusted loader: isolated candidate, only recorded non-secret inputs, never current registrations. */
      restorePluginExecutors?: (snapshot: GenerationSnapshot) => Promise<NodeExecutorRegistry>;
    },
  ) {}

  /** Boot adopts the saved config. Old runs restore their own recorded generation, never this one. */
  async initialize(config: OrreryConfig, savedRevision: string, assets?: GenerationAssets): Promise<void> {
    if (this.active) throw new OrreryError("CONFIG_INVALID", "configuration generations are already initialized");
    const material = await this.prepare(
      OrreryConfigSchema.parse(OrreryConfigSchema.parse(config)),
      savedRevision,
      assets,
      false,
    );
    await this.persist(material);
    this.active = material;
    this.boot = material.snapshot;
  }
  effectiveConfig(): OrreryConfig {
    return this.current.snapshot.config;
  }
  get current(): GenerationMaterial {
    if (!this.active) throw unavailable();
    return this.active;
  }
  /**
   * What a workflow draft is validated against (#180): the active generation's templates,
   * workflows and agents, and the node executors that validate custom node types - the same
   * checks `prepare` runs before a generation is activated, so a draft that validates clean
   * here is one publication will accept. A one-off workflow (#2442) is checked with it too, and
   * needs the published workflows themselves.
   */
  validationContext(
    material: GenerationMaterial = this.current,
  ): NonNullable<Parameters<typeof validateWorkflow>[1]> & OneOffCheckContext {
    const custom = this.options.validateCustomNode;
    const executors = material.executors;
    return {
      hasTemplate: (id) => material.templates.has(id),
      hasWorkflow: (id) => material.workflows.has(id),
      workflow: (id) => (material.workflows.has(id) ? material.workflows.get(id) : undefined),
      hasAgent: (selector) => material.agents.canResolve(selector),
      checkCapabilities: capabilityChecker(material.agents),
      checkCollaboration: collaborationChecker(material.snapshot.config.collaboration),
      ...(custom
        ? { validateCustomNode: custom }
        : executors
          ? { validateCustomNode: (node) => executors.validateNode(node) }
          : {}),
    };
  }
  /**
   * The `custom:*` node types the active generation can run (#1376): what the workflow editor
   * offers beside the built-in nine. A generation's own executors (its plugins') when it has
   * them, else the runtime's, the same fallback a step's executor takes.
   */
  customNodeTypes(): string[] {
    const types = this.current.executors?.types() ?? this.options.nodeTypes?.() ?? [];
    // One is Orrery's own, and refused in any workflow a person writes (#2472).
    return types.filter((type) => type.startsWith("custom:") && type !== EVAL_GIVEN_NODE).sort();
  }
  onChange(listener: (status: GenerationStatus, workflows: WorkflowChange[]) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
  status(raw: unknown, savedRevision: string): GenerationStatus {
    const active = this.current.snapshot;
    const first = OrreryConfigSchema.safeParse(raw);
    const parsed = first.success ? OrreryConfigSchema.safeParse(first.data) : first;
    // Check unknown keys too: Zod intentionally strips these, but apply must not silently accept them.
    const extra = first.success ? unknownFields(raw, first.data) : [];
    const restart = parsed.success ? [...restartRequired(active.config, parsed.data), ...extra].sort() : [];
    return {
      savedRevision,
      activeGeneration: active.id,
      activeRevision: active.savedRevision,
      state: !parsed.success
        ? "invalid"
        : restart.length
          ? "restart-required"
          : savedRevision === active.savedRevision
            ? "active"
            : "pending",
      restartRequired: restart,
    };
  }
  /**
   * Why a daemon could not start with this candidate, for a save that waits for a restart (#2603). A change that
   * applies without one is checked by `apply`, and undefined here.
   */
  async restartProblem(raw: unknown): Promise<StartProblem | undefined> {
    const parsed = OrreryConfigSchema.safeParse(raw);
    if (!parsed.success || !this.options.startProblem) return undefined;
    if (!this.status(raw, "").restartRequired.length && !parsed.data.plugins.length) return undefined;
    return this.options.startProblem(OrreryConfigSchema.parse(parsed.data));
  }
  /** Called under the config file writer's lock; recheck() also detects noncooperating external edits. */
  async apply(
    raw: unknown,
    savedRevision: string,
    expectedGeneration: string,
    validateOnly: boolean,
    recheck: () => Promise<void>,
  ): Promise<GenerationApplyResult> {
    const previous = this.current;
    if (previous.snapshot.id !== expectedGeneration)
      throw new OrreryError("CONFIG_STALE", "active configuration changed; refresh before applying");
    const status = this.status(raw, savedRevision);
    const errors: { path: string; message: string }[] = [];
    const result = (outcome: GenerationApplyResult["outcome"]): GenerationApplyResult => ({
      outcome,
      status,
      validation: { errors },
    });
    const first = OrreryConfigSchema.safeParse(raw);
    const parsed = first.success ? OrreryConfigSchema.safeParse(first.data) : first;
    if (!parsed.success) {
      errors.push(
        ...parsed.error.issues.map((issue) => ({ path: issue.path.join("."), message: "invalid configuration value" })),
      );
      return result("invalid");
    }
    if (parsed.data.plugins.length && !status.restartRequired.length) {
      status.state = "restart-required";
      status.restartRequired = ["plugins"];
    }
    if (status.restartRequired.length) {
      const problem = await this.options.startProblem?.(parsed.data);
      if (problem) errors.push(problem);
      return result(problem ? "invalid" : "restart-required");
    }
    let candidate: GenerationMaterial;
    try {
      candidate = await this.prepare(parsed.data, savedRevision);
      for (const field of ["workflow", "itemWorkflow"] as const) {
        const value = parsed.data.program[field];
        if (
          (value !== previous.snapshot.config.program[field] || previous.workflows.has(value)) &&
          !candidate.workflows.has(value)
        )
          candidateInvalid(`program.${field}`, "selected workflow is not registered");
      }
    } catch (error) {
      // Parsers and plugins can include source bytes in errors. Never send those over apply.
      const safe = CandidateIssueSchema.safeParse(
        error instanceof OrreryError ? error.details?.generationValidation : undefined,
      );
      errors.push(
        safe.success
          ? safe.data
          : {
              path: "workflows",
              message: "candidate assets could not be loaded; inspect their syntax and references",
            },
      );
      return result("invalid");
    }
    await recheck();
    if (this.current !== previous)
      throw new OrreryError("CONFIG_STALE", "active configuration changed; refresh before applying");
    if (validateOnly) return result("validated");
    if (isDeepStrictEqual({ ...candidate.snapshot, id: "" }, { ...previous.snapshot, id: "" }))
      return result("unchanged");
    await this.persist(candidate);
    await recheck();
    if (this.current !== previous)
      throw new OrreryError("CONFIG_STALE", "active configuration changed; refresh before applying");
    this.active = candidate; // The only activation point; no await between compare and swap.
    const applied = this.status(raw, savedRevision);
    for (const listener of this.listeners) {
      try {
        listener(applied, workflowChanges(previous.snapshot, candidate.snapshot));
      } catch {
        /* observers cannot undo activation */
      }
    }
    return { outcome: "applied", status: applied, validation: { errors: [] } };
  }

  readonly captureLaunch = async (
    selection: LaunchSelection,
  ): Promise<import("./direct-admission.js").DirectCapturedLaunch> => {
    selection = { ...selection };
    const material = this.current; // Capture before the first await.
    const expected = selection.expectedConfigGeneration;
    if (
      expected !== undefined &&
      expected !== material.snapshot.id &&
      !(selection.acrossRestart && (await this.unchangedSince(expected, material)))
    )
      throw new OrreryError("CONFIG_STALE", "active configuration changed; refresh before launching");
    return this.captureMaterial(selection, material);
  };

  /**
   * Whether `material` is the recorded generation `id` under another id (#2677): every start of the
   * daemon makes a new generation, so a start proposed before a restart names one that is gone while
   * the configuration is the same. Everything recorded has to match but the ids this process drew, and
   * a runtime it did not draw itself has to have been reported as the same one. The launch is captured
   * from `material` either way: the old generation is only compared, never run.
   */
  private async unchangedSince(id: string, material: GenerationMaterial): Promise<boolean> {
    const recorded = GenerationSnapshotSchema.safeParse(await this.options.store.getGeneration(id).catch(() => null));
    if (!recorded.success || recorded.data.id !== id) return false;
    const before = recorded.data;
    // As a store returns it, so that what JSON drops is absent from both.
    const now = GenerationSnapshotSchema.parse(JSON.parse(JSON.stringify(material.snapshot)));
    if (before.runtimeBinding !== now.runtimeBinding && !(before.runtimeBinding && before.runtimeFingerprint))
      return false;
    return isDeepStrictEqual({ ...before, id: "", runtimeBinding: "" }, { ...now, id: "", runtimeBinding: "" });
  }

  /** Distinct from fresh capture: never expose historical selection directly to RPC callers. */
  readonly restoreLaunch: RestoreLaunch = async (recorded) => {
    recorded = structuredClone(recorded);
    if (!recorded.requestId) throw unavailable();
    const material = await this.restore(recorded.generationId);
    return this.captureMaterial(
      {
        purpose: "request",
        workflowId: recorded.workflow.id,
        workflowVersion: recorded.workflow.version,
        expectedWorkflowRevision: recorded.workflow.revision,
      },
      material,
      recorded.requestId,
    );
  };

  readonly restoreDirectLaunch = async (
    recorded: import("./direct-admission.js").RecordedDirectLaunch,
  ): Promise<import("./direct-admission.js").DirectCapturedLaunch> => {
    const material = await this.restore(recorded.generationId);
    return this.captureMaterial(
      {
        purpose: "workflow",
        workflowId: recorded.workflow.id,
        workflowVersion: recorded.workflow.version,
        expectedWorkflowRevision: recorded.workflow.revision,
      },
      material,
    );
  };

  /**
   * Capture a launch of a workflow Orrery itself writes and no configuration lists (#2472), from the
   * configuration in use. Nothing is recorded, so this launch only checks: record the definition in
   * the workflow-version store, then start it by its identity with `restoreDirectLaunch`.
   */
  async captureUnlisted(write: (material: GenerationMaterial) => WorkflowDefinition): Promise<{
    definition: WorkflowDefinition;
    launch: Pick<CapturedLaunch, "generationId" | "workflow" | "validateStartRun">;
  }> {
    const material = this.current; // Capture before the first await.
    const definition = write(material);
    const launch = await this.captureMaterial(
      { purpose: "workflow", workflowId: definition.id, workflowVersion: definition.version },
      material,
      undefined,
      definition,
    );
    return { definition, launch };
  }

  private async captureMaterial(
    selection: LaunchSelection,
    material: GenerationMaterial,
    recordedRequestId?: string,
    unrecorded?: WorkflowDefinition,
  ): Promise<import("./direct-admission.js").DirectCapturedLaunch> {
    const id =
      selection.workflowId ?? (selection.purpose === "request" ? material.snapshot.config.program.workflow : undefined);
    if (!id) throw new OrreryError("WORKFLOW_NOT_FOUND", "workflow launch requires a workflow id");
    const live = material.workflows.has(id) ? material.workflows.get(id) : undefined;
    const definition =
      unrecorded ??
      (selection.workflowVersion === undefined
        ? live
        : ((await this.options.workflows.get(id, selection.workflowVersion)) ??
          (live?.version === selection.workflowVersion ? live : undefined)));
    if (!definition) throw new OrreryError("WORKFLOW_VERSION_NOT_FOUND", "selected workflow version is unavailable");
    if (selection.workflowVersion === undefined) {
      const kept = await this.options.workflows.get(definition.id, definition.version);
      if (kept && workflowRevision(kept) !== workflowRevision(definition))
        throw new OrreryError("WORKFLOW_INVALID", "recorded workflow version has different content; bump its version");
    }
    const workflow = frozen({ id: definition.id, version: definition.version, revision: workflowRevision(definition) });
    if (selection.expectedWorkflowRevision !== undefined && selection.expectedWorkflowRevision !== workflow.revision)
      throw new OrreryError("WORKFLOW_INVALID", "workflow changed; validate inputs again before launching");
    // Explicit whitelist prevents JavaScript callers from smuggling inline/workflow/generation substitutions.
    const bound = (options: BoundLaunchOptions): StartRunOptions => {
      if (recordedRequestId && options.requestId !== undefined && options.requestId !== recordedRequestId)
        throw new OrreryError("RUN_STATE", "recovery Request differs from recorded admission");
      const {
        actor,
        workspace,
        workItemId,
        parentRunId,
        parentStepRunId,
        overrides,
        requestAdmissionId,
        directAdmissionId,
        admissionRunId,
        origin,
        coordinator,
        collaboration,
        evalTrial,
        oneOff,
        turnLimit,
        gitRef,
        gitRefObject,
        allowedGitRef,
        baseCommit,
        sensitiveVars,
        protectedValues,
      } = options;
      const requestId = recordedRequestId ?? options.requestId;
      const vars =
        selection.purpose === "request" &&
        (definition.inputSchema?.unknown !== "reject" ||
          Object.hasOwn(definition.inputSchema.fields, "itemWorkflow") ||
          Object.hasOwn(definition.vars, "itemWorkflow"))
          ? { itemWorkflow: material.snapshot.config.program.itemWorkflow, ...options.vars }
          : options.vars;
      // Strict Request input diagnostics precede lookup in the captured item-workflow registry.
      if (selection.purpose === "request") {
        const { validation } = validateWorkflowInputs(definition, vars ?? {});
        if (!validation.ok)
          throw new OrreryError("WORKFLOW_INPUT_INVALID", `workflow '${definition.id}' inputs are invalid`, {
            errors: validation.errors,
            warnings: validation.warnings,
          });
      }
      const itemWorkflow =
        overrides?.itemWorkflow ??
        vars?.itemWorkflow ??
        definition.vars.itemWorkflow ??
        definition.inputSchema?.fields.itemWorkflow?.default;
      if (
        selection.purpose === "request" &&
        typeof itemWorkflow === "string" &&
        itemWorkflow.length > 0 &&
        !material.workflows.has(itemWorkflow)
      )
        throw new OrreryError("WORKFLOW_NOT_FOUND", "Selected item workflow is unavailable");
      return {
        workflowId: workflow.id,
        workflowVersion: workflow.version,
        expectedWorkflowRevision: workflow.revision,
        ...(unrecorded ? { unrecorded } : {}),
        ...(actor ? { actor } : {}),
        ...(vars ? { vars: structuredClone(vars) } : {}),
        ...(vars && vars !== options.vars && !Object.hasOwn(options.vars ?? {}, "itemWorkflow")
          ? { itemWorkflowSource: "config.program.itemWorkflow" as const }
          : {}),
        ...(workspace ? { workspace: structuredClone(workspace) } : {}),
        ...(requestId ? { requestId } : {}),
        ...(requestAdmissionId ? { requestAdmissionId } : {}),
        ...(directAdmissionId ? { directAdmissionId } : {}),
        ...(admissionRunId ? { admissionRunId } : {}),
        ...(workItemId ? { workItemId } : {}),
        ...(parentRunId ? { parentRunId } : {}),
        ...(parentStepRunId ? { parentStepRunId } : {}),
        ...(overrides ? { overrides: structuredClone(overrides) } : {}),
        ...(origin ? { origin: structuredClone(origin) } : {}),
        ...(coordinator ? { coordinator: structuredClone(coordinator) } : {}),
        ...(collaboration ? { collaboration: structuredClone(collaboration) } : {}),
        ...(evalTrial ? { evalTrial: { ...evalTrial } } : {}),
        ...(oneOff ? { oneOff: { ...oneOff } } : {}),
        ...(turnLimit ? { turnLimit: { ...turnLimit } } : {}),
        ...(gitRef !== undefined ? { gitRef } : {}),
        ...(gitRefObject !== undefined ? { gitRefObject } : {}),
        ...(allowedGitRef !== undefined
          ? { allowedGitRef: { ref: allowedGitRef.ref, object: allowedGitRef.object } }
          : {}),
        ...(baseCommit !== undefined ? { baseCommit } : {}),
        ...(sensitiveVars?.length ? { sensitiveVars: [...sensitiveVars] } : {}),
        ...(protectedValues?.length ? { protectedValues: [...protectedValues] } : {}),
      };
    };
    return Object.freeze({
      requestAdmissionCorrelation: true as const,
      admissionRunIds: true as const,
      generationId: material.snapshot.id,
      workflow,
      validateStartRun: async (options: BoundLaunchOptions): Promise<LaunchCheck> => {
        const checked = await this.options.admission.validateStartRun(bound(options), material);
        const pin = (checked as { gitRefObject?: unknown } | undefined)?.gitRefObject;
        return typeof pin === "string" ? { gitRefObject: pin } : {};
      },
      startRun: async (options: BoundLaunchOptions) => this.options.admission.startRun(bound(options), material),
    });
  }

  /** No fallback to current. Validate protected definitions, or legacy version-store pins, on each restore. */
  async restore(id: string): Promise<GenerationMaterial> {
    const parsed = GenerationSnapshotSchema.safeParse(await this.options.store.getGeneration(id));
    if (!parsed.success || parsed.data.id !== id) throw unavailable();
    const recorded = parsed.data.workflowDefinitions;
    if (recorded && recorded.length !== parsed.data.workflows.length) throw unavailable();
    const definitions = await Promise.all(
      parsed.data.workflows.map(async (identity, index) => {
        const def = recorded?.[index] ?? (await this.options.workflows.get(identity.id, identity.version));
        if (
          !def ||
          def.id !== identity.id ||
          def.version !== identity.version ||
          workflowRevision(def) !== identity.revision
        )
          throw unavailable();
        return def;
      }),
    );
    if (new Set(definitions.map((def) => def.id)).size !== definitions.length) throw unavailable();
    const snapshot = parsed.data;
    let executors: NodeExecutorRegistry | undefined;
    if (snapshot.pluginRestoration && !this.runtimeBindings.has(snapshot.runtimeBinding!)) {
      // A partially validated descriptor must never reach a restoration factory.
      if (
        !snapshot.runtimeBinding ||
        !snapshot.effectiveAgents ||
        !snapshot.effectiveRoles ||
        snapshot.runtimeHosts?.length !== snapshot.config.hosts.length ||
        !isDeepStrictEqual([...snapshot.runtimeHosts].sort(), snapshot.config.hosts.map((host) => host.id).sort()) ||
        !isDeepStrictEqual(
          snapshot.pluginRestoration.map((record) => record.spec),
          snapshot.config.plugins,
        ) ||
        !this.options.restorePluginExecutors
      )
        throw unavailable();
      executors = await this.options.restorePluginExecutors(snapshot);
      const candidate = this.material(snapshot, definitions, executors);
      for (const def of definitions) {
        let validation;
        try {
          validation = validateWorkflow(def, {
            hasTemplate: (id) => snapshot.templates.some((template) => template.id === id),
            hasWorkflow: (id) => definitions.some((workflow) => workflow.id === id),
            hasAgent: (selector) => candidate.agents.canResolve(selector),
            validateCustomNode: (node) =>
              executors!.get(node.type)
                ? executors!.validateNode(node)
                : { errors: [{ message: "recorded custom executor is unavailable" }] },
          });
        } catch {
          throw unavailable();
        }
        if (!validation.ok) throw unavailable();
      }
      return candidate;
    }
    return this.material(snapshot, definitions, executors);
  }
  /**
   * Legacy declarative compatibility. A binding from this provider's lifetime is used as is. Another
   * provider's binding is restored onto this boot's hosts only when the loader reported the same
   * runtime digest and the plugin list, configured hosts and host ids all match; agent specs and
   * role mappings still come from the recorded snapshot. Anything else is not restorable.
   */
  private runtimeAgents(snapshot: GenerationSnapshot): AgentRegistry | undefined {
    const own = this.runtimeBindings.get(snapshot.runtimeBinding!);
    if (own) return own;
    const boot = this.boot;
    if (
      !boot?.runtimeBinding ||
      !boot.runtimeFingerprint ||
      !boot.runtimeHosts ||
      snapshot.runtimeFingerprint !== boot.runtimeFingerprint ||
      !isDeepStrictEqual(snapshot.runtimeHosts, boot.runtimeHosts) ||
      !isDeepStrictEqual(snapshot.config.plugins, boot.config.plugins) ||
      !isDeepStrictEqual(snapshot.config.hosts, boot.config.hosts)
    )
      return undefined;
    return this.runtimeBindings.get(boot.runtimeBinding);
  }
  private material(
    snapshot: GenerationSnapshot,
    definitions: WorkflowDefinition[],
    restoredExecutors?: NodeExecutorRegistry,
  ): GenerationMaterial {
    // Compatibility is symmetric: an older unbound generation must not pick up newly
    // installed executors, host mutations or plan callbacks from the current bootstrap.
    if (this.boot?.runtimeBootstrapBound && snapshot.runtimeBinding !== this.boot.runtimeBinding && !restoredExecutors)
      throw pluginRestorationRefusal("legacy_generation");
    const runtimeAgents = restoredExecutors
      ? AgentRegistry.fromConfig(snapshot.config)
      : snapshot.runtimeBinding
        ? this.runtimeAgents(snapshot)
        : undefined;
    if (snapshot.config.plugins.length && !snapshot.runtimeBinding) throw unavailable();
    if (snapshot.runtimeBinding && (!runtimeAgents || !snapshot.effectiveAgents || !snapshot.effectiveRoles))
      throw pluginRestorationRefusal("legacy_generation");
    frozen(snapshot);
    const agents = snapshot.runtimeBinding ? new AgentRegistry() : AgentRegistry.fromConfig(snapshot.config);
    agents.setCapabilities(snapshot.config.capabilities, snapshot.workspaceInputs?.configDir);
    agents.setSecrets(snapshot.config.secrets);
    if (snapshot.runtimeBinding) {
      for (const host of runtimeAgents!.listHosts()) agents.addHost(host);
      for (const agent of snapshot.effectiveAgents ?? []) agents.addAgent(agent);
      for (const [role, id] of Object.entries(snapshot.effectiveRoles ?? {})) agents.mapRole(role, id);
    }
    const workflows = new WorkflowRegistry(),
      templates = new TemplateRegistry();
    for (const def of definitions) workflows.register(frozen(structuredClone(def)));
    for (const template of snapshot.templates) templates.register(template);
    readonlyRegistry(workflows, ["register"]);
    readonlyRegistry(templates, ["register", "registerSource"]);
    return Object.freeze({
      snapshot,
      agents: readonlyRegistry(agents, ["addHost", "addAgent", "mapRole", "setCapabilities", "setSecrets"]),
      workflows,
      templates,
      ...((restoredExecutors ?? this.runtimeExecutors.get(snapshot.runtimeBinding!))
        ? { executors: restoredExecutors ?? this.runtimeExecutors.get(snapshot.runtimeBinding!)! }
        : {}),
    });
  }
  private async prepare(
    config: OrreryConfig,
    savedRevision: string,
    supplied?: GenerationAssets,
    rejectVersionCollisions = true,
  ): Promise<GenerationMaterial> {
    const loaded = supplied ?? (await this.options.loadAssets(config));
    const restoration = loaded.pluginRestoration
      ? PluginRestorationRecordsSchema.safeParse(loaded.pluginRestoration)
      : undefined;
    if (restoration && !restoration.success) throw pluginRestorationRefusal("invalid_descriptor");
    const assets = structuredClone({ workflows: loaded.workflows, templates: loaded.templates });
    const runtimeBinding = loaded.agents ? randomUUID() : undefined;
    const runtimeHosts = loaded.agents
      ?.listHosts()
      .map((host) => host.id)
      .sort();
    if (loaded.agents && runtimeBinding) {
      const runtimeAgents = new AgentRegistry();
      for (const host of loaded.agents.listHosts()) runtimeAgents.addHost(host);
      this.runtimeBindings.set(runtimeBinding, runtimeAgents);
      if (loaded.executors) this.runtimeExecutors.set(runtimeBinding, loaded.executors);
    }
    const material = this.material(
      {
        id: randomUUID(),
        savedRevision,
        config: structuredClone(config),
        ...(loaded.workspaceInputs ? { workspaceInputs: structuredClone(loaded.workspaceInputs) } : {}),
        ...(restoration?.success ? { pluginRestoration: restoration.data } : {}),
        ...(loaded.agents
          ? {
              runtimeBinding,
              runtimeHosts,
              ...(loaded.runtimeFingerprint ? { runtimeFingerprint: loaded.runtimeFingerprint } : {}),
              ...(loaded.runtimeBootstrapBound ? { runtimeBootstrapBound: true } : {}),
              effectiveAgents: structuredClone(loaded.agents.listAgents()),
              effectiveRoles: loaded.agents.listRoles(),
            }
          : {}),
        workflows: assets.workflows.map((def) => ({
          id: def.id,
          version: def.version,
          revision: workflowRevision(def),
        })),
        workflowDefinitions: assets.workflows,
        templates: assets.templates,
      },
      assets.workflows,
    );
    for (const [role, id] of Object.entries(config.roles)) {
      if (!material.agents.canResolve(id))
        candidateInvalid(`roles.${role}`, "selected agent or host is not configured");
    }
    for (const def of assets.workflows) {
      const kept = await this.options.workflows.get(def.id, def.version);
      const active = this.active?.workflows.has(def.id) ? this.active.workflows.get(def.id) : undefined;
      if (
        rejectVersionCollisions &&
        ((kept && workflowRevision(kept) !== workflowRevision(def)) ||
          (active?.version === def.version && workflowRevision(active) !== workflowRevision(def)))
      )
        candidateInvalid(
          `workflows.${def.id}.version`,
          "recorded workflow version has different content; bump its version",
        );
      const validation = validateWorkflow(def, {
        hasTemplate: (id) => material.templates.has(id),
        hasWorkflow: (id) => material.workflows.has(id),
        hasAgent: (selector) => material.agents.canResolve(selector),
        checkCapabilities: capabilityChecker(material.agents),
        checkCollaboration: collaborationChecker(material.snapshot.config.collaboration),
        ...(this.options.validateCustomNode ? { validateCustomNode: this.options.validateCustomNode } : {}),
      });
      if (!validation.ok)
        candidateInvalid(validation.errors[0]?.path ?? `workflows.${def.id}`, "workflow graph or reference is invalid");
    }
    // Hooks (#1933): secret references across files and program locations, which no one file shows.
    if (daemonHooks(config).length || assets.workflows.some((def) => workflowHooks(def).length)) {
      const configDir = loaded.workspaceInputs?.configDir;
      if (configDir === undefined)
        candidateInvalid("hooks", "hook programs cannot be checked without the configuration's directory");
      const [issue] = await hookLoadIssues({
        config,
        workflows: assets.workflows,
        configDir,
        keplerTaskDir: loaded.workspaceInputs?.keplerTaskDir,
      });
      if (issue) candidateInvalid(issue.path, issue.message);
    }
    return material;
  }
  private async persist(material: GenerationMaterial): Promise<void> {
    await this.options.store.putGeneration(material.snapshot.id, material.snapshot);
  }
}

export interface WorkflowChange {
  id: string;
  version: string;
  removed?: boolean;
}
function workflowChanges(before: GenerationSnapshot, after: GenerationSnapshot): WorkflowChange[] {
  const changed = after.workflows.filter((item) => !before.workflows.some((old) => isDeepStrictEqual(item, old)));
  const removed = before.workflows.filter((item) => !after.workflows.some((next) => next.id === item.id));
  return [
    ...changed.map(({ id, version }) => ({ id, version })),
    ...removed.map(({ id, version }) => ({ id, version, removed: true })),
  ];
}

/** Freeze the registration surface too: Object.freeze alone does not freeze Map entries. */
function readonlyRegistry<T extends object>(registry: T, methods: (keyof T)[]): T {
  for (const method of methods)
    Object.defineProperty(registry, method, {
      value: () => {
        throw new OrreryError("NOT_SUPPORTED", "configuration generation registries are immutable");
      },
      writable: false,
      configurable: false,
    });
  return Object.freeze(registry);
}
function unknownFields(raw: unknown, parsed: unknown, prefix = ""): string[] {
  if (Array.isArray(raw) && Array.isArray(parsed))
    return raw.flatMap((value, index) => unknownFields(value, parsed[index], `${prefix}[${index}]`));
  if (raw === null || typeof raw !== "object") return [];
  const normalized = record(parsed);
  return Object.entries(record(raw)).flatMap(([key, value]) => {
    const path = prefix ? `${prefix}.${key}` : key;
    return !Object.hasOwn(normalized, key) ? [path] : unknownFields(value, normalized[key], path);
  });
}

const CandidateIssueSchema = z.object({ path: z.string(), message: z.string() });
function candidateInvalid(path: string, message: string): never {
  throw new OrreryError("CONFIG_INVALID", "candidate configuration is invalid", {
    generationValidation: { path, message },
  });
}
