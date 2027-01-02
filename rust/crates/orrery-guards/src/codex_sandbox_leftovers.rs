//! Clearing up the empty directories Codex's Linux sandbox can leave in a workspace (#1068).
//!
//! To keep a sandboxed command from creating `.git`, `.agents`, `.aws` or `.codex`, Codex makes
//! the missing ones as empty directories in the workspace, mounts over them, and removes them when
//! the command ends. A command it stops on a cancel is killed with SIGKILL, its sandbox helper
//! too, so nothing removes them, and no later command of Codex's does either (observed on 0.171.0
//! and 0.180.0). So Orrery removes them once the session's Codex has exited.
//!
//! Only what is certainly Codex's, by Codex's own record of it. The helper keeps a registry
//! (`/tmp/codex-bwrap-synthetic-mount-targets-<uid>`) with an entry for each directory it made,
//! named by the device and inode of the directory and of its parent, holding the name and one
//! marker for each helper process that uses it. A second entry, by a hash of the path, marks the
//! helpers that use a directory they did not make. A helper removes its entries as it ends; one
//! that is killed leaves them, so an entry alone proves nothing: the directory can be gone and its
//! inode number given to another. A directory goes only when, under the registry's own lock, which
//! Codex takes for its every change, all of this holds:
//!
//! - the registry has the entry for that directory, under that name, owned by this user;
//! - the directory was born before the entry was written, at most five seconds. The helper writes
//!   the entry just after it makes the directory and while it holds it open, so a later directory
//!   with the same inode number is born after it. That is strong evidence and not proof: a clock
//!   set back could make a later one look older. A file system that does not say when a directory
//!   was born has nothing removed;
//! - every marker in both entries is a maker's, whose helper holds a lock on it for as long as it
//!   runs, and nobody holds that lock. Any other marker, and what cannot be read, counts as in use.
//!   So a directory that a later command of Codex's found there, and was killed too, stays.
//!
//! It goes in place, with `rmdir`, which refuses a directory that holds anything. Linux removes by
//! name only, and Codex's lock does not stop other programs: an empty directory that another
//! program puts in its place between the last comparison and `rmdir` would go instead. Codex's own
//! removal has the same gap. Nothing is ever moved, and nothing with content is ever removed.
//!
//! In every other case, and on a host without `bash`, `flock`, GNU `stat` or the registry,
//! everything stays as it is. The registry's entries are left to Codex. Its layout is Codex's and
//! can change with a version: the real-Codex suites of #1068 and #1026 fail when a cancelled
//! command's directories stay.

use orrery_base::{Logger, describe_error, json};
use orrery_contracts::agents::{AgentHost, ExecOptions, HostSpec, shell_quote};

/// The directories Codex protects at the root of a workspace, whether they exist or not. The
/// script has them too.
const PROTECTED_NAMES: [&str; 4] = [".agents", ".aws", ".codex", ".git"];
const TIMEOUT_MS: i64 = 10_000;

/// Where Codex keeps its registry: always the host's `/tmp`, another directory only in a test.
pub const REGISTRY_PARENT: &str = "/tmp";

