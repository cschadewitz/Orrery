/**
 * The user-memory home (#1394, experimental flag `project-memory`; ADR 0012): where a user's own
 * entries that apply everywhere live, outside any one workspace store, so every workspace the
 * daemon owner opens reads the same ones.
 *
 * One home per OS account, in that account's state directory (`userMemoryHomeDir`), laid out
 * like a store's workspace identity with the same owner-only checks: a marker published first,
 * `identity/owner` naming the principal whose home it is, `identity/id` holding the home's own
 * v4 UUID, and the journal at `memory/<id>.jsonl`. All of it is created in one locked
 * initialization, and every open checks all of it under the same lock: a brand-new home (nothing
 * there) is initialized, an initialized one opens only whole and only for its owner, and
 * anything in between (an interrupted initialization, a lost or damaged owner or identity, a
 * journal without a marker) is refused as damaged and never rebound. Repair is explicit and
 * offline. The journal takes only the owner's entries placed everywhere: a shared entry,
 * another user's entry, or one placed in a project or repo belongs in a workspace store.
 *
 * On POSIX every part must be this user's own and closed to everyone else. On Windows the
 * profile's inherited ACLs are not enough (they admit the Administrators group), so a home opens
 * there only with a `privacy` backend, the packaged first-run boundary: it creates the home's
 * directories with a protected DACL naming only this user and SYSTEM, which every file created
 * inside inherits, and every open checks the home, its marker and identity through it (owner is
 * this user, every ACE this user or SYSTEM, no other account can change the home's ancestry).
 * Without one, a Windows home is refused, never opened unverified.
 * `.github/workflows/windows-user-memory-home.yml` verifies this natively, as a standard user.
 *
 * Ordinary store backups do not include the home: it has its own, account-scoped backup
 * (`UserMemoryHome.backup`, `restoreUserMemoryHome`), one owner-only file holding owner,
 * identity and journal together. Purging the journal does not reach a backup made before the
 * purge.
 *
 * Several daemons (one per workspace) may hold a home open at once: the journal is sequenced
 * on disk under its file lock, as every JSONL journal is. Nothing opens a home unless the flag
 * is on.
 */
import { randomUUID } from "node:crypto";
import { basename, dirname, isAbsolute, join } from "node:path";
import { homedir } from "node:os";
import { lstat, mkdir, readdir, readFile, rmdir, writeFile } from "node:fs/promises";
import { z } from "zod";
import {
  MemoryEventSchema,
  OrreryError,
  reduceMemory,
  type Clock,
  type Logger,
  type MemoryEvent,
  type MemoryEventInput,
  type MemoryState,
} from "@orrery/core";
import { withFileLock } from "./file-lock.js";
import { createDurable, replaceFile, syncDirectory } from "./durable-file.js";
import { JsonlMemoryJournal, MEMORY_JOURNAL_DIR, type MemoryAppendOptions } from "./memory-store.js";
import type { MemoryUsageLog } from "./memory-usage.js";
import type { PrivateCopyBackend } from "./store-format-carryover.js";

/** The directory name under the state directory. */
export const USER_MEMORY_HOME = "orrery-user-memory";

/** Taken around initialization and every open. */
const LOCK = ".home.lock";
/** Published first: a home that has it was initialized, or began to be. */
const MARKER = ".initialized";
const IDENTITY = "identity";
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

export interface UserMemoryHomeEnvironment {
  readonly platform?: NodeJS.Platform;
  readonly home?: string;
  readonly env?: Readonly<Record<string, string | undefined>>;
}

/**
 * Where this OS account's user-memory home is: `$XDG_STATE_HOME` (or `~/.local/state`) on
 * Linux and other POSIX systems, `~/Library/Application Support` on macOS, `%LOCALAPPDATA%` on
 * Windows, then `orrery-user-memory`. `undefined` when the base is not an absolute path: there is
 * then no home, and user memory placed everywhere is not kept.
 */
export function userMemoryHomeDir(environment: UserMemoryHomeEnvironment = {}): string | undefined {
  const platform = environment.platform ?? process.platform;
  const home = environment.home ?? homedir();
  const env = environment.env ?? process.env;
  if (platform === "win32") {
    const local = env.LOCALAPPDATA;
    return local && isAbsolute(local) ? join(local, USER_MEMORY_HOME) : undefined;
  }
  if (!isAbsolute(home)) return undefined;
  if (platform === "darwin") return join(home, "Library", "Application Support", USER_MEMORY_HOME);
  const xdg = env.XDG_STATE_HOME;
  return join(xdg && isAbsolute(xdg) ? xdg : join(home, ".local", "state"), USER_MEMORY_HOME);
}

