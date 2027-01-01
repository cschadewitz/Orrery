/**
 * Which directories `clearCodexSandboxLeftovers` removes from a workspace (#1068), against a
 * registry written here the way Codex 0.180.0's sandbox helper writes its own. That the real
 * helper leaves the directories and writes that registry is the real-Codex suite's to show
 * (`packages/cli/test/codex-sandbox-leftovers-real-1068.test.ts`).
 */
import { spawn } from "node:child_process";
import {
  link,
  mkdir,
  mkdtemp,
  readdir,
  realpath,
  rename,
  rm,
  rmdir,
  stat,
  symlink,
  utimes,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { beforeEach, describe, expect, it } from "vitest";
import { silentLogger, type Logger } from "@orrery/core";
import { clearCodexSandboxLeftovers, LocalHost, shellQuote, type AgentHost } from "../src/index.js";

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
  /** A directory as the helper makes it, the maker's one marker in both entries. */
  const made = async (name: string, as = name, pid = GONE) => {
    await mkdir(join(workspace, name));
    const entry = await entryOf(name);
    await mkdir(entry, { recursive: true });
    await writeFile(join(entry, "name"), as);
    const byPath = join(registry, fnv(join(workspace, name)));
    await mkdir(byPath, { recursive: true });
    await writeFile(join(byPath, String(pid)), "synthetic\n");
    await link(join(byPath, String(pid)), join(entry, String(pid)));
    return entry;
  };
  /** Marks the directory as used by a later helper that found it there, which holds no lock. */
  const borrowed = (name: string, pid: number) =>
    writeFile(join(registry, fnv(join(workspace, name)), String(pid)), "existing\n");
  /** A process that holds the lock of `file`, until the answer is called. */
  const holding = async (file: string) => {
    const holder = spawn("flock", [file, "sh", "-c", "echo held; read -r _"], { stdio: ["pipe", "pipe", "ignore"] });
    await new Promise((resolve) => holder.stdout.once("data", resolve));
    return () => holder.stdin.end();
  };
  /**
   * This machine, where the script finds `body` in place of the program `name`: how a test acts
   * between two of its steps. `"$REAL"` is the program itself, `"$COUNT"` says which call it is.
   */
  const shimmed = async (name: string, body: string): Promise<AgentHost> => {
    const bin = join(parent, "bin");
    await mkdir(bin, { recursive: true });
    const head = `#!/bin/bash\nREAL="$(PATH="\${PATH#*:}" command -v ${name})"; calls="$0.calls"; echo >>"$calls"; COUNT="$(wc -l <"$calls")"\n`;
    await writeFile(join(bin, name), `${head}${body}\n`, { mode: 0o755 });
    return Object.assign(new LocalHost({ id: "local", type: "local" }), {
      exec: (command: string, options: Parameters<AgentHost["exec"]>[1]) =>
        host.exec(`PATH=${shellQuote(bin)}:"$PATH" ${command}`, options),
    });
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
    await made(".codex", ".Codex");
    await mkdir(join(parent, "elsewhere"));
    await symlink(join(parent, "elsewhere"), join(workspace, ".aws"));
    await made("node_modules");
    expect(await clear()).toEqual([]);
    expect(await left()).toEqual([".aws", ".codex", ".git", "node_modules"]);
  });

  it("removes the next one of a name too, though the markers of the last one are still there", async () => {
    await made(".git");
    expect(await clear()).toEqual([".git"]);
    await made(".git", ".git", GONE + 1);
    expect(await clear()).toEqual([".git"]);
    expect(await left()).toEqual([]);
  });

  it("keeps one whose maker still runs, by its lock and not its process id", async () => {
    const release = await holding(join(await made(".git"), String(GONE)));
    await made(".aws");
    try {
      expect(await clear()).toEqual([".aws"]);
    } finally {
      release();
    }
    expect(await left()).toEqual([".git"]);
  });

  it("keeps one that a later helper found there, whether that one seems to run or not", async () => {
    await made(".codex");
    await borrowed(".codex", process.pid);
    await made(".git");
    await borrowed(".git", GONE + 1);
    expect(await clear()).toEqual([]);
    expect(await left()).toEqual([".codex", ".git"]);
  });

  it("keeps one with the marker of an older helper, which holds no lock on it", async () => {
    await made(".git");
    await writeFile(join(registry, fnv(join(workspace, ".git")), String(GONE + 1)), "synthetic\n");
    expect(await clear()).toEqual([]);
    expect(await left()).toEqual([".git"]);
  });

  it("keeps a later directory that got the inode number of one Codex made", async () => {
    const entry = await made(".git");
    await rmdir(join(workspace, ".git"));
    await new Promise((resolve) => setTimeout(resolve, 20));
    await mkdir(join(workspace, ".git"));
    // Whatever number the file system gave it, the old record is now this directory's by number.
    if (entry !== (await entryOf(".git"))) await rename(entry, await entryOf(".git"));
    // A record written long after the directory was born is not about its making either.
    const late = await made(".aws");
    const later = new Date(Date.now() + 60_000);
    await utimes(join(late, "name"), later, later);
    expect(await clear()).toEqual([]);
    expect(await left()).toEqual([".aws", ".git"]);
  });

  it("removes nothing where the file system does not say when a directory was born", async () => {
    await made(".git");
    const ageless = await shimmed("stat", `case "$*" in *%W*) echo "0 -" ;; *) exec "$REAL" "$@" ;; esac`);
    expect(await clear(silentLogger, ageless)).toEqual([]);
    expect(await left()).toEqual([".git"]);
  });

  it("keeps a directory that took the place of Codex's after it was checked", async () => {
    await made(".git");
    // As the script looks for users of the directory it has opened.
    const swap = `[ "$COUNT" != 2 ] || { rmdir .git && mkdir .git; }; exec "$REAL" "$@"`;
    expect(await clear(silentLogger, await shimmed("flock", swap))).toEqual([]);
    expect(await left()).toEqual([".git"]);
  });

  it("never touches one with something in it, though it was empty until the last moment", async () => {
    await made(".git");
    const fill = `: >.git/HEAD; exec "$REAL" "$@"`;
    expect(await clear(silentLogger, await shimmed("rmdir", fill))).toEqual([]);
    expect(await left()).toEqual([".git"]);
    expect(await readdir(join(workspace, ".git"))).toEqual(["HEAD"]);
  });

  it("keeps one whose use it cannot rule out", async () => {
    // An unknown marker, and an entry that is a link.
    await writeFile(join(await made(".aws"), "unknown"), "");
    await made(".codex");
    const byPath = join(registry, fnv(join(workspace, ".codex")));
    await rename(byPath, join(registry, "elsewhere"));
    await symlink(join(registry, "elsewhere"), byPath);
    expect(await clear()).toEqual([]);
    // A marker that cannot be read.
    await made(".git");
    const blind = await shimmed("cat", `case "$*" in */${GONE}) exit 1 ;; *) exec "$REAL" "$@" ;; esac`);
    expect(await clear(silentLogger, blind)).toEqual([]);
    expect(await left()).toEqual([".aws", ".codex", ".git"]);
  });

  it("leaves everything while another holds Codex's registry lock, and says so", async () => {
    await made(".git");
    const warned: string[] = [];
    const logger: Logger = { ...silentLogger, warn: (message) => void warned.push(message), child: () => logger };
    const release = await holding(join(registry, "lock"));
    try {
      expect(await clear(logger)).toEqual([]);
    } finally {
      release();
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
