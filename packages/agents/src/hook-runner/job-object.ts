/**
 * Hooks (#2073, experimental flag `hooks`; docs/hooks.md "Containment"): the `job-object` route, for
 * Windows. Each command hook runs in a Job Object of its own, made through Orrery's native addon
 * (`packages/app/native/diagnostics/hook-job-windows.c`; Node has no binding for these calls).
 *
 * **In the job before it runs.** Orrery starts a holder, a small program of its own, and in the same
 * turn, while the holder's pid can only be the holder's, puts it in the job and checks that it is
 * there. Only then is the holder told to start the hook's program. Windows starts every process in
 * its parent's job, and this job allows no breakaway, so what the hook starts is born in the job.
 * The holder's channel to Orrery is its descriptor 3, which the program never gets (the holder asks
 * the addon, and starts nothing if it would).
 *
 * **The end.** When the program exits, the holder says so and Orrery asks Windows what else runs in
 * the job: anything but the holder is a failure (`left-running`), except the console host
 * (`conhost.exe` in the system directory) that Windows itself starts for a console program and ends
 * a moment after it. A process Windows will not describe, as while one is ending, is asked about
 * again until it is known, and counts as left running if it is not within `HOOK_STOP_GRACE_MS`. Either way Orrery then ends the whole job (`TerminateJobObject`), as it does at
 * a timeout, a cancellation or output over the bound. It says `observed` with `assurance: job` only when the job's count
 * of active processes is 0 and the hook's pipes have closed, each within `HOOK_STOP_GRACE_MS`; a
 * pipe still held means that something got out, and is `unknown`.
 *
 * **When Orrery goes away.** The job's one handle is the daemon's, and closing it ends everything in
 * the job, which Windows does for a daemon that dies.
 *
 * **What it does not hold.** Windows lets a program name another process of the same account as the
 * parent of one it starts, and the new process then belongs to that parent's job, not the hook's.
 * A hook written to do that leaves a process Orrery neither sees nor ends, and its run may still
 * count. So the end is never `verified`: it is recorded as job-scoped, and why, in
 * `HOOK_JOB_OBSERVED_REASON`. The owner accepted that limit for programs they have trusted (docs/hooks.md); the
 * suite shows it. As on Linux, what the hook asks an already running program to start for it (Task
 * Scheduler, a service, WMI) is not in the job either.
 */
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import type { Socket } from "node:net";
import { fileURLToPath } from "node:url";
import type { ProcessExit } from "../host.js";
import { within } from "./cgroup.js";
import type { HookCommandLine } from "./command-line.js";
import { HOOK_JOB_OBSERVED_REASON, hookEndCompletion, type HookCompletion } from "./completion.js";
import type { HookContainment, HookContainmentProbe, HookLaunch, HookLaunchSettled } from "./containment.js";
import { HOOK_HOLDER_WINDOWS, hookHolderChannel } from "./holder.js";
import { HOOK_STOP_GRACE_MS } from "./process-tree.js";

declare const __ORRERY_FIRST_RUN_BUNDLED__: boolean | undefined;
declare const __ORRERY_SERVER_BUNDLE__: boolean | undefined;

/** How often the job's count is read while waiting for it to reach 0; Windows signals no such event reliably. */
const POLL_MS = 10;

/** An open job. Only the addon can make or read one. */
export type HookJob = object & { readonly __hookJob?: never };

/** The addon's calls. Each throws, naming the Win32 call and its code, when that call fails. */
export interface HookJobAddon {
  create(): HookJob;
  assign(job: HookJob, pid: number): void;
  /**
   * Processes in the job, without `pid` and without Windows' own console host: how many run, and how
   * many Windows would not describe just now, as it does while a process ends.
   */
  others(job: HookJob, pid: number): { readonly running: number; readonly unsure: number };
  /** Every process in the job. */
  active(job: HookJob): number;
  terminate(job: HookJob): void;
  close(job: HookJob): void;
}

/**
 * Where this build's addon is: beside the desktop app's daemon, inside the server bundle's release
 * directory, or where `node-gyp` builds it in a source checkout. Never a caller's or the
 * environment's choice.
 */
export function hookJobAddonPath(): string {
  const bundled = typeof __ORRERY_FIRST_RUN_BUNDLED__ !== "undefined" && __ORRERY_FIRST_RUN_BUNDLED__;
  const server = typeof __ORRERY_SERVER_BUNDLE__ !== "undefined" && __ORRERY_SERVER_BUNDLE__;
  return fileURLToPath(
    new URL(
      bundled
        ? `${server ? "." : ".."}/native/diagnostics/win32-${process.arch}/hook_job.node`
        : "../../../app/native/diagnostics/build/Release/hook_job.node",
      import.meta.url,
    ),
  );
}

/** The `job-object` route on this host, or why it is not available: the addon loads and makes a job. */
export function probeHookJobObject(path: string = hookJobAddonPath()): HookContainmentProbe {
  let addon: HookJobAddon;
  try {
    const loaded = createRequire(import.meta.url)(path) as HookJobAddon & { hookJobVersion?: unknown };
    if (loaded.hookJobVersion !== 1) return { unavailable: "Orrery's hook_job.node is another version's" };
    addon = loaded;
  } catch (error) {
    return {
      unavailable: `Orrery's hook_job.node did not load (${(error as NodeJS.ErrnoException).code ?? "an error"})`,
    };
  }
  try {
    addon.close(addon.create());
  } catch (error) {
    return { unavailable: `Windows made no Job Object (${(error as Error).message})` };
  }
  return hookJobObjectContainment(addon, path);
}

