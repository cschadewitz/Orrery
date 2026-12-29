/**
 * Launch, observe and quit the *installed* Orrery.app on macOS.
 *
 * Two ways in: Playwright starts the bundle's own executable, so the specs can drive the window
 * (`launchInstalled`), and LaunchServices starts the bundle as Finder and the Dock do, with nothing
 * attached (`openFromFinder`). Quit is always the system's own request to the process, the one the
 * Dock sends, never a signal.
 */
import { _electron as electron, test, type ElectronApplication, type Page } from "@playwright/test";
import { execFile } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { homedir } from "node:os";
import { basename, join } from "node:path";
import { promisify } from "node:util";
// @ts-expect-error a plain JavaScript tool, without declarations
import { createMacAppEnvironment } from "../../../../tools/packaged-mac/launch-environment.js";

const execute = promisify(execFile);

/** The installed bundle. */
export const APP = process.env.ORRERY_NATIVE_APP ?? "/Applications/Orrery.app";
export const EXECUTABLE = join(APP, "Contents/MacOS/Orrery");
/** The bundled daemon, as its process names it. */
export const DAEMON = join(APP, "Contents/Resources/daemon/orrery-daemon.mjs");

/**
 * What makes the app's `serve` the Rust daemon (incubating flag `rust-daemon`, #2519). It is a choice of
 * this run and the one thing of the caller's that the app gets; empty unless the caller asks for that daemon.
 */
export const RUST_DAEMON: Readonly<Record<string, string>> =
  process.env.ORRERY_DAEMON_IMPL === "rust"
    ? Object.fromEntries(
        ["ORRERY_DAEMON_IMPL", "ORRERY_DAEMON_BIN", "ORRERY_INCUBATING"].flatMap((name) =>
          process.env[name] ? [[name, process.env[name]]] : [],
        ),
      )
    : {};

/**
 * How the daemon's command line starts: with the app's own program, which runs the bundle. The Rust daemon
 * is a program of its own that takes that process's place, and goes by the bundle it took over from.
 */
export const SERVED_BY = RUST_DAEMON.ORRERY_DAEMON_IMPL ? DAEMON : EXECUTABLE;

const VISIBLE_BUDGET_MS = 15_000;

export interface Launched {
  app: ElectronApplication;
  page: Page;
  pid: number;
  /** The last of what the app wrote, its daemon's lines among it. */
  said: () => string;
}

export interface Process {
  pid: number;
  ppid: number;
  command: string;
}

/** A throwaway folder and the minimal environment every launch gets. */
export interface MacSession {
  root: string;
  env: Record<string, string>;
}

export function sleep(ms: number) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export async function until<T>(
  what: string,
  probe: () => Promise<T | undefined>,
  timeout = 30_000,
  seen = () => "",
): Promise<T> {
  const deadline = Date.now() + timeout;
  for (;;) {
    const value = await probe();
    if (value !== undefined) return value;
    if (Date.now() > deadline) throw new Error(`Timed out after ${timeout} ms waiting for ${what}${seen()}`);
    await sleep(200);
  }
}

/**
 * `/private/tmp`, not `os.tmpdir()`: Chromium puts its single-instance socket under TMPDIR, and
 * macOS's per-user folder leaves too little of a socket path's 104 bytes. Already canonical, too.
 *
 * The environment is built from nothing (tools/packaged-mac/launch-environment.js): no
 * ORRERY_DAEMON_URL, no developer PATH, nothing of the job's but `RUST_DAEMON`.
 */
export async function startSession(): Promise<MacSession> {
  if (process.platform !== "darwin") throw new Error("The native Mac specs run on macOS only");
  const root = await mkdtemp("/private/tmp/orrery-mac-");
  const minimal = createMacAppEnvironment as (input: object) => Readonly<Record<string, string>>;
  return { root, env: { ...minimal({ accountHome: homedir(), temporaryDirectory: root }), ...RUST_DAEMON } };
}

export async function endSession(session: MacSession | undefined): Promise<void> {
  if (session) await rm(session.root, { recursive: true, force: true, maxRetries: 5 });
}

