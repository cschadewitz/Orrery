/**
 * Reading one file of a run's workspace, whole and contained in it (#2539, incubating flag
 * `remote-files`): what every kind of host answers, and how the daemon's own host does it.
 * `hosts/ssh-workspace-read.ts` is the same for an SSH host.
 *
 * The caller names a file, and a name can be pointed somewhere else at any moment, so no decision
 * here rests on one that was looked at earlier. On Linux:
 *
 * - The workspace's folder is opened first. When it is not there the answer is `gone`, whatever the
 *   path was.
 * - The path is looked up from that open folder with `O_PATH`, which finds a file without opening
 *   it: nothing is read, no FIFO is woken and no device is touched, wherever a link leads.
 * - The kernel is asked where the file found is and where the folder is (`/proc/self/fd`). The file
 *   must be below the folder, be that very file by device and inode, and be an ordinary one.
 * - It must not be one of the caller's `refuse` locations or be inside one (`refusedLocation`).
 * - That same file, not its name, is then opened for reading and copied.
 *
 * So a link swapped at any point changes nothing after the lookup, and before it only what is
 * found, which is then judged. macOS and Windows have no such lookup in Node. There the file is
 * bound and opened as Orrery's own file executor does it (`owned-fs-io.ts`), and the path must still
 * lead to the open file afterwards. A folder that is swapped for a link and swapped back within
 * that instant is not seen: that is the residual there. This path is tested on Linux only.
 *
 * A copy is of one version. The file's size and times are read before and after, and must be the
 * same. A time says something only once the clock has moved past it, so a file changed a moment ago
 * is first left to settle (`SETTLE_MS`). What this cannot see: a program that writes through a
 * memory map it had already written to (the times move only when the kernel next writes it out), a
 * clock set back, and a network file system that reports times late.
 */
import { constants, type BigIntStats } from "node:fs";
import { lstat, open, readdir, readlink, realpath, stat, type FileHandle } from "node:fs/promises";
import { basename, dirname, isAbsolute, posix, relative, resolve, sep, win32 } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { bindOwnedFs, openBoundForRead, OwnedFsNotDispatched, stillBound } from "./owned-fs-io.js";
import { physicalPathOf } from "./permissions.js";
import type { WorkspaceChanges, WorkspaceChangesRequest } from "./workspace-changes.js";
import type { WorkspaceLook, WorkspaceLookRequest } from "./workspace-look.js";

/** Why a path is not served. For the daemon's audit log only: a caller is told one thing for all. */
export type WorkspaceRefusal =
  /** The path, or what it leads to, is not in the workspace. */
  | "outside"
  /** One of the `refuse` locations, or what cannot be shown not to be one. */
  | "protected"
  /** A folder, FIFO, socket or device. */
  | "not-a-file"
  /** Nothing there. */
  | "missing"
  /** There, and the daemon's account may not read it. */
  | "unreadable"
  /** The path came to lead elsewhere while it was opened. */
  | "swapped"
  /** A name Windows gives a meaning of its own. */
  | "unsafe-name"
  /** Another daemon ran the step, and does not serve it (#2543). */
  | "remote";

export interface WorkspaceCopyRequest {
  /** The workspace's folder, absolute on the host. */
  root: string;
  /**
   * Whether `root` may itself be a link, as a folder a person configured may be. One Orrery made for
   * the run may not: a link in its place is not the folder that was made, and is answered `gone`.
   */
  rootMayBeLink: boolean;
  /** Relative to the workspace, or absolute and inside it. */
  path: string;
  /** Files and folders never served, absolute on the host. One that is not there is passed over. */
  refuse: readonly string[];
  maxBytes: number;
  /** The `version` of a copy the caller still has. While the file is that version nothing is copied. */
  known?: string | undefined;
}

