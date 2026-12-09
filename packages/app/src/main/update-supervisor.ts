/**
 * Starts the update supervisor (#995, incubating `update-go-back`): the one observer of whether
 * an update's installer actually completed. The old app cannot watch its own update, since it
 * quits so the installer can replace it, so it hands the launch to
 * `build/win/orrery-update-supervisor.ps1` under Windows' own PowerShell and quits. The script
 * holds the installer open, re-checks its digest and signer, runs it, keeps its process handle,
 * and writes an installation completion record only when that process exits 0.
 *
 * This module writes the request and a private copy of the script into a fresh directory,
 * `update-rollback/supervision/<launchId>/` (created exclusively, so a launch id is supervised
 * once), checks the copy against the bundled bytes, starts the script (hidden console, unref'd), and waits for
 * its acknowledgement, `outcome.json` beside the request:
 *
 * - `launched`: the installer is running and the supervisor owns it; the app quits.
 * - `refused`: the supervisor stopped before starting the installer (or PowerShell never
 *   started, or the caller aborted before the spawn); nothing was launched, so the app may
 *   install the ordinary way.
 * - `unknown`: PowerShell started but no answer that parses came in time, or it exited without
 *   one.
 *   The installer may be running; the app must not fall back to a second installer.
 *
 * The caller's `signal` is checked synchronously right before the one spawn call, so once the
 * caller has aborted, no supervisor can start later. It decides nothing about the install's
 * outcome: only the supervisor's completion record does.
 */
import { spawn as nodeSpawn } from "node:child_process";
import { createHash } from "node:crypto";
import { appendFile, mkdir, open, readFile } from "node:fs/promises";
import { isAbsolute, join, win32 } from "node:path";
import { parse as parseYaml } from "yaml";
import { z } from "zod";
import { COMPLETIONS_DIR, LAUNCH_RECEIPTS_DIR, readLaunchReceipt } from "./update-provenance.js";

/** Where the script lands in a packaged app (electron-builder.yml `win.extraResources`). */
export const SUPERVISOR_RESOURCE = join("update", "orrery-update-supervisor.ps1");
/** The directory under `<userData>/update-rollback` that holds one directory per supervised launch. */
export const SUPERVISION_DIR = "supervision";
/** How long the supervisor waits for the installer before it gives up and records nothing. */
export const SUPERVISOR_TIMEOUT_SECONDS = 1800;

const sha512 = z.string().regex(/^[A-Za-z0-9+/]{86}==$/);
const windowsPath = z
  .string()
  .regex(/^[A-Za-z]:\\/)
  .refine((path) => !path.includes(".."), "no parent segments");

/** What the script reads; its own checks (`-Request`) mirror these. */
export const SupervisionRequestSchema = z.strictObject({
  version: z.literal(1),
  kind: z.literal("orrery-update-supervision"),
  launchId: z.uuid(),
  appVersion: z.string().regex(/^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$/),
  arch: z.enum(["x64", "arm64"]),
  installer: windowsPath,
  sha512,
  size: z.number().int().positive(),
  /** The approved signers from the running app's updater config; empty only for an unsigned build. */
  publisherNames: z.array(z.string().min(1)),
  arguments: z.array(z.string().regex(/^[A-Za-z0-9/_.:=-]+$/)),
  completions: windowsPath,
  timeoutSeconds: z.number().int().min(1).max(3600),
});
export type SupervisionRequest = z.infer<typeof SupervisionRequestSchema>;

export interface SupervisorDeps {
  spawn?: typeof nodeSpawn;
  /** `%SystemRoot%`, where Windows' own PowerShell lives. */
  systemRoot?: string | undefined;
}

