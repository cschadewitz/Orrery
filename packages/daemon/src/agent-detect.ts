/**
 * `agents.detect` (#1370): whether an agent's command resolves on this daemon's machine.
 *
 * The caller names presets or configured agents, never a path: the daemon turns each into the
 * command it already knows (a preset's default, or the agent's configured `command`), and an id
 * it does not know refuses the whole call before anything is looked at. No path goes back.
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
import { OrreryError } from "@orrery/core";
import {
  AGENT_DETECT_PRESETS,
  AGENT_DETECT_PRESET_IDS,
  type AgentCommandDetection,
  type AgentsDetectParams,
  type AgentsDetectResult,
} from "@orrery/protocol";

type CommandState = Exclude<AgentCommandDetection["state"], "remote">;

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
async function inspect(path: string, env: DetectEnvironment): Promise<CommandState> {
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
): Promise<{ state: CommandState; path?: string }> {
  const paths = command === "" ? undefined : candidates(command, env);
  if (!paths) return { state: "unavailable" };
  let state: CommandState = "missing";
  for (const path of paths) {
    const found = await inspect(path, env);
    if (found === "found" || found === "architecture") return { state: found, path };
    if (found === "unavailable") state = "unavailable";
  }
  return { state };
}

/** A configured agent as the registry knows it: its command, whether it runs here, its literal `env.PATH`. */
export interface DetectableAgent {
  command: string;
  local: boolean;
  path?: string | undefined;
}

type Target =
  { preset: (typeof AGENT_DETECT_PRESET_IDS)[number]; command: string } | { agentId: string; agent: DetectableAgent };

/** Every id resolved to what the daemon already knows, or the call is refused before any look. */
function targets(params: AgentsDetectParams, agent: (id: string) => DetectableAgent | undefined): Target[] {
  const presets = params.presets ?? (params.agents ? [] : AGENT_DETECT_PRESET_IDS);
  const agentIds = params.agents ?? [];
  const unknown = agentIds.filter((id) => agent(id) === undefined);
  if (unknown.length)
    throw new OrreryError(
      "AGENT_NOT_FOUND",
      `agents.detect looks only for configured agents; not configured: ${unknown.map((id) => `'${id}'`).join(", ")}`,
      {
        agents: unknown,
      },
    );
  return [
    ...presets.map((preset) => ({ preset, command: AGENT_DETECT_PRESETS[preset] })),
    ...agentIds.map((agentId) => ({ agentId, agent: agent(agentId)! })),
  ];
}

export async function detectAgentCommands(
  params: AgentsDetectParams,
  agent: (id: string) => DetectableAgent | undefined,
  env: DetectEnvironment = processEnvironment(),
  now: () => Date = () => new Date(),
): Promise<AgentsDetectResult> {
  const detected: AgentCommandDetection[] = [];
  // One after another: at most 39 commands, and a look-up is a handful of stats each.
  for (const target of targets(params, agent)) {
    if ("preset" in target) {
      detected.push({ preset: target.preset, state: (await detectAgentCommand(target.command, env)).state });
    } else if (!target.agent.local) {
      detected.push({ agentId: target.agentId, state: "remote" });
    } else {
      const agentEnv = target.agent.path === undefined ? env : { ...env, path: target.agent.path };
      detected.push({
        agentId: target.agentId,
        state: (await detectAgentCommand(target.agent.command, agentEnv)).state,
      });
    }
  }
  return { host: { platform: env.platform, arch: env.arch }, commands: detected, asOf: now().toISOString() };
}
