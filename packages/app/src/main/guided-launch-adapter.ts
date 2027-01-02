/** Production composition over the accepted operator aliases, independent checkout verification and encrypted journal. */
import {
  ADMISSIONS_GET_METHOD,
  AdmissionRetryResultSchema,
  OperatorDiscoverySchema,
  OperatorConfigSchema,
  OperatorMutationContracts,
  ConfigGetResultSchema,
  WorkflowsListResultSchema,
  OperatorPreflightResultSchema,
  OperatorPageResultSchema,
  RunsAdmitResultSchema,
} from "@orrery/protocol";
import type { AdmissionRetryResult, OperatorRow } from "@orrery/protocol";
import { discoveredOperations } from "@orrery/protocol";
import { DaemonClientError, type DaemonClient } from "../client/daemon-client.js";
import type { DaemonTargetSnapshot } from "../daemon-connection.js";
import type { WorkspaceSnapshot } from "../bridge.js";
import type {
  CheckoutEvidence,
  LaunchReview,
  PreflightParams,
  RetainedLaunch,
} from "../configuration-launch-contract.js";
import type { GuidedLaunchSnapshot, ProtectedGuidedLaunch } from "../guided-launch-bridge.js";
import { AdmissionIntents, type IntentRecord } from "./admission-intents.js";
import { fencePaletteStart, NEVER_ADMITTED } from "./palette-start.js";
import { GuidedLaunchController, type GuidedIntentConnection } from "./guided-launch.js";
import type { WorkflowLaunchFence } from "./workflow-launch-fence.js";
import type { WorkflowManageConnection } from "./workflow-manage.js";
import { canonicalGuidedValue, parseGuidedReview } from "./guided-intent-contract.js";
import { LAUNCH_ELSEWHERE, launchesHere, observePreparedCheckout } from "./guided-checkout.js";
import { intentTarget, shownTarget, type VerifiedEndpoint } from "./intent-target.js";
import { verifyFirstRunSampleAssets } from "./first-run/sample-assets.js";
import { FIRST_RUN_SAMPLE, FIRST_RUN_SAMPLE_TASK } from "../first-run-sample.js";
import { launchSelectionProvenance } from "../launch-provenance.js";
import { finalRefusal, refusalWords } from "../launch-refusal.js";

export interface GuidedConnectionCapture {
  client: DaemonClient;
  target: DaemonTargetSnapshot;
  /** An SSH profile's verified server, read with `target`: it names the scope across reconnects (#2396). */
  endpoint?: VerifiedEndpoint | undefined;
  workspace: WorkspaceSnapshot;
  assertCurrent(): void;
}
/**
 * Run statuses an operator `runs` row carries once the run can do nothing more (#1019): the display statuses, and
 * `completed` for a daemon that reports the stored status (no lease-derived display). Every other status, and a
 * missing one, is not proof that the run ended.
 */
const TERMINAL_RUN_STATUSES: ReadonlySet<string> = new Set(["succeeded", "completed", "failed", "cancelled"]);
const refuse = (): never => {
  throw new Error("Guided launch cannot verify the current authorized target, checkout or exact retained command.");
};
/** Where a connection goes, as the connection dialog names it. */
const placeOf = (target: DaemonTargetSnapshot): string =>
  target.profile ? `${target.profile.name} (${target.profile.destination})` : target.url;
/** The daemon's own answer that this sign-in may not, as opposed to a read that failed. */
const forbidden = (error: unknown): boolean =>
  error instanceof DaemonClientError && error.error.code === "AUTH_FORBIDDEN";
/**
 * Operator projections intentionally omit raw failure messages. A refusal the daemon recorded for good is
 * read back in its own words, which name the gate (#2682); any other failure keeps its receipt with a safe
 * fixed explanation.
 */
