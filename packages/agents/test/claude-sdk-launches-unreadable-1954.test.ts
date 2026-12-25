/**
 * A failed read is not proof that a process is gone (#1953, #1954): what a stop confirms and what the
 * sweep after a crash does while `/proc` or a record cannot be read. The processes are real; only the
 * named reads fail, with EMFILE, as when the daemon has no file descriptor left. Linux only, as the code is.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, readlinkSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { silentLogger } from "@orrery/core";
import { confirmClaudeSdkStopped } from "../src/claude-sdk/host-grants.js";
import { claudeLaunchProcesses, recordClaudeLaunch, stopLeftClaudeCode } from "../src/claude-sdk/launches.js";
import { ownedClaudeProcess } from "../src/claude-sdk/process.js";
import { CLAUDE_SDK_LAUNCH_VARIABLE } from "../src/claude-sdk/remote.js";

/** The paths whose reads fail now. */
const failing = vi.hoisted(() => new Set<string>());
vi.mock("node:fs", async (original) => {
  const fs = await original<typeof import("node:fs")>();
  const guarded =
    <A extends unknown[], R>(read: (...args: A) => R) =>
    (...args: A): R => {
      if (failing.has(String(args[0]))) throw Object.assign(new Error("EMFILE"), { code: "EMFILE" });
      return read(...args);
    };
  return { ...fs, readFileSync: guarded(fs.readFileSync), readdirSync: guarded(fs.readdirSync) };
});

const TOKEN = "a".repeat(32);
let dir: string;
const children: ChildProcess[] = [];
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "orrery-1954-unreadable-"));
});
afterEach(() => {
  failing.clear();
  for (const child of children.splice(0)) child.kill("SIGKILL");
  rmSync(dir, { recursive: true, force: true });
});

/** A program that only waits, carrying the marker. */
async function waiting(): Promise<ChildProcess> {
  const child = spawn(process.execPath, ["-e", "console.log(1); setInterval(() => {}, 1e6)"], {
    env: { [CLAUDE_SDK_LAUNCH_VARIABLE]: TOKEN },
    stdio: ["ignore", "pipe", "ignore"],
  });
  children.push(child);
  await new Promise((r) => child.stdout.once("data", r));
  return child;
}
const exited = (child: ChildProcess) => child.exitCode !== null || child.signalCode !== null;
const startTime = (pid: number) => {
  const stat = readFileSync(`/proc/${pid}/stat`, "latin1");
  return stat.slice(stat.lastIndexOf(")") + 2).split(" ")[19]!;
};
const file = () => join(dir, `${TOKEN}.json`);
/** A record of `claude`, started by `owner`. */
function record(claude: number, owner: { pid: number; start: string }): void {
  const place = {
    boot: readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim(),
    pidNamespace: readlinkSync("/proc/self/ns/pid"),
  };
  writeFileSync(
    file(),
    JSON.stringify({
      version: 1,
      agentId: "claude",
      ...place,
      claude: { pid: claude, start: startTime(claude) },
      owner,
    }),
  );
}
/** One sweep that must signal nothing, keep the record and say so. */
async function sweepsNothing(claude: ChildProcess): Promise<void> {
  const warn = vi.fn();
  expect(await stopLeftClaudeCode(dir, { ...silentLogger, warn })).toEqual({ stopped: 0, left: 1 });
  expect(warn).toHaveBeenCalledExactlyOnceWith(expect.stringContaining("could not tell"), expect.anything());
  failing.clear();
  expect(readdirSync(dir)).toEqual([`${TOKEN}.json`]);
  expect(exited(claude)).toBe(false);
}

describe.runIf(process.platform === "linux")("an unreadable /proc is unknown, never gone (#1953, #1954)", () => {
  it("signals nothing while the owner cannot be read, whether it runs or not", async () => {
    const claude = await waiting();
    const owner = await waiting();
    record(claude.pid!, { pid: owner.pid!, start: startTime(owner.pid!) });
    failing.add(`/proc/${owner.pid}/stat`);
    await sweepsNothing(claude);
    // Readable again: the owner runs, so Claude Code was never left behind.
    expect(await stopLeftClaudeCode(dir, silentLogger)).toEqual({ stopped: 0, left: 0 });
    expect(exited(claude)).toBe(false);

    const gone = new Promise((r) => owner.once("exit", r));
    owner.kill("SIGKILL");
    await gone;
    failing.add(`/proc/${owner.pid}/stat`);
    await sweepsNothing(claude);
    // The kept record lets the next start stop it.
    expect(await stopLeftClaudeCode(dir, silentLogger)).toEqual({ stopped: 1, left: 0 });
    expect(readdirSync(dir)).toEqual([]);
  });

  it("signals nothing and keeps the record while Claude Code, its marker, the record or the boot cannot be read", async () => {
    const claude = await waiting();
    record(claude.pid!, { pid: process.pid, start: "1" });
    for (const path of [
      `/proc/${claude.pid}/stat`,
      `/proc/${claude.pid}/environ`,
      file(),
      "/proc/sys/kernel/random/boot_id",
    ]) {
      failing.add(path);
      await sweepsNothing(claude);
    }
  });

  it("does not count Claude Code as stopped when its state cannot be read after the signal", async () => {
    const claude = await waiting();
    record(claude.pid!, { pid: process.pid, start: "1" });
    const kill = process.kill.bind(process);
    const spy = vi.spyOn(process, "kill").mockImplementation((pid, signal) => {
      if (signal === "SIGTERM") failing.add(`/proc/${claude.pid}/stat`);
      return kill(pid, signal);
    });
    try {
      expect(await stopLeftClaudeCode(dir, silentLogger)).toEqual({ stopped: 0, left: 1 });
    } finally {
      spy.mockRestore();
    }
    failing.clear();
    expect(readdirSync(dir)).toHaveLength(1);
  });

  it("says that a launch it could not read is not recorded", async () => {
    const claude = await waiting();
    failing.add(`/proc/${claude.pid}/stat`);
    const warn = vi.fn();
    recordClaudeLaunch(dir, { token: TOKEN, pid: claude.pid!, agentId: "claude" }, { ...silentLogger, warn });
    expect(warn).toHaveBeenCalledExactlyOnceWith(expect.stringContaining("could not record"), expect.anything());
    expect(readdirSync(dir)).toEqual([]);
  });

  it("does not confirm a stop from a scan that failed, whole or in part", async () => {
    const proc = ownedClaudeProcess({ agentId: "claude", executable: process.execPath, cwd: dir });
    proc.spawn({
      command: process.execPath,
      args: ["-e", "setInterval(() => {}, 1e6)"],
      env: { PATH: process.env["PATH"] },
      signal: new AbortController().signal,
    });
    proc.killTree();
    await proc.exited;
    expect(proc.probeTree()).toBe("gone");
    const confirmed = () =>
      confirmClaudeSdkStopped({
        pid: proc.pid,
        exited: proc.exited,
        kill: () => proc.killTree(),
        probe: () => proc.probeTree(),
      });

    const other = await waiting();
    for (const path of ["/proc", `/proc/${other.pid}/environ`]) {
      failing.add(path);
      expect(claudeLaunchProcesses("b".repeat(32))).toEqual({ pids: [], complete: false });
      expect(proc.probeTree()).toBe("unknown");
      // The answer a revoked host grant waits for: without it no replacement starts.
      expect(await confirmed()).toBe(false);
      failing.clear();
    }
    expect(await confirmed()).toBe(true);
  });
});
