/**
 * Hooks (#1933, experimental flag `hooks`; docs/hooks.md): a path's real location and whether one
 * real path lies inside another, as the hook program checks need them.
 *
 * - **Real path.** Symbolic links (and Windows junctions) are resolved by the operating system,
 *   one component at a time: `realpath(3)` on POSIX, `GetFinalPathNameByHandle` on Windows, both
 *   through `fs.realpath.native`. On POSIX `..` is passed to the system after the link before it
 *   is resolved, as the kernel reads it; on Windows the Win32 path rules fold `..` first, and so
 *   does this. A path whose tail does not exist yet keeps that tail as written, folded, after its
 *   longest existing prefix: nothing there can be a link. Any other failure (a loop, no
 *   permission) is an error, never a guess. On Windows a path must name its drive or share.
 * - **Containment** is by whole path component: `/a/b` is inside `/a` and `/a/b`, not inside
 *   `/a/bc`. Windows compares without case, as its file systems do by default. macOS compares
 *   without case too, as APFS does by default; on a case-sensitive volume that can only refuse
 *   more. Every other platform compares exactly.
 */
import { realpath } from "node:fs";
import { posix, win32 } from "node:path";
import { promisify } from "node:util";

/** How paths are read on a platform. */
export interface HookPathRules {
  readonly flavour: "posix" | "win32";
  readonly caseInsensitive: boolean;
}

/** The rules of `platform` (default: this process's). */
export function hookPathRules(platform: NodeJS.Platform = process.platform): HookPathRules {
  if (platform === "win32") return { flavour: "win32", caseInsensitive: true };
  return { flavour: "posix", caseInsensitive: platform === "darwin" };
}

/** Resolves an existing path's links; rejects with the system's error code otherwise. */
export type RealPathOf = (path: string) => Promise<string>;

const nativeRealPath: RealPathOf = promisify(realpath.native);

/** Why a path's real location could not be found. */
export class HookPathError extends Error {
  constructor(
    message: string,
    readonly code: string | undefined,
  ) {
    super(message);
  }
}

const MISSING = new Set(["ENOENT", "ENOTDIR"]);

/** `path`'s real location. `path` must be absolute. */
export async function hookRealPath(
  path: string,
  rules: HookPathRules = hookPathRules(),
  realPathOf: RealPathOf = nativeRealPath,
): Promise<string> {
  const p = rules.flavour === "win32" ? win32 : posix;
  if (!p.isAbsolute(path)) throw new HookPathError("not an absolute path", undefined);
  // `\x` or `/x` on Windows is relative to whatever drive is current: refused, not guessed.
  if (rules.flavour === "win32" && !/^(?:[A-Za-z]:[\\/]|[\\/]{2}[^\\/]+[\\/][^\\/]+)/.test(path))
    throw new HookPathError("on Windows an absolute path names its drive or share", undefined);
  const written = rules.flavour === "win32" ? win32.resolve(path) : path;
  const { root } = p.parse(written);
  const parts = written
    .slice(root.length)
    .split(rules.flavour === "win32" ? /[\\/]/ : "/")
    .filter((part) => part !== "" && part !== ".");
  let current = await real(root, realPathOf);
  for (const [index, part] of parts.entries()) {
    const candidate = current.endsWith(p.sep) ? `${current}${part}` : `${current}${p.sep}${part}`;
    try {
      current = await realPathOf(candidate);
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code !== undefined && MISSING.has(code)) return p.resolve(current, ...parts.slice(index));
      throw new HookPathError("its real path cannot be resolved", code);
    }
  }
  return current;
}

async function real(path: string, realPathOf: RealPathOf): Promise<string> {
  try {
    return await realPathOf(path);
  } catch (error) {
    throw new HookPathError("its real path cannot be resolved", (error as NodeJS.ErrnoException).code);
  }
}

/** Whether real path `child` is `root` or lies inside it, by whole component. */
export function hookPathContains(root: string, child: string, rules: HookPathRules = hookPathRules()): boolean {
  const p = rules.flavour === "win32" ? win32 : posix;
  const fold = (value: string) => (rules.caseInsensitive ? value.toLowerCase() : value);
  const relative = p.relative(fold(root), fold(child));
  if (relative === "") return true;
  if (p.isAbsolute(relative)) return false;
  const first = relative.split(p.sep)[0];
  return first !== "..";
}
