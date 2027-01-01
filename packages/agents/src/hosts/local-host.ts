/** LocalHost - runs ACP agents as child processes of this one, against the local filesystem. */
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { constants } from "node:fs";
import { mkdir, open, readFile, rename, rm, writeFile, access } from "node:fs/promises";
import { dirname, join } from "node:path";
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
  HostFileTooLarge,
  markHostFileMissing,
  wrapAgentProcess,
  type AgentHost,
  type ReadBytesOptions,
  type AgentProcessHandle,
  type ExecResult,
  type HostFileSystem,
  type SpawnAgentOptions,
  type WriteBytesSource,
} from "../host.js";
import { readBound, writeBound, writeCompatibility } from "../owned-fs-io.js";
import { untilAborted } from "./until-aborted.js";
import { workspaceChanges } from "../workspace-changes.js";
import { lookAtWorkspaceFiles } from "../workspace-look.js";
import { copyWorkspaceFile } from "../workspace-read.js";

const exists = (p: string): Promise<boolean> =>
  access(p).then(
    () => true,
    () => false,
  );

/** `e`, marked as a missing file when opening `p` itself said there is nothing there. */
function openFailure(e: unknown, p: string): unknown {
  const err = e as NodeJS.ErrnoException;
  return err.code === "ENOENT" && err.syscall === "open" && err.path === p ? markHostFileMissing(err) : e;
}

/**
 * Every byte of `p`, from one open file (#2535). Its size decides the limit and the one buffer;
 * a byte past it, or an end before it, means the file changed under the read. Opened without
 * waiting, so a FIFO at the path is refused as not an ordinary file instead of holding the read.
 */
async function readLocalBytes(p: string, { maxBytes, signal }: ReadBytesOptions): Promise<Uint8Array> {
  const flags = constants.O_RDONLY | (constants.O_NONBLOCK ?? 0) | (constants.O_NOCTTY ?? 0);
  const handle = await open(p, flags).catch((e: unknown) => {
    throw openFailure(e, p);
  });
  try {
    const stats = await handle.stat();
    if (!stats.isFile()) throw new Error(`cannot read ${p}: it is not an ordinary file`);
    if (stats.size > maxBytes) throw new HostFileTooLarge(maxBytes, stats.size);
    const buffer = Buffer.alloc(stats.size + 1);
    let filled = 0;
    while (filled < buffer.length) {
      signal?.throwIfAborted();
      const { bytesRead } = await handle.read(buffer, filled, buffer.length - filled, filled);
      if (bytesRead === 0) break;
      filled += bytesRead;
    }
    if (filled !== stats.size) throw new Error(`cannot read ${p}: the file changed while it was read`);
    return buffer.subarray(0, filled);
  } finally {
    await handle.close();
  }
}

/** `HostFileSystem.writeFileBytes` here: staged beside the target, flushed, then renamed onto it. */
async function writeLocalBytes(p: string, { size, pieces, signal }: WriteBytesSource): Promise<void> {
  signal?.throwIfAborted();
  await mkdir(dirname(p), { recursive: true });
  const staging = join(dirname(p), `.orrery-${randomBytes(12).toString("hex")}.part`);
  const handle = await open(staging, "wx", 0o600);
  try {
    let written = 0;
    try {
      for await (const piece of pieces) {
        signal?.throwIfAborted();
        written += piece.byteLength;
        if (written > size) throw new Error(`more than the ${size} bytes of the file came`);
        await handle.writeFile(piece);
      }
      if (written !== size) throw new Error(`got ${written} of the ${size} bytes of the file`);
      await handle.sync();
    } finally {
      await handle.close();
    }
    await rename(staging, p);
  } catch (error) {
    await rm(staging, { force: true }).catch(() => undefined);
    throw error;
  }
}

export const localFileSystem: HostFileSystem = {
  readFile: async (p) => {
    try {
      return await readFile(p, "utf8");
    } catch (e) {
      throw openFailure(e, p);
    }
  },
  readFileBytes: (p, options) => untilAborted(options.signal, () => readLocalBytes(p, options)),
  writeFile: async (p, c) => {
    await mkdir(join(p, ".."), { recursive: true });
    await writeFile(p, c, "utf8");
  },
  writeFileBytes: writeLocalBytes,
  exists,
  // Local stats are cheap; there is nothing to batch beyond issuing them together.
  existsMany: (paths) => Promise.all(paths.map(exists)),
  mkdirp: async (p) => {
    await mkdir(p, { recursive: true });
  },
  bound: { read: readBound, write: writeBound, writeCompatibility },
  workspace: {
    copy: (request, write) => copyWorkspaceFile(request, write),
    look: (request) => lookAtWorkspaceFiles(request),
    changes: (request, name) => workspaceChanges(request, name),
  },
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
