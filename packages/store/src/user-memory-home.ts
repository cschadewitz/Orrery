/**
 * The user-memory home (#1394, incubating flag `project-memory`; ADR 0012): where a user's own
 * entries that apply everywhere live, outside any one workspace store, so every workspace the
 * daemon owner opens reads the same ones.
 *
 * One home per OS account, in that account's state directory (`userMemoryHomeDir`). It is laid
 * out like a store's workspace identity, with the same owner-only checks: a marker published
 * first, `identity/id` holding the home's own v4 UUID, and the journal at
 * `memory/<id>.jsonl`. The home is bound to the principal it was first opened for
 * (`identity/owner`) and refuses any other, and its journal takes only that principal's
 * entries placed everywhere: a shared entry, another user's entry, or one placed in a project
 * or repo belongs in a workspace store.
 *
 * Several daemons (one per workspace) may hold a home open at once: the journal is sequenced
 * on disk under its file lock, as every JSONL journal is. Nothing opens a home unless the flag
 * is on.
 */
import { isAbsolute, join } from "node:path";
import { homedir } from "node:os";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import {
  OrcaError,
  type Clock,
  type Logger,
  type MemoryEvent,
  type MemoryEventInput,
  type MemoryState,
} from "@orca/core";
import { withFileLock } from "./file-lock.js";
import { replaceFile } from "./durable-file.js";
import { JsonlMemoryJournal } from "./memory-store.js";
import { isOwnerOnly, ownedIdentity, type IdentityLayout } from "./workspace-identity.js";

/** The directory name under the state directory. */
export const USER_MEMORY_HOME = "orca-user-memory";

const HOME_IDENTITY: IdentityLayout = {
  label: "User-memory home identity",
  lock: ".identity.lock",
  marker: ".identified",
  dir: "identity",
};

export interface UserMemoryHomeEnvironment {
  readonly platform?: NodeJS.Platform;
  readonly home?: string;
  readonly env?: Readonly<Record<string, string | undefined>>;
}

/**
 * Where this OS account's user-memory home is: `$XDG_STATE_HOME` (or `~/.local/state`) on
 * Linux and other POSIX systems, `~/Library/Application Support` on macOS, `%LOCALAPPDATA%` on
 * Windows, then `orca-user-memory`. `undefined` when the base is not an absolute path: there is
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
  append(input: MemoryEventInput): Promise<MemoryEvent>;
  read(): Promise<MemoryEvent[]>;
  state(): Promise<MemoryState>;
  /** Remove a forgotten entry's content from the home's journal (see `MemoryJournal.purge`). */
  purge(entryId: string): Promise<number>;
}

/**
 * Open the user-memory home at `dir` for `owner`, creating it on first use. The directory must
 * be this OS user's own and closed to everyone else, as a store's workspace identity is; a home
 * first opened for another principal is refused with `MEMORY_INVALID`.
 */
export async function openUserMemoryHome(
  dir: string,
  owner: string,
  options: { clock?: Clock; logger?: Logger } = {},
): Promise<UserMemoryHome> {
  if (!isAbsolute(dir)) throw new OrcaError("MEMORY_INVALID", `the user-memory home must be an absolute path`, { dir });
  if (!owner) throw new OrcaError("MEMORY_INVALID", "a user-memory home belongs to a principal");
  await mkdir(dir, { recursive: true, mode: 0o700 });
  if (!(await isOwnerOnly(dir, true)))
    throw new OrcaError(
      "MEMORY_INVALID",
      `the user-memory home ${dir} must be a directory this user owns that no one else can open`,
      { dir },
    );
  const id = (await ownedIdentity(dir, HOME_IDENTITY)).toLowerCase();
  await bindOwner(dir, owner);
  const journal = new JsonlMemoryJournal(dir, options.clock, options.logger);
  const refuse = (message: string): never => {
    throw new OrcaError("MEMORY_INVALID", `user-memory home: ${message}`, { dir });
  };
  return {
    dir,
    id,
    owner,
    async append(input) {
      // Checked and appended from one detached copy, so the caller cannot change it in between.
      let event: MemoryEventInput;
      try {
        event = structuredClone(input);
      } catch (error) {
        throw new OrcaError("MEMORY_INVALID", "a memory event is plain data", { dir }, { cause: error });
      }
      if (event.type === "memory.added") {
        const { entry } = event.payload;
        if (entry.owner.kind !== "user" || entry.owner.principal !== owner)
          refuse(`only ${owner}'s own entries are kept here`);
        if (entry.place.kind !== "everywhere") refuse("only entries placed everywhere are kept here");
      }
      return journal.append(id, event);
    },
    read: () => journal.read(id),
    state: () => journal.state(id),
    purge: (entryId) => journal.purge(id, entryId),
  };
}

/** Record the home's owner on first use; afterwards refuse any other. */
async function bindOwner(dir: string, owner: string): Promise<void> {
  const file = join(dir, HOME_IDENTITY.dir, "owner");
  await withFileLock(join(dir, HOME_IDENTITY.lock), async () => {
    let bound: string | undefined;
    try {
      if (!(await isOwnerOnly(file, false))) throw damaged(dir);
      bound = (await readFile(file, "utf8")).replace(/\n$/, "");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    if (bound === undefined) {
      const tmp = `${file}.tmp`;
      await writeFile(tmp, `${owner}\n`, { mode: 0o600 });
      await replaceFile(tmp, file);
    } else if (bound !== owner)
      throw new OrcaError("MEMORY_INVALID", `the user-memory home ${dir} belongs to another principal`, { dir });
  });
}

const damaged = (dir: string) =>
  new OrcaError("MEMORY_INVALID", `the user-memory home ${dir} has an owner record that is not this user's own`, {
    dir,
  });
