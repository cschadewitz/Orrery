/**
 * Renaming and deleting a workflow from this desktop (#1378): what main hands the renderer.
 *
 * A review is held in main, bound to the daemon target it was read from (endpoint, principal,
 * workspace, instance and connection epoch) and to the daemon's own review (the source revision
 * or rename token). The renderer gets an opaque id for it and sends only that id to act, so the
 * action reaches exactly the target and review it was shown, or nothing. The final check of the
 * launches retained on this computer is made in main, fenced against this desktop's own launches
 * of the same workflow from Launch work and from the command palette (`WorkflowLaunchFence`).
 * Other desktops and other daemon callers keep their own state, which this does not see.
 */
import type { WorkflowDeleteResult, WorkflowRenameResult } from "@orrery/protocol";
import type { EditorTarget, RetainedLaunch } from "./configuration-launch-contract.js";

export type WorkflowManageRequest =
  { mode: "delete"; workflowId: string } | { mode: "rename"; workflowId: string; newId: string };

/**
 * This computer's retained launches of the workflow in the reviewed scope, or why they could not
 * be read: Launch work's (`launches`) and the command palette's Start or recover a run
 * (`runIntents`, by intent id only: recovered or abandoned from the palette).
 */
export type WorkflowManagePending =
  | { ok: true; launches: RetainedLaunch[]; runIntents: { id: string; workflowId: string }[] }
  | { ok: false; message: string };

export interface WorkflowManageReview {
  /** Opaque, single use: act sends this and nothing else. */
  reviewId: string;
  target: EditorTarget;
  daemon: WorkflowDeleteResult | WorkflowRenameResult;
  pending: WorkflowManagePending;
}

/** Done, or held back by launches retained since the review (the review is spent either way). */
export type WorkflowManageOutcome =
  { done: true; result: WorkflowDeleteResult | WorkflowRenameResult } | { done: false; pending: WorkflowManagePending };
