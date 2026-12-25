/**
 * Restoring a Windows store-format backup (#1797): `orrery store restore <backup.zip> <new folder>`.
 *
 * A Windows backup is a ZIP archive in a backup slot (backup-archive.ts, #910). Extracting it by
 * hand keeps the bytes but not the owner-only access that protects the execution key and private
 * records, so this is the supported way back:
 *
 * 1. The whole archive is read first: every checksum, a manifest this Orrery knows, as many files
 *    as the manifest counts, and only names that stay inside the new folder. Nothing is created
 *    before that.
 * 2. It is extracted into a new staging folder beside the destination. Every directory is created
 *    private and every file new inside one, so its access comes from there, never from the archive.
 * 3. The staged tree is then listed: exactly the archive's entries, each file's bytes read back and
 *    compared, and each entry verified as this user's and private ({@link PrivateCopyBackend}).
 * 4. Only then is it renamed to the destination, which must not exist. A store that is not verified
 *    is therefore never at the path someone would open; a failure removes the staging folder, and
 *    a killed process leaves only that.
 *
 * The archive and the store it came from are only read, so a store refused as NEWER or INTERRUPTED
 * can still be gone back from. The restored store is in the format the backup was taken from: a
 * marker says so when the original had one, and there is none when it did not, exactly as the
 * Orrery that wrote it left it. The backup's own manifest is not store data and is left out.
 */
import { randomUUID } from "node:crypto";
import { lstat, open, readdir, realpath, rm, utimes } from "node:fs/promises";
import { basename, dirname, join, resolve } from "node:path";
import { OrreryError } from "@orrery/core";
import { ArchiveDamaged, readArchive, type ArchiveListing } from "./backup-archive.js";
import { createDurable, replaceFile, syncDirectory } from "./durable-file.js";
import {
  CarryoverRefused,
  digest,
  ManifestSchema,
  present,
  privateDirectory,
  STORE_FORMAT_BACKUP_DIR,
  STORE_FORMAT_BACKUP_MANIFEST,
  unsafeCopy,
  type PrivateCopyBackend,
} from "./store-format-carryover.js";
import { STORE_FORMAT_FILE } from "./store-backend.js";
import { STORE_WRITERS_DIR } from "./store-writers.js";
import { STORE_FORMAT_HISTORY, StoreFormatError, type StoreFormatMarker } from "./store-format.js";

export interface RestoredBackup {
  /** The new store's folder. */
  storeDir: string;
  /** The format it is in; "unmarked" for a store from before formats were recorded. */
  from: string;
  /** When the backup was taken (ISO 8601). */
  createdAt: string;
  files: number;
}

export interface RestoreBackupOptions {
  /** The Orrery version doing the restore, recorded in the restored store's marker. */
  appVersion: string;
  /** How private entries are created and verified. Required: there is no unverified restore. */
  privacy: PrivateCopyBackend;
  now?: () => Date;
  /** Injected for tests: runs on the staged tree before it is verified. */
  afterExtract?: (staging: string) => Promise<void>;
}

/**
 * Whether a `/`-separated archive path names something strictly inside the folder it is extracted
 * into, on Windows as well: no `..`, also not with the trailing dots and spaces Windows drops, no
 * other separator, and no colon (a drive or an alternate data stream).
 */
const staysInside = (path: string): boolean =>
  // eslint-disable-next-line no-control-regex
  !/[\\:\u0000-\u001f]/.test(path) && path.split("/").every((part) => part.replace(/[. ]+$/, "") !== "");

/** The archive's directories and files, parents first, without its manifest. */
function layout(archive: ArchiveListing, refuse: (why: string) => never): { dirs: string[]; files: string[] } {
  const dirs: string[] = [];
  const files: string[] = [];
  const known = new Set([""]);
  for (const name of archive.entries.keys()) {
    if (name === STORE_FORMAT_BACKUP_MANIFEST) continue;
    const dir = name.endsWith("/");
    const path = dir ? name.slice(0, -1) : name;
    if (!staysInside(path)) refuse(`it names ${JSON.stringify(name)}, which is not a path inside a store`);
    if (!known.has(path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : ""))
      refuse(`it lists ${JSON.stringify(name)} without its folder`);
    if (dir) known.add(path);
    (dir ? dirs : files).push(path);
  }
  return { dirs, files };
}