export type WorkspaceCopy =
  | {
      outcome: "copied";
      size: number;
      /** Device, inode, size, and times in ns. Absent where the host does not report all of them. */
      version?: string | undefined;
      /** Where the file is, relative to the workspace, with links followed and `/` between names. */
      path: string;
      /**
       * True when containment was decided on the open file. False where only its path could be
       * checked, before and after (`hosts/ssh-workspace-read.ts` has what that leaves open).
       */
      bound: boolean;
      /** Another daemon sent it with its run's protected values taken out (#2543). */
      redacted?: true;
    }
  | { outcome: "unchanged"; path: string }
  | { outcome: "refused"; reason: WorkspaceRefusal }
  | { outcome: "tooLarge"; size: number }
  /** It changed while it was copied. What was given to `write` is not a version of the file. */
  | { outcome: "changed" }
  /** The workspace's folder is not there. */
  | { outcome: "gone" }
  /** Another daemon ran the step and does not send the file (#2543); `detail` says why. */
  | { outcome: "withheld"; reason: "protected" | "tooLarge"; detail: string }
  /** This host cannot do it for any path; `detail` says why, and says nothing about the path. */
  | { outcome: "unsupported"; detail: string };

export interface WorkspaceReads {
  /** Gives the file to `write` a piece at a time, from its start. An error of `write` ends the copy. */
  readonly copy: (request: WorkspaceCopyRequest, write: (piece: Uint8Array) => Promise<void>) => Promise<WorkspaceCopy>;
  /** For a listing (#2544): which of some paths may be served. A host without it lists none. */
  readonly look?: (request: WorkspaceLookRequest) => Promise<WorkspaceLook>;
  /** For a listing (#2544): which files git calls changed, each name to `name`. */
  readonly changes?: (
    request: WorkspaceChangesRequest,
    name: (path: string | undefined) => void,
  ) => Promise<WorkspaceChanges>;
}

/** Moments a test can act in, to make a race happen every time. */
export interface WorkspaceReadSeam {
  /** The workspace is open, and the file has not been looked up. */
  beforeLookup?(): void | Promise<void>;
  /** The file is found (on Linux) or open (elsewhere), and has not been judged. */
  found?(): void | Promise<void>;
  /** Uses another platform's way on this one. */
  platform?: NodeJS.Platform;
  /** How many entries `refuse` folders may hold together before a hard link is not looked for. */
  scanLimit?: number;
}

/** How long ago a file's last change must be for the next one to show in its times. */
const SETTLE_MS = 50;
const PIECE_BYTES = 1_048_576;
/** Linux's `O_PATH`, which Node does not name. The same on every architecture Node supports. */
const O_PATH = 0o10000000;
/** The most entries of `refuse` folders looked through for a hard link. */
const SCAN_LIMIT = 100_000;

/** Not served, and why. */
export class Refused extends Error {
  constructor(readonly reason: WorkspaceRefusal) {
    super(reason);
  }
}
/** This host cannot do it for any path. */
export class Unsupported extends Error {}
/** The workspace's folder is not there. */
export class Gone extends Error {}

const codeOf = (error: unknown): unknown => (error as { code?: unknown } | null)?.code;
const idOf = (stats: BigIntStats): string => `${stats.dev}:${stats.ino}`;
const versionOf = (s: BigIntStats): string => `${s.dev}:${s.ino}:${s.size}:${s.mtimeNs}:${s.ctimeNs}`;

/** Names Windows opens as a device whatever folder they are in, with or without an extension. */
const WINDOWS_DEVICE = /^(?:con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[0-9\u00b9\u00b2\u00b3])\s*(?:\..*)?$/i;

/**
 * `path` relative to `root` as Windows would read it, or undefined when it is outside or anything
 * in it could mean something else than a file of that name in that folder: a network or device
 * path, a drive's own current folder, an alternate data stream, a device name, or a name ending in
 * a dot or space, which Windows drops.
 */
