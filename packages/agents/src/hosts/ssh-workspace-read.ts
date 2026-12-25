/**
 * Reading one file of a run's workspace on an SSH host (#2539): `workspace-read.ts` for files that
 * are not on this machine, through Orrery's helper there (`ssh-owned-helper-script.ts`), where the
 * host has `python3` and is Linux. The helper does what the daemon does on its own Linux host, with
 * the same guarantee: the file found is judged by what the kernel says of it, and that file is what
 * is read.
 *
 * There is no second way. SFTP reports no device or inode and opens by name, so what it opened cannot
 * be shown to be what was checked, and a host where the helper cannot run is `unsupported`.
 */
import type { WorkspaceCopy, WorkspaceCopyRequest, WorkspaceRefusal } from "../workspace-read.js";
import { OwnedHelperConnectionError, type OwnedHelper } from "./ssh-owned-helper.js";

type Write = (piece: Uint8Array) => Promise<void>;

/** The most bytes asked of the helper at once. */
const PIECE_BYTES = 1_048_576;

const REFUSALS: ReadonlySet<unknown> = new Set<WorkspaceRefusal>([
  "outside",
  "protected",
  "not-a-file",
  "missing",
  "unreadable",
  "swapped",
]);

/** Undefined when the helper cannot do this on that system. */
export async function helperWorkspaceCopy(
  helper: OwnedHelper,
  request: WorkspaceCopyRequest,
  write: Write,
): Promise<WorkspaceCopy | undefined> {
  const { root, rootMayBeLink, path, refuse, maxBytes, known } = request;
  const wrong = (): never => {
    throw new OwnedHelperConnectionError("the helper answered a workspace read with something else");
  };
  const ask = async (op: string, body: Record<string, unknown>) => {
    const reply = await helper.request(op, body);
    if (reply.code !== undefined) throw new Error("the helper could not read the workspace");
    return reply;
  };
  const opened = await ask("workspaceOpen", {
    root,
    rootMayBeLink,
    path,
    refuse: [...refuse],
    maxBytes,
    ...(known === undefined ? {} : { known }),
  });
  if (opened.unsupported === true) return undefined;
  if (opened.gone === true) return { outcome: "gone" };
  if (REFUSALS.has(opened.refused)) return { outcome: "refused", reason: opened.refused as WorkspaceRefusal };
  if (typeof opened.tooLarge === "number") return { outcome: "tooLarge", size: opened.tooLarge };
  if (typeof opened.path !== "string") return wrong();
  if (opened.unchanged === true) return { outcome: "unchanged", path: opened.path };
  const { read, size, version } = opened;
  if (typeof read !== "number" || typeof size !== "number" || typeof version !== "string" || size > maxBytes)
    return wrong();
  let copied = 0;
  try {
    for (;;) {
      const length = Math.min(PIECE_BYTES, size + 1 - copied);
      const piece = await ask("workspaceRead", { read, offset: copied, length });
      if (typeof piece.content !== "string") return wrong();
      const bytes = Buffer.from(piece.content, "base64");
      copied += bytes.length;
      if (bytes.length === 0 || copied > size) break;
      await write(bytes);
    }
  } catch (error) {
    // A session that was lost closed the file with it.
    await helper.request("workspaceClose", { read }).catch(() => undefined);
    throw error;
  }
  const after = await ask("workspaceClose", { read });
  if (copied !== size || after.version !== version) return { outcome: "changed" };
  return { outcome: "copied", size, version, path: opened.path };
}
