/**
 * Hooks (#2073, experimental flag `hooks`; docs/hooks.md "Containment"): the holder, a small program
 * of Orrery's that starts a command hook's program from inside its containment, and Orrery's end
 * of the channel to it.
 *
 * Every route starts the holder first, puts it inside the containment (a cgroup leaf, process 1 of
 * a pid namespace, or a Windows Job Object with `HOOK_HOLDER_WINDOWS`), checks from outside that it is there, and only then tells it to start the
 * program. So nothing of the hook's runs outside, and everything it starts is born inside. The
 * holder is run with `-e` (this text, no file), in `HOOK_HOLDER_ENV` (empty: no `NODE_OPTIONS`), with
 * the hook's stdin, stdout and stderr as its own 0, 1 and 2, which the program inherits as they
 * are; it writes nothing to them. Its channel is descriptor 3.
 *
 * On start it refuses to go on (exit 75) if descriptor 3 would pass to a program it starts (Node
 * marks it close-on-exec; the holder checks rather than trusts that), and closes every other
 * descriptor it was handed that would. It then says `ready`, starts the program once on `start`
 * with the hook's argument vector, environment and working directory, says `started`, `error`
 * (the program could not be started) or `exited`, and leaves when the channel closes. In a cgroup
 * leaf it is told the leaf's `cgroup.kill` with `start`, and writes `1` there as it leaves, so that
 * a daemon that dies (its end of the channel closes) leaves nothing of the hook's running; a pid
 * namespace needs no such word, since its first process leaving ends it. What the holder says is
 * never taken as the end of anything: each route reads that from the kernel.
 */
import type { Socket } from "node:net";
import type { ProcessExit } from "../host.js";
import type { HookCommandLine } from "./command-line.js";

/**
 * The environment every route starts Orrery's own Node in (`process.execPath`): empty, but for the
 * one variable that makes the desktop app's Electron act as Node. Without it Electron starts as an
 * app, finds no display and exits, so nothing runs (#2736). The hook's program never gets it: the
 * holder starts that with the hook's own environment and nothing else.
 */
export const HOOK_HOLDER_ENV: Readonly<Record<string, string>> =
  process.versions.electron === undefined ? {} : { ELECTRON_RUN_AS_NODE: "1" };

export const HOOK_HOLDER = String.raw`"use strict";
const fs = require("node:fs");
const net = require("node:net");
const { spawn } = require("node:child_process");
const cloexec = (fd) => {
  try {
    const flags = /^flags:\s*([0-7]+)$/m.exec(fs.readFileSync("/proc/self/fdinfo/" + fd, "utf8"));
    return flags !== null && (parseInt(flags[1], 8) & 0o2000000) !== 0;
  } catch { return false; }
};
if (!cloexec(3)) process.exit(75);
for (const name of fs.readdirSync("/proc/self/fd")) {
  const fd = Number(name);
  if (fd > 3 && !cloexec(fd)) { try { fs.closeSync(fd); } catch {} }
}
const control = new net.Socket({ fd: 3, readable: true, writable: true });
let killOnLeave;
const leave = () => {
  try { control.destroy(); } catch {}
  // In a cgroup leaf: everything in it ends with the holder, Orrery gone or not.
  if (killOnLeave) { try { fs.writeFileSync(killOnLeave, "1"); } catch {} }
  process.exit(0);
};
const say = (message) => control.write(JSON.stringify(message) + "\n");
let child;
let waiting = "";
control.setEncoding("utf8");
control.on("data", (chunk) => {
  waiting += chunk;
  for (let end = waiting.indexOf("\n"); end >= 0; end = waiting.indexOf("\n")) {
    const line = waiting.slice(0, end);
    waiting = waiting.slice(end + 1);
    let m;
    try { m = JSON.parse(line); } catch { leave(); }
    if (m.op !== "start" || child !== undefined) continue;
    if (typeof m.killOnLeave === "string") killOnLeave = m.killOnLeave;
    child = spawn(m.file, m.args, { cwd: m.cwd, env: m.env, stdio: "inherit" });
    child.on("error", (error) => { if (child.pid === undefined) say({ error: String((error && error.code) || "an error") }); });
    child.on("spawn", () => say({ started: child.pid }));
    child.on("exit", (code, signal) => say({ exited: { code, signal } }));
  }
});
control.on("end", leave);
control.on("error", leave);
control.on("close", leave);
say({ ready: process.pid });
`;