export function windowsWorkspacePath(root: string, path: string): string | undefined {
  const written = path.replaceAll("/", "\\");
  const absolute = /^[A-Za-z]:\\/.test(written);
  const names = (absolute ? written.slice(3) : written).split("\\");
  if (!absolute && written.startsWith("\\")) return undefined;
  for (const name of names) {
    if (name === "" || name === "." || name === "..") continue;
    if (/[<>:"|?*]/.test(name) || /[. ]$/.test(name) || WINDOWS_DEVICE.test(name)) return undefined;
  }
  if (!absolute && climbs(win32.normalize(written), "\\")) return undefined;
  return inside(win32, win32.resolve(root), win32.resolve(root, written));
}

/** Whether Windows opens `root` as a folder of a local drive: `C:\\…`, not a network or device path. */
export const isWindowsDrivePath = (root: string): boolean => /^[A-Za-z]:[\\/]/.test(root);

/** `path` relative to one of `roots` (the folder as recorded, and as the host resolves it), or undefined. */
export function posixWorkspacePath(roots: readonly string[], path: string): string | undefined {
  if (!posix.isAbsolute(path)) {
    const name = posix.normalize(path);
    return climbs(name, "/") ? undefined : name;
  }
  for (const root of roots) {
    const name = inside(posix, posix.normalize(root), posix.normalize(path));
    if (name !== undefined) return name;
  }
  return undefined;
}

const climbs = (path: string, separator: string): boolean => path === ".." || path.startsWith(`..${separator}`);

/** `path` relative to `root` when it is that folder or below it. Both are absolute and normalized. */
function inside(paths: typeof posix, root: string, path: string): string | undefined {
  const name = paths.relative(root, path);
  return climbs(name, paths.sep) || paths.isAbsolute(name) ? undefined : name || ".";
}

/** A file that was found, and what it was judged by. Paths are the kernel's, as bytes. */
interface Found {
  file: FileHandle;
  root: Buffer;
  real: Buffer;
}

export async function copyWorkspaceFile(
  request: WorkspaceCopyRequest,
  write: (piece: Uint8Array) => Promise<void>,
  seam: WorkspaceReadSeam = {},
): Promise<WorkspaceCopy> {
  const handles: FileHandle[] = [];
  const keep = async (opening: Promise<FileHandle>): Promise<FileHandle> => {
    const handle = await opening;
    handles.push(handle);
    return handle;
  };
  try {
    const platform = seam.platform ?? process.platform;
    const { file, root, real } =
      platform === "linux"
        ? await findOnLinux(request, keep, seam)
        : await findElsewhere(request, keep, seam, platform);
    const path = pathIn(root, real).toString("utf8").replaceAll(sep, "/");
    const stats = await settled(file);
    const version = versionOf(stats);
    // A hard link made since would have moved the change time, so a known version needs no second look.
    const known = request.known !== undefined && request.known === version;
    if (await refusedLocation(real, stats, request.refuse, known ? 0 : (seam.scanLimit ?? SCAN_LIMIT)))
      throw new Refused("protected");
    if (known) return { outcome: "unchanged", path };
    if (stats.size > BigInt(request.maxBytes)) return { outcome: "tooLarge", size: Number(stats.size) };
    const size = Number(stats.size);
    let copied = 0;
    for (;;) {
      // One byte past the size is asked for, so a file that grew is seen without reading on.
      const buffer = Buffer.allocUnsafe(Math.min(PIECE_BYTES, size + 1 - copied));
      const { bytesRead } = await file.read(buffer, 0, buffer.length, copied);
      if (bytesRead === 0) break;
      copied += bytesRead;
      if (copied > size) return { outcome: "changed" };
      await write(buffer.subarray(0, bytesRead));
    }
    if (copied !== size || versionOf(await file.stat({ bigint: true })) !== version) return { outcome: "changed" };
    return { outcome: "copied", size, version, path, bound: true };
  } catch (error) {
    if (error instanceof Refused) return { outcome: "refused", reason: error.reason };
    if (error instanceof Gone) return { outcome: "gone" };
    if (error instanceof Unsupported) return { outcome: "unsupported", detail: error.message };
    throw error;
  } finally {
    await Promise.all(handles.map((handle) => handle.close()));
  }
}

export type Keep = (opening: Promise<FileHandle>) => Promise<FileHandle>;

/** What an error looking for the file means; any other is thrown as it is. */
function lookupRefusal(error: unknown): Refused {
  switch (codeOf(error)) {
    case "ENOENT":
    case "ENOTDIR":
    case "ELOOP":
    case "ENAMETOOLONG":
      return new Refused("missing");
    case "EACCES":
    case "EPERM":
      return new Refused("unreadable");
    // Opening a socket, or a device with nothing behind it.
    case "ENXIO":
    case "ENODEV":
    case "EISDIR":
      return new Refused("not-a-file");
    default:
      throw error;
  }
}

/** The workspace's folder, open, and the name the kernel answers for it through. */
export interface OpenFolder {
  asked: string;
  at: string;
}

export async function openFolderOnLinux(
  request: Pick<WorkspaceCopyRequest, "root" | "rootMayBeLink">,
  keep: Keep,
): Promise<OpenFolder> {
  const directory = O_PATH | constants.O_DIRECTORY | (request.rootMayBeLink ? 0 : constants.O_NOFOLLOW);
  const folder = await keep(open(request.root, directory)).catch((error: unknown) => {
    if (["ENOENT", "ENOTDIR", "ELOOP"].includes(codeOf(error) as string)) throw new Gone();
    throw error;
  });
  const at = `/proc/self/fd/${folder.fd}`;
  const here = await stat(at, { bigint: true }).catch(() => undefined);
  if (!here || idOf(here) !== idOf(await folder.stat({ bigint: true })))
    throw new Unsupported("the daemon's host has no usable /proc, which a contained read needs");
  return { asked: request.root, at };
}

/** The ordinary file `path` leads to from the open folder, found and shown to be in it, not opened. */
export async function locateOnLinux(
  folder: OpenFolder,
  path: string,
  keep: Keep,
  seam: WorkspaceReadSeam = {},
): Promise<Located & { root: Buffer; at: string }> {
  const root = await readlink(folder.at, { encoding: "utf8" });
  const name = posixWorkspacePath([folder.asked, root], path);
  if (name === undefined) throw new Refused("outside");
  await seam.beforeLookup?.();
  const found = await keep(open(`${folder.at}/${name}`, O_PATH)).catch((error: unknown) => {
    throw lookupRefusal(error);
  });
  await seam.found?.();
  const at = `/proc/self/fd/${found.fd}`;
  const [stats, real, rootNow] = await Promise.all([
    found.stat({ bigint: true }),
    readlink(at, { encoding: "buffer" }),
    readlink(folder.at, { encoding: "buffer" }),
  ]);
  if (!below(rootNow, real)) throw new Refused("outside");
  // The path the kernel gives must be this file's: a deleted file's path, for one, is not.
  const named = await lstat(real, { bigint: true }).catch(() => undefined);
  if (!named || idOf(named) !== idOf(stats)) throw new Refused("swapped");
  if (!stats.isFile()) throw new Refused("not-a-file");
  return { root: rootNow, real, stats, at };
}

async function findOnLinux(request: WorkspaceCopyRequest, keep: Keep, seam: WorkspaceReadSeam): Promise<Found> {
  const folder = await openFolderOnLinux(request, keep);
  const { root, real, stats, at } = await locateOnLinux(folder, request.path, keep, seam);
  const file = await keep(open(at, constants.O_RDONLY | constants.O_NONBLOCK | constants.O_NOCTTY)).catch(
    (error: unknown) => {
      throw lookupRefusal(error);
    },
  );
  if (idOf(await file.stat({ bigint: true })) !== idOf(stats)) throw new Refused("swapped");
  return { file, root, real };
}

/** The workspace's folder with links followed, where the kernel is not asked. */
export async function folderElsewhere(
  request: Pick<WorkspaceCopyRequest, "root" | "rootMayBeLink">,
  platform: NodeJS.Platform,
): Promise<string> {
  if (platform === "win32" && !isWindowsDrivePath(request.root))
    throw new Unsupported("a workspace on Windows is read only from a folder of a local drive");
  const here = await (request.rootMayBeLink ? stat : lstat)(request.root).catch((error: unknown) => {
    if (codeOf(error) === "ENOENT" || codeOf(error) === "ENOTDIR") throw new Gone();
    throw error;
  });
  const root = physicalPathOf(request.root);
  if (!here.isDirectory() || root === undefined) throw new Gone();
  return root;
}

/** Where `asked` leads to now, by name, when that is inside `root`. */
export function placeElsewhere(
  folder: string,
  root: string,
  asked: string,
  platform: NodeJS.Platform,
): { path: string; real: string } {
  let name: string | undefined;
  if (platform === "win32") {
    name = windowsWorkspacePath(folder, asked) ?? windowsWorkspacePath(root, asked);
    if (name === undefined) throw new Refused("unsafe-name");
  } else name = posixWorkspacePath([folder, root], asked);
  if (name === undefined) throw new Refused("outside");
  const path = resolve(root, name);
  const real = physicalPathOf(path);
  if (real === undefined) throw new Refused("missing");
  const rest = relative(root, real);
  if (rest === "" || climbs(rest, sep) || isAbsolute(rest)) throw new Refused("outside");
  return { path, real };
}

async function findElsewhere(
  request: WorkspaceCopyRequest,
  keep: Keep,
  seam: WorkspaceReadSeam,
  platform: NodeJS.Platform,
): Promise<Found> {
  const root = await folderElsewhere(request, platform);
  await seam.beforeLookup?.();
  const { path, real } = placeElsewhere(request.root, root, request.path, platform);
  const binding = bindOwnedFs(real);
  if (!binding) throw new Refused("not-a-file");
  if (!binding.exists) throw new Refused("missing");
  const file = await keep(openBoundForRead(binding)).catch((error: unknown) => {
    if (error instanceof OwnedFsNotDispatched) throw new Refused("swapped");
    throw new Refused("unreadable");
  });
  await seam.found?.();
  if (!stillBound(path, binding) || physicalPathOf(request.root) !== root) throw new Refused("swapped");
  return { file, root: Buffer.from(root), real: Buffer.from(real) };
}

const SEPARATOR = Buffer.from(sep);

/** Whether `path` is below the folder `root`. Bytes, since a name need not be valid UTF-8. */
function below(root: Buffer, path: Buffer): boolean {
  const from = root.equals(SEPARATOR) || root.at(-1) === SEPARATOR[0] ? root : Buffer.concat([root, SEPARATOR]);
  return path.length > from.length && path.subarray(0, from.length).equals(from);
}

/** The file's state once its last change is old enough that another would show in its times. */
async function settled(file: FileHandle): Promise<BigIntStats> {
  for (let attempt = 0; ; attempt++) {
    const stats = await file.stat({ bigint: true });
    const latest = stats.ctimeNs > stats.mtimeNs ? stats.ctimeNs : stats.mtimeNs;
    const age = Date.now() - Number(latest / 1_000_000n);
    // A file that never rests is copied all the same; if it changes under the copy, that shows.
    if (age > SETTLE_MS || attempt === 3) return stats;
    await delay(SETTLE_MS + 1);
  }
}

/** A file that was found: where it is, and what the system says of it. */
export interface Located {
  real: Buffer;
  stats: BigIntStats;
}

/**
 * Whether the open file is one of `refuse` or inside one. By place: its path, and every folder above
 * it by device and inode, so a folder mounted a second time is known too. By what it is: the same
 * device and inode as a refused file, and for a file with more than one name, as any file in a
 * refused folder. A location this account may not look at cannot be above a file it was able to
 * reach, but a hard link to something there cannot be ruled out: a file with more than one name is
 * then refused. Any other failure to look at one refuses every file.
 *
 * Beside a refused file, `<its name>.….tmp` is refused as well: Orrery writes a new version there
 * before it takes the place of the old one.
 *
 * Not seen: a folder from inside a refused one that is mounted elsewhere, and a hard link to a
 * version Orrery has since replaced, which is a copy like any other.
 */
async function refusedLocation(
  real: Buffer,
  stats: BigIntStats,
  refuse: readonly string[],
  scanLimit: number,
): Promise<boolean> {
  return (await refusedLocations([{ real, stats }], refuse, scanLimit))[0]!;
}

/**
 * `refusedLocation` for each of `files`. The refused locations are looked at once for all of them,
 * and their folders are looked through at most once, however many files have more than one name.
 */
export async function refusedLocations(
  files: readonly Located[],
  refuse: readonly string[],
  scanLimit = SCAN_LIMIT,
): Promise<boolean[]> {
  const places: Buffer[] = [];
  const staged: Buffer[] = [];
  const single = new Set<string>();
  const folders = new Map<string, Buffer>();
  let unseen = false;
  for (const path of refuse) {
    const beside = await realpath(dirname(path), { encoding: "buffer" }).catch(() => undefined);
    if (beside) staged.push(Buffer.concat([beside, SEPARATOR, Buffer.from(`${basename(path)}.`)]));
    try {
      const [entry, at] = await Promise.all([stat(path, { bigint: true }), realpath(path, { encoding: "buffer" })]);
      places.push(at);
      if (entry.isDirectory()) folders.set(idOf(entry), at);
      else single.add(idOf(entry));
    } catch (error) {
      if (codeOf(error) === "EACCES" || codeOf(error) === "EPERM") unseen = true;
      else if (codeOf(error) !== "ENOENT" && codeOf(error) !== "ENOTDIR") return files.map(() => true);
    }
  }
  /** Identities of folders already looked at; undefined for one that could not be. */
  const looked = new Map<string, string | undefined>();
  const isPlacedIn = async ({ real, stats }: Located): Promise<boolean> => {
    if (single.has(idOf(stats))) return true;
    if (places.some((at) => at.equals(real) || below(at, real))) return true;
    if (real.toString("latin1").endsWith(".tmp") && staged.some((name) => real.subarray(0, name.length).equals(name)))
      return true;
    for (let folder = parentOf(real); folder; folder = parentOf(folder)) {
      const name = folder.toString("latin1");
      if (!looked.has(name)) {
        const entry = await lstat(folder, { bigint: true }).catch(() => undefined);
        looked.set(name, entry && idOf(entry));
      }
      const id = looked.get(name);
      if (id === undefined || folders.has(id)) return true;
    }
    return false;
  };
  const refused: boolean[] = [];
  for (const file of files) refused.push(await isPlacedIn(file));
  if (scanLimit === 0) return refused;
  const linked = files.map(({ stats }, n) => (!refused[n] && stats.nlink > 1n ? idOf(stats) : undefined));
  const wanted = new Set(linked.filter((id) => id !== undefined));
  if (wanted.size === 0) return refused;
  const found = unseen ? undefined : await linkedFrom([...folders.values()], wanted, scanLimit);
  return refused.map((no, n) => no || (linked[n] !== undefined && (!found || found.has(linked[n]))));
}

/** `real` relative to the folder `root` it is below. */
export function pathIn(root: Buffer, real: Buffer): Buffer {
  let from = root.length;
  while (real[from] === SEPARATOR[0]) from++;
  return real.subarray(from);
}

/** The folder a path is in, or undefined for the root of the file system. */
function parentOf(path: Buffer): Buffer | undefined {
  const parent = Buffer.from(dirname(path.toString("latin1")), "latin1");
  return parent.equals(path) || parent.length === 0 ? undefined : parent;
}

/** Which of the files `wanted` are in one of `folders`, at any depth; undefined when that cannot be told. */
async function linkedFrom(
  folders: readonly Buffer[],
  wanted: ReadonlySet<string>,
  limit: number,
): Promise<Set<string> | undefined> {
  const waiting = [...folders];
  const found = new Set<string>();
  let seen = 0;
  for (let folder = waiting.pop(); folder; folder = waiting.pop()) {
    let entries;
    try {
      entries = await readdir(folder, { encoding: "buffer" });
    } catch (error) {
      if (codeOf(error) === "ENOENT") continue;
      return undefined;
    }
    seen += entries.length;
    if (seen > limit) return undefined;
    const at = folder;
    const paths = entries.map((entry) => Buffer.concat([at, SEPARATOR, entry]));
    for (let from = 0; from < paths.length; from += 64) {
      const told = await Promise.all(
        paths.slice(from, from + 64).map(async (path) => {
          try {
            const entry = await lstat(path, { bigint: true });
            if (entry.isDirectory()) waiting.push(path);
            else if (wanted.has(idOf(entry))) found.add(idOf(entry));
            return true;
          } catch (error) {
            return codeOf(error) === "ENOENT";
          }
        }),
      );
      if (told.includes(false)) return undefined;
      if (found.size === wanted.size) return found;
    }
  }
  return found;
}
