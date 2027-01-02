/**
 * Hooks (#2073, experimental flag `hooks`; docs/hooks.md "Containment"): the `pid-namespace` route.
 * Each command hook runs in a user and pid namespace of its own, made by the system's bubblewrap,
 * and its end is the end of that namespace's first process, which the kernel does not let happen
 * before every other process in the namespace has gone.
 *
 * **The first process is Orrery's.** Bubblewrap runs a small program of Orrery's (the holder) as
 * process 1 of the namespace (`--as-pid-1`), with the hook's stdin, stdout and stderr, and a
 * channel to Orrery on descriptor 3. Orrery takes the holder's pid from bubblewrap (`--info-fd`),
 * opens the kernel's directory of that process and, through that descriptor, checks that it is
 * process 1 of a pid namespace that is not Orrery's and bubblewrap's child. From then on it knows
 * the holder by that descriptor, which never comes to mean another process
 * (`codexExecProcessSeen`). Only then does it tell the holder to start the program, with the hook's
 * argument vector, environment and working directory. The holder's channel is close-on-exec, so the
 * program never has it (the holder checks, and starts nothing if it is not).
 *
 * **The end.** Every process the hook starts is in the namespace and cannot leave it; one whose
 * parent ends is handed to the holder. When the program exits, the holder says so, and Orrery reads
 * the holder's children through its descriptor: any that is running is a failure (`left-running`).
 * Either way Orrery then closes the channel, the holder exits, and the kernel kills everything left
 * in the namespace before the holder's end is complete. Orrery says `verified` only when the kernel
 * shows, through the descriptor, that the holder was reaped or is finished with no thread left. A
 * stop (timeout, cancellation, output over the bound) closes the channel the same way; a holder
 * that does not end within `HOOK_STOP_GRACE_MS` is sent SIGKILL by Orrery (from outside the
 * namespace that reaches process 1 too), and one whose end is still not shown is `unknown`.
 * Bubblewrap's own exit status is never what is believed. A daemon that dies closes the channel,
 * which ends the namespace (`--die-with-parent` ends it with bubblewrap too).
 *
 * **What it proves, and what not.** `verified` here is a statement about process lifetime: every
 * process the hook started has ended. It is not file system or network isolation; the hook sees
 * and may change what its account may.
 *
 * **What the hook sees.** The host's file system as it is (`--dev-bind / /`), a `/proc` of the
 * namespace's own, the host's network, and its own uid and gid mapped to themselves; other ids
 * appear as `nobody`. It holds no capability (`--cap-drop ALL`), so a daemon running as root runs
 * its hooks without root's powers. Needs unprivileged user namespaces, which stock Ubuntu 24.04
 * keeps behind AppArmor (`kernel.apparmor_restrict_unprivileged_userns=1`): a profile that grants
 * `userns` to `/usr/bin/bwrap` (docs/hooks.md) or that setting at 0.
 */
import { spawn, spawnSync } from "node:child_process";
import { closeSync, constants, openSync, readdirSync, readFileSync, readlinkSync } from "node:fs";
import type { Socket } from "node:net";
import type { Readable } from "node:stream";
import type { ProcessExit } from "../host.js";
import { codexExecProcessSeen, systemBubblewrap } from "../codex-exec-isolation.js";
import type { HookCommandLine } from "./command-line.js";
import { hookEndCompletion, type HookCompletion } from "./completion.js";
import type { HookContainment, HookContainmentProbe, HookLaunch, HookLaunchSettled } from "./containment.js";
import { within } from "./cgroup.js";
import { HOOK_HOLDER, HOOK_HOLDER_ENV, hookHolderChannel } from "./holder.js";
import { HOOK_STOP_GRACE_MS } from "./process-tree.js";

/** How long the probe's namespace has to be made and end. */
const PROBE_WAIT_MS = 10_000;

/** What bubblewrap is asked for: the namespaces, the holder as their first process, the host's files. */
const BWRAP_ARGS = [
  "--unshare-user",
  "--unshare-pid",
  "--as-pid-1",
  "--die-with-parent",
  "--cap-drop",
  "ALL",
  "--dev-bind",
  "/",
  "/",
  "--proc",
  "/proc",
  "--chdir",
  "/",
] as const;

/**
 * The `pid-namespace` route on this host, or why it is not available: a system bubblewrap that
 * makes the namespaces this route asks for and runs Node in them.
 */
