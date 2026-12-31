/**
 * Loaded into every `orrery serve` that a suite or a comparison starts on a system without /proc, where the
 * runner cannot look for daemons itself. The command line says here what it became. When it listens on a
 * port, it is a TypeScript daemon. On Windows it stays as the parent of the Rust one, whose program no
 * script can stand in for, and notes its own process id when it starts that.
 *
 * `starts.mjs` asks for this file with NODE_OPTIONS. What it passes is taken out of the environment here,
 * before any module of Orrery's reads it, so the daemon and what it runs never see it.
 */
import childProcess from "node:child_process";
import { appendFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { Server } from "node:net";
import { resolve } from "node:path";
import { LAUNCHER } from "./starts.mjs";

const VAR = "ORRERY_CONFORMANCE_WITNESS";

/** Whether this process is the command line, not one that only starts it with the same arguments: `node -e`, tsx. */
const serves =
  (process.argv.slice(1).includes("serve") || LAUNCHER.test(process.argv[1])) &&
  !process.execArgv.some((arg) => /^(-e|--eval)$/.test(arg)) &&
  !/[\\/]tsx[\\/]dist[\\/]cli\.mjs$/.test(process.argv[1]);

// Any other process, such as the desktop app, passes it on to the command line it runs.
if (process.env[VAR] && serves) {
  const { suite, log, panics, nodeOptions } = JSON.parse(process.env[VAR]);
  delete process.env[VAR];
  if (nodeOptions) process.env.NODE_OPTIONS = nodeOptions;
  else delete process.env.NODE_OPTIONS;
  const note = (what) => appendFileSync(log, `${JSON.stringify({ suite, ...what })}\n`);

  note({ start: "process", pid: process.pid, parent: process.ppid, args: process.argv.slice(1) });

  const binary = process.env.ORRERY_DAEMON_BIN && resolve(process.env.ORRERY_DAEMON_BIN);
  const { spawn } = childProcess;
  childProcess.spawn = (command, args, options) => {
    if (!binary || command !== binary) return spawn(command, args, options);
    const env = { ...(options?.env ?? process.env), ORRERY_PANIC_LOG: panics };
    const child = spawn(command, args, { ...options, env });
    // Its program ran: a file that is no program is an `error` and has no process id.
    child.once("spawn", () => note({ start: "rust", pid: process.pid, daemon: child.pid }));
    return child;
  };
  syncBuiltinESMExports();

  const { listen } = Server.prototype;
  Server.prototype.listen = function (...args) {
    Server.prototype.listen = listen;
    note({ start: "typescript", pid: process.pid, args: process.argv.slice(1) });
    return Reflect.apply(listen, this, args);
  };
}
