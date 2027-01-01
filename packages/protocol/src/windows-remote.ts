/**
 * Run a Windows PowerShell program on a Windows server over the pinned ssh (#1812), Node-only like
 * `server-courier`, optionally with a local file's bytes for it to read.
 *
 * Windows OpenSSH hands the remote command to cmd.exe, and `commandArgs` carries only words that
 * mean the same in every shell (at most 1024 characters of `[A-Za-z0-9._:/-]`). So the command is
 * always a short `-EncodedCommand` bootstrap in those characters. It reads the program from
 * standard input by its exact length, and runs it with the rest of that input still unread in
 * `$stdin`, a raw byte stream: nothing in between decodes or splits a file carried there. (The
 * setup's own `-Command -` reads standard input as lines of text, so it cannot carry one.)
 */
import { createReadStream } from "node:fs";
import { Readable } from "node:stream";

/** What a program needs from an open, pinned tunnel (`SshTunnel.exec`). */
export interface WindowsTransport<Result extends { code: number; stdout: string }> {
  exec(command: readonly string[], timeoutMs?: number, input?: string | Readable): Promise<Result>;
}

/**
 * The bootstrap for a program of `length` bytes. ASCII with no `>` or `~`, and a multiple of
 * three characters long: its UTF-16 base64 then never holds `+` or `=`, which are not remote words.
 *
 * Windows OpenSSH's sshd gives the program a pipe opened for overlapped (asynchronous) reads. The
 * stream `[Console]::OpenStandardInput()` returns reads it synchronously, and over a real sshd that
 * stalled for good after about 100 KB with megabytes waiting. So `$stdin` is an asynchronous
 * `FileStream` on that stream's own handle, which only a private field gives without compiling
 * code there (the .NET Framework under Windows PowerShell 5.1 no longer changes).
 */
function bootstrap(length: number): string {
  const text =
    "$ErrorActionPreference='Stop';$s=[Console]::OpenStandardInput();" +
    "$h=$s.GetType().GetField('_handle','NonPublic,Instance').GetValue($s);" +
    `$stdin=New-Object IO.FileStream($h,'Read',4096,$true);$b=New-Object byte[] ${length};$n=0;` +
    `while($n -lt ${length}){$r=$stdin.Read($b,$n,${length}-$n);if($r -lt 1){exit 9};$n+=$r};` +
    "& ([scriptblock]::Create([Text.Encoding]::UTF8.GetString($b)))";
  return Buffer.from(text.padEnd(Math.ceil(text.length / 3) * 3), "utf16le").toString("base64");
}

/**
 * The command words and standard input that run `program`, for a caller that follows its output
 * itself (`SshTunnel.execStreaming`). Bytes sent after `input` are what the program reads from
 * `$stdin`.
 */
export function windowsInvocation(program: string): { command: string[]; input: string } {
  const input = `$ProgressPreference='SilentlyContinue'\n${program}`;
  return {
    command: [
      "powershell",
      "-NoProfile",
      "-NonInteractive",
      "-ExecutionPolicy",
      "Bypass",
      "-EncodedCommand",
      bootstrap(Buffer.byteLength(input, "utf8")),
    ],
    input,
  };
}

export interface WindowsProgramOptions {
  timeoutMs?: number;
  /**
   * A local file whose `size` bytes the program reads from `$stdin`. The program must know how many
   * to expect: Windows OpenSSH does not tell it that the input has ended, so reading on would wait
   * until the session is cut. A file that turns out to be any other size ends the session here.
   */
  file?: { path: string; size: number };
}

/**
 * Run `program` in the server's own Windows PowerShell 5.1. An error it does not catch ends it with
 * a code other than 0. Anything put into the program's text must already be a safe literal there.
 * The program should answer with `[Console]::Out.WriteLine`, on lines of its own prefix.
 */
export async function runWindowsProgram<Result extends { code: number; stdout: string }>(
  transport: WindowsTransport<Result>,
  program: string,
  options: WindowsProgramOptions = {},
): Promise<Result> {
  const { command, input: body } = windowsInvocation(program);
  const { file } = options;
  let wrongSize: Error | undefined;
  const input = Readable.from(
    (async function* () {
      yield Buffer.from(body, "utf8");
      if (file === undefined) return;
      let sent = 0;
      for await (const chunk of createReadStream(file.path, { highWaterMark: 1 << 20 }) as AsyncIterable<Buffer>) {
        sent += chunk.length;
        if (sent > file.size) break;
        yield chunk;
      }
      // An error on the input makes `SshTunnel.exec` stop ssh, and the program with it.
      if (sent !== file.size) throw (wrongSize = new Error(`${file.path} is not ${file.size} bytes`));
    })(),
    { objectMode: false },
  );
  try {
    const result = await transport.exec(command, options.timeoutMs, input);
    if (wrongSize) throw wrongSize;
    return result;
  } catch (error) {
    // Stopped for the file, not for whatever stopping ssh looks like from the outside.
    throw wrongSize ?? error;
  } finally {
    input.destroy();
  }
}
