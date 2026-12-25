/**
 * A daemon that ends with the launcher that started it (#2424).
 *
 * On a Windows server the scheduled task runs `orrery-daemon.cmd`, whose `cmd.exe` starts this
 * process. Stopping the task ends that `cmd.exe` only, and Windows tells a child nothing, so the
 * launcher asks for this with `ORRERY_STOP_WITH_LAUNCHER=1` and the daemon looks whether its
 * parent still runs. Once it does not, the daemon closes as on SIGTERM, and is ended if closing
 * takes too long; one that has not begun to serve ends at once. A daemon started in its place meanwhile waits for the port to be given up.
 *
 * The desktop app's own daemon ends the same way when the app is gone, crashed or not. The app asks
 * for it with `ORRERY_STOP_WITH_OWNER=1` and holds the other end of this process's stdin, which it
 * never writes to: the system closes that pipe with the app. A process id could be another program's
 * by then. Without the variable stdin means nothing, so a terminal's or a server's daemon stays.
 */
import { createServer } from "node:net";

export const STOP_WITH_LAUNCHER_ENV = "ORRERY_STOP_WITH_LAUNCHER";
/** Set by `packages/app/src/main/daemon-process.ts`, which may not import this. */
export const STOP_WITH_OWNER_ENV = "ORRERY_STOP_WITH_OWNER";

const LOOK_MS = 250;
/** How long a daemon may take to close once its launcher is gone. */
const CLOSE_MS = 20_000;
/** What the app gives its daemon before it kills it (`stopTimeoutMs`): a reopened app is waiting for the runs. */
const OWNER_CLOSE_MS = 5_000;
/** Longer than `CLOSE_MS`: the daemon before this one is then gone, or it is another program. */
const PORT_MS = 25_000;

/** The launcher this process must end with, or `undefined`. Taken from `env`, so nothing started here inherits it. */
export function takeLauncher(env: NodeJS.ProcessEnv = process.env, parent = process.ppid): number | undefined {
  const asked = env[STOP_WITH_LAUNCHER_ENV] === "1";
  delete env[STOP_WITH_LAUNCHER_ENV];
  return asked ? parent : undefined;
}

/** The pipe whose end means that the desktop app is gone, or `undefined`. Taken from `env`, as above. */
export function takeOwner(
  env: NodeJS.ProcessEnv = process.env,
  pipe: () => OwnerPipe = () => process.stdin,
): OwnerPipe | undefined {
  const asked = env[STOP_WITH_OWNER_ENV] === "1";
  delete env[STOP_WITH_OWNER_ENV];
  return asked ? pipe() : undefined;
}

/** As much of `process.stdin` as is used here; `unref` is a pipe's. */
export type OwnerPipe = NodeJS.ReadableStream & { unref?: () => unknown };

function running(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // Any other refusal means that there is such a process.
    return (error as NodeJS.ErrnoException).code !== "ESRCH";
  }
}

export interface LauncherWatchOptions {
  lookMs?: number;
  closeMs?: number;
  /** Ends this process when it has not closed in time. */
  end?: () => void;
}

export interface LauncherWatch {
  /** Look now, for a step that must not begin once the launcher is gone. */
  look(): void;
  /** From now on this process serves: close with `stop` once the launcher is gone. */
  serving(stop: () => void): void;
}

/**
 * End this process with process `launcher`. While it still starts, that is at once, as a SIGTERM
 * would, so a start stopped meanwhile never serves. Once `serving`, it has `closeMs` to close.
 */
export function watchLauncher(launcher: number, options: LauncherWatchOptions = {}): LauncherWatch {
  const { lookMs = LOOK_MS } = options;
  const { ended, serving } = endOnce(options);
  const look = () => {
    if (running(launcher)) return;
    clearInterval(timer);
    ended();
  };
  const timer = setInterval(look, lookMs);
  timer.unref();
  return { look, serving };
}

/** End this process, in the same way, once `pipe` has ended. */
export function watchOwner(
  pipe: OwnerPipe,
  options: Omit<LauncherWatchOptions, "lookMs"> = {},
): Pick<LauncherWatch, "serving"> {
  const { ended, serving } = endOnce({ closeMs: OWNER_CLOSE_MS, ...options });
  for (const event of ["end", "close", "error"]) pipe.on(event, ended);
  // Only a stream that is read reports its end. Watching it must not keep a closed daemon running.
  pipe.resume();
  pipe.unref?.();
  return { serving };
}

function endOnce({ closeMs = CLOSE_MS, end = () => process.exit(1) }: LauncherWatchOptions) {
  let close: (() => void) | undefined;
  let gone = false;
  return {
    ended: () => {
      if (gone) return;
      gone = true;
      if (!close) return end();
      setTimeout(end, closeMs).unref();
      close();
    },
    serving: (stop: () => void) => void (close = stop),
  };
}

export interface PortWaitOptions {
  waitMs?: number;
  lookMs?: number;
  /** Told once, when the port is in use and the wait begins. */
  waiting?: () => void;
}

/** Wait until `port` can be listened on, or `waitMs` have passed: the caller's own listen then says why not. */
export async function portGivenUp(host: string, port: number, options: PortWaitOptions = {}): Promise<void> {
  const { waitMs = PORT_MS, lookMs = LOOK_MS, waiting } = options;
  if (port === 0 || (await canListen(host, port))) return;
  waiting?.();
  const deadline = Date.now() + waitMs;
  do await new Promise((resolve) => setTimeout(resolve, lookMs));
  while (!(await canListen(host, port)) && Date.now() < deadline);
}

function canListen(host: string, port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const probe = createServer();
    // Only a port in use is worth waiting for.
    probe.once("error", (error: NodeJS.ErrnoException) => resolve(error.code !== "EADDRINUSE"));
    probe.listen({ host, port, exclusive: true }, () => probe.close(() => resolve(true)));
  });
}
