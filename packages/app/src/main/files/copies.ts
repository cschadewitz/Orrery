/**
 * Checked files on their way out of the cache (#2542): to where a person saves them, and into the
 * private folder of `opened-copies.ts`.
 *
 * A copy is written to a staging file of its own (`wx`, 0600, a random name) in the folder it is
 * for, hashed as it is written, flushed, marked as from the internet and only then given its name.
 * So a name never stands for half a file, and a copy that fails or is cancelled takes its staging
 * file with it. No other file is ever removed.
 *
 * **A name is taken with a link**, which the system refuses if anything has the name, in one step:
 * whatever another program does meanwhile, its file stays. So nothing is ever replaced, also not a
 * file the person said yes to replacing in the system's dialog: no system call replaces that file
 * and no other. A disk without links (FAT, exFAT, some shares) cannot take a name this way, and
 * there nothing is saved (`NoFreeName`).
 *
 * That is about the name a file is saved under. Nothing here guards the staging file itself against
 * another program of the same person, which could find its random name and replace it.
 */
import { createHash, randomBytes } from "node:crypto";
import { chmod, link, open, rm } from "node:fs/promises";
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

/** Where a copy goes: under `name`, or the first numbered one that nobody has. */
export interface CopyTo {
  folder: string;
  name: string;
}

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
    const may = () => {
      signal.throwIfAborted();
      still?.();
    };
    const name = await publish(staging, to, mode, may);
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

/** Gives the finished staging file its name and its mode, and answers the name. `may` is asked before every try. */
async function publish(staging: string, to: CopyTo, mode: number, may: () => void): Promise<string> {
  // The mode goes through the open file, never through a name that could be another file's by then.
  const handle = await open(staging, "r+");
  try {
    // Windows deletes no read-only file, so there its mode waits until it has lost the other name.
    const windows = process.platform === "win32";
    if (!windows) await handle.chmod(mode);
    for (let count = 0; count < NAMES_TRIED; count += 1) {
      const name = numbered(to.name, count);
      try {
        await patiently(async () => {
          may();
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
      if (windows && !(mode & 0o200)) await handle.chmod(mode);
      return name;
    }
    throw new NameTaken("Every name tried is taken");
  } finally {
    await handle.close();
  }
}

/** What a disk without links answers: Linux, macOS and Windows each have their own. */
const NO_LINKS = new Set(["EPERM", "ENOTSUP", "EOPNOTSUPP", "ENOSYS", "EISDIR", "EINVAL"]);

/** Windows refuses for a moment while a scanner or an index reads the file. */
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
