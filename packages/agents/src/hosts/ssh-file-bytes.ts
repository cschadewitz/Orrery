/**
 * A file's exact bytes over one `ssh` command, for a host with no SFTP subsystem (#2535).
 *
 * The remote shell says the file's size, then sends the file with `cat`, then says it is done.
 * Its stdout is never decoded as text. Both lines carry a token made for this one read, so what
 * a login profile prints before or after is not taken for part of the file. The file is taken
 * only when exactly the reported number of bytes came and the last line stands right after them:
 * a connection that dropped, a file cut or grown meanwhile, or a channel that rewrites line ends
 * (a forced terminal) is an error, never a short or damaged file.
 *
 * Memory holds one buffer of the reported size, which is refused first when it is over the
 * limit. A file that keeps growing is not followed: the command is killed once more came than
 * was reported.
 *
 * ssh's connect timeout says nothing about a command that is running. So the command is also killed
 * when nothing at all came for `idleMs`, and when the caller's signal aborts. Every byte starts the
 * wait again: a slow connection that keeps sending is never cut.
 */
import { randomBytes } from "node:crypto";
import { HostFileTooLarge, killIfRunning, shellQuote, StderrTail, type PipedChildProcess } from "../host.js";

/** Most bytes a login profile may print before the size line. */
const MAX_PREAMBLE_BYTES = 1024 * 1024;

/** The remote command: POSIX shell, `wc` and `cat` only. The size goes through `$(( ))` because some `wc` pad it. */
export function fileBytesScript(path: string, token: string, maxBytes: number): string {
  return [
    `f=${shellQuote(path)}`,
    `if [ -e "$f" ] && [ ! -f "$f" ]; then echo "not an ordinary file" >&2; exit 1; fi`,
    `s=$(wc -c < "$f") || exit 1`,
    `s=$((s))`,
    `printf '\\n%s %s\\n' ${token} "$s"`,
    `if [ "$s" -gt ${maxBytes} ]; then exit 0; fi`,
    `cat < "$f" || exit 1`,
    `printf '\\n%s end\\n' ${token}`,
  ].join("; ");
}

/** Read `path` with the command `start` runs, as `HostFileSystem.readFileBytes` promises. */
export function shellFileBytes(
  start: (script: string) => PipedChildProcess,
  path: string,
  { maxBytes, idleMs, signal }: { maxBytes: number; idleMs: number; signal?: AbortSignal },
): Promise<Buffer> {
  if (signal?.aborted) return Promise.reject(signal.reason as Error);
  const token = randomBytes(16).toString("hex");
  const child = start(fileBytesScript(path, token, maxBytes));
  const opening = Buffer.from(`\n${token} `);
  const closing = Buffer.from(`\n${token} end\n`);
  const stderr = new StderrTail(10);
  /** What came before the size line was whole. */
  let preamble: Buffer = Buffer.alloc(0);
  let file: Buffer | undefined;
  let filled = 0;
  /** What came after the file's reported size, up to the length of the closing line. */
  let after: Buffer = Buffer.alloc(0);

  let refused = false;
  let idle: NodeJS.Timeout | undefined;
  let cancel: (() => void) | undefined;

  return new Promise<Buffer>((resolve, reject) => {
    const refuse = (error: Error) => {
      // First, so that no wait is started again by what is still on its way.
      refused = true;
      reject(error);
      child.stdout.destroy();
      killIfRunning(child, "SIGKILL");
    };
    const wait = () => {
      clearTimeout(idle);
      if (!refused) idle = setTimeout(() => refuse(new Error(`the host sent nothing for ${idleMs} ms`)), idleMs);
    };
    wait();
    cancel = () => refuse(signal!.reason as Error);
    signal?.addEventListener("abort", cancel, { once: true });
    const takeBody = (chunk: Buffer) => {
      const n = chunk.copy(file!, filled, 0, file!.length - filled);
      filled += n;
      if (n === chunk.length || after.length === closing.length) return;
      after = Buffer.concat([after, chunk.subarray(n, n + closing.length - after.length)]);
      if (!closing.subarray(0, after.length).equals(after))
        refuse(new Error(`more than the ${file!.length} bytes the host reported came; the file changed`));
    };
    child.stdout.on("data", (chunk: Buffer) => {
      if (refused) return;
      wait();
      if (file) return takeBody(chunk);
      preamble = Buffer.concat([preamble, chunk]);
      const at = preamble.indexOf(opening);
      const end = at < 0 ? -1 : preamble.indexOf("\n", at + opening.length);
      if (end < 0) {
        if (preamble.length > MAX_PREAMBLE_BYTES) refuse(new Error("the host did not report the file's size"));
        return;
      }
      const reported = preamble.toString("latin1", at + opening.length, end);
      const size = /^\d+$/.test(reported) ? Number(reported) : Number.NaN;
      if (!Number.isSafeInteger(size)) return refuse(new Error("the host did not report the file's size"));
      if (size > maxBytes) return refuse(new HostFileTooLarge(maxBytes, size));
      file = Buffer.alloc(size);
      const rest = preamble.subarray(end + 1);
      preamble = Buffer.alloc(0);
      takeBody(rest);
    });
    child.stderr.setEncoding("utf8").on("data", (d: string) => stderr.push(d));
    child.stdin.on("error", () => {});
    child.stdin.end();
    child.on("error", reject);
    // `close`, not `exit`: every byte sent has been read by then.
    child.on("close", (code) => {
      if (file && filled === file.length && after.equals(closing) && code === 0) return resolve(file);
      const said = stderr.text().trim();
      const got =
        file === undefined
          ? `exit ${code}`
          : filled < file.length
            ? `got ${filled} of the ${file.length} bytes the host reported`
            : `the connection ended (exit ${code}) before the host said that was all of it`;
      reject(new Error(said ? `${got}: ${said}` : got));
    });
  }).finally(() => {
    clearTimeout(idle);
    if (cancel) signal?.removeEventListener("abort", cancel);
  });
}