export interface UserMemoryHome {
  readonly dir: string;
  /** The home's own identity, a v4 UUID; also its journal's id. */
  readonly id: string;
  /** The principal whose home this is. */
  readonly owner: string;
  /** Check `input` against the home's entries and append it; only `owner`'s entries placed everywhere. */
  append(input: MemoryEventInput, options?: MemoryAppendOptions): Promise<MemoryEvent>;
  read(): Promise<MemoryEvent[]>;
  state(): Promise<MemoryState>;
  /** Remove a forgotten entry's content from the home's journal (see `MemoryJournal.purge`). */
  purge(entryId: string): Promise<number>;
  /** The read counters of the home's entries (#1404), kept beside its journal under its `id`. */
  readonly usage: MemoryUsageLog;
  /**
   * Write the whole home (owner, identity and every journal event, read under the journal's
   * lock) to a NEW owner-only file at `file`, flushed before it returns. An existing file is
   * never overwritten. Restore it with `restoreUserMemoryHome`.
   */
  backup(file: string): Promise<void>;
}

export interface UserMemoryHomeOptions {
  clock?: Clock;
  logger?: Logger;
  /**
   * How the home's directories are created and checked private. Required on Windows (the
   * packaged first-run boundary, `windowsPrivateCopy` in the CLI); on POSIX the owner-only
   * mode and uid checks apply, and a backend given there is checked as well.
   */
  privacy?: PrivateCopyBackend;
  /** The platform whose rules apply; tests only. */
  platform?: NodeJS.Platform;
}

/** The checks one home applies: POSIX mode and uid, and the privacy backend's when there is one. */
interface HomeAccess {
  mkdir(path: string): Promise<void>;
  ownerOnly(path: string, kind: "root" | "dir" | "file"): Promise<boolean>;
}

function homeAccess(dir: string, options: UserMemoryHomeOptions): HomeAccess {
  const platform = options.platform ?? process.platform;
  const privacy = options.privacy;
  if (platform === "win32" && !privacy)
    throw new OrreryError(
      "MEMORY_INVALID",
      `the user-memory home ${dir} cannot be opened on Windows without the native boundary that makes it private`,
      { dir, reason: "unverified" },
    );
  return {
    mkdir: (path) => (privacy ? privacy.mkdir(path) : mkdir(path, { mode: 0o700 }).then(() => undefined)),
    async ownerOnly(path, kind) {
      if (!(await ownerOnly(path, kind !== "file", platform))) return false;
      if (!privacy) return true;
      return kind === "root" ? privacy.privateRoot(path) : privacy.privateEntry(path, kind);
    },
  };
}

/**
 * Open the user-memory home at `dir` for `owner`, creating it on first use. The directory must
 * be this OS user's own and closed to everyone else, as a store's workspace identity is; a home
 * first opened for another principal is refused with `MEMORY_INVALID`. On Windows `privacy` is
 * required (see the module comment).
 */
export async function openUserMemoryHome(
  dir: string,
  owner: string,
  options: UserMemoryHomeOptions = {},
): Promise<UserMemoryHome> {
  if (!isAbsolute(dir))
    throw new OrreryError("MEMORY_INVALID", `the user-memory home must be an absolute path`, { dir });
  if (!owner || owner.includes("\n"))
    throw new OrreryError("MEMORY_INVALID", "a user-memory home belongs to one principal", { dir });
  const access = homeAccess(dir, options);
  if (options.privacy) {
    // Create-only: an existing directory is checked below, never adopted by changing its ACL.
    await mkdir(dirname(dir), { recursive: true });
    if (!(await present(dir)))
      await access.mkdir(dir).catch(async (error: unknown) => {
        if (!(await present(dir))) throw error; // another daemon created it first: check theirs
      });
  } else await mkdir(dir, { recursive: true, mode: 0o700 });
  if (!(await access.ownerOnly(dir, "root")))
    throw new OrreryError(
      "MEMORY_INVALID",
      `the user-memory home ${dir} must be a directory this user owns that no one else can open`,
      { dir },
    );
  const id = await withFileLock(join(dir, LOCK), () => initialize(dir, owner, access));
  const journal = new JsonlMemoryJournal(dir, options.clock, options.logger);
  const refuse = (message: string): never => {
    throw new OrreryError("MEMORY_INVALID", `user-memory home: ${message}`, { dir });
  };
  return {
    dir,
    id,
    owner,
    async append(input, appendOptions) {
      // Checked and appended from one detached copy, so the caller cannot change it in between.
      let event: MemoryEventInput;
      try {
        event = structuredClone(input);
      } catch (error) {
        throw new OrreryError("MEMORY_INVALID", "a memory event is plain data", { dir }, { cause: error });
      }
      if (event.type === "memory.added") {
        const { entry } = event.payload;
        if (entry.owner.kind !== "user" || entry.owner.principal !== owner)
          refuse(`only ${owner}'s own entries are kept here`);
        if (entry.place.kind !== "everywhere") refuse("only entries placed everywhere are kept here");
      }
      return journal.append(id, event, appendOptions);
    },
    read: () => journal.read(id),
    state: () => journal.state(id),
    purge: (entryId) => journal.purge(id, entryId),
    usage: journal.usage,
    async backup(file) {
      if (!isAbsolute(file)) throw new OrreryError("MEMORY_INVALID", "a home backup is written to an absolute path");
      const events = await journal.snapshot(id);
      const backup: UserMemoryHomeBackup = { format: BACKUP_FORMAT, version: 1, id, owner, events };
      await createDurable(file, JSON.stringify(backup) + "\n");
      await syncDirectory(dirname(file));
    },
  };
}

