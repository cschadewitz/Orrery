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
 * once), checks the copy against the bundled bytes, and starts the script detached. It never
 * decides anything about the outcome: a supervisor that fails to start, dies or times out writes
 * no record, and the update stays unproven.
 */
import { spawn as nodeSpawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdir, open, readFile } from "node:fs/promises";
import { isAbsolute, join, win32 } from "node:path";
import { z } from "zod";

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

/**
 * Writes the request and the script copy for one launch and starts the supervisor detached.
 * Resolves true once the process has started (the caller then quits), false when anything is
 * refused or fails; then the caller installs the ordinary way and the update stays unproven.
 */
export async function startSupervisor(
  input: {
    /** `<userData>/update-rollback/supervision`. */
    root: string;
    /** The bundled script (`process.resourcesPath` + {@link SUPERVISOR_RESOURCE}). */
    script: string;
    request: Omit<SupervisionRequest, "version" | "kind">;
  },
  deps: SupervisorDeps = {},
): Promise<boolean> {
  const parsed = SupervisionRequestSchema.safeParse({
    version: 1,
    kind: "orrery-update-supervision",
    ...input.request,
  });
  if (!parsed.success || !isAbsolute(input.root)) return false;
  const shell = systemPowerShell("systemRoot" in deps ? deps.systemRoot : process.env.SystemRoot);
  if (!shell) return false;
  const request = parsed.data;
  const dir = join(input.root, request.launchId);
  try {
    const script = await readFile(input.script);
    await mkdir(input.root, { recursive: true });
    await mkdir(dir); // exclusive: one supervision per launch id
    const copy = join(dir, "orrery-update-supervisor.ps1");
    const requestFile = join(dir, "request.json");
    await writeExclusive(copy, script);
    await writeExclusive(requestFile, Buffer.from(`${JSON.stringify(request, null, 2)}\n`));
    // The copy is what runs: it must be the bundled bytes.
    const digest = (bytes: Buffer) => createHash("sha512").update(bytes).digest("base64");
    if (digest(await readFile(copy)) !== digest(script)) return false;
    const child = (deps.spawn ?? nodeSpawn)(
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
      ],
      { detached: true, stdio: "ignore", windowsHide: true },
    );
    const started = await new Promise<boolean>((resolve) => {
      child.once("spawn", () => resolve(true));
      child.once("error", () => resolve(false));
    });
    if (started) child.unref();
    return started;
  } catch {
    return false;
  }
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
