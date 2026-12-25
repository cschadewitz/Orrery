/** LocalHost - runs ACP agents as child processes of this one, against the local filesystem. */
import { spawn } from "node:child_process";
import { mkdir, readFile, writeFile, access } from "node:fs/promises";
import { join } from "node:path";
import {
  OrreryError,
  literalEnv,
  type AgentSpec,
  type LocalHost as LocalHostSpec,
  type SecretSource,
} from "@orrery/core";
import { secretText, sourceMissing, sourceNotText, trimSecret, withoutWithheld } from "../secrets.js";
import {
  collectChildProcess,
  markHostFileMissing,
  wrapAgentProcess,
  type AgentHost,
  type AgentProcessHandle,
  type ExecResult,
  type HostFileSystem,
  type SpawnAgentOptions,
} from "../host.js";
import { readBound, writeBound, writeCompatibility } from "../owned-fs-io.js";
import { copyWorkspaceFile } from "../workspace-read.js";

const exists = (p: string): Promise<boolean> =>
  access(p).then(
    () => true,
    () => false,
  );

export const localFileSystem: HostFileSystem = {
  readFile: async (p) => {
    try {
      return await readFile(p, "utf8");
    } catch (e) {
      // Opening the path itself said there is nothing there.
      const err = e as NodeJS.ErrnoException;
      if (err.code === "ENOENT" && err.syscall === "open" && err.path === p) throw markHostFileMissing(err);
      throw e;
    }
  },
  writeFile: async (p, c) => {
    await mkdir(join(p, ".."), { recursive: true });
    await writeFile(p, c, "utf8");
  },
  exists,
  // Local stats are cheap; there is nothing to batch beyond issuing them together.
  existsMany: (paths) => Promise.all(paths.map(exists)),
  mkdirp: async (p) => {
    await mkdir(p, { recursive: true });
  },
  bound: { read: readBound, write: writeBound, writeCompatibility },
  workspace: { copy: (request, write) => copyWorkspaceFile(request, write) },
};

/** Runs agents as child processes on this machine. */
export class LocalHost implements AgentHost {
  readonly fs = { ...localFileSystem };
  constructor(readonly spec: LocalHostSpec) {}
  get id(): string {
    return this.spec.id;
  }
  joinPath(...parts: string[]): string {
    return join(...parts);
  }

  readonly deliversSecrets = true;

  async spawnAgent(agent: AgentSpec, options: SpawnAgentOptions): Promise<AgentProcessHandle> {
    // Secrets (#336) are read here, immediately before the spawn, and only reach the child
    // through the variables its references name: every variable a secret on this host is
    // read from is removed from what it inherits.
    const values = new Map<string, string>();
    const secretEnv: Record<string, string> = {};
    for (const d of options.secrets ?? []) {
      const value = await readLocalSecret(d.id, d.source, this.id);
      values.set(d.id, value);
      for (const name of d.env) secretEnv[name] = value;
    }
    const child = spawn(agent.command, agent.args, {
      cwd: options.cwd,
      env: {
        ...withoutWithheld(process.env, options.withheldEnv),
        ...literalEnv(agent.env),
        ...(options.env ?? {}),
        ...secretEnv,
      },
      stdio: ["pipe", "pipe", "pipe"],
    });
    const handle = await wrapAgentProcess(child, {
      onSpawnError: (e) =>
        new OrreryError(
          "AGENT_TRANSPORT",
          `cannot spawn agent '${agent.id}' (${agent.command}): ${e.message}`,
          { agentId: agent.id },
          { cause: e },
        ),
    });
    if (values.size) handle.secretValues = values;
    return handle;
  }

  exec(command: string, options: { cwd?: string; stdin?: string; timeoutMs?: number } = {}): Promise<ExecResult> {
    const child = spawn(command, {
      ...(options.cwd ? { cwd: options.cwd } : {}),
      shell: true,
      stdio: ["pipe", "pipe", "pipe"],
    });
    return collectChildProcess(child, options);
  }
}

/**
 * Read one secret on this machine (#336): the daemon's own environment, or a file. The error
 * for a missing or non-text value names where it was looked for, never a value.
 */
export async function readLocalSecret(id: string, source: SecretSource, hostId: string): Promise<string> {
  if (source.provider === "env") {
    const value = process.env[source.name];
    if (value === undefined || value === "") throw sourceMissing(id, source, hostId);
    return value;
  }
  let bytes: Buffer;
  try {
    bytes = await readFile(source.path);
  } catch {
    throw sourceMissing(id, source, hostId);
  }
  const text = secretText(bytes);
  if (text === undefined) throw sourceNotText(id, source, hostId);
  const value = trimSecret(text);
  if (value === "") throw sourceMissing(id, source, hostId);
  return value;
}
