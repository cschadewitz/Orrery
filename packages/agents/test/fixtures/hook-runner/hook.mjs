/**
 * A command hook for the runner's tests (#1935). Its first argument picks what it does; the rest
 * are that mode's literal arguments, as an owner would write them in `args`:
 *
 * - `empty`: exit 0 with no output.
 * - `print <text>`: write `<text>` to stdout, exit 0.
 * - `exit <code> [stderr]`: write `[stderr]` to stderr, exit `<code>`.
 * - `signal`: end itself with SIGKILL.
 * - `hang`: never exit on its own.
 * - `hang-ignoring-term`: the same, ignoring SIGTERM.
 * - `flood <bytes> [exit]`: write `{}` padded with spaces to `<bytes>` bytes to stdout, then hang,
 *   or exit 0 with `exit`.
 * - `stderr-env <name> <code>`: write the variable `<name>` to stderr, exit `<code>`.
 * - `probe <file>`: read stdin to its end, then write `{ argv, stdin, env, cwd, cwdMode }` as JSON
 *   to `<file>` and exit 0.
 * - `grandchild <file>`: start a child of its own (`hang`) holding the same stdout and stderr,
 *   write `{ pid, ns, cgroup }` of that child to `<file>` (see `where`), then hang.
 * - `orphan <file>`: the same, but then write an empty decision and exit 0, leaving the child
 *   holding the pipes.
 * - `sleep <ms>`: exit 0 after `<ms>` milliseconds (at most 30 s). Harmless and bounded.
 * - `detach <file> <ms> [setsid] [scrub] [away]`: start a child of its own (`sleep <ms>`) with no stdin,
 *   stdout or stderr of the hook's, write `{ pid, ns, cgroup }` of that child to `<file>`, then write an empty
 *   decision and exit 0, leaving the child running with every pipe closed. `setsid`: the child
 *   leads a new session (out of the hook's session and process group). `scrub`: it also starts
 *   with an empty environment, so only its working directory, the scratch, ties it to the hook.
 *   `away`: it also starts in the file system's root, so nothing Orrery scans for ties it to the
 *   hook (the gap docs/hooks.md names).
 */
import { spawn } from "node:child_process";
import { readFileSync, readlinkSync, statSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const [mode, ...rest] = process.argv.slice(2);
const hang = () => setInterval(() => undefined, 1 << 30);
/**
 * `{ pid, ns, cgroup }` of a child: a pid means a process only in its pid namespace (`ns`), and the
 * child was born in this process's cgroup v2 (`cgroup`). Where there is no `/proc`, only `pid`.
 */
const where = (pid) => {
  try {
    const cgroup = readFileSync("/proc/self/cgroup", "utf8")
      .split("\n")
      .find((line) => line.startsWith("0::"));
    return { pid, ns: readlinkSync("/proc/self/ns/pid"), cgroup: cgroup?.slice(3) };
  } catch {
    return { pid };
  }
};

switch (mode) {
  case "empty":
    break;
  case "print":
    process.stdout.write(rest[0] ?? "");
    break;
  case "exit":
    if (rest[1] !== undefined) process.stderr.write(rest[1]);
    process.exitCode = Number(rest[0]);
    break;
  case "signal":
    process.kill(process.pid, "SIGKILL");
    break;
  case "hang":
    hang();
    break;
  case "hang-ignoring-term":
    process.on("SIGTERM", () => undefined);
    hang();
    break;
  case "flood":
    process.stdout.write("{}".padEnd(Number(rest[0]), " "));
    if (rest[1] !== "exit") hang();
    break;
  case "stderr-env":
    process.stderr.write(process.env[rest[0]] ?? "");
    process.exitCode = Number(rest[1]);
    break;
  case "probe": {
    const chunks = [];
    for await (const chunk of process.stdin) chunks.push(chunk);
    writeFileSync(
      rest[0],
      JSON.stringify({
        argv: process.argv.slice(2),
        stdin: Buffer.concat(chunks).toString("utf8"),
        env: process.env,
        cwd: process.cwd(),
        cwdMode: statSync(process.cwd()).mode & 0o777,
      }),
    );
    break;
  }
  case "sleep":
    setTimeout(() => undefined, Math.min(Number(rest[0]), 30_000));
    break;
  case "detach": {
    const child = spawn(process.execPath, [fileURLToPath(import.meta.url), "sleep", rest[1]], {
      stdio: "ignore",
      detached: rest.includes("setsid"),
      ...(rest.includes("away") ? { cwd: "/" } : {}),
      ...(rest.includes("scrub") ? { env: {} } : {}),
    });
    writeFileSync(rest[0], JSON.stringify(where(child.pid)));
    child.unref();
    process.stdout.write("{}");
    break;
  }
  case "grandchild":
  case "orphan": {
    const child = spawn(process.execPath, [fileURLToPath(import.meta.url), "hang"], {
      stdio: ["ignore", "inherit", "inherit"],
    });
    writeFileSync(rest[0], JSON.stringify(where(child.pid)));
    if (mode === "orphan") {
      // Exit without waiting for the child, which keeps the pipes.
      child.unref();
      process.stdout.write("{}");
    } else hang();
    break;
  }
  default:
    process.stderr.write(`unknown mode ${mode}`);
    process.exitCode = 64;
}