export function probeHookPidNamespace(
  o: { readonly bubblewrap?: string | undefined } = { bubblewrap: systemBubblewrap() },
): HookContainmentProbe {
  const { bubblewrap } = o;
  if (bubblewrap === undefined)
    return { unavailable: "the system has no bubblewrap (bwrap) that only root can change" };
  const tried = spawnSync(bubblewrap, [...BWRAP_ARGS, "--", process.execPath, "-e", "0"], {
    env: HOOK_HOLDER_ENV,
    stdio: ["ignore", "ignore", "pipe"],
    timeout: PROBE_WAIT_MS,
    encoding: "utf8",
  });
  if (tried.error !== undefined || tried.status !== 0) {
    const said = (tried.stderr ?? "").trim().split("\n")[0];
    return {
      unavailable: `bubblewrap could not make a user and pid namespace${said ? ` (${said})` : ""}; unprivileged user namespaces may be restricted (kernel.apparmor_restrict_unprivileged_userns)`,
    };
  }
  return hookPidNamespaceContainment(bubblewrap);
}

/** The `pid-namespace` route through `bubblewrap`, without probing. */
export function hookPidNamespaceContainment(bubblewrap: string): HookContainment {
  return { kind: "pid-namespace", best: "verified", launch: (line, o) => launchInPidNamespace(bubblewrap, line, o) };
}

/** The holder, once Orrery has checked through its own descriptor what it is. */
interface Holder {
  readonly pid: number;
  readonly fd: number;
  /** `/proc/self/fd/<fd>`: the holder's `/proc` directory, by Orrery's descriptor for it. */
  readonly directory: string;
}

const statusField = (status: string, name: string): string[] =>
  (new RegExp(`^${name}:\\s*(.*)$`, "m").exec(status)?.[1] ?? "").split(/\s+/).filter((word) => word !== "");

/** Open and check the process `pid` names: process 1 of a pid namespace not Orrery's, and `parent`'s child. */
function openHolder(pid: number, parent: number): Holder | string {
  let fd: number;
  try {
    fd = openSync(`/proc/${pid}`, constants.O_RDONLY | constants.O_DIRECTORY);
  } catch {
    return "the namespace's first process is gone";
  }
  const directory = `/proc/self/fd/${fd}`;
  try {
    const status = readFileSync(`${directory}/status`, "utf8");
    const nspid = statusField(status, "NSpid");
    if (nspid.length < 2 || nspid.at(-1) !== "1") return fail("it is not process 1 of a pid namespace");
    if (statusField(status, "PPid")[0] !== String(parent)) return fail("it is not bubblewrap's child");
    if (readlinkSync(`${directory}/ns/pid`) === readlinkSync("/proc/self/ns/pid"))
      return fail("it is in Orrery's own pid namespace");
  } catch {
    return fail("it could not be read");
  }
  return { pid, fd, directory };

  function fail(why: string): string {
    closeSync(fd);
    return `the namespace's first process was not shown: ${why}`;
  }
}

/**
 * Whether any child of the holder is running, read through Orrery's descriptor for it (each of its
 * threads' children, then each child's state). Anything that cannot be read counts as running.
 */
function holderHasRunningChildren(holder: Holder): boolean {
  try {
    const children = new Set<string>();
    for (const task of readdirSync(`${holder.directory}/task`))
      for (const pid of readFileSync(`${holder.directory}/task/${task}/children`, "utf8").split(" "))
        if (/^\d+$/.test(pid)) children.add(pid);
    for (const pid of children) {
      let stat: string;
      try {
        stat = readFileSync(`/proc/${pid}/stat`, "utf8");
      } catch (error) {
        // Reaped since it was listed: not running.
        if ((error as NodeJS.ErrnoException).code === "ENOENT" || (error as NodeJS.ErrnoException).code === "ESRCH")
          continue;
        return true;
      }
      const state = stat.slice(stat.lastIndexOf(")") + 2).split(" ")[0];
      if (state !== "Z" && state !== "X") return true;
    }
    return false;
  } catch {
    return true;
  }
}

