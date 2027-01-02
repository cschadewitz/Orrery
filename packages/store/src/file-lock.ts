/** Cross-process mutex directories. Only the remover of an exact owner token may rmdir. */
import {
  chmodSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  renameSync,
  rmdirSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { link, lstat, open, readdir, readFile, rename, rmdir, stat, unlink, utimes } from "node:fs/promises";
import { createHash, randomUUID } from "node:crypto";
import { hostname } from "node:os";
import { basename, dirname, join } from "node:path";
import { performance } from "node:perf_hooks";
import { OrreryError } from "@orrery/core";
import { windowsStart } from "@orrery/protocol/first-run-fence";

export interface FileLockOptions {
  /** Retained for compatibility; a live or unknown owner is never broken by age. */
  staleMs?: number;
  /** Give up, with STORE_LOCK_TIMEOUT, after this long. Default 60 s. */
  timeoutMs?: number | undefined;
  onBroken?: (holder: LockHolder) => void;
  /**
   * When a lock left by a holder that is gone may be cleared automatically.
   *
   * - `"host"` (the default): the holder named this host name and its pid is not running here,
   *   or it recorded an earlier kernel boot of this machine (#1197).
   * - `"provable"`: only when the holder recorded the same liveness domain as this process (on
   *   Linux, this kernel boot and this pid namespace) and its pid is not running. A host name does
   *   not prove that pids are comparable (two containers, two machines on one share), so anything
   *   less is left for a person to clear, and writers time out with `STORE_LOCK_TIMEOUT` meanwhile.
   *   Every writer sharing a lock must use the same mode (#701 review: the config file's lock).
   */
  recovery?: "host" | "provable";
}

/** The lock options every writer of `orrery.config.yaml` passes: provable owner recovery only. */
export const CONFIG_FILE_LOCK: FileLockOptions = Object.freeze({ recovery: "provable" });

let domainCache: string | null | undefined;
/**
 * The domain a pid is meaningful in, positively established, or null: on Linux, this kernel
 * boot (`/proc/sys/kernel/random/boot_id`) and this process's pid namespace (`/proc/self/ns/pid`).
 * The same rule the permission sidecar's lock uses (#1040). Elsewhere there is none.
 */
export function livenessDomain(): string | null {
  if (domainCache !== undefined) return domainCache;
  if (process.platform !== "linux") return (domainCache = null);
  try {
    const boot = readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim();
    const ns = readlinkSync("/proc/self/ns/pid");
    if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(boot) || !/^pid:\[[0-9]+\]$/.test(ns))
      return (domainCache = null);
    return (domainCache = `linux:${boot}:${ns}`);
  } catch {
    return (domainCache = null);
  }
}
/** The kernel boot a liveness domain names, or null when it is not one `livenessDomain` wrote. */
function bootOf(domain: unknown): string | null {
  if (typeof domain !== "string") return null;
  const match = /^linux:([0-9a-f-]{36}):pid:\[[0-9]+\]$/i.exec(domain);
  return match ? match[1]!.toLowerCase() : null;
}

let windowsCache: { boot: string; machine: string } | null | undefined;
/**
 * Windows' identity of this start and this machine, from the first-run boundary's native addon
 * (the registry API; no child process, no search path): the boot counter `BootId`, which Windows
 * increases on every start, and `MachineGuid`. Null when the addon cannot establish either, and
 * recovery from an earlier start is then unavailable (#947 review). Not the kernel's boot
 * environment GUID: with it, no lock left by the interrupted start was recovered in the
 * power-cut test.
 */
function windowsIdentity(): { boot: string; machine: string } | null {
  if (windowsCache !== undefined) return windowsCache;
  try {
    const { bootCount, machine } = windowsStart();
    return (windowsCache = { boot: bootCount.toString(16).padStart(32, "0"), machine });
  } catch {
    return (windowsCache = null);
  }
}

/**
 * This boot, as 32 hex digits for a token's name, or null where none is established: on Linux
 * the kernel boot id of the liveness domain, on Windows the boot counter `BootId` (#947: a
 * power cut during a carryover left the format lock held on every next start, because Windows
 * had no boot identity here and the lock failed closed).
 */
function bootTag(): string | null {
  if (process.platform === "win32") return windowsIdentity()?.boot ?? null;
  return bootOf(livenessDomain())?.replace(/-/g, "") ?? null;
}

let machineCache: string | null | undefined;
/**
 * This machine, for a token's name: 16 hex digits of a digest of its id and the host name, or
 * null where there is no id. The id is `/etc/machine-id` on Linux (the systemd machine id) and
 * `MachineGuid` on Windows (read natively, see `windowsIdentity`), both stable across boots. A torn token keeps only its name, and the
 * name is all that can say the holder was this machine.
 */
