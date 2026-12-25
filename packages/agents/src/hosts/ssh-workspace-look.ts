/**
 * Which of some paths are files of a run's workspace on an SSH host that may be served (#2544):
 * `workspace-look.ts` for files that are not on this machine, through Orrery's helper there as
 * `ssh-workspace-read.ts` does it. No file is opened. Where the helper cannot run nothing is listed,
 * since nothing would be served.
 */
import type { WorkspaceEntry, WorkspaceLook, WorkspaceLookRequest } from "../workspace-look.js";
import { OwnedHelperConnectionError, type OwnedHelper } from "./ssh-owned-helper.js";

/** Undefined when the helper cannot do this on that system. */
export async function helperWorkspaceLook(
  helper: OwnedHelper,
  request: WorkspaceLookRequest,
): Promise<WorkspaceLook | undefined> {
  const { root, rootMayBeLink, paths, refuse } = request;
  const reply = await helper.request("workspaceLook", { root, rootMayBeLink, paths: [...paths], refuse: [...refuse] });
  if (reply.code !== undefined) throw new Error("the helper could not look at the workspace");
  if (reply.unsupported === true) return undefined;
  if (reply.gone === true) return { outcome: "gone" };
  if (!Array.isArray(reply.files) || reply.files.length !== paths.length)
    throw new OwnedHelperConnectionError("the helper answered a look at a workspace with something else");
  return { outcome: "looked", files: reply.files.map(entryOf) };
}

function entryOf(answer: unknown): WorkspaceEntry | undefined {
  if (answer === null) return undefined;
  const { path, size, changedAt } = answer as Record<string, unknown>;
  if (typeof path !== "string" || typeof size !== "number" || typeof changedAt !== "number")
    throw new OwnedHelperConnectionError("the helper answered a look at a workspace with something else");
  return { path, size, changedAt };
}
