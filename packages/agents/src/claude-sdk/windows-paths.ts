/**
 * Which file paths Orrery can check on Windows (#1803).
 *
 * Windows opens one file under many spellings, and some of them do not name, to Orrery's path
 * checks, the file the tool would open: `/c/repo/x` (Git Bash's form, which Claude Code reads as
 * `C:\repo\x` and Windows as a folder `c` on the current drive), a drive-relative `C:x`, a stream
 * or short-cut of a protected file (`rules.json::$DATA`, `rules.json.`), a device path
 * (`\\?\C:\…`) or this computer's own disk through a share (`\\localhost\C$\…`). A rule or a
 * protected path would then be compared with another file. A file tool's call is decided only for
 * a path spelled plainly: on a lettered drive, or on a share one of the session's own directories
 * is on. Anything else is refused, and the model is told to spell it out.
 */
import { realpathSync } from "node:fs";
import { win32 } from "node:path";

/** The share (`\\server\share\`) a path is on, lower-cased, or undefined for a path on none. */
function shareOf(path: string): string | undefined {
  const root = win32.parse(win32.normalize(path)).root;
  return root.startsWith("\\\\") ? root.toLowerCase() : undefined;
}

/** The shares the session's directories are on, as written and as Windows resolves them. */
export function windowsSessionShares(dirs: readonly string[]): ReadonlySet<string> {
  const shares = new Set<string>();
  for (const dir of dirs) {
    const spellings = [dir];
    try {
      spellings.push(realpathSync.native(dir));
    } catch {
      // Not there: only its own spelling counts.
    }
    for (const s of spellings) {
      const share = shareOf(s);
      if (share !== undefined) shares.add(share);
    }
  }
  return shares;
}

/** Whether `path`, absolute as a tool would open it, is spelled so that Orrery checks that very file. */
export function windowsPathCheckable(path: string, shares: ReadonlySet<string>): boolean {
  const drive = /^[A-Za-z]:[\\/]/.test(path);
  if (!drive) {
    const share = shareOf(path);
    if (share === undefined || !shares.has(share)) return false;
  }
  const rest = drive ? path.slice(3) : path;
  if (rest.includes(":") || rest.includes("\0")) return false;
  // Windows drops a trailing dot or space from a name, so `x.` opens `x`; Claude Code reads `~` as
  // the home folder.
  return rest.split(/[\\/]/).every((s) => s === "." || s === ".." || (s !== "~" && !/[. ]$/.test(s)));
}