export function machineTag(): string | null {
  if (machineCache !== undefined) return machineCache;
  let id: string | undefined;
  if (process.platform === "win32") id = windowsIdentity()?.machine;
  else if (process.platform === "linux") {
    try {
      id = readFileSync("/etc/machine-id", "utf8").trim();
      if (!/^[0-9a-f]{32}$/i.test(id)) id = undefined;
    } catch {
      id = undefined;
    }
  }
  if (!id) return (machineCache = null);
  return (machineCache = createHash("sha256").update(`${id.toLowerCase()}\n${hostname()}`).digest("hex").slice(0, 16));
}

const UUID = "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
/** `owner.<pid>.<boot>-<machine>-<uuid>.json`: what a token's name alone says about its holder. */
const NAMED = new RegExp(`^owner\\.\\d+\\.([0-9a-f]{32})-([0-9a-f]{16})-${UUID}\\.json$`);

/**
 * Whether a holder was this machine in an earlier boot (#1197). Every process of an earlier
 * boot is gone, so such a holder is dead whatever its pid now names: after a power loss the pid
 * is often reused, by an unrelated process or by the restarted daemon itself.
 *
 * Only positive identity counts. A wall clock proves nothing (corrected forward, it moves the
 * computed boot time past a live holder's timestamps), and a different boot id alone says only
 * "not this boot", not "this machine". So: a readable token, whose host the caller has already
 * matched, by the boot id in its liveness domain; a torn one, or a readable one with no Linux
 * domain (Windows records none), only by its name, which must carry both this machine's tag and
 * another boot. Anything less (another or unknown machine, a platform without boot identity, a
 * token from before #1197) is no, and the lock fails closed.
 */
function fromEarlierBoot(recorded: { domain: unknown; machine: unknown; token: string } | { token: string }): boolean {
  const ours = bootTag();
  if (!ours) return false;
  const named = NAMED.exec(recorded.token);
  const machine = machineTag();
  const theirs = "domain" in recorded ? bootOf(recorded.domain)?.replace(/-/g, "") : undefined;
  if ("domain" in recorded && theirs !== undefined) {
    if (theirs === ours) return false;
    // A host name is not a machine (#103): two machines, or two clones of one, can share a name
    // and a store. Where the token says which machine wrote it, in its contents (since #103) or
    // its name (since #1197), that must be this one. Only a token older than both is judged by
    // its host name alone, as before.
    if (recorded.machine !== undefined) return !!machine && recorded.machine === machine;
    if (named) return !!machine && named[2] === machine;
    return true;
  }
  // No Linux boot in its contents (a torn token, or one from Windows, which records no liveness
  // domain): only its name, which must carry this machine's tag and another boot (#947). A
  // machine recorded in its contents must be this one too.
  if ("machine" in recorded && recorded.machine !== undefined && (!machine || recorded.machine !== machine))
    return false;
  return !!named && !!machine && named[2] === machine && named[1] !== ours;
}

/**
 * Where a holder that named this host recorded it ran, compared with this process (#103).
 * `"same"`: this pid namespace on this boot, or no domain recorded (a platform without one, or a
 * token from before domains), so its pid may be probed as before. `"other-namespace"`: this boot,
 * another pid namespace, a container beside the host or two containers sharing a store and a host
 * name. `"other-machine"`: another boot, a domain this process cannot read, or a recorded domain
 * while this process has none. Only `"same"` is ever probed: elsewhere a pid means nothing here, a
 * live holder could look dead, and the lock is left for a person.
 */
function domainOf(domain: unknown): "same" | "other-namespace" | "other-machine" {
  if (domain === undefined) return "same";
  const ours = livenessDomain();
  if (domain === ours) return "same";
  if (ours === null || bootOf(domain) === null || bootOf(domain) !== bootOf(ours)) return "other-machine";
  return "other-namespace";
}

export interface LockHolder {
  pid: number;
  at: number;
}

/**
 * How often a holder touches its own owner token while it holds the lock (#103). The touch moves
 * the token's modification time and nothing else; a contender only compares what it sees with
 * what it saw earlier, never with its own clock, so clock skew between hosts does not matter.
 */
export const LOCK_HEARTBEAT_MS = 1_000;
/** How long a contender must see a beating token stand still before it calls the holder silent. */
export const LOCK_SILENT_AFTER_MS = 5 * LOCK_HEARTBEAT_MS;

