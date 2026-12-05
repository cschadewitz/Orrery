/**
 * Rename and delete a workflow from this desktop (#1378), held in main so the action is bound to
 * what was reviewed. `workflow-manage-contract.ts` says what the renderer sees.
 *
 * A review reads the daemon's own review (`validateOnly`) and this scope's retained launches over
 * one captured connection, and is kept here with the target it was read from. Acting takes only
 * the review's id: it refuses unless the connection now is the same target (endpoint, principal,
 * workspace, instance and epoch), so a switch to another daemon refuses even when that daemon has
 * the same workflow at the same revision. The retained launches are both kinds this desktop keeps
 * in its intent journal: Launch work's guided intents and the palette's run intents. The final
 * check and the daemon call run inside `WorkflowLaunchFence.change`, so no launch of the workflow
 * from either path on this desktop can retain an intent between that check and the change.
 */
import { randomUUID } from "node:crypto";
import type { WorkflowDeleteResult, WorkflowRenameResult } from "@orrery/protocol";
import type { DaemonClient } from "../client/daemon-client.js";
import { callWorkflowDraft } from "../client/workflow-draft-client.js";
import type { EditorTarget } from "../configuration-launch-contract.js";
import type {
  WorkflowManageOutcome,
  WorkflowManagePending,
  WorkflowManageRequest,
  WorkflowManageReview,
} from "../workflow-manage-contract.js";
import type { AdmissionIntents, IntentScope } from "./admission-intents.js";
import type { WorkflowLaunchFence } from "./workflow-launch-fence.js";

export interface WorkflowManageConnection {
  readonly scope: IntentScope;
  readonly target: EditorTarget;
  assertCurrent(): void;
  readonly client: Pick<DaemonClient, "call">;
}
interface Held {
  request: WorkflowManageRequest;
  scope: IntentScope;
  target: EditorTarget;
  /** The daemon's guard for the change: the source revision (delete) or the review token (rename). */
  guard: string;
}
/** A sheet holds one review at a time; a few spare cover sheets left open in other windows. */
const KEPT = 16;

function sameBinding(a: Held, connection: WorkflowManageConnection): boolean {
  return (
    a.scope.target === connection.scope.target &&
    a.scope.principalId === connection.scope.principalId &&
    a.scope.workspaceId === connection.scope.workspaceId &&
    a.target.workspaceId === connection.target.workspaceId &&
    a.target.instanceId === connection.target.instanceId &&
    a.target.epoch === connection.target.epoch
  );
}
function parseRequest(raw: unknown): WorkflowManageRequest {
  const value = raw as Partial<{ mode: unknown; workflowId: unknown; newId: unknown }> | null;
  if (value && typeof value.workflowId === "string") {
    if (value.mode === "delete") return { mode: "delete", workflowId: value.workflowId };
    if (value.mode === "rename" && typeof value.newId === "string")
      return { mode: "rename", workflowId: value.workflowId, newId: value.newId };
  }
  throw new Error("Choose a workflow to rename or delete.");
}

export class WorkflowManage {
  private readonly held = new Map<string, Held>();
  constructor(
    private readonly connect: () => Promise<WorkflowManageConnection>,
    private readonly journal: Pick<AdmissionIntents, "guidedList" | "list">,
    private readonly fence: WorkflowLaunchFence,
  ) {}

  async review(raw: unknown): Promise<WorkflowManageReview> {
    const request = parseRequest(raw);
    const connection = await this.connect();
    connection.assertCurrent();
    const [daemon, pending] = await Promise.all([
      request.mode === "delete"
        ? (callWorkflowDraft(connection.client, "workflowDrafts.deleteWorkflow", {
            workflowId: request.workflowId,
            validateOnly: true,
          }) as Promise<WorkflowDeleteResult>)
        : (callWorkflowDraft(connection.client, "workflowDrafts.renameWorkflow", {
            workflowId: request.workflowId,
            newId: request.newId,
            validateOnly: true,
          }) as Promise<WorkflowRenameResult>),
      this.pending(connection.scope, request.workflowId),
    ]);
    connection.assertCurrent();
    const guard =
      request.mode === "delete"
        ? (daemon as WorkflowDeleteResult).sourceRevision
        : (daemon as WorkflowRenameResult).reviewToken;
    if (!guard) throw new Error("The daemon returned no review to act on. Review again.");
    const reviewId = randomUUID();
    this.held.set(reviewId, { request, scope: connection.scope, target: connection.target, guard });
    while (this.held.size > KEPT) this.held.delete(this.held.keys().next().value!);
    return { reviewId, target: connection.target, daemon, pending };
  }

  async act(reviewId: unknown): Promise<WorkflowManageOutcome> {
    const held = typeof reviewId === "string" ? this.held.get(reviewId) : undefined;
    // Single use: whatever happens next, a second act needs a new review.
    if (typeof reviewId === "string") this.held.delete(reviewId);
    if (!held) throw new Error("This review is no longer current. Review again.");
    const connection = await this.connect();
    connection.assertCurrent();
    if (!sameBinding(held, connection))
      throw new Error("The connected daemon or workspace changed since this review. Review again.");
    const { request } = held;
    return this.fence.change(request.workflowId, async () => {
      // Read here, in the journal's queue after every write already made, with no launch of it running.
      const pending = await this.retained(connection.scope, request.workflowId);
      if (pending.launches.length || pending.runIntents.length) return { done: false, pending };
      connection.assertCurrent();
      const result =
        request.mode === "delete"
          ? ((await callWorkflowDraft(connection.client, "workflowDrafts.deleteWorkflow", {
              workflowId: request.workflowId,
              expectedSourceRevision: held.guard,
            })) as WorkflowDeleteResult)
          : ((await callWorkflowDraft(connection.client, "workflowDrafts.renameWorkflow", {
              workflowId: request.workflowId,
              newId: request.newId,
              reviewToken: held.guard,
            })) as WorkflowRenameResult);
      return { done: true, result };
    });
  }

  private async retained(scope: IntentScope, workflowId: string) {
    const [guided, runs] = await Promise.all([this.journal.guidedList(scope), this.journal.list(scope)]);
    return {
      ok: true as const,
      launches: guided.filter((launch) => launch.workflowId === workflowId),
      runIntents: runs.filter((intent) => intent.workflowId === workflowId),
    };
  }

  /** Fails closed: launches that cannot be read hold the change back with the reason. */
  private async pending(scope: IntentScope, workflowId: string): Promise<WorkflowManagePending> {
    try {
      return await this.retained(scope, workflowId);
    } catch (error) {
      return {
        ok: false,
        message: `Could not read the launches waiting on this computer (${error instanceof Error ? error.message : String(error)}). Unlock secure storage, then review again.`,
      };
    }
  }
}
