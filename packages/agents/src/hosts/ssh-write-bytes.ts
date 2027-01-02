/**
 * Writes a file's exact bytes over one `ssh` command (#2543): the reverse of `ssh-file-bytes.ts`.
 *
 * The remote shell takes the bytes on its stdin into a staging file beside the target, made for
 * this one write (`set -C`: never one that is already there) and readable by its own account only.
 * It counts what came, and only when that is the size it was told gives the file its name. So a
 * connection that drops, a source that fails and a cancel before the last piece leave the target as
 * it was. The staging file is removed by the shell that made it; one is left behind only when that
 * shell is killed or its machine stops.
 *
 * It gives the name with `rename(2)` and nothing else. A plain `mv` would put the file inside a folder,
 * or a link to one, that stands there by then. So a folder fails the write and a link is replaced.
 *
 * The command is started once the first piece is in hand, so a source that fails at once never
 * reaches the host. A host that takes nothing for `idleMs` ends the write; waiting for the source is
 * not counted, since the source has its own bound.
 */
import { randomBytes } from "node:crypto";
import { posix } from "node:path";
import { killIfRunning, shellQuote, StderrTail, type PipedChildProcess, type WriteBytesSource } from "../host.js";

/**
 * `$t` gets exactly the name `$f`. POSIX has no command for that: `mv -T` is GNU's and BusyBox's, and
 * is first tried on the staging file's own name, since a `mv` without it does nothing then. macOS has Perl.
 */
const RENAME = [
  `if mv -fT "$t" "$t.n" 2>/dev/null; then mv -fT "$t.n" "$f"`,
  `elif perl -e 1 2>/dev/null; then perl -e 'rename($ARGV[0], $ARGV[1]) or die "$!\\n"' "$t" "$f"`,
  `elif python3 -c 1 2>/dev/null; then python3 -c 'import os, sys; os.rename(sys.argv[1], sys.argv[2])' "$t" "$f"`,
  `else echo "this host has no mv -T, perl or python3 to give the file its name with" >&2; false`,
  `fi || exit 1`,
].join("; ");

/** The remote command: POSIX shell, `mkdir`, `cat`, `wc`, `rm` and what `RENAME` takes; `sync` of the file where the host has it. */
export function writeBytesScript(path: string, staging: string, size: number): string {
  return [
    `mkdir -p ${shellQuote(posix.dirname(path))} || exit 1`,
    `f=${shellQuote(path)}`,
    `t=${shellQuote(staging)}`,
    `umask 077`,
    `set -C`,
    `: > "$t" || exit 1`,
    `trap 'rm -f "$t" "$t.n"' EXIT`,
    `trap 'exit 1' HUP INT TERM`,
    `cat >> "$t" || exit 1`,
    `s=$(wc -c < "$t") || exit 1`,
    `if [ "$((s))" -ne ${size} ]; then echo "got $((s)) of ${size} bytes" >&2; exit 1; fi`,
    `sync "$t" 2>/dev/null || :`,
    `if [ -d "$f" ] && [ ! -h "$f" ]; then echo "a folder is in its place" >&2; exit 1; fi`,
    RENAME,
    `trap - EXIT`,
  ].join("; ");
}

/** Write `path` with the command `start` runs, as `HostFileSystem.writeFileBytes` promises. */
export async function shellWriteBytes(
  start: (script: string) => PipedChildProcess,
  path: string,
  { size, pieces, signal }: WriteBytesSource,
  idleMs: number,
): Promise<void> {
  signal?.throwIfAborted();
  let cancel!: () => void;
  const cancelled = new Promise<never>((_, reject) => (cancel = () => reject(signal!.reason as Error)));
  cancelled.catch(() => undefined);
  signal?.addEventListener("abort", cancel, { once: true });
  const source = pieces[Symbol.asyncIterator]();
  /** The next piece that has anything in it. */
  const following = async () => {
    for (;;) {
      const next = await Promise.race([source.next(), cancelled]);
      if (next.done || next.value.byteLength > 0) return next;
    }
  };
  let child: PipedChildProcess | undefined;
  try {
    let next = await following();
    const staging = posix.join(posix.dirname(path), `.orrery-${randomBytes(12).toString("hex")}.part`);
    child = start(writeBytesScript(path, staging, size));
    const { stdin, stdout, stderr } = child;
    const said = new StderrTail(10);
    stderr.setEncoding("utf8").on("data", (d: string) => said.push(d));
    stdout.resume();
    // A command that ended early says why on stderr and in its exit code, not in this pipe.
    stdin.on("error", () => {});
    const ended = new Promise<number | null>((resolve, reject) => {
      child!.on("error", reject);
      child!.on("close", resolve);
    });
    ended.catch(() => undefined);
    /** What `step` gives, unless the host does nothing for `idleMs` or the write is cancelled. */
    const within = async <T>(step: Promise<T>): Promise<T> => {
      let timer: NodeJS.Timeout | undefined;
      const idle = new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error(`the host took nothing for ${idleMs} ms`)), idleMs);
      });
      return Promise.race([step, idle, cancelled]).finally(() => clearTimeout(timer));
    };
    let sent = 0;
    while (!next.done && child.exitCode === null) {
      const piece = next.value;
      // Sent only once the source has gone past it, so a source that fails, or has more than it
      // promised, always leaves the host short of the size.
      next = await following();
      sent += piece.byteLength;
      if (sent > size || (sent === size && !next.done)) throw new Error(`more than the ${size} bytes of the file came`);
      if (!stdin.write(piece)) await within(Promise.race([new Promise((r) => stdin.once("drain", r)), ended]));
    }
    if (child.exitCode === null && sent !== size) throw new Error(`got ${sent} of the ${size} bytes of the file`);
    stdin.end();
    const code = await within(ended);
    if (code !== 0) throw new Error(said.text().trim() || `exit ${code}`);
    if (sent !== size) throw new Error("the command ended before it had the whole file");
  } catch (error) {
    // The command's stdin ends with it, short of the size: the remote shell clears up and names nothing.
    if (child) killIfRunning(child, "SIGKILL");
    void Promise.resolve(source.return?.()).catch(() => undefined);
    throw error;
  } finally {
    signal?.removeEventListener("abort", cancel);
  }
}