/**
 * What a contender that timed out saw of the holder, in `details.holder` of `STORE_LOCK_TIMEOUT`.
 * It is evidence for a person, never a reason to take the lock: nothing here is acted on by age.
 *
 * - `where`: `"here"` this host name and pid namespace (a live pid, or one whose death could not
 *   be proven); `"other-namespace"` this host name and boot but another pid namespace (a
 *   container); `"other-machine"` this host name but another kernel boot that is not provably an
 *   earlier boot of this machine; `"other-host"` another host name; `"unknown"` no readable token (empty, torn, or
 *   more than one entry) or a token with no host.
 * - `heartbeat`: `"beating"` the token's time moved within the last `LOCK_SILENT_AFTER_MS` of
 *   watching; `"silent"` it stood still for at least that long; `"not-watched"` the wait was too
 *   short to tell; `"none"` the holder does not beat (a version before #103, or no token).
 */
export interface LockHolderEvidence {
  token?: string;
  host?: string;
  pid?: number;
  where: "here" | "other-namespace" | "other-machine" | "other-host" | "unknown";
  heartbeat: "beating" | "silent" | "not-watched" | "none";
  watchedMs: number;
}

/** Watches one lock's owner token between attempts, with this process's monotonic clock. */
class HolderWatch {
  private token: string | undefined;
  private mtimeMs: number | undefined;
  private since = performance.now();
  private changedAt: number | undefined;

  async look(path: string): Promise<void> {
    const seen = await this.read(path);
    if (seen?.token !== this.token) {
      // A new holder (or none): start watching afresh.
      this.token = seen?.token;
      this.mtimeMs = seen?.mtimeMs;
      this.changedAt = undefined;
      this.since = performance.now();
    } else if (seen && seen.mtimeMs !== this.mtimeMs) {
      this.mtimeMs = seen.mtimeMs;
      this.changedAt = performance.now();
    }
  }

  private async read(path: string): Promise<{ token: string; mtimeMs: number } | undefined> {
    try {
      const names = await readdir(path);
      if (names.length !== 1 || !TOKEN.test(names[0]!)) return undefined;
      return { token: names[0]!, mtimeMs: (await stat(join(path, names[0]!))).mtimeMs };
    } catch {
      return undefined;
    }
  }

