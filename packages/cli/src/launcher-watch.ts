/**
 * A daemon that ends with the launcher that started it (#2424).
 *
 * On a Windows server the scheduled task runs `orrery-daemon.cmd`, whose `cmd.exe` starts this
 * process. Stopping the task ends that `cmd.exe` only, and Windows tells a child nothing, so the
 * launcher asks for this with `ORRERY_STOP_WITH_LAUNCHER=1` and the daemon looks whether its
 * parent still runs. Once it does not, the daemon closes as on SIGTERM, and is ended if closing
 * takes too long; one that has not begun to serve ends at once. A daemon started in its place meanwhile waits for the port to be given up.
 */
import { createServer } from "node:net";

export const STOP_WITH_LAUNCHER_ENV = "ORRERY_STOP_WITH_LAUNCHER";

const LOOK_MS = 250;
/** How long a daemon may take to close once its launcher is gone. */
const CLOSE_MS = 20_000;
/** Longer than `CLOSE_MS`: the daemon before this one is then gone, or it is another program. */
const PORT_MS = 25_000;

/** The launcher this process must end with, or `undefined`. Taken from `env`, so nothing started here inherits it. */
export function takeLauncher(env: NodeJS.ProcessEnv = process.env, parent = process.ppid): number | undefined {
  const asked = env[STOP_WITH_LAUNCHER_ENV] === "1";
  delete env[STOP_WITH_LAUNCHER_ENV];
  return asked ? parent : undefined;
}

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
  const { lookMs = LOOK_MS, closeMs = CLOSE_MS, end = () => process.exit(1) } = options;
  let close: (() => void) | undefined;
  let gone = false;
  const look = () => {
    if (gone || running(launcher)) return;
    gone = true;
    clearInterval(timer);
    if (!close) return end();
    setTimeout(end, closeMs).unref();
    close();
  };
  const timer = setInterval(look, lookMs);
  timer.unref();
  return { look, serving: (stop) => (close = stop) };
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
