/**
 * Hooks (#1934, experimental flag `hooks`; docs/hooks.md): pinned program copies. When a command
 * hook is trusted its program's bytes are copied to `<store>/hooks/pinned/<sha256 hex>` (on Windows
 * with the program's own extension, `pinnedProgramExtension`), and
 * that copy is what runs, so a later change to the original (by anyone, an agent included) can
 * make the hook untrusted but can never change what runs.
 *
 * - **Reading the original** goes through one descriptor: the real path is opened (without
 *   following a final link on POSIX: it is already the real path), checked to be a regular
 *   file, read whole, and then the descriptor and the path are compared (device, inode, size,
 *   change and modification times) so that the bytes digested are the bytes of the file whose
 *   location was checked. A file that changed while it was read is refused, not retried.
 * - **Writing a copy** creates a new file exclusively in the private `pinned` directory, mode
 *   0700 on POSIX (the owner must be able to execute it), flushes it, renames it into place and
 *   flushes the directory. On Windows the directory is created through the privacy backend
 *   (the packaged first-run boundary: a protected DACL naming only this user and SYSTEM) and the
 *   file, which inherits it, is checked through it too. Without a backend Windows is refused.
 * - **Checking a copy** before it runs opens it the same way, checks it is a regular file only
 *   this user can open (mode and owner on POSIX, the backend on Windows) and digests it through
 *   the descriptor. Any difference is a damaged copy: the hook does not run.
 */
import { randomUUID } from "node:crypto";
import { constants, type BigIntStats } from "node:fs";
import { lstat, mkdir, open, unlink } from "node:fs/promises";
import { dirname, join, win32 } from "node:path";
import { HOOK_DIGEST, hookDigest, OrreryError } from "@orrery/core";
import { replaceFile, syncDirectory } from "./durable-file.js";
import type { PrivateCopyBackend } from "./store-format-carryover.js";

/** The pinned copies' directory, under `<store>/hooks`. */
export const HOOK_PINNED_DIR = "pinned";
/** The largest program trust copies. A hook program is a script, not a payload. */
export const HOOK_PROGRAM_MAX_BYTES = 16 * 1024 * 1024;

/** How private files are made and checked on this platform. */
export interface HookPrivacy {
  readonly platform: NodeJS.Platform;
  /** Required on Windows; on POSIX the mode and owner checks apply, and a backend's as well. */
  readonly backend?: PrivateCopyBackend | undefined;
}

/** A program's bytes, read through one descriptor bound to the path that was checked. */
export interface HookProgramBytes {
  readonly bytes: Buffer;
  readonly digest: string;
}

const refused = (message: string, details: Record<string, unknown> = {}) =>
  new OrreryError("CONFIG_INVALID", message, details);

/** Open for reading without following a final link where the platform can say so. */
function readFlags(platform: NodeJS.Platform): number {
  return platform === "win32" ? constants.O_RDONLY : constants.O_RDONLY | constants.O_NOFOLLOW;
}

function sameFile(a: BigIntStats, b: BigIntStats): boolean {
  return a.dev === b.dev && a.ino === b.ino && a.size === b.size && a.mtimeNs === b.mtimeNs && a.ctimeNs === b.ctimeNs;
}

/** Whether `info` is closed to everyone but this user, by mode and owner (POSIX only). */
function ownerOnlyMode(info: BigIntStats, platform: NodeJS.Platform): boolean {
  if (platform === "win32") return true;
  return (Number(info.mode) & 0o077) === 0 && Number(info.uid) === process.getuid?.();
}

/**
 * Read the program at `realPath` (a real path: links already resolved) whole, bound to that
 * path. Refuses a missing path, anything but a regular file, a file over
 * `HOOK_PROGRAM_MAX_BYTES`, and a file that changed or moved while it was read.
 */
export async function readHookProgram(realPath: string, platform: NodeJS.Platform): Promise<HookProgramBytes> {
  let handle;
  try {
    handle = await open(realPath, readFlags(platform));
  } catch (error) {
    throw refused(`the hook program cannot be opened (${(error as NodeJS.ErrnoException).code ?? "error"})`);
  }
  try {
    const before = await handle.stat({ bigint: true });
    if (!before.isFile()) throw refused("the hook program is not a regular file");
    if (before.size > BigInt(HOOK_PROGRAM_MAX_BYTES))
      throw refused(`the hook program is larger than ${HOOK_PROGRAM_MAX_BYTES} bytes`);
    const bytes = await handle.readFile();
    const after = await handle.stat({ bigint: true });
    const named = await lstat(realPath, { bigint: true });
    if (!sameFile(before, after) || !sameFile(before, named) || BigInt(bytes.length) !== after.size)
      throw refused("the hook program changed while it was read; nothing was trusted");
    return { bytes, digest: hookDigest(bytes) };
  } finally {
    await handle.close();
  }
}

