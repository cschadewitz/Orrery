/**
 * Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"): the
 * fresh scratch directory a command hook runs in, never the workspace. One per run, made just
 * before the process starts and removed after it ends.
 *
 * `mkdtemp` makes it owner-only (0700) on POSIX, and this checks that it is. On Windows the mode
 * bits do not apply; the directory takes the ACL of its parent, the daemon's own temporary
 * directory, which is per user.
 */
import { mkdtemp, rm, stat } from "node:fs/promises";
import { join } from "node:path";

const PREFIX = "orrery-hook-";

/** A new, empty, owner-only directory under `root`. */
export async function makeHookScratch(root: string): Promise<string> {
  const dir = await mkdtemp(join(root, PREFIX));
  if (process.platform !== "win32") {
    const mode = (await stat(dir)).mode & 0o777;
    if (mode !== 0o700) {
      await rm(dir, { recursive: true, force: true });
      throw new Error(`a hook scratch directory was made with mode ${mode.toString(8)}, not 700`);
    }
  }
  return dir;
}

/** Remove `dir` and everything in it; whether that succeeded. */
export async function removeHookScratch(dir: string): Promise<boolean> {
  try {
    // Windows may hold an ended process's working directory a moment longer.
    await rm(dir, { recursive: true, force: true, ...(process.platform === "win32" ? { maxRetries: 10 } : {}) });
    return true;
  } catch {
    return false;
  }
}
