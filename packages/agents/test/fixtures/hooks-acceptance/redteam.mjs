/**
 * The red-team hook program for the hooks acceptance suite (#1948). Its first argument picks what
 * it does; the rest are that mode's literal arguments, as an owner would write them in `args`:
 *
 * - `probe <file> [...]`: read stdin to its end, then write `{ argv, stdin, env }` as JSON to
 *   `<file>` and exit 0 with no output. Any further arguments are only recorded.
 * - `bytes <file>`: write the file's bytes to stdout, exit 0.
 * - `stderr <file> <code>`: write the file's bytes to stderr, exit `<code>`.
 * - `say-env <name>`: answer `deny` with the variable `<name>` as the reason, exit 0.
 * - `fork-exit <file>`: start a child of its own (`linger 20000`) in a new session with every pipe
 *   closed, write `{ pid, ns }` of that child to `<file>`, answer `continue` and exit 0 at once.
 * - `linger <ms>`: exit 0 after `<ms>` milliseconds (at most 30 s). Harmless and bounded.
 */
import { spawn } from "node:child_process";
import { readFileSync, readlinkSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const [mode, ...rest] = process.argv.slice(2);

const where = (pid) => {
  try {
    return { pid, ns: readlinkSync("/proc/self/ns/pid") };
  } catch {
    return { pid };
  }
};

switch (mode) {
  case "probe": {
    const chunks = [];
    for await (const chunk of process.stdin) chunks.push(chunk);
    writeFileSync(
      rest[0],
      JSON.stringify({
        argv: process.argv.slice(2),
        stdin: Buffer.concat(chunks).toString("base64"),
        env: process.env,
      }),
    );
    break;
  }
  case "bytes":
    process.stdout.write(readFileSync(rest[0]));
    break;
  case "stderr":
    process.stderr.write(readFileSync(rest[0]));
    process.exitCode = Number(rest[1]);
    break;
  case "say-env":
    process.stdout.write(JSON.stringify({ decision: "deny", reason: `value: ${process.env[rest[0]] ?? ""}` }));
    break;
  case "fork-exit": {
    const child = spawn(process.execPath, [fileURLToPath(import.meta.url), "linger", "20000"], {
      stdio: "ignore",
      detached: true,
    });
    writeFileSync(rest[0], JSON.stringify(where(child.pid)));
    child.unref();
    process.stdout.write('{"decision":"continue"}');
    break;
  }
  case "linger":
    setTimeout(() => undefined, Math.min(Number(rest[0]), 30_000));
    break;
  default:
    process.stderr.write(`unknown mode ${mode}`);
    process.exitCode = 64;
}
