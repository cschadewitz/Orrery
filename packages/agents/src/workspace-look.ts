/**
 * Which of some paths are files of a run's workspace that may be served (#2544, incubating flag
 * `remote-files`): what every kind of host answers for a listing, and how the daemon's own host does
 * it. `hosts/ssh-workspace-look.ts` is the same for an SSH host.
 *
 * It is the lookup of `workspace-read.ts` without the read: the same folder, the same containment,
 * the same `refuse` locations, for a batch of paths at once. No file is opened for reading, so
 * nothing here says anything about contents. What it answers is as old as the look: a file that is
 * asked for later is judged again, on the file that is opened then. That is also why macOS and
 * Windows, where the look goes by name, need nothing more here.
 */
import { isUtf8 } from "node:buffer";
import { constants, type BigIntStats } from "node:fs";
import { access, lstat, type FileHandle } from "node:fs/promises";
import { sep } from "node:path";
import {
  folderElsewhere,
  Gone,
  locateOnLinux,
  openFolderOnLinux,
  pathIn,
  placeElsewhere,
  Refused,
  refusedLocations,
  Unsupported,
  type Keep,
  type Located,
  type WorkspaceCopyRequest,
} from "./workspace-read.js";

export interface WorkspaceLookRequest extends Pick<WorkspaceCopyRequest, "root" | "rootMayBeLink" | "refuse"> {
  /** Each relative to the workspace, or absolute and inside it. */
  paths: readonly string[];
}

/** An ordinary file of the workspace that this account may read. */
export interface WorkspaceEntry {
  /** Where it is, relative to the workspace, with links followed and `/` between names. */
  path: string;
  size: number;
  /** When it last changed, in ms since 1970. */
  changedAt: number;
}

export type WorkspaceLook =
  /** One answer for each path, in order: undefined for what is not served, and nobody is told why. */
  | { outcome: "looked"; files: (WorkspaceEntry | undefined)[] }
  /** The workspace's folder is not there. */
  | { outcome: "gone" }
  /** This host cannot do it for any path; `detail` says why, and says nothing about a path. */
  | { outcome: "unsupported"; detail: string };

/** Files looked up at the same time: each holds a file descriptor for that moment. */
const AT_ONCE = 32;

type Found = Located & { root: Buffer };

export async function lookAtWorkspaceFiles(
  request: WorkspaceLookRequest,
  platform: NodeJS.Platform = process.platform,
): Promise<WorkspaceLook> {
  try {
    const found = await (platform === "linux" ? lookOnLinux(request) : lookElsewhere(request, platform));
    const known = found.filter((file) => file !== undefined);
    const refused = await refusedLocations(known, request.refuse);
    const served = new Set(known.filter((_, n) => !refused[n]));
    return { outcome: "looked", files: found.map((file) => (file && served.has(file) ? entryOf(file) : undefined)) };
  } catch (error) {
    if (error instanceof Gone) return { outcome: "gone" };
    if (error instanceof Unsupported) return { outcome: "unsupported", detail: error.message };
    throw error;
  }
}

function entryOf({ root, real, stats }: Found): WorkspaceEntry | undefined {
  const path = pathIn(root, real);
  // A name that is not text cannot be asked for by path.
  if (!isUtf8(path)) return undefined;
  return { path: path.toString("utf8").replaceAll(sep, "/"), size: Number(stats.size), changedAt: changedAt(stats) };
}

const changedAt = (stats: BigIntStats): number => Number(stats.mtimeNs / 1_000_000n);

async function lookOnLinux(request: WorkspaceLookRequest): Promise<(Found | undefined)[]> {
  const kept = keeper();
  try {
    const folder = await openFolderOnLinux(request, kept.keep);
    const found: (Found | undefined)[] = [];
    for (let from = 0; from < request.paths.length; from += AT_ONCE)
      found.push(
        ...(await Promise.all(
          request.paths.slice(from, from + AT_ONCE).map(async (path) => {
            const held = keeper();
            try {
              const { root, real, stats, at } = await locateOnLinux(folder, path, held.keep);
              await access(at, constants.R_OK);
              return { root, real, stats };
            } catch (error) {
              return notServed(error);
            } finally {
              await held.close();
            }
          }),
        )),
      );
    return found;
  } finally {
    await kept.close();
  }
}

async function lookElsewhere(request: WorkspaceLookRequest, platform: NodeJS.Platform): Promise<(Found | undefined)[]> {
  const root = await folderElsewhere(request, platform);
  const found: (Found | undefined)[] = [];
  for (const asked of request.paths) {
    try {
      const { real } = placeElsewhere(request.root, root, asked, platform);
      const stats = await lstat(real, { bigint: true });
      if (!stats.isFile()) throw new Refused("not-a-file");
      await access(real, constants.R_OK);
      found.push({ root: Buffer.from(root), real: Buffer.from(real), stats });
    } catch (error) {
      found.push(notServed(error));
    }
  }
  return found;
}

/** A path that is refused, or whose file went or may not be read, is not listed; other errors are thrown. */
function notServed(error: unknown): undefined {
  if (error instanceof Refused) return undefined;
  const code = (error as { code?: unknown } | null)?.code;
  if (["ENOENT", "ENOTDIR", "EACCES", "EPERM"].includes(code as string)) return undefined;
  throw error;
}

/** Holds what is opened through `keep` until `close`. */
function keeper(): { keep: Keep; close: () => Promise<void> } {
  const handles: FileHandle[] = [];
  return {
    keep: async (opening) => {
      const handle = await opening;
      handles.push(handle);
      return handle;
    },
    close: async () => void (await Promise.all(handles.splice(0).map((handle) => handle.close()))),
  };
}
