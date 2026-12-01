/** Local executable availability only: no shell, agent handshake, sign-in, version probe or provider operation. */
import { constants } from "node:fs";
import { access, lstat, open, realpath } from "node:fs/promises";
import { delimiter, isAbsolute, join, win32 } from "node:path";
import type { FirstRunAgentCheck } from "../../first-run-contract.js";
/** Configured basename is a routing hint, never executable/artifact/source correspondence. */
function configuredRoute(
  command: string,
  args: readonly string[] = [],
): FirstRunAgentCheck["evidence"]["configuredRoute"] {
  const name = win32.basename(command).replace(/\.exe$/i, "");
  if (name === "claude-code-acp") return "claude-code-acp-candidate";
  if (name === "codex-acp") return "codex-acp-candidate";
  if (name.toLowerCase() === "copilot") return "copilot-cli-acp-candidate";
  if (name.toLowerCase() === "cline") return "cline-acp-candidate";
  // OpenCode is one executable; only its `acp` subcommand speaks ACP (#710).
  if (name === "opencode" && args[0] === "acp") return "opencode-acp-candidate";
  return "unverified";
}
/** Only a complete known thin Mach-O header can establish this narrow negative observation. */
export function machOArchitectureMismatch(header: Buffer, platform: string, arch: string): boolean {
  if (platform !== "darwin" || header.length < 8 || (arch !== "arm64" && arch !== "x64")) return false;
  const magic = header.readUInt32LE(0);
  if (magic !== 0xfeedfacf && magic !== 0xfeedface) return false;
  const cpu = header.readUInt32LE(4);
  return cpu !== (arch === "arm64" ? 0x100000c : 0x1000007);
}
/**
 * Where `command` resolves on this computer, as the first-run check sees it: an absolute path
 * as given, a bare name through `PATH` (the first 64 absolute entries), anything else nowhere.
 * Reads at most a file's first eight bytes; never runs it.
 */
export async function locateLocalCommand(
  command: string,
  pathVariable: string | undefined = process.env.PATH,
): Promise<{ state: FirstRunAgentCheck["state"]; path?: string }> {
  const candidates = isAbsolute(command)
    ? [command]
    : command.includes("/") || command.includes("\\")
      ? []
      : (pathVariable ?? "")
          .split(delimiter)
          .filter(isAbsolute)
          .slice(0, 64)
          .map((path) => join(path, command));
  let state: FirstRunAgentCheck["state"] = "missing";
  for (const candidate of candidates) {
    try {
      await access(candidate, constants.X_OK);
      const path = await realpath(candidate);
      if (!(await lstat(path)).isFile()) {
        state = "unavailable";
        continue;
      }
      const file = await open(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
      try {
        const info = await file.stat();
        if (!info.isFile()) {
          state = "unavailable";
          continue;
        }
        const header = Buffer.alloc(8);
        const { bytesRead } = await file.read(header, 0, 8, 0);
        if (bytesRead < 4) {
          state = "unavailable";
          continue;
        }
        if (machOArchitectureMismatch(header.subarray(0, bytesRead), process.platform, process.arch))
          return { state: "architecture", path: candidate };
        return { state: "handshake-required", path: candidate };
      } finally {
        await file.close();
      }
    } catch (error) {
      if (!(typeof error === "object" && error !== null && "code" in error && error.code === "ENOENT"))
        state = "unavailable";
    }
  }
  return { state };
}
export async function inspectLocalTool(agent: {
  id: string;
  command: string;
  args?: readonly string[];
  env: Record<string, string>;
}): Promise<FirstRunAgentCheck> {
  const { state } = await locateLocalCommand(agent.command, agent.env.PATH ?? process.env.PATH);
  return {
    agentId: agent.id,
    state,
    evidence: {
      configuredRoute: configuredRoute(agent.command, agent.args),
      support: "unknown",
      version: "unknown",
      architecture: state === "architecture" ? "mismatch" : "unknown",
      acp: "not-checked",
      signIn: "unknown",
      exactCommand: "unsupported",
    },
  };
}
