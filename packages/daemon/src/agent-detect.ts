/**
 * `agents.detect` (#1370): which agent commands resolve on this daemon's machine.
 *
 * A look, never a run. Each command is resolved the way a local agent's would be (an absolute
 * path as given, a bare name through `PATH`, with `PATHEXT` on Windows), the candidate is
 * checked for execute access, followed to its real path, stat'ed, and at most its first eight
 * bytes are read so a Mach-O build for another CPU can be told apart. Nothing is spawned and
 * nothing beyond that header is read, so no credential or configuration of an agent is touched.
 * A relative path resolves against a run's workspace, which a detection has none of, so it is
 * reported `unavailable` rather than guessed.
 */
import { constants } from "node:fs";
import { access, lstat, open, realpath } from "node:fs/promises";
import { delimiter, isAbsolute, join } from "node:path";
import {
  KNOWN_AGENT_COMMANDS,
  type AgentCommandDetection,
  type AgentsDetectParams,
  type AgentsDetectResult,
} from "@orca/protocol";

/** Only a complete, known thin Mach-O header can establish this narrow negative observation. */
export function machOArchitectureMismatch(header: Buffer, platform: string, arch: string): boolean {
  if (platform !== "darwin" || header.length < 8 || (arch !== "arm64" && arch !== "x64")) return false;
  const magic = header.readUInt32LE(0);
  if (magic !== 0xfeedfacf && magic !== 0xfeedface) return false;
  return header.readUInt32LE(4) !== (arch === "arm64" ? 0x100000c : 0x1000007);
}

export interface DetectEnvironment {
  path: string | undefined;
  pathExt: string | undefined;
  platform: NodeJS.Platform;
  arch: string;
}

const processEnvironment = (): DetectEnvironment => ({
  path: process.env.PATH,
  pathExt: process.env.PATHEXT,
  platform: process.platform,
  arch: process.arch,
});

/** Where `command` could be, in lookup order: at most 64 `PATH` entries, each with Windows' extensions. */
function candidates(command: string, env: DetectEnvironment): string[] | undefined {
  if (isAbsolute(command)) return [command];
  if (/[\\/]/.test(command)) return undefined;
  const extensions =
    env.platform === "win32" ? ["", ...(env.pathExt ?? ".COM;.EXE;.BAT;.CMD").split(";").filter(Boolean)] : [""];
  return (env.path ?? "")
    .split(delimiter)
    .filter((dir) => dir !== "" && isAbsolute(dir))
    .slice(0, 64)
    .flatMap((dir) => extensions.map((extension) => join(dir, command + extension)));
}

/** One candidate: `found`, `architecture`, `missing` (nothing there) or `unavailable` (could not be read). */
async function inspect(path: string, env: DetectEnvironment): Promise<AgentCommandDetection["state"]> {
  try {
    await access(path, env.platform === "win32" ? constants.F_OK : constants.X_OK);
    const real = await realpath(path);
    if (!(await lstat(real)).isFile()) return "unavailable";
    const file = await open(real, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0) | (constants.O_NONBLOCK ?? 0));
    try {
      if (!(await file.stat()).isFile()) return "unavailable";
      const header = Buffer.alloc(8);
      const { bytesRead } = await file.read(header, 0, 8, 0);
      if (bytesRead < 4) return "unavailable";
      return machOArchitectureMismatch(header.subarray(0, bytesRead), env.platform, env.arch)
        ? "architecture"
        : "found";
    } finally {
      await file.close();
    }
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    return code === "ENOENT" || code === "ENOTDIR" ? "missing" : "unavailable";
  }
}

/** Look for one command. The first usable candidate wins; a candidate that could not be read keeps it `unavailable`. */
export async function detectAgentCommand(
  command: string,
  env: DetectEnvironment = processEnvironment(),
): Promise<AgentCommandDetection> {
  const paths = candidates(command, env);
  if (!paths) return { command, state: "unavailable" };
  let state: AgentCommandDetection["state"] = "missing";
  for (const path of paths) {
    const found = await inspect(path, env);
    if (found === "found" || found === "architecture") return { command, state: found, path };
    if (found === "unavailable") state = "unavailable";
  }
  return { command, state };
}

export async function detectAgentCommands(
  params: AgentsDetectParams,
  env: DetectEnvironment = processEnvironment(),
  now: () => Date = () => new Date(),
): Promise<AgentsDetectResult> {
  const commands = params.commands ?? KNOWN_AGENT_COMMANDS;
  const detected: AgentCommandDetection[] = [];
  // One after another: at most 32 commands, and a look-up is a handful of stats each.
  for (const command of commands) detected.push(await detectAgentCommand(command, env));
  return { host: { platform: env.platform, arch: env.arch }, commands: detected, asOf: now().toISOString() };
}
