/**
 * Renaming and deleting a workflow from the app (#1378): the parts with no React in them.
 *
 * The daemon reviews what refers to a workflow in its files and settings. It cannot see what
 * this computer keeps: a launch reviewed and retained in protected storage (#357) names its
 * workflow by id, and a rename or delete would leave it pointing at nothing. So the app reads
 * those launches itself, separately from the daemon's scan, and holds a rename or delete back
 * while one for the same workspace names the workflow: it is recovered or explicitly abandoned
 * in Launch work first. A launch retained for another workspace is that workspace's, even with
 * the same workflow id, and does not hold anything back.
 */
import type { RetainedLaunch } from "../../../src/configuration-launch-contract.js";

/** Retained launches on this computer that name `workflowId` in this workspace. */
export function pendingLaunches(
  retained: readonly RetainedLaunch[],
  workspaceId: string,
  workflowId: string,
): RetainedLaunch[] {
  return retained.filter((launch) => launch.workflowId === workflowId && launch.target.workspaceId === workspaceId);
}

export type PendingRead = { ok: true; pending: RetainedLaunch[] } | { ok: false; message: string };

/**
 * Read this computer's retained launches for `workflowId` in the connected workspace. Fails
 * closed: when they cannot be read, or the workspace cannot be told, nothing proves there are
 * none, and the caller holds the rename or delete back with the message.
 */
export async function readPendingLaunches(workflowId: string): Promise<PendingRead> {
  const launch = window.orca.guidedLaunch;
  // An app without protected launches keeps none to strand.
  if (!launch) return { ok: true, pending: [] };
  const [snapshot, retained] = await Promise.all([launch.snapshot(), launch.retained()]);
  if (!retained.ok)
    return {
      ok: false,
      message: `Could not read the launches waiting on this computer (${retained.error.message || retained.error.code}). Unlock secure storage, then review again.`,
    };
  if (!snapshot.ok) {
    // Without the workspace, any retained launch naming the workflow may be this workspace's.
    const named = retained.result.filter((intent) => intent.workflowId === workflowId);
    return named.length
      ? {
          ok: false,
          message:
            "A launch waiting on this computer names this workflow, and the connected workspace could not be read to tell whether it is this one. Reconnect, then review again.",
        }
      : { ok: true, pending: [] };
  }
  return { ok: true, pending: pendingLaunches(retained.result, snapshot.result.target.workspaceId, workflowId) };
}

/** A reference as the daemon names it, in words. */
export function referenceLabel(use: string): string {
  if (use.startsWith("setting:")) return `The ${use.slice("setting:".length)} setting`;
  if (use.startsWith("workflow:")) {
    const [, id, ...node] = use.split(":");
    return `Step ${node.join(":")} of ${id}`;
  }
  return use;
}

/** An unchecked entry: a file that does not parse, or a step that picks its workflow at run time. */
export function uncheckedLabel(entry: string): string {
  return entry.startsWith("workflow:")
    ? `${referenceLabel(entry)} picks its workflow when it runs`
    : `${entry} does not parse`;
}
