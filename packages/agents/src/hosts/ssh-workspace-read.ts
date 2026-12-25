/**
 * Reading one file of a run's workspace on an SSH host (#2539): `workspace-read.ts` for files that
 * are not on this machine. Two ways, the better one first.
 *
 * **The helper** (`ssh-owned-helper-script.ts`), where the host has `python3` and is Linux. It does
 * there what the daemon does on its own Linux host, with the same guarantee: the file found is
 * judged by what the kernel says of it, and that file is what is read.
 *
 * **SFTP**, where the helper cannot run. SFTP reports no device or inode, and opens by name. So
 * this follows the rule Orrery's other reads there follow (`ssh-owned-fs.ts`): best effort, said to
 * be so (`bound: false`), never counted as proof.
 *
 * - The path is resolved on the host and must be in the workspace and in no `refuse` location, by
 *   name. It must be an ordinary file before the open and on the open handle.
 * - After the open it is resolved and looked at again, and must lead to the same place with the same
 *   size, mode and time as the open file. A link or folder swapped for another and left so is found.
 *   **Not covered:** one swapped just before the open and swapped back before the second look. What
 *   it led to is then read. Nor is a hard link to a refused file, or a second mount of a refused
 *   folder: SFTP shows neither.
 * - The file is read twice and both must be the same, since a time in whole seconds shows no change
 *   within one. That leaves only a change that was undone again between the two.
 * - It gives no `version`: every description copies the file again.
 *
 * A host with neither, no `python3` and no SFTP, is `unsupported`.
 */
import { createHash } from "node:crypto";
import { posix } from "node:path";
import {
  posixWorkspacePath,
  type WorkspaceCopy,
  type WorkspaceCopyRequest,
  type WorkspaceRefusal,
} from "../workspace-read.js";
import { sftpPhysicalPath } from "./ssh-owned-fs.js";
import { OwnedHelperConnectionError, type OwnedHelper } from "./ssh-owned-helper.js";
import {
  CHUNK,
  isDirectory,
  isRegularFile,
  SftpStatusError,
  SSH_FX_NO_SUCH_FILE,
  SSH_FXF_READ,
  type SftpAttrs,
  type SftpClient,
} from "./sftp.js";

type Write = (piece: Uint8Array) => Promise<void>;

/** The most bytes asked of the helper, or of SFTP together, before they are passed on. */
const PIECE_BYTES = 1_048_576;

const REFUSALS: ReadonlySet<unknown> = new Set<WorkspaceRefusal>([
  "outside",
  "protected",
  "not-a-file",
  "missing",
  "unreadable",
  "swapped",
]);

/** Through the helper; undefined when it cannot do this on that system, and SFTP is the way. */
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
  return { outcome: "copied", size, version, path: opened.path, bound: true };
}

const refused = (reason: WorkspaceRefusal): WorkspaceCopy => ({ outcome: "refused", reason });

/** What a status from the server about the path means; a lost session is thrown. */
function statusRefusal(error: unknown): WorkspaceCopy {
  if (!(error instanceof SftpStatusError)) throw error;
  return refused(error.status === SSH_FX_NO_SUCH_FILE ? "missing" : "unreadable");
}

/** The attributes of `path`, or undefined when the server says there is nothing; any other status is thrown. */
export const looked = (reply: Promise<SftpAttrs>): Promise<SftpAttrs | undefined> =>
  reply.catch((error: unknown) => {
    if (error instanceof SftpStatusError && error.status === SSH_FX_NO_SUCH_FILE) return undefined;
    throw error;
  });

export const within = (folder: string, path: string): boolean =>
  path === folder || path.startsWith(folder.endsWith("/") ? folder : `${folder}/`);

const sameFile = (a: SftpAttrs, b: SftpAttrs): boolean =>
  a.size === b.size && a.permissions === b.permissions && a.mtime === b.mtime;

