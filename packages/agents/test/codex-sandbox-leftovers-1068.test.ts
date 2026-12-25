/**
 * Which directories `clearCodexSandboxLeftovers` removes from a workspace (#1068), against a
 * registry written here the way Codex 0.180.0's sandbox helper writes its own. That the real
 * helper leaves the directories and writes that registry is the real-Codex suite's to show
 * (`packages/cli/test/codex-sandbox-leftovers-real-1068.test.ts`).
 */
import { spawn, type ChildProcess } from "node:child_process";
import { mkdir, mkdtemp, readdir, realpath, rm, stat, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { beforeEach, describe, expect, it } from "vitest";
import { silentLogger, type Logger } from "@orrery/core";
import { clearCodexSandboxLeftovers, LocalHost, type AgentHost } from "../src/index.js";

/** A process id no process has: above the kernel's highest `pid_max`. */
const GONE = 2 ** 22 + 7;

const fnv = (path: string): string => {
  let hash = 0xcbf29ce484222325n;
  for (const byte of Buffer.from(path)) hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  return hash.toString(16).padStart(16, "0");
};

describe.skipIf(process.platform !== "linux")("directories a killed Codex sandbox left (#1068)", () => {
  const host = new LocalHost({ id: "local", type: "local" });
  let parent: string;
  let registry: string;
  let workspace: string;

  beforeEach(async () => {
    parent = await realpath(await mkdtemp(join(tmpdir(), "orrery-1068-")));
    registry = join(parent, `codex-bwrap-synthetic-mount-targets-${process.getuid!()}`);
    // Bytes above ASCII, a space and a quote: the path is hashed as bytes and passed through a shell.
    workspace = join(parent, "wörk 'space");
    await mkdir(registry);
    await mkdir(workspace);
    await writeFile(join(registry, "lock"), "");
    return () => rm(parent, { recursive: true, force: true });
  });

  const entryOf = async (name: string) => {
    const [dir, leaf] = [await stat(workspace), await stat(join(workspace, name))];
    return join(registry, `object-${dir.dev}-${dir.ino}-${leaf.dev}-${leaf.ino}`);
  };
  /** A directory as the helper makes it, used by the process `pid`. */
  const made = async (name: string, pid = GONE, as = name) => {
    await mkdir(join(workspace, name));
    const entry = await entryOf(name);
    await mkdir(entry);
    await writeFile(join(entry, "name"), as);
    await writeFile(join(entry, String(pid)), "synthetic\n");
    return entry;
  };
  const clear = (logger: Logger = silentLogger, on: AgentHost = host) =>
    clearCodexSandboxLeftovers(on, workspace, logger, parent);
  const left = async () => (await readdir(workspace)).sort();

  it("removes the ones Codex made and no process uses", async () => {
    for (const name of [".agents", ".aws", ".codex", ".git"]) await made(name);
    expect(await clear()).toEqual([".agents", ".aws", ".codex", ".git"]);
    expect(await left()).toEqual([]);
  });

  it("keeps an empty directory Codex has no record of making", async () => {
    await mkdir(join(workspace, ".git"));
    // A record for another directory that had the name before.
    const other = join(registry, "object-1-2-3-4");
    await mkdir(other);
    await writeFile(join(other, "name"), ".git");
    expect(await clear()).toEqual([]);
    expect(await left()).toEqual([".git"]);
  });

  it("keeps one that holds something, one recorded under another name, and one behind a link", async () => {
    await made(".git");
    await writeFile(join(workspace, ".git", "HEAD"), "ref: refs/heads/main\n");
    await made(".codex", GONE, ".Codex");
    await mkdir(join(parent, "elsewhere"));
    await symlink(join(parent, "elsewhere"), join(workspace, ".aws"));
    await made("node_modules");
    expect(await clear()).toEqual([]);
    expect(await left()).toEqual([".aws", ".codex", ".git", "node_modules"]);
  });

  it("keeps one a sandbox still running uses, whether it made the directory or found it there", async () => {
    await made(".git", process.pid);
    await made(".codex");
    const borrowed = join(registry, fnv(join(workspace, ".codex")));
    await mkdir(borrowed);
    await writeFile(join(borrowed, String(process.pid)), "existing\n");
    await made(".aws");
    expect(await clear()).toEqual([".aws"]);
    expect(await left()).toEqual([".codex", ".git"]);
  });

  it("leaves everything while another holds Codex's registry lock, and says so", async () => {
    await made(".git");
    const warned: string[] = [];
    const logger: Logger = { ...silentLogger, warn: (message) => void warned.push(message), child: () => logger };
    const holder: ChildProcess = spawn("flock", [join(registry, "lock"), "sh", "-c", "echo held; exec sleep 30"], {
      stdio: ["ignore", "pipe", "ignore"],
    });
    try {
      await new Promise((resolve) => holder.stdout!.once("data", resolve));
      expect(await clear(logger)).toEqual([]);
    } finally {
      holder.kill();
    }
    expect(warned).toHaveLength(1);
    expect(await left()).toEqual([".git"]);
  }, 20_000);

  it("does nothing without a registry of this user's, and never throws", async () => {
    await made(".git");
    await rm(join(registry, "lock"));
    expect(await clear()).toEqual([]);
    await rm(registry, { recursive: true });
    await symlink(parent, registry);
    expect(await clear()).toEqual([]);
    const failing = Object.assign(new LocalHost({ id: "local", type: "local" }), {
      exec: () => Promise.reject(new Error("no shell")),
    }) as AgentHost;
    expect(await clear(silentLogger, failing)).toEqual([]);
    expect(await left()).toEqual([".git"]);
  });
});