async function operatorReceipt(
  receipt: AdmissionRetryResult,
  words: (operationId: string) => Promise<AdmissionRetryResult>,
): Promise<AdmissionRetryResult> {
  if (receipt.state !== "resolved") return receipt;
  const result = receipt.result as { state?: string; failure?: { code: string; recovery: "reconcile" } };
  if (result.state !== "recoverable-failure" || !result.failure) return receipt;
  let message = "The original admission needs inspection or reconciliation before separate work is started.";
  const refusal = finalRefusal(result);
  if (refusal) {
    const told = await words(receipt.operationId).catch(() => undefined);
    const said = told?.state === "resolved" ? finalRefusal(told.result) : undefined;
    message = refusalWords(said?.code === refusal.code ? said : refusal);
  }
  return { ...receipt, result: { ...result, failure: { ...result.failure, message } } };
}
export class GuidedLaunchAdapter {
  readonly controller: GuidedLaunchController;
  constructor(
    private readonly journal: AdmissionIntents,
    private readonly capture: () => GuidedConnectionCapture,
    fence?: WorkflowLaunchFence,
  ) {
    this.controller = new GuidedLaunchController(journal, () => this.connection(), fence);
  }
  private async current() {
    const original = this.capture();
    const captured = { ...original, client: original.client.withCapturedAuthentication() };
    captured.assertCurrent();
    const found = await captured.client.call("operator.discover", {}, OperatorDiscoverySchema, false);
    captured.assertCurrent();
    if (
      !captured.target.identity ||
      found.target.workspaceId !== captured.target.identity.workspaceId ||
      found.target.instanceId !== captured.target.identity.instanceId
    )
      refuse();
    const target = intentTarget(captured.target, captured.workspace.path, captured.endpoint);
    return {
      captured,
      found,
      scope: { target, principalId: found.principalId, workspaceId: found.target.workspaceId },
    };
  }
  private async checkout(
    current: Awaited<ReturnType<GuidedLaunchAdapter["current"]>>,
    generation: string,
  ): Promise<CheckoutEvidence> {
    const config = await current.captured.client.call("config.get", {}, ConfigGetResultSchema, false);
    current.captured.assertCurrent();
    const result = await observePreparedCheckout(
      config,
      current.captured.target,
      current.captured.workspace,
      generation,
      { endpointId: current.scope.target, principalId: current.scope.principalId },
    );
    current.captured.assertCurrent();
    return result;
  }
  private async choices(current: Awaited<ReturnType<GuidedLaunchAdapter["current"]>>, generation: string) {
    if (!current.found.collections.includes("choices")) return undefined;
    const rows: OperatorRow[] = [];
    let cursor: string | undefined;
    const seen = new Set<string>();
    do {
      const page = await current.captured.client.call(
        "operator.page",
        {
          target: current.found.target,
          collection: "choices",
          limit: 100,
          ...(cursor === undefined ? {} : { cursor }),
        },
        OperatorPageResultSchema,
        false,
      );
      current.captured.assertCurrent();
      if (
        page.target.workspaceId !== current.found.target.workspaceId ||
        page.target.instanceId !== current.found.target.instanceId ||
        page.revision !== generation ||
        page.restartRequired ||
        page.items.some((row) => row.configGeneration !== generation) ||
        (page.truncated && !page.nextCursor)
      )
        refuse();
      rows.push(...page.items);
      if (rows.length > 1000) refuse();
      cursor = page.nextCursor;
      if (cursor !== undefined) {
        if (seen.has(cursor)) refuse();
        seen.add(cursor);
      }
    } while (cursor !== undefined);
    return rows;
  }
  async snapshot(): Promise<GuidedLaunchSnapshot> {
    const current = await this.current();
    let activeGeneration = "";
    let checkout: CheckoutEvidence;
    const workflows = [] as GuidedLaunchSnapshot["workflows"][number][];
    let choices: OperatorRow[] | undefined;
    let workflowsReason: string | undefined;
    const elsewhere = launchesHere(current.captured.target) ? undefined : placeOf(current.captured.target);
    try {
      const config = await current.captured.client.call(
        "operator.config",
        { target: current.found.target },
        OperatorConfigSchema,
        false,
      );
      activeGeneration = config.activeGeneration;
      checkout = await this.checkout(current, activeGeneration);
      const list = await current.captured.client.call("workflows.list", {}, WorkflowsListResultSchema, false);
      if (list.workflows.length > 100) refuse();
      for (const item of list.workflows) {
        try {
          const preflight = await current.captured.client.call(
            "operator.preflight",
            {
              target: current.found.target,
              purpose: "workflow",
              workflowId: item.id,
              workflowVersion: item.version,
              expectedConfigGeneration: activeGeneration,
              vars: {},
            },
            OperatorPreflightResultSchema,
            false,
          );
          current.captured.assertCurrent();
          if (
            preflight.target.workspaceId !== current.found.target.workspaceId ||
            preflight.target.instanceId !== current.found.target.instanceId ||
            preflight.expectedConfigGeneration !== activeGeneration ||
            preflight.workflowId !== item.id ||
            preflight.workflowVersion !== item.version ||
            preflight.inputSchema === undefined
          )
            refuse();
          if (
            item.id === FIRST_RUN_SAMPLE.id &&
            (preflight.workflowVersion !== FIRST_RUN_SAMPLE.version ||
              preflight.expectedWorkflowRevision !== FIRST_RUN_SAMPLE.revision)
          )
            refuse();
          if (item.id === FIRST_RUN_SAMPLE.id) await verifyFirstRunSampleAssets(current.captured.workspace.path);
          workflows.push({
            id: item.id,
            name: item.name,
            version: preflight.workflowVersion,
            revision: preflight.expectedWorkflowRevision,
            ...(preflight.inputSchema ? { inputSchema: preflight.inputSchema } : {}),
            ...(launchSelectionProvenance(preflight) === undefined
              ? {}
              : { selectionProvenance: launchSelectionProvenance(preflight)! }),
          });
        } catch {
          current.captured.assertCurrent();
        }
      }
      if (workflows.length === 0)
        workflowsReason = list.workflows.length
          ? "None of this daemon's workflows could be checked for launch with this sign-in and configuration."
          : "This daemon has no workflows registered.";
      try {
        choices = await this.choices(current, activeGeneration);
      } catch {
        // Missing optional selection reads do not disable configured direct launches or recovery.
        choices = undefined;
        current.captured.assertCurrent();
      }
      const final = await current.captured.client.call(
        "operator.config",
        { target: current.found.target },
        OperatorConfigSchema,
        false,
      );
      if (final.activeGeneration !== activeGeneration) refuse();
    } catch (error) {
      // Read authority/config failures disable new launches, not exact protected recovery under its own grants.
      workflows.length = 0;
      choices = undefined;
      const unreadable = forbidden(error)
        ? "This sign-in may not read this daemon's launch configuration, so its workflows cannot be listed here."
        : "Current launch configuration or workflow bindings could not be verified. Read again after fixing setup.";
      workflowsReason = unreadable;
      checkout = { state: "unavailable", reason: elsewhere === undefined ? unreadable : LAUNCH_ELSEWHERE };
    }
    current.captured.assertCurrent();
    return {
      target: { ...current.found.target, epoch: current.captured.target.epoch },
      endpointId: shownTarget(current.scope.target, current.captured.target.profile),
      principalId: current.found.principalId,
      operations: discoveredOperations(current.found),
      activeGeneration,
      checkout,
      workflows,
      ...(workflowsReason === undefined ? {} : { workflowsReason }),
      ...(elsewhere === undefined ? {} : { elsewhere }),
      ...(choices === undefined ? {} : { choices }),
    };
  }
  async preflight(params: PreflightParams) {
    const current = await this.current();
    if (
      params.target.workspaceId !== current.found.target.workspaceId ||
      params.target.instanceId !== current.found.target.instanceId
    )
      refuse();
    const result = await current.captured.client.call(
      "operator.preflight",
      params,
      OperatorPreflightResultSchema,
      false,
    );
    if (
      params.workflowId === FIRST_RUN_SAMPLE.id &&
      (params.purpose !== "workflow" ||
        result.workflowVersion !== FIRST_RUN_SAMPLE.version ||
        result.expectedWorkflowRevision !== FIRST_RUN_SAMPLE.revision)
    )
      refuse();
    if (params.workflowId === FIRST_RUN_SAMPLE.id) await verifyFirstRunSampleAssets(current.captured.workspace.path);
    const checkout = await this.checkout(current, result.expectedConfigGeneration);
    current.captured.assertCurrent();
    return { preflight: result, checkout };
  }
  /**
   * The verified target a workflow rename or delete is reviewed and sent on (#1378): the same
   * captured connection, scope and target a guided launch uses, so the two are fenced in one journal.
   */
  async manageConnection(): Promise<WorkflowManageConnection> {
    const { captured, found, scope } = await this.current();
    return {
      scope,
      target: {
        workspaceId: found.target.workspaceId,
        instanceId: found.target.instanceId,
        epoch: captured.target.epoch,
      },
      assertCurrent: () => captured.assertCurrent(),
      client: captured.client,
    };
  }
  private async connection(): Promise<GuidedIntentConnection> {
    const current = await this.current();
    const { captured, found, scope } = current;
    const words = (operationId: string): Promise<AdmissionRetryResult> =>
      captured.client.call(ADMISSIONS_GET_METHOD, { operationId }, AdmissionRetryResultSchema, false);
    const send = async (record: Awaited<ReturnType<AdmissionIntents["guided"]>>) => {
      const command = record.guided!.review.command;
      const method = command.mode === "direct" ? "operator.admitRun" : "operator.submitRequest";
      if (!discoveredOperations(found).includes(method)) refuse();
      captured.assertCurrent();
      const contract = OperatorMutationContracts[method];
      const receipt = await captured.client.call(
        method,
        contract.params.parse({
          target: found.target,
          command: command.params,
          retry: { idempotencyKey: record.idempotencyKey },
        }),
        contract.result,
        false,
      );
      const told = await operatorReceipt(receipt, words);
      captured.assertCurrent();
      return { kind: "retry" as const, receipt: told };
    };
    /** The run a retained direct launch's own admission accepted, or that it was refused for good. */
    const launchedRun = async (
      launch: NonNullable<IntentRecord["guided"]>,
    ): Promise<string | typeof NEVER_ADMITTED | undefined> => {
      if (!discoveredOperations(found).includes("operator.admission")) return undefined;
      const receipt = await captured.client.call(
        "operator.admission",
        { target: found.target, operationId: launch.operationId! },
        OperatorMutationContracts["operator.admission"].result,
        false,
      );
      captured.assertCurrent();
      if (receipt.state !== "resolved" || receipt.operationId !== launch.operationId) return undefined;
      if (finalRefusal(receipt.result)) return NEVER_ADMITTED;
      const admitted = RunsAdmitResultSchema.safeParse({
        ...Object(receipt.result),
        operationId: receipt.operationId,
      });
      if (!admitted.success || admitted.data.state !== "accepted") return undefined;
      if (launch.admissionId !== undefined && admitted.data.admissionId !== launch.admissionId) return undefined;
      return admitted.data.runId;
    };
    /** The run a palette start admitted (#2595), which recorded nothing but its key. */
    const startedRun = async (record: IntentRecord): Promise<string | typeof NEVER_ADMITTED | undefined> => {
      const run = await fencePaletteStart(
        (method, params, result) => captured.client.call(method, params, result, false),
        record,
      );
      captured.assertCurrent();
      return run;
    };
    const runEnded = async (runId: string, workflowId: string): Promise<boolean> => {
      const page = await captured.client.call(
        "operator.page",
        { target: found.target, collection: "runs", runId, limit: 1 },
        OperatorPageResultSchema,
        false,
      );
      captured.assertCurrent();
      if (
        page.target.workspaceId !== found.target.workspaceId ||
        page.target.instanceId !== found.target.instanceId ||
        page.restartRequired ||
        page.truncated ||
        page.nextCursor !== undefined ||
        page.items.length !== 1
      )
        return false;
      const [row] = page.items;
      return (
        row!.kind === "run" &&
        row!.id === runId &&
        row!.runId === runId &&
        row!.workflowId === workflowId &&
        TERMINAL_RUN_STATUSES.has(row!.status ?? "")
      );
    };
    return {
      scope,
      target: { ...found.target, epoch: captured.target.epoch },
      assertCurrent: () => captured.assertCurrent(),
      verifyReview: async (review) => {
        if (
          review.workflowId === FIRST_RUN_SAMPLE.id &&
          (review.command.mode !== "direct" ||
            review.workflowVersion !== FIRST_RUN_SAMPLE.version ||
            review.expectedWorkflowRevision !== FIRST_RUN_SAMPLE.revision ||
            canonicalGuidedValue(review.command.params.vars ?? {}) !==
              canonicalGuidedValue({ task: FIRST_RUN_SAMPLE_TASK }))
        )
          refuse();
        if (review.workflowId === FIRST_RUN_SAMPLE.id) await verifyFirstRunSampleAssets(captured.workspace.path);
        if (
          review.command.mode === "request" &&
          review.command.params.overrides !== undefined &&
          !found.collections.includes("choices")
        )
          refuse();
        const check = await captured.client.call(
          "operator.preflight",
          {
            target: found.target,
            purpose: review.command.mode === "direct" ? "workflow" : "request",
            workflowId: review.workflowId,
            workflowVersion: review.workflowVersion,
            expectedWorkflowRevision: review.expectedWorkflowRevision,
            expectedConfigGeneration: review.expectedConfigGeneration,
            vars: review.command.params.vars ?? {},
            ...(review.command.mode === "request"
              ? {
                  request: {
                    title: review.command.params.title,
                    body: review.command.params.body,
                    ...(review.command.params.source === undefined ? {} : { source: review.command.params.source }),
                    ...(review.command.params.labels === undefined ? {} : { labels: review.command.params.labels }),
                  },
                  ...(review.command.params.overrides === undefined
                    ? {}
                    : { overrides: review.command.params.overrides }),
                }
              : {}),
          },
          OperatorPreflightResultSchema,
          false,
        );
        captured.assertCurrent();
        if (
          check.target.workspaceId !== found.target.workspaceId ||
          check.target.instanceId !== found.target.instanceId ||
          check.workflowId !== review.workflowId ||
          check.workflowVersion !== review.workflowVersion ||
          !check.validation.ok ||
          check.validation.errors.length ||
          check.expectedWorkflowRevision !== review.expectedWorkflowRevision ||
          check.expectedConfigGeneration !== review.expectedConfigGeneration
        )
          refuse();
        if (
          canonicalGuidedValue(launchSelectionProvenance(check) ?? null) !==
          canonicalGuidedValue(review.selectionProvenance ?? null)
        )
          refuse();
        const checkout = await this.checkout(current, review.expectedConfigGeneration);
        if (
          checkout.state !== "verified" ||
          review.checkout.state !== "verified" ||
          checkout.evidenceId !== review.checkout.evidenceId ||
          checkout.profile !== review.checkout.profile ||
          checkout.repository !== review.checkout.repository ||
          checkout.baseCommit !== review.checkout.baseCommit ||
          (checkout.profile === "prepared-local" &&
            (review.checkout.profile !== "prepared-local" ||
              checkout.cwd !== review.checkout.cwd ||
              checkout.branch !== review.checkout.branch))
        )
          refuse();
        captured.assertCurrent();
      },
      verifyRecovery: async (record) => {
        if (
          record.principalId !== found.principalId ||
          record.workspaceId !== found.target.workspaceId ||
          record.target !== scope.target ||
          (!discoveredOperations(found).includes("operator.admission") &&
            !discoveredOperations(found).includes("operator.reconcileAdmission"))
        )
          refuse();
        captured.assertCurrent();
      },
      send,
      settled: async (record) => {
        // Only a direct launch names its run in the admission; a Request's work is not one run.
        if (record.guided && (!record.guided.operationId || record.guided.review.command.mode !== "direct"))
          return false;
        if (
          record.principalId !== found.principalId ||
          record.workspaceId !== found.target.workspaceId ||
          record.target !== scope.target ||
          !found.collections.includes("runs")
        )
          return false;
        try {
          const runId = record.guided ? await launchedRun(record.guided) : await startedRun(record);
          if (runId === NEVER_ADMITTED) return true;
          return runId !== undefined && (await runEnded(runId, record.workflowId));
        } catch {
          // A failed read proves nothing: the launch stays retained. A moved connection still refuses.
          captured.assertCurrent();
          return false;
        }
      },
      recover: async (record, action) => {
        if (!record.guided?.operationId) {
          if (action === "inspect") return refuse();
          return send(record);
        }
        const method = action === "inspect" ? "operator.admission" : "operator.reconcileAdmission";
        if (!discoveredOperations(found).includes(method)) return refuse();
        const contract = OperatorMutationContracts[method];
        const receipt = await captured.client.call(
          method,
          { target: found.target, operationId: record.guided.operationId },
          contract.result,
          false,
        );
        const told = await operatorReceipt(receipt, words);
        captured.assertCurrent();
        return { kind: "retry", receipt: told };
      },
    };
  }
  async load(id: string): Promise<ProtectedGuidedLaunch> {
    const current = await this.current();
    const review = await this.journal.guidedReview(current.scope, id);
    const intent = (await this.journal.guidedList(current.scope)).find((entry) => entry.intentId === id);
    if (!intent) return refuse();
    current.captured.assertCurrent();
    return { intent, review: parseGuidedReview(review) };
  }
  async resolve(raw: LaunchReview): Promise<RetainedLaunch | undefined> {
    const review = parseGuidedReview(raw);
    const current = await this.current();
    const retained = (await this.journal.guidedList(current.scope)).filter(
      (item) => item.workflowId === review.workflowId,
    );
    let matched: RetainedLaunch | undefined;
    for (const item of retained) {
      const held = await this.journal.guidedReview(current.scope, item.intentId);
      if (canonicalGuidedValue(held) === canonicalGuidedValue(review)) {
        matched = item;
        break;
      }
    }
    current.captured.assertCurrent();
    return matched;
  }
}