function launchInPidNamespace(
  bubblewrap: string,
  line: HookCommandLine,
  o: { readonly cwd: string; readonly env: Readonly<Record<string, string>> },
): HookLaunch {
  let exit: ProcessExit = { code: null, signal: null };
  let settle: (value: HookLaunchSettled) => void = () => undefined;
  let isSettled = false;
  const settled = new Promise<HookLaunchSettled>(
    (resolve) =>
      (settle = (value) => {
        if (isSettled) return;
        isSettled = true;
        resolve(value);
      }),
  );
  const child = spawn(bubblewrap, [...BWRAP_ARGS, "--info-fd", "4", "--", process.execPath, "-e", HOOK_HOLDER], {
    cwd: "/",
    env: HOOK_HOLDER_ENV,
    stdio: ["pipe", "pipe", "pipe", "pipe", "pipe"],
    shell: false,
    detached: true,
  });
  child.on("error", () => undefined);
  const control = child.stdio[3] as Socket | null;
  const info = child.stdio[4] as Readable | null;
  info?.on("error", () => undefined);
  const closed = new Promise<void>((resolve) => child.once("close", () => resolve()));

  let holder: Holder | undefined;
  /** The program was started (the holder said so). */
  let started = false;
  let ending: Promise<HookCompletion> | undefined;

  /** What the kernel shows of the namespace's end, once bubblewrap and the pipes are done. */
  const shown = (): HookCompletion => {
    if (holder === undefined) return started ? "unknown" : "not-started";
    const seen = codexExecProcessSeen(holder.directory);
    closeSync(holder.fd);
    holder = undefined;
    return hookEndCompletion({ route: "pid-namespace", started, holderEnded: seen === "ended" });
  };
  /** Close the channel (the holder leaves, the namespace ends); SIGKILL the holder past the grace. */
  const end = (): Promise<HookCompletion> =>
    (ending ??= (async () => {
      control?.destroy();
      if (holder === undefined) {
        // Nothing of the hook's was started: bubblewrap and whatever it made go at once.
        child.kill("SIGKILL");
        await within(closed, HOOK_STOP_GRACE_MS);
        return started ? "unknown" : "not-started";
      }
      if (!(await within(closed, HOOK_STOP_GRACE_MS))) {
        // Through the descriptor first: the pid is the holder's only while it is there.
        if (codexExecProcessSeen(holder.directory) === "there")
          try {
            process.kill(holder.pid, "SIGKILL");
          } catch {
            // Gone already.
          }
        await within(closed, HOOK_STOP_GRACE_MS);
      }
      return shown();
    })());
  const notStarted = (reason: string) =>
    void end().then((completion) =>
      settle({ kind: "not-started", reason, completion: completion === "verified" ? "unknown" : completion }),
    );

  if (child.pid === undefined || control === null || info === null) {
    notStarted("bubblewrap could not start");
    return { child, settled, exit: () => exit, stop: end, dispose: async () => undefined };
  }
  const bwrapPid = child.pid;

  let infoText = "";
  /** The holder's pid as bubblewrap named it: a claim, checked by `openHolder` before it is used. */
  let named: number | undefined;
  let ready = false;
  info.setEncoding("utf8");
  info.on("data", (chunk: string) => {
    infoText += chunk;
    try {
      const pid = (JSON.parse(infoText) as Record<string, unknown>)["child-pid"];
      if (typeof pid === "number" && Number.isInteger(pid) && pid > 0) named = pid;
    } catch {
      // Not all of it yet.
    }
    maybeStart();
  });
  const maybeStart = () => {
    if (!ready || named === undefined || holder !== undefined || isSettled || ending !== undefined) return;
    const opened = openHolder(named, bwrapPid);
    if (typeof opened === "string") return notStarted(opened);
    holder = opened;
    channel.start(line, o);
  };

  const channel = hookHolderChannel(control, {
    ready: () => {
      ready = true;
      maybeStart();
    },
    started: () => (started = true),
    failed: (reason) => notStarted(reason),
    exited: (exited) => {
      exit = exited;
      if (holder === undefined || holderHasRunningChildren(holder)) settle({ kind: "left", when: "exit" });
      else void end().then((completion) => settle({ kind: "ended", completion }));
    },
  });

  // Bubblewrap that ends before the holder was shown made nothing Orrery could start a program in.
  child.once("exit", () => {
    if (holder === undefined && !started) notStarted("its namespace could not be made");
  });

  return {
    child,
    settled,
    exit: () => exit,
    stop: end,
    dispose: async () => undefined,
  };
}