const BACKUP_FORMAT = "orrery-user-memory-home";

const UserMemoryHomeBackupSchema = z.strictObject({
  format: z.literal(BACKUP_FORMAT),
  version: z.literal(1),
  id: z.string().regex(UUID),
  owner: z
    .string()
    .min(1)
    .refine((owner) => !owner.includes("\n")),
  events: z.array(MemoryEventSchema),
});
type UserMemoryHomeBackup = z.infer<typeof UserMemoryHomeBackupSchema>;

/**
 * Put the home backed up in `file` in place at `dir`, for `owner`, and open it. The backup must
 * name `owner`, its journal must replay, and every entry in it must be one a home keeps:
 * `owner`'s own, placed everywhere (a purged entry, whose place is gone, still `owner`'s).
 *
 * A backup is not authenticated: the owner it names is a field, not proof. Restore only a
 * backup you trust, and keep backups where only their owner can read them (on Windows they
 * get the ACLs of the folder they are written to, which nothing here verifies).
 *
 * A restore is a return to the time of the backup. A backup taken before an entry was
 * forgotten brings that entry back as it was, active, because it holds no record of the
 * forget; that is why a restore only ever fills an empty place and never replaces the home
 * that did forget it. Take a new backup after a purge.
 *
 * `dir` must not exist or be an empty directory: a restore never merges into or replaces a home. The home is assembled, owner-only, in a sibling
 * directory (`<dir>.restore-<uuid>`) and renamed into place whole, so a home that opens is a
 * complete one; an interrupted restore leaves only that sibling, which can be deleted.
 */
export async function restoreUserMemoryHome(
  file: string,
  dir: string,
  owner: string,
  options: UserMemoryHomeOptions = {},
): Promise<UserMemoryHome> {
  if (!isAbsolute(dir))
    throw new OrreryError("MEMORY_INVALID", `the user-memory home must be an absolute path`, { dir });
  const access = homeAccess(dir, options);
  let backup: UserMemoryHomeBackup;
  try {
    backup = UserMemoryHomeBackupSchema.parse(JSON.parse(await readFile(file, "utf8")));
  } catch (error) {
    throw new OrreryError("MEMORY_INVALID", `${file} is not a user-memory home backup`, { file }, { cause: error });
  }
  if (backup.owner !== owner)
    throw new OrreryError("MEMORY_INVALID", `the backup ${file} is of another principal's home`, { file });
  backup.events.forEach((event, seq) => {
    if (event.seq !== seq)
      throw new OrreryError("MEMORY_INVALID", `the backup ${file} has a journal out of sequence`, { file, seq });
  });
  reduceMemory(backup.events); // throws MEMORY_INVALID for a journal that does not replay
  // Replay is a check of any journal; a home also keeps only its owner's entries placed
  // everywhere, as `append` enforces. A purged add has no place left, but still its owner.
  for (const event of backup.events) {
    const entry =
      event.type === "memory.added"
        ? event.payload.entry
        : event.type === "memory.redacted" && event.payload.was === "memory.added"
          ? event.payload.entry
          : undefined;
    if (!entry) continue;
    const placedEverywhere = event.type !== "memory.added" || event.payload.entry.place.kind === "everywhere";
    if (entry.owner.kind !== "user" || entry.owner.principal !== owner || !placedEverywhere)
      throw new OrreryError(
        "MEMORY_INVALID",
        `the backup ${file} holds an entry a user-memory home does not keep: ${entry.id}`,
        { file, entryId: entry.id, seq: event.seq },
      );
  }
  if ((await present(dir)) && (await readdir(dir)).length > 0)
    throw new OrreryError("MEMORY_INVALID", `${dir} is not empty; a restore never merges into a home`, { dir });

  const parent = dirname(dir);
  await mkdir(parent, { recursive: true });
  const staging = join(parent, `${basename(dir)}.restore-${randomUUID()}`);
  await access.mkdir(staging);
  await createDurable(join(staging, MARKER), "1\n");
  await access.mkdir(join(staging, IDENTITY));
  await createDurable(join(staging, IDENTITY, "owner"), `${owner}\n`);
  await createDurable(join(staging, IDENTITY, "id"), `${backup.id}\n`);
  await access.mkdir(join(staging, MEMORY_JOURNAL_DIR));
  await createDurable(
    join(staging, MEMORY_JOURNAL_DIR, `${backup.id}.jsonl`),
    backup.events.map((event) => JSON.stringify(event) + "\n").join(""),
  );
  for (const synced of [join(staging, IDENTITY), join(staging, MEMORY_JOURNAL_DIR), staging])
    await syncDirectory(synced);
  if (await present(dir)) await rmdir(dir); // empty, checked above; a home created since makes this fail
  await replaceFile(staging, dir);
  await syncDirectory(parent);
  return openUserMemoryHome(dir, owner, options);
}