/** The `job-object` route through `addon`, loaded from `path`, without probing. */
export function hookJobObjectContainment(addon: HookJobAddon, path: string): HookContainment {
  return {
    kind: "job-object",
    best: "observed",
    assurance: "job",
    completionReason: HOOK_JOB_OBSERVED_REASON,
    launch: (line, o) => launchInJob(addon, path, line, o),
  };
}

function launchInJob(
  addon: HookJobAddon,
  path: string,
  line: HookCommandLine,
  o: { readonly cwd: string; readonly env: Readonly<Record<string, string>> },
): HookLaunch {
  let exit: ProcessExit = { code: null, signal: null };
  let isSettled = false;
  let settle: (value: HookLaunchSettled) => void = () => undefined;
  const settled = new Promise<HookLaunchSettled>(
    (resolve) =>
      (settle = (value) => {
        if (isSettled) return;
        isSettled = true;
        resolve(value);
      }),
  );
  let job: HookJob | undefined;
  try {
    job = addon.create();
  } catch {
    // Settled below as not started.
  }
  const child = spawn(process.execPath, ["-e", HOOK_HOLDER_WINDOWS, path], {
    env: process.versions.electron === undefined ? {} : { ELECTRON_RUN_AS_NODE: "1" },
    // Overlapped, so that the holder's reads and writes on its channel never wait for each other.
    stdio: ["pipe", "pipe", "pipe", "overlapped"],
    shell: false,
    // Out of the daemon's console and of libuv's own job.
    detached: true,
    windowsHide: true,
  });
  child.on("error", () => undefined);
  const control = child.stdio[3] as Socket | null;
  const closed = new Promise<void>((resolve) => child.once("close", () => resolve()));
  let started = false;
  /** Windows showed the holder in the job. */
  let placed = false;
  let ending: Promise<HookCompletion> | undefined;

  /** True once the job's count is 0; false at `ms`, or when it cannot be read. */
  const whenEmpty = async (ms: number): Promise<boolean> => {
    const until = performance.now() + ms;
    for (;;) {
      try {
        if (addon.active(job!) === 0) return true;
      } catch {
        return false;
      }
      if (performance.now() >= until) return false;
      await new Promise((resolve) => setTimeout(resolve, POLL_MS));
    }
  };
  /** Whether anything but the holder still runs in the job; what stays unknown or unreadable counts. */
  const leftRunning = async (pid: number): Promise<boolean> => {
    const until = performance.now() + HOOK_STOP_GRACE_MS;
    for (;;) {
      // Stopped or over meanwhile: `end` says what is known.
      if (ending !== undefined) return false;
      try {
        const { running, unsure } = addon.others(job!, pid);
        if (running > 0) return true;
        if (unsure === 0) return false;
      } catch {
        return true;
      }
      if (performance.now() >= until) return true;
      await new Promise((resolve) => setTimeout(resolve, POLL_MS));
    }
  };
  /** End everything in the job, and say what Windows showed of that end. */
  const end = (): Promise<HookCompletion> =>
    (ending ??= (async () => {
      if (!placed) {
        // The holder is in no job and ran nothing of the hook's: it is Orrery's child to end.
        control?.destroy();
        child.kill("SIGKILL");
        return child.pid === undefined || (await within(closed, HOOK_STOP_GRACE_MS)) ? "not-started" : "unknown";
      }
      try {
        addon.terminate(job!);
      } catch {
        return "unknown";
      }
      control?.destroy();
      const [jobEmpty, pipesClosed] = await Promise.all([
        whenEmpty(HOOK_STOP_GRACE_MS),
        within(closed, HOOK_STOP_GRACE_MS),
      ]);
      return hookEndCompletion({ route: "job-object", started, jobEmpty, pipesClosed });
    })());
  const dispose = async () => {
    const open = job;
    job = undefined;
    // Closing the handle also ends whatever an end that was not shown left in the job.
    if (open !== undefined)
      try {
        addon.close(open);
      } catch {
        // Closed when it is collected, or with the daemon.
      }
  };
  const notStarted = (reason: string) =>
    void end().then((completion) =>
      settle({ kind: "not-started", reason, completion: completion === "observed" ? "unknown" : completion }),
    );
  const launch: HookLaunch = { child, settled, exit: () => exit, stop: end, dispose };

  const pid = child.pid;
  if (job === undefined || pid === undefined || control === null) {
    notStarted(job === undefined ? "its Job Object could not be made" : "the holder could not start");
    return launch;
  }
  // In this turn, while Node still holds the holder's process: its pid is its own.
  try {
    addon.assign(job, pid);
    placed = true;
  } catch (error) {
    notStarted(`it could not be put in its Job Object (${(error as Error).message})`);
    return launch;
  }

  const channel = hookHolderChannel(control, {
    ready: () => {
      if (ending === undefined) channel.start(line, o);
    },
    started: () => (started = true),
    failed: (reason) => notStarted(reason),
    exited: (exited) => {
      exit = exited;
      // Stopped meanwhile: `end` says what is known.
      if (ending !== undefined) return;
      void leftRunning(pid).then((left) => {
        if (left) settle({ kind: "left", when: "exit" });
        else void end().then((completion) => settle({ kind: "ended", completion }));
      });
    },
  });
  // A holder that ends before the program started ran nothing of the hook's.
  child.once("exit", () => {
    if (!started) notStarted("the holder ended before the program started");
  });
  return launch;
}