/**
 * The holder of the `job-object` route (Windows, `job-object.ts`): the same program and channel. It
 * is given the path of Orrery's addon, through which it checks that no program it starts would get
 * its channel (exit 75). It ends nothing itself: Orrery ends the job, and Windows does when the
 * daemon is gone.
 */
export const HOOK_HOLDER_WINDOWS = String.raw`"use strict";
const net = require("node:net");
const { spawn } = require("node:child_process");
let kept = false;
try { kept = require(process.argv[1]).inheritable(3) === false; } catch {}
if (!kept) process.exit(75);
const control = new net.Socket({ fd: 3, readable: true, writable: true });
const leave = () => process.exit(0);
const say = (message) => control.write(JSON.stringify(message) + "\n");
let child;
let waiting = "";
control.setEncoding("utf8");
control.on("data", (chunk) => {
  waiting += chunk;
  for (let end = waiting.indexOf("\n"); end >= 0; end = waiting.indexOf("\n")) {
    const line = waiting.slice(0, end);
    waiting = waiting.slice(end + 1);
    let m;
    try { m = JSON.parse(line); } catch { leave(); }
    if (m.op !== "start" || child !== undefined) continue;
    child = spawn(m.file, m.args, {
      cwd: m.cwd, env: m.env, stdio: "inherit", windowsHide: true, windowsVerbatimArguments: m.verbatim === true,
    });
    child.on("error", (error) => { if (child.pid === undefined) say({ error: String((error && error.code) || "an error") }); });
    child.on("spawn", () => say({ started: child.pid }));
    child.on("exit", (code, signal) => say({ exited: { code, signal } }));
  }
});
control.on("end", leave);
control.on("error", leave);
control.on("close", leave);
say({ ready: process.pid });
`;

/** What the holder says, as Orrery hears it. Each is called at most once, in this order. */
export interface HookHolderEvents {
  ready(): void;
  started(): void;
  /** The program could not be started (`ENOENT` and the like), or the holder said something unreadable. */
  failed(reason: string): void;
  exited(exit: ProcessExit): void;
}

/** Orrery's end of the channel on `control`. */
export function hookHolderChannel(
  control: Socket,
  on: HookHolderEvents,
): {
  start(
    line: HookCommandLine,
    o: { readonly cwd: string; readonly env: Readonly<Record<string, string>>; readonly killOnLeave?: string },
  ): void;
} {
  let waiting = "";
  let ready = false;
  let started = false;
  let failed = false;
  let exited = false;
  control.on("error", () => undefined);
  control.setEncoding("utf8");
  control.on("data", (chunk: string) => {
    waiting += chunk;
    for (let at = waiting.indexOf("\n"); at >= 0 && !failed; at = waiting.indexOf("\n")) {
      const said = waiting.slice(0, at);
      waiting = waiting.slice(at + 1);
      let message: Record<string, unknown>;
      try {
        message = JSON.parse(said) as Record<string, unknown>;
      } catch {
        failed = true;
        on.failed("the holder said something Orrery cannot read");
        return;
      }
      if ("ready" in message && !ready) {
        ready = true;
        on.ready();
      } else if ("started" in message && ready && !started) {
        started = true;
        on.started();
      } else if ("error" in message && ready && !started) {
        failed = true;
        on.failed(String(message.error));
      } else if ("exited" in message && started && !exited) {
        exited = true;
        const exit = message.exited as { code?: unknown; signal?: unknown } | null;
        on.exited({
          code: typeof exit?.code === "number" ? exit.code : null,
          signal: typeof exit?.signal === "string" ? (exit.signal as NodeJS.Signals) : null,
        });
      }
    }
  });
  return {
    start(line, o) {
      const start = {
        op: "start",
        file: line.file,
        args: line.args,
        cwd: o.cwd,
        env: o.env,
        killOnLeave: o.killOnLeave,
        ...(line.windowsVerbatimArguments ? { verbatim: true } : {}),
      };
      control.write(JSON.stringify(start) + "\n");
    },
  };
}