/// Run as `bash -s -- <workspace> <registry's parent>`; prints the name of each directory it removed.
const SCRIPT: &str = r#"
export LC_ALL=C TZ=UTC
shopt -s nullglob
command -v flock >/dev/null 2>&1 || exit 0
own() { [ -d "$1" ] && [ ! -L "$1" ] && [ -O "$1" ]; }
registry="$(cd -P -- "$2" && pwd)/codex-bwrap-synthetic-mount-targets-$(id -u)"
own "$registry" && [ -f "$registry/lock" ] && [ ! -L "$registry/lock" ] || exit 0
cd -P -- "$1" || exit 0
# Codex's name for a path: 64-bit FNV-1a of its bytes.
hash() {
  local text="$1" h=$((0xcbf29ce484222325)) i byte
  for ((i = 0; i < ${#text}; i++)); do
    printf -v byte %d "'${text:i:1}"
    h=$(((h ^ (byte & 255)) * 0x100000001b3))
  done
  printf %016x "$h"
}
# Whether anything but ended makers has a marker in this entry. A maker's marker is one file with a
# link in the directory's entry and one in the entry by path; a helper that holds no lock has one
# link. The lock can take a moment to go with a helper just killed.
used() {
  local marker
  [ -e "$1" ] || [ -L "$1" ] || return 1
  own "$1" && [ -r "$1" ] && [ -x "$1" ] || return 0
  for marker in "$1"/*; do
    case "${marker##*/}" in name) continue ;; '' | 0* | *[!0-9]*) return 0 ;; esac
    [ -f "$marker" ] && [ ! -L "$marker" ] || return 0
    [[ "$(stat -c %h "$marker" 2>/dev/null)" =~ ^([2-9]|[1-9][0-9]+)$ ]] || return 0
    [ "$(cat "$marker" 2>/dev/null)" = synthetic ] || return 0
    { flock -w 0.2 7; } 2>/dev/null 7<"$marker" || return 0
  done
  return 1
}
# Whether the directory held open as 8 was born before the entry was written, and just before.
made_for() {
  local born born_at written written_at
  read -r born born_at < <(stat -L -c '%W %w' /proc/self/fd/8 2>/dev/null)
  read -r written written_at < <(stat -c '%Y %y' "$1/name" 2>/dev/null)
  [[ "$born" =~ ^[1-9][0-9]*$ && "$written" =~ ^[1-9][0-9]*$ ]] || return 1
  [[ ! "$born_at" > "$written_at" ]] && ((written - born <= 5))
}
# Remove the directory of this name, held open as 8.
remove() {
  local name="$1" leaf entry
  leaf="$(stat -L -c %d-%i /proc/self/fd/8 2>/dev/null)" && [ -n "$leaf" ] || return
  entry="$registry/object-$(stat -c %d-%i .)-$leaf"
  own "$entry" && [ "$(cat "$entry/name" 2>/dev/null)" = "$name" ] && made_for "$entry" || return
  used "$entry" && return
  used "$registry/$(hash "$PWD/$name")" && return
  used "$registry/$(hash "${workspace%/}/$name")" && return
  [ "$(stat -c %d-%i "$name" 2>/dev/null)" = "$leaf" ] && rmdir -- "$name" 2>/dev/null && echo "$name"
}
workspace="$1"
exec 9<"$registry/lock" && flock -w 5 9 || exit 3
for name in .agents .aws .codex .git; do
  own "$name" && { remove "$name"; } 2>/dev/null 8<"$name/."
done
exit 0
"#;

/// Remove from `cwd` on `host` the empty directories a killed Codex sandbox left there, and say
/// which. Never fails: a workspace that cannot be cleared stays as Codex left it, and the log says so.
pub async fn clear_codex_sandbox_leftovers(
    host: &dyn AgentHost,
    cwd: &str,
    logger: &dyn Logger,
    registry_parent: &str,
) -> Vec<String> {
    if matches!(host.spec(), HostSpec::Local(_)) && !cfg!(target_os = "linux") {
        return Vec::new();
    }
    let command = format!("bash -s -- {} {}", shell_quote(cwd), shell_quote(registry_parent));
    let options = ExecOptions {
        stdin: Some(SCRIPT.to_owned()),
        timeout_ms: Some(TIMEOUT_MS),
        ..ExecOptions::default()
    };
    let ran = match host.exec(&command, options).await {
        Ok(ran) => ran,
        Err(error) => {
            logger.warn(
                "could not check the workspace for directories a stopped Codex command's sandbox left",
                json!({ "error": describe_error(&error) }),
            );
            return Vec::new();
        }
    };
    let removed: Vec<String> = ran
        .stdout
        .split('\n')
        .filter(|name| PROTECTED_NAMES.contains(name))
        .map(str::to_owned)
        .collect();
    if !removed.is_empty() {
        logger.info(
            "removed the empty directories a stopped Codex command's sandbox left in the workspace",
            json!({ "removed": removed }),
        );
    }
    if ran.code != Some(0) {
        logger.warn(
            "could not check the workspace for directories a stopped Codex command's sandbox left",
            json!({ "code": ran.code }),
        );
    }
    removed
}
