/**
 * Which directories `clearCodexSandboxLeftovers` removes from a workspace (#1068), against a
 * registry written here the way Codex 0.180.0's sandbox helper writes its own. That the real
 * helper leaves the directories and writes that registry is the real-Codex suite's to show
 * (`packages/cli/test/codex-sandbox-leftovers-real-1068.test.ts`).
 */
import { spawn, type ChildProcess } from "node:child_process";
import {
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
  /** A directory as the helper makes it, used by the process `pid`. */
  const made = async (name: string, pid = GONE, as = name) => {
    await mkdir(join(workspace, name));
    const entry = await entryOf(name);
    await mkdir(entry);
    await writeFile(join(entry, "name"), as);
    await writeFile(join(entry, String(pid)), "synthetic\n");
    return entry;
  };
  /** Marks the directory as used by a helper that found it there, in the entry by its path. */
  const borrowed = async (name: string, pid: number) => {
    const entry = join(registry, fnv(join(workspace, name)));
    await mkdir(entry);
    await writeFile(join(entry, String(pid)), "existing\n");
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
    await borrowed(".codex", process.pid);
    await made(".aws");
    expect(await clear()).toEqual([".aws"]);
    expect(await left()).toEqual([".codex", ".git"]);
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

  it("keeps a directory that took the place of Codex's between the check and the removal", async () => {
    await made(".git");
    // The last moment there is: as the script moves what it has just checked.
    const swap = `[ "$COUNT" != 1 ] || { rmdir .git && mkdir .git; }; exec "$REAL" "$@"`;
    expect(await clear(silentLogger, await shimmed("mv", swap))).toEqual([]);
    expect(await left()).toEqual([".git"]);
  });

  it("keeps both when yet another takes the name before the replacement is put back, and says where", async () => {
    await made(".git");
    const swap = `case "$COUNT" in 1) rmdir .git && mkdir .git ;; 2) mkdir .git && : >.git/HEAD ;; esac; exec "$REAL" "$@"`;
    const warned: unknown[] = [];
    const logger: Logger = { ...silentLogger, warn: (_, fields) => void warned.push(fields), child: () => logger };
    expect(await clear(logger, await shimmed("mv", swap))).toEqual([]);
    const [git, held] = await left();
    expect(git).toBe(".git");
    expect(await readdir(join(workspace, ".git"))).toEqual(["HEAD"]);
    expect(await readdir(join(workspace, held!))).toEqual([".git"]);
    expect(warned).toEqual([{ held: [`./${held}/.git`] }]);
  });

  it("puts back a directory that got something in it meanwhile", async () => {
    await made(".git");
    const fill = `[ "$COUNT" != 1 ] || : >.git/HEAD; exec "$REAL" "$@"`;
    expect(await clear(silentLogger, await shimmed("mv", fill))).toEqual([]);
    expect(await left()).toEqual([".git"]);
    expect(await readdir(join(workspace, ".git"))).toEqual(["HEAD"]);
  });

  it("keeps one whose maker holds its marker's lock, though its process id is nobody's here", async () => {
    const marker = join(await made(".git"), String(GONE));
    const holder = spawn("flock", [marker, "sh", "-c", "echo held; read -r _"], {
      stdio: ["pipe", "pipe", "ignore"],
    });
    try {
      await new Promise((resolve) => holder.stdout.once("data", resolve));
      expect(await clear()).toEqual([]);
    } finally {
      holder.stdin.end();
    }
    expect(await left()).toEqual([".git"]);
  });

  it("keeps one whose use it cannot rule out: an unreadable process, an unknown marker, a link", async () => {
    await made(".git", process.pid);
    await writeFile(join(await made(".aws"), "unknown"), "");
    await made(".codex");
    await symlink(registry, join(registry, fnv(join(workspace, ".codex"))));
    const blind = await shimmed("cat", `case "$*" in /proc/*) exit 1 ;; *) exec "$REAL" "$@" ;; esac`);
    expect(await clear(silentLogger, blind)).toEqual([]);
    expect(await left()).toEqual([".aws", ".codex", ".git"]);
  });

  it("believes that a marker without a lock is a dead process's only where every process is seen", async () => {
    await made(".git");
    await borrowed(".git", GONE);
    const from = (ns: string) => shimmed("readlink", `echo "pid:[${ns}]"`);
    expect(await clear(silentLogger, await from("4026532000"))).toEqual([]);
    const first = await from("4026531836");
    // A container's process: another id out here, the marker's id in there.
    await shimmed("cat", `case "$*" in */status*) printf 'NSpid:\\t10\\t${GONE}\\n' ;; *) exec "$REAL" "$@" ;; esac`);
    expect(await clear(silentLogger, first)).toEqual([]);
    expect(await left()).toEqual([".git"]);
    await rm(join(parent, "bin", "cat"));
    expect(await clear(silentLogger, first)).toEqual([".git"]);
    expect(await left()).toEqual([]);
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