/** Store entries whose names alone say whose they are: one is enough. */
const STORE_ONLY = [
  STORE_FORMAT_FILE,
  STORE_FORMAT_BACKUP_DIR,
  STORE_WRITERS_DIR,
  ".workspace-identified",
  "workspace-identity",
  "private-execution",
  "private-workflows",
  "metadata.sqlite",
  "work-items.json",
  "request-admissions.json",
  "admission-retries",
  "continuation-locators",
];
/** Collections every release writes at the store's root; a project may have one such file, not two. */
const COLLECTIONS = ["requests.json", "plans.json", "dependencies.json", "risks.json", "decisions.json"];
/** Folders a project may have as well, with the records only Orrery writes in them. */
const RECORDS: readonly [folder: string, record: RegExp][] = [
  ["runs", /^run_.+\.jsonl$/],
  ["plans", /^plan_.+\.jsonl$/],
  ["leases", /^run_.+\.json$/],
  ["claims", /^wi_.+\.json$/],
];

/**
 * Whether `dir` is the root of a store any release wrote. Releases before 0.7 left no marker and
 * no workspace identity (0.6.0's demo store has neither), so what a store holds is looked at too.
 * A folder that cannot be read is an error, never "not a store".
 */
async function isStoreRoot(dir: string): Promise<boolean> {
  if ([".orrery", ".orca"].includes(basename(dir).toLowerCase())) return true; // rename-keep: stores set up before the rename
  for (const name of STORE_ONLY) if (await present(join(dir, name))) return true;
  let collections = 0;
  for (const name of COLLECTIONS) if (await present(join(dir, name))) collections++;
  if (collections > 1) return true;
  for (const [folder, record] of RECORDS) {
    if (!(await present(join(dir, folder)))) continue;
    const names = await readdir(join(dir, folder)).catch((error: NodeJS.ErrnoException) => {
      if (error.code === "ENOTDIR" || error.code === "ENOENT") return [];
      throw error;
    });
    if (names.some((name) => record.test(name))) return true;
  }
  return (await present(join(dir, "artifacts", "blobs"))) && (await present(join(dir, "artifacts", "index.jsonl")));
}

/** Refuses a destination that exists, has no parent folder, or is inside a store. */
async function newDestination(destination: string): Promise<string> {
  const refuse = (why: string) => new OrreryError("CONFIG_INVALID", `${why} Nothing was restored.`);
  const wanted = resolve(destination);
  let parent: string;
  try {
    // The real path: the Windows boundary accepts no alias of a folder.
    parent = await realpath(dirname(wanted));
  } catch {
    throw refuse(`${dirname(wanted)} does not exist: a backup is restored into a new folder inside an existing one.`);
  }
  for (let at = parent; ; at = dirname(at)) {
    const inside = await isStoreRoot(at).catch((error: unknown) => {
      throw refuse(`Cannot tell whether ${at} is a store: ${(error as Error).message}.`);
    });
    if (inside) throw refuse(`${wanted} is inside the store ${at}: choose a new folder outside it.`);
    if (dirname(at) === at) break;
  }
  const target = join(parent, basename(wanted));
  if (await present(target)) throw refuse(`${target} already exists: a backup is restored only into a new folder.`);
  return target;
}

/** Throws unless `staging` holds exactly `expected` (path → sha256, "" for a directory), all of it private. */
async function verifyStaged(
  staging: string,
  expected: ReadonlyMap<string, string>,
  privacy: PrivateCopyBackend,
): Promise<void> {
  if (!(await privacy.privateRoot(staging).catch(() => false))) throw unsafeCopy(staging);
  let seen = 0;
  const walk = async (dir: string, prefix: string) => {
    for (const name of await readdir(dir)) {
      const relative = `${prefix}${name}`;
      const path = join(dir, name);
      const hash = expected.get(relative);
      const info = await lstat(path);
      const kind = info.isDirectory() ? "dir" : info.isFile() ? "file" : undefined;
      if (hash === undefined || kind !== (hash === "" ? "dir" : "file"))
        throw new CarryoverRefused("UNREADABLE", `${path} is not what the backup holds, so nothing was restored.`);
      if (!(await privacy.privateEntry(path, kind).catch(() => false))) throw unsafeCopy(path);
      seen++;
      if (kind === "dir") await walk(path, `${relative}/`);
      else if ((await digest(path)) !== hash)
        throw new CarryoverRefused("UNREADABLE", `${path} differs from the backup, so nothing was restored.`);
    }
  };
  await walk(staging, "");
  if (seen !== expected.size)
    throw new CarryoverRefused(
      "UNREADABLE",
      `${staging} does not hold everything in the backup, so nothing was restored.`,
    );
}