/** Windows' own PowerShell, never one found on PATH or in the install directory. */
export function systemPowerShell(systemRoot: string | undefined): string | undefined {
  if (!systemRoot || !/^[A-Za-z]:\\[^"<>|?*]*$/.test(systemRoot) || systemRoot.includes("..")) return undefined;
  return win32.join(systemRoot, "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
}

/** How long to wait for the supervisor's acknowledgement (hashing and signature checks included). */
export const SUPERVISOR_ACK_MS = 120_000;

/** The supervisor's acknowledgement, written once before (refused) or right after (launched) the start. */
export const SupervisionOutcomeSchema = z.discriminatedUnion("state", [
  z.strictObject({
    version: z.literal(1),
    kind: z.literal("orrery-supervision-outcome"),
    state: z.literal("launched"),
    installerPid: z.number().int().positive(),
  }),
  z.strictObject({
    version: z.literal(1),
    kind: z.literal("orrery-supervision-outcome"),
    state: z.literal("refused"),
    code: z.number().int().min(10).max(14),
    reason: z.string(),
  }),
]);

export type SupervisionResult = "launched" | "refused" | "unknown";

/**
 * Writes the request and the script copy for one launch, starts the supervisor and
 * waits for its acknowledgement (see the module comment for the three results).
 */
export async function startSupervisor(
  input: {
    /** `<userData>/update-rollback/supervision`. */
    root: string;
    /** The bundled script (`process.resourcesPath` + {@link SUPERVISOR_RESOURCE}). */
    script: string;
    request: Omit<SupervisionRequest, "version" | "kind">;
    /** Aborted by the caller's deadline; checked synchronously right before the spawn. */
    signal?: AbortSignal;
    /** Called synchronously when the spawn is issued; after it, only an answer settles the launch. */
    onSpawned?: () => void;
  },
  deps: SupervisorDeps & { ackMs?: number; pollMs?: number; read?: (path: string) => Promise<string> } = {},
): Promise<SupervisionResult> {
  const parsed = SupervisionRequestSchema.safeParse({
    version: 1,
    kind: "orrery-update-supervision",
    ...input.request,
  });
  if (!parsed.success || !isAbsolute(input.root)) return "refused";
  const shell = systemPowerShell("systemRoot" in deps ? deps.systemRoot : process.env.SystemRoot);
  if (!shell) return "refused";
  const request = parsed.data;
  const dir = join(input.root, request.launchId);
  const copy = join(dir, "orrery-update-supervisor.ps1");
  const requestFile = join(dir, "request.json");
  let log: Awaited<ReturnType<typeof open>> | undefined;
  try {
    const script = await readFile(input.script);
    await mkdir(input.root, { recursive: true });
    await mkdir(dir); // exclusive: one supervision per launch id
    await writeExclusive(copy, script);
    await writeExclusive(requestFile, Buffer.from(`${JSON.stringify(request, null, 2)}\n`));
    // The copy is what runs: it must be the bundled bytes.
    const digest = (bytes: Buffer) => createHash("sha512").update(bytes).digest("base64");
    if (digest(await readFile(copy)) !== digest(script)) return "refused";
    // What PowerShell itself prints (the script's reason for stopping, or an error from before
    // it could say anything), for whoever reviews an unknown outcome. Evidence of nothing.
    log = await open(join(dir, "supervisor.log"), "wx", 0o600);
  } catch {
    await log?.close().catch(() => undefined);
    return "refused";
  }
  // No await between this check and the spawn: once the caller aborted, nothing starts.
  if (input.signal?.aborted) {
    void log.close().catch(() => undefined);
    return "refused";
  }
  let child: ReturnType<typeof nodeSpawn>;
  try {
    child = (deps.spawn ?? nodeSpawn)(
      shell,
      [
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        copy,
        "-Request",
        requestFile,
        "-Detach",
      ],
      // Not `detached`: on Windows that is DETACHED_PROCESS, no console at all, and Windows
      // PowerShell then exits 0 without running the script (seen in feed-update-e2e.yml's
      // handoff job). Without it the child runs in a hidden console but inside Node's
      // kill-on-close job, which ends it with the app (seen there too). So this child is only a
      // launcher (`-Detach`): it starts the supervisor in a new hidden console, outside the job
      // (the job lets its processes' children leave silently), and exits with its code. The
      // app's exit kills the launcher, never the supervisor.
      { stdio: ["ignore", log.fd, log.fd], windowsHide: true, env: supervisorEnvironment(process.env) },
    );
  } catch {
    void log.close().catch(() => undefined);
    return "refused"; // spawn threw synchronously: no process exists
  }
  input.onSpawned?.();
  // The child has its own copy of the handle.
  void log.close().catch(() => undefined);
  const logPath = join(dir, "supervisor.log");
  child.once("exit", (code, signal) => {
    void appendFile(logPath, `\n[orrery] supervisor exited ${code ?? signal}\n`).catch(() => undefined);
  });
  return awaitOutcome(child, join(dir, "outcome.json"), {
    ackMs: deps.ackMs ?? SUPERVISOR_ACK_MS,
    pollMs: deps.pollMs ?? 100,
    read: deps.read ?? ((path) => readFile(path, "utf8")),
  });
}

/** The answer at `path`, or undefined while there is none that parses (it is published by rename). */
async function readOutcome(
  read: (path: string) => Promise<string>,
  path: string,
): Promise<"launched" | "refused" | undefined> {
  try {
    const outcome = SupervisionOutcomeSchema.safeParse(JSON.parse(await read(path)));
    return outcome.success ? outcome.data.state : undefined;
  } catch {
    // Not there yet, or not readable right now: no answer either way. Only the deadline, or
    // the supervisor exiting without an answer, turns that into unknown.
    return undefined;
  }
}

function awaitOutcome(
  child: ReturnType<typeof nodeSpawn>,
  path: string,
  options: { ackMs: number; pollMs: number; read: (path: string) => Promise<string> },
): Promise<SupervisionResult> {
  return new Promise((resolve) => {
    let settled = false;
    let poller: ReturnType<typeof setTimeout> | undefined;
    const finish = (result: SupervisionResult) => {
      if (settled) return;
      settled = true;
      clearTimeout(deadline);
      clearTimeout(poller);
      child.unref();
      resolve(result);
    };
    // CreateProcess failed: PowerShell never ran, so nothing was launched.
    child.once("error", () => finish("refused"));
    child.once("exit", () => {
      // It may have answered just before exiting; without an answer, nobody can tell. The
      // deadline still settles this if the read stalls.
      void readOutcome(options.read, path).then((result) => finish(result ?? "unknown"));
    });
    const poll = () => {
      void readOutcome(options.read, path).then((result) => {
        if (result) finish(result);
        else if (!settled) poller = setTimeout(poll, options.pollMs);
      });
    };
    poll();
    // Settles on its own, never waiting on disk: no answer by now is unknown.
    const deadline = setTimeout(() => finish("unknown"), options.ackMs);
  });
}

/**
 * The app's environment without `PSModulePath`: Windows PowerShell then uses its own default
 * module path, not one inherited from whatever started the app (a PowerShell 7 parent's
 * modules do not load in 5.1). Windows names are case-insensitive, so every spelling goes.
 */
export function supervisorEnvironment(env: NodeJS.ProcessEnv): Record<string, string> {
  const result: Record<string, string> = {};
  for (const [key, value] of Object.entries(env))
    if (value !== undefined && key.toLowerCase() !== "psmodulepath") result[key] = value;
  return result;
}

async function writeExclusive(path: string, bytes: Buffer): Promise<void> {
  const handle = await open(path, "wx", 0o600);
  try {
    await handle.writeFile(bytes);
    await handle.sync();
  } finally {
    await handle.close();
  }
}

/**
 * The signers the running app's updater accepts (`publisherName` in the packaged
 * `app-update.yml`), which the supervisor re-checks: the same policy electron-updater applies.
 * Empty when the build names none (an unsigned build, which electron-updater does not verify
 * either); undefined when the file cannot be read or the field is malformed, so the handoff is
 * refused rather than run with a weaker policy.
 */
export async function readPublisherNames(
  updateConfig: string,
  read: (path: string) => Promise<string> = (path) => readFile(path, "utf8"),
): Promise<string[] | undefined> {
  try {
    const config: unknown = parseYaml(await read(updateConfig));
    if (!config || typeof config !== "object" || Array.isArray(config)) return undefined;
    const names = (config as Record<string, unknown>).publisherName;
    if (names === undefined || names === null) return [];
    const list = typeof names === "string" ? [names] : names;
    if (!Array.isArray(list) || list.length === 0) return undefined;
    return list.every((name): name is string => typeof name === "string" && name.trim() !== "") ? list : undefined;
  } catch {
    return undefined;
  }
}

/** One launch as the update driver hands it over (`UpdateDriverOptions.supervise`). */
export interface SupervisedLaunch {
  launchId: string;
  appVersion: string;
  arch: string;
  file: string;
  arguments: string[];
  signal: AbortSignal;
  onSpawned: () => void;
}

/**
 * The application handoff (#995): builds the supervisor request for one launch the driver
 * accepted and starts the supervisor. The expected bytes come from the launch receipt the driver
 * just accepted for this launch id (equal to the authenticated feed metadata's, see
 * `recordLaunchReceipt`), never from hashing the file again here; the signers come from the
 * packaged updater config, which must name at least one. No receipt for this id, or a config
 * that cannot be read or names no signer: `refused`, so the driver installs the ordinary way
 * and nothing is supervised. (The unsigned CI fixture drives the script directly.)
 */
export function superviseUpdate(
  config: {
    /** `<userData>/update-rollback`. */
    root: string;
    /** The bundled script (`process.resourcesPath` + {@link SUPERVISOR_RESOURCE}). */
    script: string;
    /** The packaged `app-update.yml` (`process.resourcesPath`). */
    updateConfig: string;
  },
  deps: {
    readConfig?: (path: string) => Promise<string>;
    start?: (input: Parameters<typeof startSupervisor>[0]) => Promise<SupervisionResult>;
  } = {},
): (launch: SupervisedLaunch) => Promise<SupervisionResult> {
  return async (launch) => {
    const receipt = await readLaunchReceipt(
      join(config.root, LAUNCH_RECEIPTS_DIR),
      launch.appVersion,
      launch.arch,
      launch.launchId,
    );
    if (!receipt) return "refused";
    // Only a packaged app that names its signers hands off: a missing or empty list is no
    // evidence that this is an unsigned build, so the supervisor would check no signature.
    const publisherNames = await readPublisherNames(config.updateConfig, deps.readConfig);
    if (!publisherNames?.length) return "refused";
    return (deps.start ?? ((input) => startSupervisor(input)))({
      root: join(config.root, SUPERVISION_DIR),
      script: config.script,
      request: {
        launchId: launch.launchId,
        appVersion: launch.appVersion,
        arch: launch.arch as SupervisionRequest["arch"],
        installer: launch.file,
        sha512: receipt.sha512,
        size: receipt.size,
        publisherNames,
        arguments: launch.arguments,
        completions: join(config.root, COMPLETIONS_DIR),
        timeoutSeconds: SUPERVISOR_TIMEOUT_SECONDS,
      },
      signal: launch.signal,
      onSpawned: launch.onSpawned,
    });
  };
}