/** Processes of the installed bundle: the app, its helpers and its daemon, also one that `RUST_DAEMON` names. */
export async function installedProcesses(): Promise<Process[]> {
  const { stdout } = await execute("/bin/ps", ["-axww", "-o", "pid=,ppid=,command="], { maxBuffer: 16 * 1024 * 1024 });
  const named = RUST_DAEMON.ORRERY_DAEMON_BIN;
  return stdout.split("\n").flatMap((line) => {
    const [, pid, ppid, command] = /^\s*(\d+)\s+(\d+)\s+(.*)$/.exec(line) ?? [];
    return command?.startsWith(`${APP}/Contents/`) || (named && command?.includes(named))
      ? [{ pid: Number(pid), ppid: Number(ppid), command }]
      : [];
  });
}

/** The one bundled daemon, which must be a child of this app. */
export async function daemonOf(appPid: number): Promise<Process> {
  const daemons = await until("the bundled daemon's process", async () => {
    const found = (await installedProcesses()).filter(({ command }) => command.includes(DAEMON));
    return found.length > 0 ? found : undefined;
  });
  if (daemons.length !== 1 || daemons[0]!.ppid !== appPid)
    throw new Error(`Expected one bundled daemon under ${appPid}, found ${JSON.stringify(daemons)}`);
  return daemons[0]!;
}

/** The loopback URLs a process holds a listening socket for. */
export async function listeningOn(pid: number): Promise<string[]> {
  // lsof exits 1 when it lists nothing.
  const listed = await execute("/usr/sbin/lsof", ["-nP", "-a", "-p", `${pid}`, "-iTCP", "-sTCP:LISTEN", "-Fn"]).catch(
    () => undefined,
  );
  return [...(listed?.stdout ?? "").matchAll(/^n(127\.0\.0\.1:\d+)$/gm)].map((match) => `http://${match[1]!}`);
}

/** The one of those that answers as a daemon: a child can hold a socket that is not its own. */
export async function listeningUrl(pid: number): Promise<string> {
  let urls: string[] = [];
  return until(
    `process ${pid} to answer /health`,
    async () => {
      urls = await listeningOn(pid);
      for (const url of urls) {
        const answer = await fetch(`${url}/health`, { signal: AbortSignal.timeout(2_000) }).catch(() => undefined);
        const health = (await answer?.json().catch(() => undefined)) as { ok?: boolean } | undefined;
        if (answer?.ok && health?.ok) return url;
      }
      return undefined;
    },
    30_000,
    () => `; it listens on ${urls.join(", ") || "nothing"}`,
  );
}

export async function launchInstalled(session: MacSession, profile: string): Promise<Launched> {
  await noneLeft(0);
  const app = await electron.launch({
    executablePath: EXECUTABLE,
    args: [`--user-data-dir=${profile}`],
    env: session.env,
    timeout: 60_000,
  });
  let output = "";
  const keep = (chunk: Buffer) => (output = (output + chunk.toString()).slice(-16_384));
  app.process().stdout?.on("data", keep);
  app.process().stderr?.on("data", keep);
  try {
    const page = await app.firstWindow({ timeout: 60_000 });
    const pid = app.process().pid!;
    await windowOnScreen(pid);
    await requireSandbox();
    return { app, page, pid, said: () => output };
  } catch (error) {
    await test.info().attach("app-output", { body: output, contentType: "text/plain" });
    await noWindowEvidence(app.process().pid!);
    app.process().kill("SIGKILL");
    throw error;
  }
}

/**
 * What the machine shows when no window came: its screen, where a system or error dialog would be,
 * and where the main process is. The desktop is the throwaway runner's.
 */
async function noWindowEvidence(pid: number): Promise<void> {
  const folder = await mkdtemp("/private/tmp/orrery-mac-evidence-");
  const screen = join(folder, "screen.png");
  const stacks = join(folder, "main-process.txt");
  await execute("/usr/sbin/screencapture", ["-x", screen], { timeout: 20_000 }).catch(() => undefined);
  await execute("/usr/bin/sample", [`${pid}`, "1", "-mayDie", "-file", stacks], { timeout: 60_000 }).catch(
    () => undefined,
  );
  for (const [path, contentType] of [
    [screen, "image/png"],
    [stacks, "text/plain"],
  ] as const) {
    const body = await readFile(path).catch(() => undefined);
    if (body) await test.info().attach(basename(path), { body, contentType });
  }
  await rm(folder, { recursive: true, force: true });
}