  /** Never throws: whatever it cannot read is `unknown`, so the typed timeout always reaches the caller. */
  async evidence(path: string): Promise<LockHolderEvidence> {
    const now = performance.now();
    const watchedMs = Math.round(now - this.since);
    const unknown: LockHolderEvidence = { where: "unknown", heartbeat: "none", watchedMs };
    if (this.token === undefined) return unknown;
    let raw: { pid?: unknown; host?: unknown; domain?: unknown; beat?: unknown };
    try {
      const decoded: unknown = JSON.parse(await readFile(join(path, this.token), "utf8"));
      // Only a plain object is a holder record; anything else (null, a number, an array) is
      // malformed and stays unknown evidence.
      if (!isRecord(decoded)) return { ...unknown, token: this.token };
      raw = decoded;
    } catch {
      return { ...unknown, token: this.token };
    }
    const host = typeof raw.host === "string" ? raw.host : undefined;
    const pid = Number.isInteger(raw.pid) ? (raw.pid as number) : undefined;
    const domain = domainOf(raw.domain);
    const where: LockHolderEvidence["where"] =
      host === undefined ? "unknown" : host !== hostname() ? "other-host" : domain === "same" ? "here" : domain;
    const heartbeat: LockHolderEvidence["heartbeat"] =
      typeof raw.beat !== "number"
        ? "none"
        : this.changedAt !== undefined && now - this.changedAt < LOCK_SILENT_AFTER_MS
          ? "beating"
          : now - (this.changedAt ?? this.since) >= LOCK_SILENT_AFTER_MS
            ? "silent"
            : "not-watched";
    return {
      token: this.token,
      ...(host !== undefined ? { host } : {}),
      ...(pid !== undefined ? { pid } : {}),
      where,
      heartbeat,
      watchedMs,
    };
  }
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const TOKEN = /^owner\.\d+\.[a-f0-9-]+\.json$/;
const DEFAULT_TIMEOUT_MS = 60_000;
const MAX_BACKOFF_MS = 32;
const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
const tag = () => `${process.pid}.${randomUUID()}`;
const codeOf = (error: unknown) => (error as NodeJS.ErrnoException).code;
const sharing = (error: unknown) => process.platform === "win32" && ["EPERM", "EACCES"].includes(codeOf(error) ?? "");

/**
 * Taking and releasing a lock so that a process ended between any two steps leaves nothing a later
 * start cannot clear (#2491), beside releases that take the same lock with a plain `mkdir` followed
 * by a token write, and that never clear an empty lock directory.
 *
 * A contender first makes a **claim**: a directory beside the lock that already holds its owner
 * token. Publishing the claim is one rename, so the lock is never seen without its token.
 *
 * - Windows refuses to rename a directory over an existing one, so that rename alone is exclusive.
 * - POSIX lets it replace an *empty* directory, which may be an older release's between its two
 *   steps. So the lock is first taken with `mkdir`, exclusive against every release, and the claim
 *   then replaces that directory. It is made with a mode no older release's can have ({@link marked}),
 *   in the one step that creates it, and no older release touches an empty one. So an empty
 *   directory with that mode was left by, or is about to be filled by, one of these claims.
 *
 * Such an interrupted directory may be taken over once its maker is known to be gone
 * ({@link interrupted}). An empty directory without the mark may be a live older release's and is
 * never cleared.
 *
 * These steps are synchronous where nothing has to be waited for. Each is one metadata change on a
 * local disk, and going through the thread pool between them took longer than the changes: under
 * contention the lock was then held and waited for so much longer that optimistic appends, which
 * read before they lock, ran out of attempts.
 */
const UNFILLED_MODE = process.platform === "darwin" ? 0o600 : 0o1500;
/**
 * Whether only this protocol can have made a directory and be about to fill it. Older releases
 * call `mkdir` with 0777 less the umask, and a umask can take any of those bits away, but never add
 * the sticky bit. So Linux needs the sticky bit. macOS drops it from `mkdir`; there the directory
 * must be closed to its owner, and that owner not root: an older release that made such a directory
 * cannot write its token into it. It is closed by its search permission. Builds before that closed
 * it by its write permission, 0500, and macOS lets no rename replace such a directory (EACCES), so
 * they filled every lock in two steps.
 */
export function marked(mode: number, uid: number, platform: NodeJS.Platform = process.platform): boolean {
  if (platform === "win32") return false;
  if (platform === "linux") return (mode & 0o1700) === 0o1500;
  return uid !== 0 && [0o600, 0o500].includes(mode & 0o700);
}
const CLAIM = /^\.orrery-(?:host|provable)-[0-9a-f]{16}-[0-9a-f-]{36}\.lock$/;
/** Dot-first and `.lock`-last: every listing of a store already leaves such a name out. */
const claimPrefix = (path: string, options: FileLockOptions) =>
  `.orrery-${options.recovery ?? "host"}-${createHash("sha256").update(basename(path)).digest("hex").slice(0, 16)}-`;
const claimPath = (path: string, options: FileLockOptions) =>
  join(dirname(path), `${claimPrefix(path, options)}${randomUUID()}.lock`);

/**
 * The unfilled directory at `path`, as a string that tells it from the next one there, or why there
 * is none. Two may share it where a filesystem gives an inode out again at once and Linux, before
 * 6.13, stamps times by the tick. A contender may then fill a live one's directory, which that one
 * finds filled when it renames, so the lock still has one holder ({@link take}).
 */
async function unfilled(path: string): Promise<{ id: string } | "absent" | "other"> {
  try {
    const info = await lstat(path, { bigint: true });
    if (!info.isDirectory() || !marked(Number(info.mode), Number(info.uid))) return "other";
    if ((await readdir(path)).length) return "other";
    return { id: `${info.dev}:${info.ino}:${info.birthtimeNs}:${info.ctimeNs}` };
  } catch (error) {
    if (codeOf(error) === "ENOENT") return "absent";
    if (codeOf(error) === "ENOTDIR" || sharing(error)) return "other";
    throw error;
  }
}

/**
 * Whether the unfilled directory `id` at `path` was left by a process that is gone. The caller's
 * own claim, `mine`, is already in place.
 *
 * The maker's claim stands beside the lock from before it makes the directory until the rename
 * that fills it. So once no other claim of a process that may be alive is listed, and the
 * directory is still the same one, unfilled, its maker is gone. Two contenders cannot both pass:
 * each placed its claim before listing, so at least one of them sees the other's. A claim with an
 * empty or torn token belongs to a process that has not got as far as either step, and will find
 * the directory, or this claim, when it does.
 */
async function interrupted(path: string, id: string, mine: string, options: FileLockOptions): Promise<boolean> {
  const prefix = claimPrefix(path, options);
  for (const name of await readdir(dirname(path))) {
    if (!name.startsWith(prefix) || !CLAIM.test(name) || name === basename(mine)) continue;
    const claim = await judge(join(dirname(path), name), options);
    if (claim.state === "live") return false;
  }
  const now = await unfilled(path);
  return typeof now === "object" && now.id === id;
}

/** Take the lock if it is free, or was left unfilled by a process that is gone. */
async function take(
  path: string,
  token: string,
  holder: string,
  deadline: number,
  options: FileLockOptions,
): Promise<boolean> {
  const before = await unfilled(path);
  if (before === "other") return false;
  const claim = claimPath(path, options);
  try {
    mkdirSync(claim);
  } catch (error) {
    if (sharing(error)) return false;
    throw error;
  }
  let published = false;
  try {
    writeFileSync(join(claim, token), holder, { flag: "wx" });
    if (process.platform === "win32") return (published = (await renameOnWindows(claim, path, deadline)) === "moved");
    if (before === "absent") {
      try {
        mkdirSync(path, { mode: UNFILLED_MODE });
      } catch (error) {
        if (codeOf(error) === "EEXIST") return false;
        throw error;
      }
    } else if (!(await interrupted(path, before.id, claim, options))) return false;
    try {
      renameSync(claim, path);
    } catch (error) {
      if (codeOf(error) === "ENOENT") throw error;
      // The directory at `path` is only ours: our claim, which keeps every other contender off it,
      // is still in place.
      if (["EEXIST", "ENOTEMPTY"].includes(codeOf(error) ?? "")) {
        // A mounted filesystem that never replaces a directory, so there the rename alone is
        // exclusive, as on Windows. Or, rarely, another contender filled ours: `unfilled` cannot
        // always tell it from the one before it. Then neither step takes the lock, and it is waited for.
        try {
          rmdirSync(path);
          renameSync(claim, path);
        } catch (refused) {
          if (["EEXIST", "ENOTEMPTY"].includes(codeOf(refused) ?? "")) return false;
          throw refused;
        }
        return (published = true);
      }
      // One that refuses for another reason: fill it as every release before did, the one way left.
      // Ended between these two steps, a process leaves an empty lock that is not cleared.
      try {
        chmodSync(path, lstatSync(claim).mode & 0o777);
        writeFileSync(join(path, token), holder, { flag: "wx" });
      } catch {
        await rmdir(path).catch(() => undefined);
        throw error;
      }
      // Two that took the directory for theirs both write, then both look, so at least one gives way.
      // A power loss in between can leave both tokens. Nothing says which one held the lock, so it
      // is not cleared: the timeout tells a person what to do.
      if (readdirSync(path).length > 1) {
        discard(path, token);
        return false;
      }
      discard(claim, token);
    }
    return (published = true);
  } catch (error) {
    // Another process tidied the claim before its token was written (`sweep`): try again. Not every
    // system says ENOENT when the directory goes while the token is being made: macOS has answered
    // EINVAL. So a claim that is no longer there tells it as well.
    if ((codeOf(error) === "ENOENT" || (await isGone(claim))) && (await isDirectory(dirname(path)))) return false;
    throw error;
  } finally {
    if (!published) discard(claim, token);
  }
}

const isDirectory = async (path: string) =>
  await stat(path).then(
    (info) => info.isDirectory(),
    () => false,
  );

const isGone = async (path: string) =>
  await lstat(path).then(
    () => false,
    (error: unknown) => codeOf(error) === "ENOENT",
  );

/**
 * The waits while Windows refuses a rename because something has the token open, often a virus
 * scanner or a contender reading it. The last one repeats until the deadline.
 */
const WINDOWS_RENAME_DELAYS_MS: readonly number[] = [1, 2, 4, 8, 16, 32];
/** How long a release waits for that before it removes the token and the directory in two steps. */
const WINDOWS_RELEASE_MS = 2_000;

/**
 * Rename `from` to `to` on Windows, waiting out other handles. `"exists"` when `to` is there, and
 * `"busy"` when they stay open past the deadline: nothing was then published, and never part of it.
 */
async function renameOnWindows(from: string, to: string, deadline: number): Promise<"moved" | "exists" | "busy"> {
  for (let attempt = 0; ; attempt++) {
    try {
      await rename(from, to);
      return "moved";
    } catch (error) {
      if (!["EPERM", "EACCES", "EBUSY", "EEXIST", "ENOTEMPTY"].includes(codeOf(error) ?? "")) throw error;
      if (!(await isGone(to))) return "exists";
      const delay = WINDOWS_RENAME_DELAYS_MS[attempt];
      if (delay === undefined && Date.now() >= deadline) return "busy";
      await sleep(delay ?? WINDOWS_RENAME_DELAYS_MS.at(-1)!);
    }
  }
}

/** Remove a claim, or a released lock moved aside. Never throws: whatever stays is swept later. */
function discard(claim: string, token: string): void {
  try {
    unlinkSync(join(claim, token));
  } catch {
    // Not written, or already gone.
  }
  try {
    rmdirSync(claim);
  } catch {
    // Already gone, or not empty.
  }
}

const swept = new Set<string>();
/**
 * Once per directory in this process, remove what ended processes left beside its locks. A claim
 * without a token can go whoever made it: `rmdir` fails once the token is there, and its maker
 * starts over. One with a token goes only when its holder is provably gone.
 */
async function sweep(path: string, options: FileLockOptions): Promise<void> {
  const dir = dirname(path);
  const kind = `.orrery-${options.recovery ?? "host"}-`;
  if (swept.has(kind + dir)) return;
  swept.add(kind + dir);
  try {
    for (const name of await readdir(dir)) {
      if (!name.startsWith(kind) || !CLAIM.test(name)) continue;
      const claim = join(dir, name);
      const found = await judge(claim, options);
      if (found.state === "empty") await rmdir(claim).catch(() => undefined);
      else if (found.state === "gone") discard(claim, found.token);
    }
  } catch {
    // Tidying only: taking the lock reports what is really wrong.
  }
}

/**
 * Release: move the directory aside in one step, then remove it, so an ended process never leaves
 * it empty. While our token is in it no one else moves or removes it. Where it cannot be moved
 * (Windows, while something keeps the token open), remove the token and then the directory: a
 * process ended between those two leaves an empty lock that is not cleared.
 */
async function release(path: string, token: string, options: FileLockOptions): Promise<void> {
  try {
    await stat(join(path, token));
  } catch (error) {
    if (codeOf(error) === "ENOENT") return;
    throw error;
  }
  const aside = claimPath(path, options);
  const moved =
    process.platform === "win32"
      ? (await renameOnWindows(path, aside, Date.now() + WINDOWS_RELEASE_MS).catch(() => "busy")) === "moved"
      : await rename(path, aside).then(
          () => true,
          () => false,
        );
  if (moved) discard(aside, token);
  else await removeToken(path, token);
}

/**
 * Run `fn` holding the lock. `fn` is given `stillHeld`, which throws `STORE_LOCK_LOST` unless this
 * holder's own token is still in the lock directory: a writer calls it immediately before it
 * commits, so a holder whose lock was recovered by another process fails closed rather than
 * overwriting what that process wrote.
 *
 * Legacy files, empty directories an older release may have made, and unknown owners fail closed
 * until explicitly recovered.
 */
export async function withFileLock<T>(
  path: string,
  fn: (stillHeld: () => Promise<void>) => Promise<T>,
  options: FileLockOptions = {},
): Promise<T> {
  // The boot id and this machine's tag are in the name as well as the contents: a name survives
  // a power loss that leaves the contents empty, so a torn token from an earlier boot of this
  // machine can still be judged (#1197). Without both, the name is the old one.
  const boot = bootTag();
  const machine = machineTag();
  const token = `owner.${process.pid}.${boot && machine ? `${boot}-${machine}-` : ""}${randomUUID()}.json`;
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const deadline = Date.now() + timeoutMs;
  let backoff = 1;
  /** One more try is made after the deadline, for a lock that is free by then. */
  let retried = false;
  const watch = new HolderWatch();
  await sweep(path, options);
  for (;;) {
    const domain = livenessDomain();
    const holder = {
      pid: process.pid,
      at: Date.now(),
      host: hostname(),
      ...(domain ? { domain } : {}),
      ...(machine ? { machine } : {}),
      beat: LOCK_HEARTBEAT_MS,
    };
    // No callback runs before the token is published.
    if (await take(path, token, JSON.stringify(holder), deadline, options)) break;
    const taking = Date.now() < deadline;
    if ((await removeDeadOwner(path, options)) && (taking || !retried)) {
      retried ||= !taking;
      continue;
    }
    await watch.look(path);
    if (Date.now() >= deadline) {
      const entries = await readdir(path).then(
        (names) => names.length,
        () => undefined,
      );
      throw new OrreryError(
        "STORE_LOCK_TIMEOUT",
        `lock ${path} still held after ${timeoutMs}ms` +
          (entries === 0
            ? `. It is an empty directory, which names no holder: a process may have been ended while taking it. Stop every Orrery process that uses it, then remove that empty directory and try again`
            : (entries ?? 0) > 1
              ? `. It holds ${entries} entries instead of one owner record, so its holder cannot be told and it is never cleared: a power loss may have interrupted several processes taking it. Do not remove any of them while a process they name may be running. Stop every Orrery process that uses this store, on every machine, then remove that whole lock directory and try again (docs/storage/file-locks.md, "Recovering a lock by hand")`
              : ""),
        { path, timeoutMs, holder: await watch.evidence(path) },
      );
    }
    await sleep(backoff + Math.random() * backoff);
    backoff = Math.min(backoff * 2, MAX_BACKOFF_MS);
  }
  const stillHeld = async (): Promise<void> => {
    try {
      await stat(join(path, token));
    } catch (error) {
      if (codeOf(error) !== "ENOENT" && codeOf(error) !== "ENOTDIR") throw error;
      throw new OrreryError("STORE_LOCK_LOST", `lock ${path} is no longer held by this writer`, { path });
    }
  };
  // The heartbeat (#103): touch our own token so a contender that cannot probe our pid (another
  // host or pid namespace) can still see that we are alive. It is evidence for a person, never
  // a lease: no contender takes a lock because a heartbeat stopped. A touch that finds the token
  // gone (recovered by hand) is ignored here; `stillHeld` is what refuses the commit.
  // At most one touch is in flight: a tick that finds one still running (a slow filesystem) is
  // skipped, so touches never queue up and release waits for at most that one.
  let touching: Promise<void> | undefined;
  const beat = setInterval(() => {
    if (touching) return;
    const now = new Date();
    touching = utimes(join(path, token), now, now)
      .catch(() => undefined)
      .finally(() => (touching = undefined));
  }, LOCK_HEARTBEAT_MS);
  beat.unref();
  try {
    return await fn(stillHeld);
  } finally {
    clearInterval(beat);
    await touching;
    await release(path, token, options);
  }
}

/**
 * Whether `token` is no longer in `path`, for an error of a call on it. A new lock that is yet to be
 * filled may stand there by then, and on macOS nobody can look for a token in it ({@link marked}):
 * the call gives EACCES, where other systems say ENOENT.
 */
const isUnlisted = async (path: string, token: string) =>
  await readdir(path).then(
    (names) => !names.includes(token),
    (error: unknown) => codeOf(error) === "ENOENT",
  );

async function removeToken(path: string, token: string): Promise<boolean> {
  try {
    await unlink(join(path, token));
  } catch (error) {
    if (codeOf(error) === "ENOENT" || (await isUnlisted(path, token))) return false;
    throw error;
  }
  // Crucially, only the successful unlink winner gets here. A delayed contender
  // cannot remove a successor's directory after its old token disappeared.
  await rmdir(path);
  return true;
}

type Judged = { state: "empty" | "torn" | "live" } | { state: "gone"; token: string; holder?: LockHolder };

/**
 * What a lock directory, or a claim, says about its holder. `"gone"` only on proof; `"empty"` when
 * it holds nothing or is not there; `"torn"` for a token whose contents do not parse and whose name
 * proves nothing; `"live"` for everything that may be alive, including what cannot be judged.
 */
async function judge(path: string, options: FileLockOptions): Promise<Judged> {
  let names: string[];
  try {
    names = await readdir(path);
  } catch (error) {
    if (codeOf(error) === "ENOENT") return { state: "empty" };
    if (codeOf(error) === "ENOTDIR" || sharing(error)) return { state: "live" };
    throw error;
  }
  if (!names.length) return { state: "empty" };
  if (names.length !== 1 || !TOKEN.test(names[0]!)) return { state: "live" };
  const token = names[0]!;
  let raw: Partial<LockHolder> & { host?: string; domain?: unknown; machine?: unknown };
  try {
    const decoded: unknown = JSON.parse(await readFile(join(path, token), "utf8"));
    // A record that is not a plain object names no holder: fail closed, never throw.
    if (!isRecord(decoded)) return { state: "live" };
    raw = decoded;
  } catch (error) {
    if (codeOf(error) === "ENOENT") return { state: "empty" };
    if (codeOf(error) === "EISDIR" || sharing(error)) return { state: "live" };
    if (!(error instanceof SyntaxError)) {
      if (await isUnlisted(path, token)) return { state: "empty" };
      throw error;
    }
    // A token torn by a power loss (often zero bytes: its data never reached the disk) names
    // no holder. Only one whose name records an earlier boot is provably dead; an empty
    // directory, or a torn token with no boot in its name, stays closed.
    if (options.recovery === "provable" || !fromEarlierBoot({ token })) return { state: "torn" };
    return { state: "gone", token };
  }
  if (options.recovery === "provable") {
    const domain = livenessDomain();
    if (domain === null || raw.domain !== domain) return { state: "live" };
  }
  if (raw.host !== hostname() || !Number.isInteger(raw.pid) || raw.pid! <= 0 || !Number.isFinite(raw.at))
    return { state: "live" };
  // A pid from an earlier boot names nobody we can probe: it is dead, whatever runs under it now.
  const earlier =
    options.recovery !== "provable" && fromEarlierBoot({ domain: raw.domain, machine: raw.machine, token });
  // A pid from another pid namespace, or from another machine that shares this host name, cannot
  // be probed from here either, and its holder may well be alive (#103): it is left for a person,
  // like a holder on another host.
  if (!earlier && (domainOf(raw.domain) !== "same" || processAlive(raw.pid!))) return { state: "live" };
  return { state: "gone", token, holder: { pid: raw.pid!, at: raw.at! } };
}

/** Clear a lock whose holder is gone; true when the caller should try to take it at once. */
async function removeDeadOwner(path: string, options: FileLockOptions): Promise<boolean> {
  try {
    const found = await judge(path, options);
    // Released between the attempt and this look, or empty: only the former is worth another try now.
    if (found.state === "empty") return !(await isDirectory(path));
    if (found.state !== "gone") return false;
    const removed = await removeToken(path, found.token);
    if (removed && found.holder) options.onBroken?.(found.holder);
    return removed;
  } catch (error) {
    if (codeOf(error) === "ENOENT") return true;
    if (sharing(error)) return false;
    throw error;
  }
}

/**
 * Remove the holder file at `path` when `stale(contents, mtimeMs)` says its holder is gone.
 * Lease-record helper only: callers MUST serialize every mutation with withFileLock.
 * The rename/inode check alone does not exclude a delayed competing remover.
 *
 * `"broken"` - it was stale and is now gone; `"gone"` - there was nothing to break (or the
 * file we moved turned out to belong to a live successor and was put back); `"live"` - the
 * holder is still good and the caller should wait. Only `"live"` means "do not retry yet".
 */
export async function breakIfStale(
  path: string,
  stale: (contents: string, mtimeMs: number) => boolean,
): Promise<"broken" | "gone" | "live"> {
  let ino: number;
  let mtimeMs: number;
  let text: string;
  try {
    // One handle for both, so the holder we judge is the inode we later compare against.
    const fh = await open(path, "r");
    try {
      ({ ino, mtimeMs } = await fh.stat());
      text = await fh.readFile("utf8");
    } finally {
      await fh.close();
    }
  } catch (e) {
    const code = (e as NodeJS.ErrnoException).code;
    if (code === "ENOENT") return "gone";
    // Windows can deny an open while another handle's delete is still pending.
    // An unreadable lock is not evidence of a dead owner: keep waiting under
    // acquire's existing bounded backoff instead of failing a healthy contender.
    if (process.platform === "win32" && (code === "EPERM" || code === "EACCES")) return "live";
    throw e;
  }
  if (!stale(text, mtimeMs)) return "live";

  const doomed = `${path}.stale.${tag()}`;
  try {
    await rename(path, doomed);
  } catch (e) {
    if ((e as NodeJS.ErrnoException).code === "ENOENT") return "gone";
    throw e;
  }
  const moved = (await stat(doomed)).ino;
  if (moved !== ino) {
    // Another waiter broke the stale lock first and a new holder linked its own before our
    // rename: the file we moved is live. Put it back; if a third party has taken the path in
    // the meantime there is nothing left to restore to.
    await link(doomed, path).catch((e: NodeJS.ErrnoException) => {
      if (e.code !== "EEXIST") throw e;
    });
    await unlink(doomed).catch(() => undefined);
    return "gone";
  }
  await unlink(doomed).catch(() => undefined);
  return "broken";
}

/** The `{ pid, at }` a lock file names, or undefined when the contents are not ours to read. */
export function parseLockHolder(text: string): LockHolder | undefined {
  try {
    const raw = JSON.parse(text) as Partial<LockHolder>;
    if (typeof raw.pid === "number" && typeof raw.at === "number") return { pid: raw.pid, at: raw.at };
  } catch {
    /* not ours to interpret; the file's age decides */
  }
  return undefined;
}

/**
 * Whether `pid` names a live process *on this host*. Signal 0 probes without sending; EPERM
 * means the pid exists but belongs to another user. Meaningless across pid namespaces, which
 * is why every caller pairs it with an age or heartbeat rule (#103).
 */
export function processAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return (e as NodeJS.ErrnoException).code === "EPERM";
  }
}