/**
 * The extension the pinned copy of the program at `realPath` keeps: on Windows its own, since
 * Windows starts a file (and `cmd`, PowerShell and Node read one) by it; elsewhere none.
 */
export function pinnedProgramExtension(realPath: string, platform: NodeJS.Platform): string {
  const extension = platform === "win32" ? win32.extname(realPath).toLowerCase() : "";
  return /^\.[a-z0-9]{1,16}$/.test(extension) ? extension : "";
}

/** The pinned copy's path for `digest` under `hooksDir`, with `extension` (`pinnedProgramExtension`). */
export function pinnedProgramPath(hooksDir: string, digest: string, extension = ""): string {
  if (!HOOK_DIGEST.test(digest)) throw new TypeError("a program digest is sha256:<64 lowercase hex digits>");
  return join(hooksDir, HOOK_PINNED_DIR, digest.slice("sha256:".length) + extension);
}

/**
 * Make `path` a directory only this user can open, or check the one there. An existing
 * directory is checked, never adopted by changing its mode or ACL.
 */
export async function privateHookDirectory(path: string, privacy: HookPrivacy): Promise<void> {
  if (privacy.platform === "win32" && !privacy.backend)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `hook trust cannot keep ${path} private on Windows without the native boundary, so it is refused`,
    );
  let info = await lstat(path, { bigint: true }).catch((error: NodeJS.ErrnoException) => {
    if (error.code === "ENOENT") return undefined;
    throw error;
  });
  if (!info) {
    try {
      if (privacy.backend) await privacy.backend.mkdir(path);
      else await mkdir(path, { mode: 0o700 });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
    await syncDirectory(dirname(path));
    info = await lstat(path, { bigint: true });
  }
  const backendSays = privacy.backend ? await privacy.backend.privateEntry(path, "dir").catch(() => false) : true;
  if (!info.isDirectory() || !ownerOnlyMode(info, privacy.platform) || !backendSays)
    throw new OrreryError(
      "STORE_WRITE",
      `${path} must be a directory this user owns that no one else can open; hook trust refuses to use it`,
    );
}

/**
 * Whether the file at `path` is a regular file only this user can open whose bytes digest to
 * `digest`. Read through one descriptor; a missing file is `false`.
 */
export async function pinnedProgramIntact(path: string, digest: string, privacy: HookPrivacy): Promise<boolean> {
  if (privacy.platform === "win32" && !privacy.backend) return false;
  let handle;
  try {
    handle = await open(path, readFlags(privacy.platform));
  } catch {
    return false;
  }
  try {
    const info = await handle.stat({ bigint: true });
    if (!info.isFile() || !ownerOnlyMode(info, privacy.platform)) return false;
    if (privacy.backend && !(await privacy.backend.privateEntry(path, "file").catch(() => false))) return false;
    return hookDigest(await handle.readFile()) === digest;
  } finally {
    await handle.close();
  }
}

/**
 * Pin `program`, read from `realPath`, under `hooksDir` and return the copy's path. An intact copy already there is
 * kept; a damaged one is replaced. `hooksDir` must already be private.
 */
export async function pinHookProgram(
  hooksDir: string,
  program: HookProgramBytes,
  realPath: string,
  privacy: HookPrivacy,
): Promise<string> {
  const pinnedDir = join(hooksDir, HOOK_PINNED_DIR);
  await privateHookDirectory(pinnedDir, privacy);
  const target = pinnedProgramPath(hooksDir, program.digest, pinnedProgramExtension(realPath, privacy.platform));
  if (await pinnedProgramIntact(target, program.digest, privacy)) return target;
  const tmp = join(pinnedDir, `.${randomUUID()}.tmp`);
  try {
    const handle = await open(tmp, "wx", 0o700);
    try {
      await handle.writeFile(program.bytes);
      await handle.sync();
    } finally {
      await handle.close();
    }
    await replaceFile(tmp, target);
  } catch (error) {
    await unlink(tmp).catch(() => undefined);
    throw error;
  }
  await syncDirectory(pinnedDir);
  if (!(await pinnedProgramIntact(target, program.digest, privacy)))
    throw new OrreryError("STORE_WRITE", "the pinned copy of the hook program could not be verified after writing it");
  return target;
}
