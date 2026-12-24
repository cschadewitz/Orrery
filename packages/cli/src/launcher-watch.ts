/**
 * A daemon that ends with the launcher that started it (#2424).
 *
 * On a Windows server the scheduled task runs `orrery-daemon.cmd`, whose `cmd.exe` starts this
 * process. Stopping the task ends that `cmd.exe` only, and Windows tells a child nothing, so the
 * launcher asks for this with `ORRERY_STOP_WITH_LAUNCHER=1` and the daemon looks whether its
 * parent still runs. Once it does not, the daemon closes as on SIGTERM, and is ended if closing
 * takes too long. A daemon started in its place meanwhile waits for the port to be given up.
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

/** Resolves once process `launcher` is gone. From then on this process has `closeMs` to end by itself. */
export function launcherGone(launcher: number, options: LauncherWatchOptions = {}): Promise<void> {
  const { lookMs = LOOK_MS, closeMs = CLOSE_MS, end = () => process.exit(1) } = options;
  return new Promise((resolve) => {
    const look = setInterval(() => {
      if (running(launcher)) return;
      clearInterval(look);
      setTimeout(end, closeMs).unref();
      resolve();
    }, lookMs);
    look.unref();
  });
}

/** Wait until `port` can be listened on, or `waitMs` have passed: the caller's own listen then says why not. */
export async function portGivenUp(host: string, port: number, waitMs = PORT_MS, lookMs = LOOK_MS): Promise<void> {
  if (port === 0) return;
  const deadline = Date.now() + waitMs;
  while (!(await canListen(host, port)) && Date.now() < deadline)
    await new Promise((resolve) => setTimeout(resolve, lookMs));
}

function canListen(host: string, port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const probe = createServer();
    // Only a port in use is worth waiting for.
    probe.once("error", (error: NodeJS.ErrnoException) => resolve(error.code !== "EADDRINUSE"));
    probe.listen({ host, port, exclusive: true }, () => probe.close(() => resolve(true)));
  });
}