/** Under the home's lock: initialize a brand-new home, or check an initialized one whole. Returns its id. */
async function initialize(dir: string, owner: string, access: HomeAccess): Promise<string> {
  const marker = join(dir, MARKER);
  const identity = join(dir, IDENTITY);
  const ownerFile = join(identity, "owner");
  const idFile = join(identity, "id");
  if (!(await present(marker))) {
    // Brand new means nothing at all: a journal or identity without the marker is damage.
    for (const leftover of [identity, join(dir, MEMORY_JOURNAL_DIR)]) if (await present(leftover)) throw damaged(dir);
    await writeFile(marker, "1\n", { flag: "wx", mode: 0o600 });
    await access.mkdir(identity);
    await publish(ownerFile, `${owner}\n`);
    const id = randomUUID();
    await publish(idFile, `${id}\n`);
    return id;
  }
  if (
    !(await access.ownerOnly(marker, "file")) ||
    !(await access.ownerOnly(identity, "dir")) ||
    !(await access.ownerOnly(ownerFile, "file")) ||
    !(await access.ownerOnly(idFile, "file"))
  )
    throw damaged(dir);
  const [bound, id] = await Promise.all([readFile(ownerFile, "utf8"), readFile(idFile, "utf8")]);
  if (!bound.endsWith("\n") || bound.length < 2 || !UUID.test(id.trim())) throw damaged(dir);
  if (bound.slice(0, -1) !== owner)
    throw new OrreryError("MEMORY_INVALID", `the user-memory home ${dir} belongs to another principal`, { dir });
  return id.trim();
}

/** Whether `path` exists at all, whatever it is. */
async function present(path: string): Promise<boolean> {
  try {
    await lstat(path);
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    throw error;
  }
}

/**
 * Whether `path` is a file (or directory) this user owns that no one else can open; `false`
 * when it is missing. Mode and uid on POSIX; on Windows only the kind, and the privacy backend
 * checks the ACL.
 */
async function ownerOnly(path: string, directory: boolean, platform: NodeJS.Platform): Promise<boolean> {
  let info;
  try {
    info = await lstat(path);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    throw error;
  }
  return (
    (directory ? info.isDirectory() : info.isFile()) &&
    (platform === "win32" || ((info.mode & 0o077) === 0 && info.uid === process.getuid?.()))
  );
}

/** Write `path` whole and owner-only: a reader sees the old file or the new one. */
async function publish(path: string, text: string): Promise<void> {
  const tmp = `${path}.tmp`;
  await writeFile(tmp, text, { mode: 0o600 });
  await replaceFile(tmp, path);
}

const damaged = (dir: string) =>
  new OrreryError(
    "MEMORY_INVALID",
    `the user-memory home ${dir} is damaged or was not fully initialized; restore a complete backup of it, or repair it explicitly with every Orrery stopped`,
    { dir, reason: "damaged" },
  );
