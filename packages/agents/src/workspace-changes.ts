/**
 * Which files of a run's workspace git calls changed or untracked since a commit (#2544, incubating
 * flag `remote-files`), asked on the host the workspace is on. Names only.
 *
 * **The repository is not trusted.** An agent can write `.git/config`, and git runs programs that a
 * configuration names: a file system monitor, hooks, a diff, textconv or filter driver, a pager, a
 * credential helper. Orrery's other git calls switch those off by name (`CONTAINED` in the engine).
 * Here the repository's configuration is not loaded at all: git is given a folder of its own as
 * `GIT_DIR`, made for this one call, with a configuration that names no program, and only the
 * repository's index and objects. Of its configuration two switches are read as true or false
 * (`core.fileMode`, `core.symlinks`), from that one file, without includes. The person's own ignore
 * file is honored; nothing else of the machine's or the person's configuration is.
 *
 * - Submodules are not looked into: git would load their configuration.
 * - No lock is taken and the index is not refreshed. So a file whose size or time differs from the
 *   index is listed without a look at its contents, and one rewritten with the same bytes is listed
 *   too. For a file as new as the index git itself reads it, to tell.
 * - A renamed file is listed under its new name, and a deleted one is not listed.
 *
 * - Unless `rootMayBeLink`, a folder that is a link is `gone`, as it is for a look. The shell can only
 *   ask for the folder by name, so this is checked once the script is in it and is best effort: who
 *   replaces the folder at that moment can have names from elsewhere listed. Names are all there is
 *   here, and whoever lists them looks at each (`workspace-look.ts`) before it says anything of it.
 *
 * The same `sh` script runs on this machine and over SSH. Its input stays open while it is wanted:
 * when that ends, because of a limit here or a lost connection, it stops git and removes its folder.
 */
import { spawn } from "node:child_process";
import { isUtf8 } from "node:buffer";
import type { PipedChildProcess } from "./host.js";

export interface WorkspaceChangesRequest {
  /** The workspace's folder, absolute on the host: the top of a git checkout. */
  root: string;
  /** As in a look: whether `root` itself may be a link to the folder. */
  rootMayBeLink: boolean;
  /** The full id of the commit to compare with. */
  base: string;
  timeoutMs?: number | undefined;
  maxBytes?: number | undefined;
}

/** What the names given do not cover. */
export type ChangesGap =
  /** git could not compare with the commit. */
  | "changed"
  /** git could not say what is untracked. */
  | "untracked"
  /** There are submodules or repositories in the folder. */
  | "nested"
  /** Stopped at the time limit. */
  | "time"
  /** Stopped at the output limit. */
  | "size";

export type WorkspaceChanges =
  | { outcome: "listed"; gaps: ChangesGap[] }
  /** The folder is not there, or is not the top of a git checkout. */
  | { outcome: "gone" | "no-git" }
  /** Nothing on the host answered. `detail` is for a log. */
  | { outcome: "failed"; detail: string };

/** Starts the script with these arguments on the host, with its input and output here. */
export type StartScript = (script: string, args: readonly string[]) => PipedChildProcess;

const TIMEOUT_MS = 20_000;
const MAX_BYTES = 64 * 1024 * 1024;
/** How long the script has to clean up after its input ended. */
const STOP_MS = 2_000;
const MARK = Buffer.from("\norrery-changes\n");

/**
 * Writes `MARK`, so that whatever a login shell printed before is passed over; then names, each
 * ended by NUL, and between them words, each written as an empty name and then the word.
 */
const SCRIPT = `
umask 077
exec 3<&0 </dev/null 2>/dev/null
root=$1 base=$2 link=$3 tmp= job= main=$$
trap '[ -z "$tmp" ] || rm -rf -- "$tmp"' EXIT
trap '[ -z "$job" ] || kill "$job"; exit 1' HUP INT TERM
(read -r _ <&3; kill -TERM "$main") >/dev/null &
watch=$!
word() { printf '\\0%s\\0' "$1"; }
end() { word "$1"; kill "$watch"; exit 0; }
printf '\\norrery-changes\\n'
cd -P -- "$root" || end gone
if [ "$link" != link ]; then [ ! -h "$root" ] && [ "$root" -ef . ] || end gone; fi
root=$PWD
if [ -d .git ]; then dir=$root/.git
elif [ -f .git ]; then
  IFS= read -r dir <.git || end no-git
  dir=\${dir#gitdir: }
  case $dir in /*) ;; *) dir=$root/$dir ;; esac
else end no-git; fi
common=$dir
if [ -f "$dir/commondir" ]; then
  IFS= read -r common <"$dir/commondir"
  case $common in /*) ;; *) common=$dir/$common ;; esac
fi
tmp=$(mktemp -d) || end failed
own=$tmp/git
mkdir "$own" "$own/objects" "$own/refs" || end failed
echo 'ref: refs/heads/none' >"$own/HEAD"
{
  case $base in
    ????????????????????????????????????????) printf '[core]\\nrepositoryformatversion = 0\\n' ;;
    *) printf '[extensions]\\nobjectformat = sha256\\n[core]\\nrepositoryformatversion = 1\\n' ;;
  esac
  printf 'bare = false\\n'
} >"$own/config"
quiet() {
  exec env -i PATH="$PATH" HOME="$tmp" LC_ALL=C GIT_DIR="$own" GIT_WORK_TREE="$root" GIT_INDEX_FILE="$dir/index" \\
    GIT_OBJECT_DIRECTORY="$common/objects" GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_ATTR_NOSYSTEM=1 \\
    GIT_OPTIONAL_LOCKS=0 GIT_NO_LAZY_FETCH=1 GIT_NO_REPLACE_OBJECTS=1 GIT_TERMINAL_PROMPT=0 GIT_PAGER=cat "$@"
}
for key in fileMode symlinks; do
  [ -f "$common/config" ] || break
  value=$(quiet git config --file "$common/config" --type=bool --get "core.$key") || continue
  case $value in true | false) printf '%s = %s\\n' "$key" "$value" >>"$own/config" ;; esac
done
mine=$(env GIT_DIR="$own" git config --global --type=path --get core.excludesFile) ||
  mine=\${XDG_CONFIG_HOME:-$HOME/.config}/git/ignore
run() {
  quiet "$@" &
  job=$!
  wait "$job"
  code=$?
  job=
}
run git diff-index --name-only -z --no-renames --no-ext-diff --no-textconv --ignore-submodules=all \\
  --diff-filter=d "$base" --
[ "$code" = 0 ] || word changed
set -- --exclude-per-directory=.gitignore
[ ! -f "$common/info/exclude" ] || set -- "$@" --exclude-from="$common/info/exclude"
[ ! -f "$mine" ] || set -- "$@" --exclude-from="$mine"
run git ls-files --others -z "$@"
[ "$code" = 0 ] || word untracked
[ ! -f .gitmodules ] || word nested
end end
`;

