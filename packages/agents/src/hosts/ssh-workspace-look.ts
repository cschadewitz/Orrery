/**
 * Which of some paths are files of a run's workspace on an SSH host that may be served (#2544):
 * `workspace-look.ts` for files that are not on this machine, by the two ways of
 * `ssh-workspace-read.ts` and with what each of them leaves open. No file is opened.
 *
 * Over SFTP the look goes by name and knows no hard links, as the read there. A file that is asked
 * for later is judged again by that read.
 */
import { posix } from "node:path";
import type { WorkspaceEntry, WorkspaceLook, WorkspaceLookRequest } from "../workspace-look.js";
import { posixWorkspacePath } from "../workspace-read.js";
import { sftpPhysicalPath } from "./ssh-owned-fs.js";
import { OwnedHelperConnectionError, type OwnedHelper } from "./ssh-owned-helper.js";
import { looked, refusedNames, within } from "./ssh-workspace-read.js";
import { isDirectory, isRegularFile, SftpStatusError, type SftpClient } from "./sftp.js";

/** Through the helper; undefined when it cannot do this on that system, and SFTP is the way. */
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

export async function sftpWorkspaceLook(c: SftpClient, request: WorkspaceLookRequest): Promise<WorkspaceLook> {
  const folder = await looked(request.rootMayBeLink ? c.stat(request.root) : c.lstat(request.root));
  if (!folder || !isDirectory(folder)) return { outcome: "gone" };
  const root = await c.realpath(request.root);
  const isRefused = await refusedNames(c, request.refuse);
  const look = async (path: string): Promise<WorkspaceEntry | undefined> => {
    const name = posixWorkspacePath([request.root, root], path);
    if (name === undefined) return undefined;
    try {
      const real = await sftpPhysicalPath(c, posix.join(root, name));
      if (real === undefined || real === root || !within(root, real) || isRefused(real)) return undefined;
      const file = await c.lstat(real);
      if (!isRegularFile(file) || file.size === undefined) return undefined;
      return {
        path: real.slice(root.length).replace(/^\/+/, ""),
        size: file.size,
        changedAt: (file.mtime ?? 0) * 1000,
      };
    } catch (error) {
      if (error instanceof SftpStatusError) return undefined;
      throw error;
    }
  };
  // One session carries many requests at once, and each path takes a few.
  const files: (WorkspaceEntry | undefined)[] = [];
  for (let from = 0; from < request.paths.length; from += 32)
    files.push(...(await Promise.all(request.paths.slice(from, from + 32).map(look))));
  return { outcome: "looked", files };
}