/** Restore the Windows backup `archive` as a new store at `destination`. Throws {@link StoreFormatError}. */
export async function restoreFormatBackup(
  archive: string,
  destination: string,
  options: RestoreBackupOptions,
): Promise<RestoredBackup> {
  const { privacy } = options;
  const source = resolve(archive);
  const unreadable = (why: string): never => {
    throw new StoreFormatError("UNREADABLE", `${source} cannot be restored: ${why}. Nothing was restored.`, source);
  };
  const target = await newDestination(destination);

  let listing: ArchiveListing;
  try {
    listing = await readArchive(source, { keep: [STORE_FORMAT_BACKUP_MANIFEST] });
  } catch (error) {
    return unreadable(
      error instanceof ArchiveDamaged
        ? `it is not a complete Orrery store backup (${error.message})`
        : `it could not be read (${(error as Error).message})`,
    );
  }
  const manifest = (() => {
    try {
      const text = listing.texts.get(STORE_FORMAT_BACKUP_MANIFEST)?.toString("utf8") ?? "";
      return ManifestSchema.parse(JSON.parse(text));
    } catch {
      return unreadable("it holds no Orrery backup manifest this version can read");
    }
  })();
  const { from } = manifest;
  if (from !== "unmarked" && !STORE_FORMAT_HISTORY.some((format) => format.epoch === from))
    throw new StoreFormatError(
      "NEWER",
      `${source} holds a store in format ${from}, which this Orrery does not know. Restore it with the Orrery version that made the backup. Nothing was restored.`,
      source,
    );
  const { dirs, files } = layout(listing, unreadable);
  if (files.length !== manifest.files)
    unreadable(`it holds ${files.length} files and its manifest counts ${manifest.files}`);

  const expected = new Map<string, string>(dirs.map((path) => [path, ""]));
  for (const path of files) expected.set(path, listing.entries.get(path)!);

  const staging = join(dirname(target), `.${basename(target)}.restoring-${randomUUID()}`);
  try {
    await privateDirectory(privacy, staging);
    for (const path of dirs) await privateDirectory(privacy, join(staging, path));
    const times = new Map<string, Date>();
    await readArchive(source, {
      extract: async (name, mtime) => {
        // The archive is read again: anything the first read did not list is not extracted.
        if (name === STORE_FORMAT_BACKUP_MANIFEST || !expected.get(name)) return undefined;
        times.set(name, mtime);
        const output = await open(join(staging, name), "wx", 0o600);
        return {
          write: async (chunk) => {
            for (let done = 0; done < chunk.length;)
              done += (await output.write(chunk, done, chunk.length - done)).bytesWritten;
          },
          close: async () => {
            try {
              await output.sync();
            } finally {
              await output.close();
            }
          },
        };
      },
    });
    for (const [path, mtime] of times) await utimes(join(staging, path), mtime, mtime);
    if (from !== "unmarked") {
      const marker: StoreFormatMarker = {
        format: 1,
        epoch: from,
        writtenBy: options.appVersion,
        updatedAt: (options.now ?? (() => new Date()))().toISOString(),
      };
      const path = join(staging, STORE_FORMAT_FILE);
      await createDurable(path, JSON.stringify(marker, null, 2) + "\n");
      expected.set(STORE_FORMAT_FILE, await digest(path));
    }
    for (const path of [...dirs].reverse()) await syncDirectory(join(staging, path));
    await syncDirectory(staging);
    await options.afterExtract?.(staging);
    await verifyStaged(staging, expected, privacy);
    if (await present(target))
      throw new OrreryError("CONFIG_INVALID", `${target} was created meanwhile. Nothing was restored.`);
    await replaceFile(staging, target);
  } catch (error) {
    await rm(staging, { recursive: true, force: true });
    if (error instanceof CarryoverRefused) throw new StoreFormatError(error.failure, error.message, target);
    if (error instanceof OrreryError) throw error;
    throw new StoreFormatError(
      "UNREADABLE",
      `${source} could not be restored into ${target}: ${(error as Error).message}. Nothing was restored.`,
      target,
    );
  }
  await syncDirectory(dirname(target));
  return { storeDir: target, from, createdAt: manifest.createdAt, files: files.length };
}
