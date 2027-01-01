/**
 * A failed read is not proof that a process is gone (#1953, #1954): what a stop confirms and what the
 * sweep after a crash does while `/proc` or a record cannot be read. The processes are real; only the
 * named reads fail: with EMFILE, as when the daemon has no file descriptor left, or with EACCES, as for a
 * process Orrery is not permitted to read. Linux only, as the code is.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, readlinkSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { silentLogger } from "@orrery/core";
import { confirmClaudeSdkStopped } from "../src/claude-sdk/host-grants.js";
import { claudeLaunchProcesses, recordClaudeLaunch, stopLeftClaudeCode } from "../src/claude-sdk/launches.js";
import { ownedClaudeProcess, type OwnedClaudeProcess } from "../src/claude-sdk/process.js";
import { CLAUDE_SDK_LAUNCH_VARIABLE } from "../src/claude-sdk/remote.js";

/** The paths whose reads fail now, and with what. */
const failing = vi.hoisted(() => new Map<string, string>());
const fail = (path: string, code = "EMFILE") => failing.set(path, code);
/** What `/proc` lists instead, for one that hides processes. */
const listed = vi.hoisted(() => ({ proc: undefined as string[] | undefined }));
vi.mock("node:fs", async (original) => {
  const fs = await original<typeof import("node:fs")>();
  const guarded =
    <A extends unknown[], R>(read: (...args: A) => R) =>
    (...args: A): R => {
      const code = failing.get(String(args[0]));
      if (code) throw Object.assign(new Error(code), { code });
      if (args[0] === "/proc" && listed.proc) return listed.proc as R;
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
  listed.proc = undefined;
  for (const child of children.splice(0)) child.kill("SIGKILL");
  rmSync(dir, { recursive: true, force: true });
});

/** A program that only waits, carrying the marker. */
async function waiting(token = TOKEN): Promise<ChildProcess> {
  const child = spawn(process.execPath, ["-e", "console.log(1); setInterval(() => {}, 1e6)"], {
    env: { [CLAUDE_SDK_LAUNCH_VARIABLE]: token },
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

/**
 * Whether the launch is seen to be gone, and its stop confirmed, before long. One look can answer
 * `unknown`: other test files start and end processes meanwhile, and a list during which one exited is
 * read again, ten times at most. What only these tests make unreadable stays so, however often one looks.
 */
async function seenGone(launch: { proc: OwnedClaudeProcess; confirmed: () => Promise<boolean> }): Promise<void> {
  const often = { timeout: 15_000, interval: 10 };
  await vi.waitFor(() => expect(launch.proc.probeTree()).toBe("gone"), often);
  await vi.waitFor(async () => expect(await launch.confirmed()).toBe(true), often);
}

describe.runIf(process.platform === "linux")("an unreadable /proc is unknown, never gone (#1953, #1954)", () => {
  it("signals nothing while the owner cannot be read, whether it runs or not", async () => {
    const claude = await waiting();
    const owner = await waiting();
    record(claude.pid!, { pid: owner.pid!, start: startTime(owner.pid!) });
    fail(`/proc/${owner.pid}/stat`);
    await sweepsNothing(claude);
    // Readable again: the owner runs, so Claude Code was never left behind.
    expect(await stopLeftClaudeCode(dir, silentLogger)).toEqual({ stopped: 0, left: 0 });
    expect(exited(claude)).toBe(false);

    const gone = new Promise((r) => owner.once("exit", r));
    owner.kill("SIGKILL");
    await gone;
    fail(`/proc/${owner.pid}/stat`);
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
      fail(path);
      await sweepsNothing(claude);
    }
  });

  it("does not count Claude Code as stopped when its state cannot be read after the signal", async () => {
    const claude = await waiting();
    record(claude.pid!, { pid: process.pid, start: "1" });
    const kill = process.kill.bind(process);
    const spy = vi.spyOn(process, "kill").mockImplementation((pid, signal) => {
      if (signal === "SIGTERM") fail(`/proc/${claude.pid}/stat`);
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
    fail(`/proc/${claude.pid}/stat`);
    const warn = vi.fn();
    recordClaudeLaunch(dir, { token: TOKEN, pid: claude.pid!, agentId: "claude" }, { ...silentLogger, warn });
    expect(warn).toHaveBeenCalledExactlyOnceWith(expect.stringContaining("could not record"), expect.anything());
    expect(readdirSync(dir)).toEqual([]);
  });

  /** A launch that has been stopped, with everything it started. */
  async function stopped() {
    const proc = ownedClaudeProcess({ agentId: "claude", executable: process.execPath, cwd: dir });
    proc.spawn({
      command: process.execPath,
      args: ["-e", "setInterval(() => {}, 1e6)"],
      env: { PATH: process.env["PATH"] },
      signal: new AbortController().signal,
    });
    proc.killTree();
    await proc.exited;
    /** The answer a revoked host grant waits for: without it no replacement starts. */
    const confirmed = () =>
      confirmClaudeSdkStopped({
        timeoutMs: 200,
        pid: proc.pid,
        exited: proc.exited,
        kill: () => proc.killTree(),
        probe: () => proc.probeTree(),
      });
    await seenGone({ proc, confirmed });
    return { proc, confirmed };
  }

  it("does not confirm a stop from a scan that failed, whole or in part", async () => {
    const { proc, confirmed } = await stopped();
    const other = await waiting();
    for (const path of ["/proc", `/proc/${other.pid}/environ`]) {
      fail(path);
      expect(proc.probeTree()).toBe("unknown");
      expect(await confirmed()).toBe(false);
      failing.clear();
    }
    await seenGone({ proc, confirmed });
  });

  /** A process with a child on demand, as a shell or a service has: `child()` starts one, unmarked. */
  async function parent(env: NodeJS.ProcessEnv = {}) {
    const code = `const { spawn } = require("node:child_process");
      process.stdin.on("data", () => {
        const c = spawn(process.execPath, ["-e", "console.log(process.pid); setInterval(() => {}, 1e6)"], { stdio: ["ignore", "inherit", "ignore"] });
        process.on("SIGTERM", () => { c.kill("SIGKILL"); process.exit(); });
      }); console.log("up");`;
    const proc = spawn(process.execPath, ["-e", code], { env, stdio: ["pipe", "pipe", "ignore"] });
    children.push(proc);
    const said = () => new Promise<string>((r) => proc.stdout.once("data", (d: Buffer) => r(d.toString())));
    await said();
    return {
      proc,
      child: async () => {
        const answer = said();
        proc.stdin.write("x");
        return Number(await answer);
      },
    };
  }
  const denied = (...pids: number[]) => pids.forEach((pid) => fail(`/proc/${pid}/environ`, "EACCES"));

  it("ignores a process it may not read only when something else shows it is unrelated", async () => {
    // Older than the launch, as a desktop's or a system's services are.
    const older = await parent();
    const { proc, confirmed } = await stopped();
    try {
      // Newer than the launch, but started by one that is older and that never adopts.
      const newer = await older.child();
      denied(older.proc.pid!, newer);
      await seenGone({ proc, confirmed });
      // Which of the two evidences it was: without the parent's, the newer one is not excluded.
      fail(`/proc/${older.proc.pid}/stat`);
      expect(proc.probeTree()).toBe("unknown");
      failing.clear();
    } finally {
      older.proc.kill("SIGTERM");
    }

    // Newer, but its parent carries another launch's marker, as a second session's Claude Code does.
    const session = await parent({ [CLAUDE_SDK_LAUNCH_VARIABLE]: "c".repeat(32) });
    try {
      denied(await session.child());
      await seenGone({ proc, confirmed });
    } finally {
      session.proc.kill("SIGTERM");
    }
  });

  it("does not confirm a stop while a process it may not read could be the launch's", async () => {
    const { proc, confirmed } = await stopped();
    // Newer than the launch, and its parent is one that a process of the launch can have.
    const orphan = await waiting("");
    denied(orphan.pid!);
    expect(proc.probeTree()).toBe("unknown");
    expect(await confirmed()).toBe(false);
    // So could a process that such a one started.
    failing.clear();
    const middle = await parent();
    const leaf = await middle.child();
    try {
      denied(leaf);
      expect(proc.probeTree()).toBe("unknown");
      expect(await confirmed()).toBe(false);
    } finally {
      middle.proc.kill("SIGTERM");
    }
    // Once it has exited, it can no longer be one.
    failing.clear();
    denied(orphan.pid!);
    const exit = new Promise((r) => orphan.once("exit", r));
    orphan.kill("SIGKILL");
    await exit;
    await seenGone({ proc, confirmed });
  });

  it("does not take a /proc that hides other users' processes for a complete list", () => {
    const names = readdirSync("/proc").filter((name) => name !== "1");
    listed.proc = names;
    expect(claudeLaunchProcesses({ token: "b".repeat(32), start: undefined })).toEqual({ pids: [], complete: false });
  });
});