/** Start the bundle through LaunchServices, as a double click in Finder does; returns its pid. */
export async function openFromFinder(session: MacSession, profile: string): Promise<number> {
  await noneLeft(0);
  const named = Object.entries(RUST_DAEMON).flatMap(([name, value]) => ["--env", `${name}=${value}`]);
  await execute("/usr/bin/open", ["-n", "-a", APP, ...named, "--args", `--user-data-dir=${profile}`], {
    env: session.env,
  });
  return until("Orrery to start from LaunchServices", async () => {
    const main = (await installedProcesses()).find(
      ({ command }) => command.startsWith(EXECUTABLE) && !command.includes(DAEMON),
    );
    return main?.pid;
  });
}

async function jxa(script: string): Promise<string> {
  const { stdout } = await execute("/usr/bin/osascript", ["-l", "JavaScript", "-e", script], { timeout: 20_000 });
  return stdout.trim();
}

/** The window server lists an ordinary on-screen window of this process (a hidden one is not listed). */
export async function windowOnScreen(pid: number): Promise<{ width: number; height: number }> {
  return until(
    `a window of process ${pid} on screen`,
    async () => {
      const windows = JSON.parse(
        await jxa(`
          ObjC.import("CoreGraphics");
          const listed = $.CGWindowListCopyWindowInfo($.kCGWindowListOptionOnScreenOnly, $.kCGNullWindowID);
          JSON.stringify(ObjC.deepUnwrap(ObjC.castRefToObject(listed))
            .filter((w) => w.kCGWindowOwnerPID === ${pid} && w.kCGWindowLayer === 0)
            .map((w) => ({ width: w.kCGWindowBounds.Width, height: w.kCGWindowBounds.Height })))`),
      ) as { width: number; height: number }[];
      return windows.find(({ width, height }) => width >= 400 && height >= 300);
    },
    VISIBLE_BUDGET_MS,
  );
}

/** Chromium's sandbox was not turned off for any process of the app. */
async function requireSandbox(): Promise<void> {
  const all = await until("a renderer process", async () => {
    const found = await installedProcesses();
    return found.some(({ command }) => command.includes("--type=renderer")) ? found : undefined;
  });
  const unsandboxed = all.filter(({ command }) => command.includes("--no-sandbox"));
  if (unsandboxed.length > 0) throw new Error(`Orrery runs with --no-sandbox: ${JSON.stringify(unsandboxed)}`);
}

/**
 * Quit as the Dock does (`NSRunningApplication.terminate`), and require that the app, its helpers
 * and the bundled daemon are all gone.
 */
export async function quit(pid: number): Promise<void> {
  const accepted = await jxa(`
    ObjC.import("AppKit");
    const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier(${pid});
    app.isNil() ? "gone" : String(app.terminate)`);
  if (accepted !== "true") throw new Error(`macOS did not deliver the quit request to ${pid}: ${accepted}`);
  await noneLeft();
}

/** Cleanup after a failure only: a spec that passes always quits. */
export async function killAll(): Promise<void> {
  for (const { pid } of await installedProcesses()) {
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone.
    }
  }
}

export async function noneLeft(timeout = 30_000): Promise<void> {
  const deadline = Date.now() + timeout;
  for (;;) {
    const left = await installedProcesses();
    if (left.length === 0) return;
    if (Date.now() >= deadline)
      throw new Error(`Orrery processes are running:\n${left.map((p) => `${p.pid} ${p.command}`).join("\n")}`);
    await sleep(200);
  }
}

/** One request to a daemon's `/rpc`, with the bearer token in `tokenFile` or with none. */
export async function rpc(
  url: string,
  method: string,
  params: object,
  tokenFile?: string,
): Promise<{ status: number; result?: Record<string, unknown> | undefined }> {
  const token = tokenFile && (await readFile(tokenFile, "utf8")).trim();
  const answer = await fetch(`${url}/rpc`, {
    method: "POST",
    redirect: "error",
    headers: { "content-type": "application/json", ...(token ? { authorization: `Bearer ${token}` } : {}) },
    body: JSON.stringify({ kind: "request", id: 1, method, params }),
  });
  if (!answer.ok) return { status: answer.status };
  return { status: answer.status, result: ((await answer.json()) as { result?: Record<string, unknown> }).result };
}
