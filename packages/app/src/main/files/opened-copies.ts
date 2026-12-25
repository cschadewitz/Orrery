/**
 * The files handed to other programs (#2542): the ones a person opened, and the ones they drag out
 * of the window. Each is a copy in a folder of its own inside one private folder of the app's data,
 * under a name the program can show, and read-only, because a change to it goes nowhere.
 *
 * Copies go after a day: at the app's start and hourly. Windows refuses to
 * delete a file a program holds open without allowing that, and such a copy stays for the next
 * time. macOS and Linux do not say: there a program that has the file open keeps reading it, and
 * one that opens it again by its name after a day does not find it.
 */
import { randomBytes } from "node:crypto";
import { chmod, lstat, mkdir, readdir, rm, rmdir, unlink } from "node:fs/promises";
import { dirname, join } from "node:path";
import { copyOut, type CheckedFile } from "./copies.js";
import type { MarkTools } from "./marks.js";

export const OPENED_COPY_MAX_AGE_MS = 24 * 60 * 60 * 1000;

/** The app's data path is long already, and some Windows programs stop at 260 characters in all. */
export const OPENED_NAME_MAX_BYTES = 100;

/** The folders made here. Anything else in the private folder is not touched. */
const OWN = /^[0-9a-f]{32}$/;

export interface OpenedCopiesOptions {
  dir: string;
  /** Every change on disk runs inside this: the app's writer barrier. */
  write?: <T>(work: () => Promise<T>) => Promise<T>;
  marks?: MarkTools;
  now?: () => number;
  remove?: (path: string) => Promise<void>;
}

export class OpenedCopies {
  constructor(private readonly options: OpenedCopiesOptions) {}

  /** A marked, read-only copy called `name` (`safe-name.ts`). Throws `NotMarked` where the mark cannot be set. */
  async add(file: CheckedFile, name: string, signal: AbortSignal): Promise<string> {
    const folder = join(this.options.dir, randomBytes(16).toString("hex"));
    await this.write(async () => {
      await this.privateFolder();
      await mkdir(folder, { mode: 0o700 });
    });
    try {
      const { marks } = this.options;
      const to = { how: "free", folder, name } as const;
      const copy = { signal, mustMark: true, mode: 0o400, ...(marks ? { marks } : {}) };
      return (await this.write(() => copyOut(file, to, copy))).path;
    } catch (error) {
      await this.write(() => rmdir(folder)).catch(() => undefined);
      throw error;
    }
  }

  /** Deletes one copy now, by the path `add` gave. Never throws: what cannot go now goes with its age. */
  async drop(path: string): Promise<void> {
    await this.write(() => this.discard(dirname(path))).catch(() => undefined);
  }

  /** Deletes the copies older than a day that no program holds. Never throws. */
  async clean(): Promise<void> {
    const oldest = (this.options.now?.() ?? Date.now()) - OPENED_COPY_MAX_AGE_MS;
    const root = await lstat(this.options.dir).catch(() => undefined);
    if (!root?.isDirectory()) return;
    for (const entry of await readdir(this.options.dir).catch(() => [])) {
      const folder = join(this.options.dir, entry);
      const stat = OWN.test(entry) ? await lstat(folder).catch(() => undefined) : undefined;
      if (!stat?.isDirectory() || stat.mtimeMs > oldest) continue;
      await this.write(() => this.discard(folder)).catch(() => undefined);
    }
  }

  private async discard(folder: string): Promise<void> {
    for (const name of await readdir(folder)) {
      const path = join(folder, name);
      if (!(await lstat(path)).isFile()) {
        // Something a program put beside it.
        await rm(path, { recursive: true, force: true });
        continue;
      }
      await chmod(path, 0o600);
      try {
        await (this.options.remove ?? unlink)(path);
      } catch (error) {
        await chmod(path, 0o400).catch(() => undefined);
        throw error;
      }
    }
    await rmdir(folder);
  }

  private async privateFolder(): Promise<void> {
    const { dir } = this.options;
    await mkdir(dir, { recursive: true, mode: 0o700 });
    if (!(await lstat(dir)).isDirectory()) throw new Error("The folder for opened files is not a folder");
    if (process.platform !== "win32") await chmod(dir, 0o700);
  }

  private write<T>(work: () => Promise<T>): Promise<T> {
    return this.options.write ? this.options.write(work) : work();
  }
}