export async function sftpWorkspaceCopy(
  c: SftpClient,
  request: WorkspaceCopyRequest,
  write: Write,
): Promise<WorkspaceCopy> {
  const folder = await looked(request.rootMayBeLink ? c.stat(request.root) : c.lstat(request.root));
  if (!folder || !isDirectory(folder)) return { outcome: "gone" };
  const root = await c.realpath(request.root);
  const name = posixWorkspacePath([request.root, root], request.path);
  if (name === undefined) return refused("outside");
  const path = posix.join(root, name);

  let handle: Buffer | undefined;
  try {
    const real = await sftpPhysicalPath(c, path);
    if (real === undefined) return refused("unreadable");
    if (real === root || !within(root, real)) return refused("outside");
    if ((await refusedNames(c, request.refuse))(real)) return refused("protected");
    const before = await c.lstat(real);
    if (!isRegularFile(before)) return refused("not-a-file");
    handle = await c.open(real, SSH_FXF_READ);
    const open = await c.fstat(handle);
    if (!isRegularFile(open) || open.size === undefined) return refused("not-a-file");
    const [again, now, rootNow] = await Promise.all([
      sftpPhysicalPath(c, path),
      c.lstat(real),
      c.realpath(request.root),
    ]);
    if (again !== real || rootNow !== root || !sameFile(now, open)) return refused("swapped");
    if (open.size > request.maxBytes) return { outcome: "tooLarge", size: open.size };

    const first = await readThrough(c, handle, open.size, write);
    const second = first && (await readThrough(c, handle, open.size, () => Promise.resolve()));
    if (!first || first !== second || !sameFile(await c.fstat(handle), open)) return { outcome: "changed" };
    return { outcome: "copied", size: open.size, path: real.slice(root.length).replace(/^\/+/, ""), bound: false };
  } catch (error) {
    return statusRefusal(error);
  } finally {
    if (handle) c.close(handle).catch(() => {});
  }
}

/**
 * Whether a path is one of `refuse` or inside one, or the staged next version of one, by name. The
 * locations are looked at once, before the first path.
 */
export async function refusedNames(c: SftpClient, refuse: readonly string[]): Promise<(real: string) => boolean> {
  const places = await Promise.all(
    refuse.map(async (path) => {
      const [at, beside] = await Promise.all([sftpPhysicalPath(c, path), sftpPhysicalPath(c, posix.dirname(path))]);
      return { at, staged: beside && posix.join(beside, `${posix.basename(path)}.`) };
    }),
  );
  return (real) =>
    places.some(
      ({ at, staged }) =>
        // A location this account cannot reach is not one it reached `real` through.
        (at !== undefined && within(at, real)) ||
        (staged !== undefined && real.startsWith(staged) && real.endsWith(".tmp")),
    );
}

/** Every byte of the open file, in order, and their hash; undefined when there are not exactly `size`. */
async function readThrough(c: SftpClient, handle: Buffer, size: number, write: Write): Promise<string | undefined> {
  const hash = createHash("sha256");
  for (let from = 0; from < size; from += PIECE_BYTES) {
    const slices: Promise<Buffer | undefined>[] = [];
    for (let at = from; at < Math.min(size, from + PIECE_BYTES); at += CHUNK)
      slices.push(readSlice(c, handle, at, Math.min(CHUNK, size - at)));
    const settled = await Promise.allSettled(slices);
    for (const slice of settled) {
      if (slice.status === "rejected") throw slice.reason;
      if (!slice.value) return undefined;
      hash.update(slice.value);
    }
    await write(Buffer.concat(settled.map((slice) => (slice as PromiseFulfilledResult<Buffer>).value)));
  }
  return (await c.read(handle, size, 1))?.length ? undefined : hash.digest("hex");
}

/** `length` bytes from `offset`, asking again after a short answer; undefined when the file ends first. */
async function readSlice(c: SftpClient, handle: Buffer, offset: number, length: number): Promise<Buffer | undefined> {
  const parts: Buffer[] = [];
  for (let got = 0; got < length;) {
    const data = await c.read(handle, offset + got, length - got);
    if (!data?.length) return undefined;
    parts.push(data);
    got += data.length;
  }
  return Buffer.concat(parts);
}
