/**
 * Clearing up the empty directories Codex's Linux sandbox can leave in a workspace (#1068).
 *
 * To keep a sandboxed command from creating `.git`, `.agents`, `.aws` or `.codex`, Codex makes
 * the missing ones as empty directories in the workspace, mounts over them, and removes them when
 * the command ends. A command it stops on a cancel is killed with SIGKILL, its sandbox helper
 * too, so nothing removes them, and no later command of Codex's does either (observed on 0.171.0
 * and 0.180.0). So Orrery removes them once the session's Codex has exited.
 *
 * Only what is certainly Codex's, by Codex's own record of it. The helper keeps a registry
 * (`/tmp/codex-bwrap-synthetic-mount-targets-<uid>`) with an entry for each directory it made,
 * named by the device and inode of the directory and of its parent, holding the name and one
 * marker for each helper process that uses it. A second entry, by a hash of the path, marks the
 * helpers that use a directory they did not make. A directory goes only when, under the
 * registry's own lock, which Codex takes for its every change:
 *
 * - the registry has the entry for that very directory, under that name, owned by this user; and
 * - no marker in either entry names a process that is still there.
 *
 * It goes with `rmdir`, which refuses a directory that holds anything. In every other case, and
 * on a host without `bash`, `flock` or the registry, everything stays as it is. The registry's
 * entries are left to Codex. Its layout is Codex's and can change with a version: the real-Codex
 * evidence suites (#1165, #1026) fail when a cancelled command's directories stay.
 */
import { describeError, type Logger } from "@orrery/core";
import { shellQuote, type AgentHost } from "./host.js";

/** The directories Codex protects at the root of a workspace, whether they exist or not. */
const PROTECTED_NAMES = [".agents", ".aws", ".codex", ".git"];
const TIMEOUT_MS = 10_000;

/** Run as `bash -s -- <workspace> <registry's parent>`; prints the name of each directory it removed. */
const SCRIPT = `
export LC_ALL=C
command -v flock >/dev/null 2>&1 || exit 0
own() { [ -d "$1" ] && [ ! -L "$1" ] && [ -O "$1" ]; }
registry="$(cd -P -- "$2" && pwd)/codex-bwrap-synthetic-mount-targets-$(id -u)"
own "$registry" && [ -f "$registry/lock" ] && [ ! -L "$registry/lock" ] || exit 0
cd -P -- "$1" || exit 0
# Codex's name for a path: 64-bit FNV-1a of its bytes.
hash() {
  local text="$1" h=$((0xcbf29ce484222325)) i byte
  for ((i = 0; i < \${#text}; i++)); do
    printf -v byte %d "'\${text:i:1}"
    h=$(((h ^ (byte & 255)) * 0x100000001b3))
  done
  printf %016x "$h"
}
# Whether a marker in the directory names a process that is there and is not a zombie.
used() {
  local marker pid stat
  for marker in "$1"/*; do
    pid="\${marker##*/}"
    case "$pid" in '' | *[!0-9]*) continue ;; esac
    [ -d "/proc/$pid" ] || continue
    stat="$(cat "/proc/$pid/stat" 2>/dev/null)" || continue
    case "\${stat##*) }" in Z*) ;; *) return 0 ;; esac
  done
  return 1
}
exec 9<"$registry/lock" && flock -w 5 9 || exit 3
for name in ${PROTECTED_NAMES.join(" ")}; do
  own "$name" || continue
  entry="$registry/object-$(stat -c %d-%i .)-$(stat -c %d-%i "$name")"
  own "$entry" && [ "$(cat "$entry/name" 2>/dev/null)" = "$name" ] || continue
  used "$entry" && continue
  used "$registry/$(hash "$PWD/$name")" && continue
  used "$registry/$(hash "\${1%/}/$name")" && continue
  rmdir -- "$name" 2>/dev/null && echo "$name"
done
exit 0
`;

/**
 * Remove from `cwd` on `host` the empty directories a killed Codex sandbox left there, and say
 * which. Never throws: a workspace that cannot be cleared stays as Codex left it, and the log says so.
 */
export async function clearCodexSandboxLeftovers(
  host: AgentHost,
  cwd: string,
  logger: Logger,
  /** Where Codex keeps its registry: always the host's `/tmp`, another directory only in a test. */
  registryParent = "/tmp",
): Promise<string[]> {
  if (host.spec.type === "local" && process.platform !== "linux") return [];
  try {
    const { code, stdout } = await host.exec(`bash -s -- ${shellQuote(cwd)} ${shellQuote(registryParent)}`, {
      stdin: SCRIPT,
      timeoutMs: TIMEOUT_MS,
    });
    const removed = stdout.split("\n").filter((name) => PROTECTED_NAMES.includes(name));
    if (removed.length)
      logger.info("removed the empty directories a stopped Codex command's sandbox left in the workspace", { removed });
    if (code !== 0)
      logger.warn("could not check the workspace for directories a stopped Codex command's sandbox left", { code });
    return removed;
  } catch (error) {
    logger.warn("could not check the workspace for directories a stopped Codex command's sandbox left", {
      error: describeError(error),
    });
    return [];
  }
}
