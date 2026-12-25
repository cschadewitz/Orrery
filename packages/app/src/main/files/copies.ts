/**
 * Checked files on their way out of the cache (#2542): to where a person saves them, and into the
 * private folder of `opened-copies.ts`.
 *
 * A copy is written to a staging file of its own (`wx`, 0600, a random name) in the folder it is
 * for, hashed as it is written, flushed, marked as from the internet and only then given its name.
 * So a name never stands for half a file, and a copy that fails or is cancelled takes its staging
 * file with it. No other file is ever removed.
 */
import { createHash, randomBytes } from "node:crypto";
import { chmod, lstat, open, rename, rm } from "node:fs/promises";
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
  /** The copy's mode. By default what the person's other new files get. */
  mode?: number;
}

const CHUNK_BYTES = 1024 * 1024;
const NAMES_TRIED = 1000;

export class NameTaken extends Error {}
export class NotMarked extends Error {}

export async function copyOut(
  file: CheckedFile,
  to: CopyTo,
  { signal, marks, mustMark = false, mode = 0o666 & ~process.umask() }: CopyOptions,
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
    signal.throwIfAborted();
    // After the mark: Windows writes no stream of a read-only file.
    await chmod(staging, mode);
    const name = await publish(staging, to);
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

/** Gives the finished staging file its name, and answers it. */
async function publish(staging: string, to: CopyTo): Promise<string> {
  if (to.how === "named" && same(await identityOf(join(to.folder, to.name)), to.replace)) {
    await renameOver(staging, join(to.folder, to.name));
    return to.name;
  }
  for (let count = 0; count < (to.how === "free" ? NAMES_TRIED : 1); count += 1) {
    const name = numbered(to.name, count);
    const path = join(to.folder, name);
    // An empty file made under the name first, which fails if there is one: from then on it is ours.
    let made: FileIdentity;
    try {
      const reserved = await open(path, "wx", 0o600);
      made = await reserved.stat({ bigint: true }).finally(() => reserved.close());
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "EEXIST") continue;
      throw error;
    }
    try {
      await renameOver(staging, path);
      return name;
    } catch (error) {
      const now = await identityOf(path);
      if (same(now, made) && now?.size === 0n) await rm(path, { force: true });
      throw error;
    }
  }
  throw new NameTaken("A file with this name is there");
}

/** Windows refuses for a moment while a scanner or an index reads either file. */
async function renameOver(from: string, to: string): Promise<void> {
  for (let tries = 0; ; tries += 1) {
    try {
      return await rename(from, to);
    } catch (error) {
      const { code = "" } = error as NodeJS.ErrnoException;
      if (process.platform !== "win32" || tries === 20 || !["EPERM", "EACCES", "EBUSY"].includes(code)) throw error;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }
}