/** Makes the script's arguments of what `startHere` put in the environment, and takes it out again. */
const ARGUMENTS = `
set -- "$ORRERY_CHANGES_1" "$ORRERY_CHANGES_2" "$ORRERY_CHANGES_3"
unset ORRERY_CHANGES_1 ORRERY_CHANGES_2 ORRERY_CHANGES_3
`;

/** On this machine. What `sh` is given to run is fixed text: the folder and the commit are only ever values. */
export const startHere: StartScript = (script, [root = "", base = "", link = ""]) =>
  spawn("sh", ["-c", ARGUMENTS + script, "orrery"], {
    stdio: ["pipe", "pipe", "pipe"],
    env: { ...process.env, ORRERY_CHANGES_1: root, ORRERY_CHANGES_2: base, ORRERY_CHANGES_3: link },
  });

/** Gives each file's name to `name`, in no order and possibly twice; undefined for one that is not text. */
export async function workspaceChanges(
  request: WorkspaceChangesRequest,
  name: (path: string | undefined) => void,
  start: StartScript = startHere,
): Promise<WorkspaceChanges> {
  if (!/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(request.base)) return { outcome: "failed", detail: "not a commit id" };
  const child = start(SCRIPT, [request.root, request.base, request.rootMayBeLink ? "link" : ""]);
  const words: string[] = [];
  const gaps = new Set<ChangesGap>();
  let stopped: "time" | "size" | undefined;
  let killing: NodeJS.Timeout | undefined;
  const stop = (why: "time" | "size"): void => {
    stopped ??= why;
    child.stdin.end();
    killing ??= setTimeout(() => child.kill("SIGKILL"), STOP_MS);
  };
  const timer = setTimeout(() => stop("time"), request.timeoutMs ?? TIMEOUT_MS);
  let failed: string | undefined;
  const ended = new Promise<number | null>((resolve) => {
    child.once("error", (error) => {
      failed = error.message;
      resolve(null);
    });
    child.once("close", resolve);
  });
  child.stdin.on("error", () => {});
  child.stderr.resume();
  const read = parser(
    // git names a repository in an untracked folder by that folder, and looks no further.
    (path) => (path?.endsWith("/") ? void gaps.add("nested") : name(path)),
    (word) => words.push(word),
  );
  let bytes = 0;
  try {
    for await (const chunk of child.stdout as AsyncIterable<Buffer>) {
      if (stopped) continue;
      bytes += chunk.length;
      if (bytes > (request.maxBytes ?? MAX_BYTES)) stop("size");
      else read(chunk);
    }
    const code = await ended;
    if (stopped) return { outcome: "listed", gaps: [stopped] };
    const last = words.at(-1);
    if (last === "gone" || last === "no-git") return { outcome: last };
    if (last !== "end") return { outcome: "failed", detail: failed ?? `the script ended with ${code}` };
    for (const word of words) if (word === "changed" || word === "untracked" || word === "nested") gaps.add(word);
    return { outcome: "listed", gaps: [...gaps] };
  } finally {
    clearTimeout(timer);
    clearTimeout(killing);
    child.stdin.destroy();
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  }
}

/** Takes the script's output a piece at a time, and holds no more of it than one unfinished name. */
function parser(name: (path: string | undefined) => void, word: (text: string) => void): (chunk: Buffer) => void {
  let rest: Buffer = Buffer.alloc(0);
  let marked = false;
  let isWord = false;
  return (chunk) => {
    let data = rest.length ? Buffer.concat([rest, chunk]) : chunk;
    if (!marked) {
      const at = data.indexOf(MARK);
      if (at < 0) {
        rest = Buffer.from(data.subarray(Math.max(0, data.length - MARK.length)));
        return;
      }
      marked = true;
      data = data.subarray(at + MARK.length);
    }
    let from = 0;
    for (let to = data.indexOf(0); to >= 0; to = data.indexOf(0, from)) {
      const part = data.subarray(from, to);
      from = to + 1;
      if (isWord) word(part.toString("latin1"));
      else if (part.length > 0) name(isUtf8(part) ? part.toString("utf8") : undefined);
      isWord = !isWord && part.length === 0;
    }
    rest = Buffer.from(data.subarray(from));
  };
}
