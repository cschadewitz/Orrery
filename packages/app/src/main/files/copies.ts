/**
 * Checked files on their way out of the cache (#2542): to where a person saves them, and into the
 * private folder of `opened-copies.ts`.
 *
 * A copy is written to a staging file of its own (`wx`, 0600, a random name) in the folder it is
 * for, hashed as it is written, flushed, marked as from the internet and only then given its name.
 * So a name never stands for half a file, and a copy that fails or is cancelled takes its staging
 * file with it. No other file is ever removed.
 *
 * **A free name is taken with a link**, which the system refuses if anything has the name, in one
 * step: whatever another program does meanwhile, its file stays. A disk without links (FAT, exFAT,
 * some shares) cannot do that, so there nothing is saved under a new name (`NoFreeName`).
 * **A file the person said yes to replacing** is looked at again right before every try. Node has
 * no call that looks and replaces in one step, so a file put there between those two is replaced.
 */
import { createHash, randomBytes } from "node:crypto";
import { chmod, link, lstat, open, rename, rm } from "node:fs/promises";
import { join } from "node:path";
import { syncDirectory } from "./cache-index.js";
import { FileFailure } from "./failure.js";
import { markFromInternet, type Mark, type MarkTools } from "./marks.js";
import { numbered } from "./safe-name.js";

/** A whole file whose hash was checked. */
export interface CheckedFile {
  readonly size: number;
  readonly contentHash: string;
  read(offset: number, length: number): Promise<Uint8Array>;
}

/** Where a copy goes. `free` finds a name nobody has; `named` takes exactly this one. */
export type CopyTo =
  | { how: "free"; folder: string; name: string }
  /** `replace`: the file the person said yes to replacing. Any other file of that name is left alone. */
  | { how: "named"; folder: string; name: string; replace?: FileIdentity };

export type FileIdentity = { dev: bigint; ino: bigint };

/** The file at `path` as it is now, or `undefined` when there is none or it cannot be looked at. */
export const identityOf = (path: string): Promise<(FileIdentity & { size: bigint }) | undefined> =>
  lstat(path, { bigint: true }).catch(() => undefined);

const same = (a: FileIdentity | undefined, b: FileIdentity | undefined): boolean =>
  a !== undefined && a.dev === b?.dev && a.ino === b.ino;

export interface CopyOptions {
  signal: AbortSignal;
  marks?: MarkTools;
  /** A copy that must carry the mark where the system has one: it is refused without it. */
  mustMark?: boolean;
  /** Called right before the copy gets its name. Throws if it must not. */
  still?: () => void;
  /** The copy's mode. By default what the person's other new files get. */
  mode?: number;
}

const CHUNK_BYTES = 1024 * 1024;
const NAMES_TRIED = 1000;

export class NameTaken extends Error {}
export class NotMarked extends Error {}
/** The disk cannot give a file a name without the risk of replacing another one. */
export class NoFreeName extends Error {}

export async function copyOut(
  file: CheckedFile,
  to: CopyTo,
  { signal, still, marks, mustMark = false, mode = 0o666 & ~process.umask() }: CopyOptions,
): Promise<{ path: string; name: string; mark: Mark }> {
  const staging = join(to.folder, `.orrery-${randomBytes(16).toString("hex")}.part`);
  signal.throwIfAborted();
  const handle = await open(staging, "wx", 0o600);
  try {
    try {
      const hash = createHash("sha256");
      for (let at = 0; at < file.size; at += CHUNK_BYTES) {
        const bytes = await file.read(at, Math.min(CHUNK_BYTES, file.size - at));
        signal.throwIfAborted();
        hash.update(bytes);
        for (let written = 0; written < bytes.length;)
          written += (await handle.write(bytes, written, bytes.length - written)).bytesWritten;
      }
      if (hash.digest("hex") !== file.contentHash) throw new FileFailure("damaged");
      await handle.sync();
    } finally {
      await handle.close();
    }
    const mark = await markFromInternet(staging, marks);
    if (mark === "failed" && mustMark) throw new NotMarked("The mark for files from the internet could not be set");
    // After the mark: Windows writes no stream of a read-only file. There it waits for the name too,
    // since a read-only file's other name is not deleted.
    const windows = process.platform === "win32";
    if (!windows) await chmod(staging, mode);
    const name = await publish(staging, to, () => {
      signal.throwIfAborted();
      still?.();
    });
    if (windows && !(mode & 0o200)) await chmod(join(to.folder, name), mode);
    // The copy is there. One that is not yet flushed to the disk's own list is not a failure.
    await syncDirectory(to.folder).catch(() => undefined);
    return { path: join(to.folder, name), name, mark };
  } catch (error) {
    // Windows deletes no read-only file.
    await chmod(staging, 0o600).catch(() => undefined);
    await rm(staging, { force: true });
    throw error;
  }
}

/** Gives the finished staging file its name, and answers it. `still` is asked before every try. */
async function publish(staging: string, to: CopyTo, still: () => void): Promise<string> {
  const { replace } = to.how === "named" ? to : {};
  const chosen = join(to.folder, to.name);
  if (replace && (await identityOf(chosen))) {
    await patiently(async () => {
      if (!same(await identityOf(chosen), replace)) throw new NameTaken("Another file has this name now");
      still();
      await rename(staging, chosen);
    });
    return to.name;
  }
  for (let count = 0; count < (to.how === "free" ? NAMES_TRIED : 1); count += 1) {
    const name = numbered(to.name, count);
    try {
      await patiently(async () => {
        still();
        await link(staging, join(to.folder, name));
      });
    } catch (error) {
      const { code = "" } = error as NodeJS.ErrnoException;
      if (code === "EEXIST") continue;
      if (NO_LINKS.has(code)) throw new NoFreeName("This disk has no links", { cause: error });
      throw error;
    }
    // The file has its name. The other one is only a name too, and one that stays is not a failure.
    await patiently(() => rm(staging, { force: true })).catch(() => undefined);
    return name;
  }
  throw new NameTaken("A file with this name is there");
}

/** What a disk without links answers: Linux, macOS and Windows each have their own. */
const NO_LINKS = new Set(["EPERM", "ENOTSUP", "EOPNOTSUPP", "ENOSYS", "EISDIR", "EINVAL"]);

/** Windows refuses for a moment while a scanner or an index reads either file. */
async function patiently(work: () => Promise<void>): Promise<void> {
  for (let tries = 0; ; tries += 1) {
    try {
      return await work();
    } catch (error) {
      const { code = "" } = error as NodeJS.ErrnoException;
      if (process.platform !== "win32" || tries === 20 || !["EPERM", "EACCES", "EBUSY"].includes(code)) throw error;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }
}
