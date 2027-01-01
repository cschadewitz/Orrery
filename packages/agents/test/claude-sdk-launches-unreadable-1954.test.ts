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
import {
  claudeLaunchProcesses,
  claudeLaunchStart,
  recordClaudeLaunch,
  stopLeftClaudeCode,
} from "../src/claude-sdk/launches.js";
import { ownedClaudeProcess } from "../src/claude-sdk/process.js";
import { CLAUDE_SDK_LAUNCH_VARIABLE } from "../src/claude-sdk/remote.js";

/** The paths whose reads fail now, and with what. */
const failing = vi.hoisted(() => new Map<string, string>());
const fail = (path: string, code = "EMFILE") => failing.set(path, code);
/** What files of `/proc` hold instead of what is there. */
const contents = vi.hoisted(() => new Map<string, string | (() => string | undefined)>());
/** What a listing of `/proc` gives, from the names really there. */
const listing = vi.hoisted(() => ({ of: (names: string[]) => names }));
vi.mock("node:fs", async (original) => {
  const fs = await original<typeof import("node:fs")>();
  const guarded =
    <A extends unknown[], R>(read: (...args: A) => R) =>
    (...args: A): R => {
      const code = failing.get(String(args[0]));
      if (code) throw Object.assign(new Error(code), { code });
      const given = contents.get(String(args[0]));
      const content = typeof given === "function" ? given() : given;
      if (content !== undefined) return content as R;
      const answer = read(...args);
      return args[0] === "/proc" ? (listing.of(answer as string[]) as R) : answer;
    };
  return { ...fs, readFileSync: guarded(fs.readFileSync), readdirSync: guarded(fs.readdirSync) };
});

/**
 * Init, and what this test process started. Other test files run processes at the same time, and one of
 * theirs that Orrery may not read would rightly make the answer `unknown`.
 */
function own(names: string[]): string[] {
  const parentOf = (pid: number) => {
    try {
      const stat = readFileSync(`/proc/${pid}/stat`, "latin1");
      return Number(stat.slice(stat.lastIndexOf(")") + 2).split(" ")[1]);
    } catch {
      return 0;
    }
  };
  // One whose stat this test makes unreadable is its own.
  const mine = (pid: number): boolean =>
    pid === process.pid || failing.has(`/proc/${pid}/stat`) || (pid > 1 && mine(parentOf(pid)));
  return names.filter((name) => name === "1" || (/^\d+$/.test(name) && mine(Number(name))));
}

const TOKEN = "a".repeat(32);
let dir: string;
const children: ChildProcess[] = [];
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "orrery-1954-unreadable-"));
  listing.of = own;
});
afterEach(() => {
  failing.clear();
  contents.clear();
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
    expect(proc.probeTree()).toBe("gone");
    /** The answer a revoked host grant waits for: without it no replacement starts. */
    const confirmed = () =>
      confirmClaudeSdkStopped({
        timeoutMs: 200,
        pid: proc.pid,
        exited: proc.exited,
        kill: () => proc.killTree(),
        probe: () => proc.probeTree(),
      });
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
    expect(await confirmed()).toBe(true);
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
      expect(proc.probeTree()).toBe("gone");
      expect(await confirmed()).toBe(true);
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
      expect(proc.probeTree()).toBe("gone");
      expect(await confirmed()).toBe(true);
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
    await vi.waitFor(() => expect(proc.probeTree()).toBe("gone"));
    expect(await confirmed()).toBe(true);
  });

  it("does not take a /proc that hides other users' processes for a complete list", () => {
    listing.of = (names) => own(names).filter((name) => name !== "1");
    expect(claudeLaunchProcesses({ token: "b".repeat(32), start: undefined })).toEqual({ pids: [], complete: false });
  });

  /** Above any pid the kernel gives out, so that only this test says what such a process is. */
  const NONE = 2 ** 23;
  /** What `/proc/<pid>/stat` says of a process that runs, started at `start`. */
  const statLine = (pid: number, start: number) =>
    [pid, "(n)", "S", process.pid, ...Array(17).fill(0), start, ...Array(25).fill(0), 7, 9, 0].join(" ");
  function invent(pid: number, process: { start: number; token?: string } | undefined): void {
    for (const file of ["stat", "environ"]) contents.delete(`/proc/${pid}/${file}`);
    if (!process) return;
    contents.set(`/proc/${pid}/stat`, statLine(pid, process.start));
    contents.set(
      `/proc/${pid}/environ`,
      `${process.token ? `${CLAUDE_SDK_LAUNCH_VARIABLE}=${process.token}` : "A=1"}\0`,
    );
  }
  const lookFor = (token: string) => claudeLaunchProcesses({ token, start: claudeLaunchStart(process.pid) });

  it("reads a new process first, so that it can end its look where processes keep exiting", () => {
    const old = Array.from({ length: 30 }, (_, i) => NONE + 100 + i);
    for (const pid of old) invent(pid, { start: 5 });
    let listings = 0;
    // Every listing has a new process, which has exited by the time that the others were read. Its pid is
    // the lowest, as when the kernel has begun again from the start.
    listing.of = (names) => {
      const pid = NONE + listings++;
      let others = 0;
      for (const other of old) {
        contents.set(`/proc/${other}/stat`, () => {
          others++;
          return statLine(other, 5);
        });
      }
      contents.set(`/proc/${pid}/stat`, () => (others > 10 ? undefined : statLine(pid, 6)));
      contents.set(`/proc/${pid}/environ`, "A=1\0");
      return [...own(names), String(pid), ...old.map(String)];
    };
    expect(lookFor("b".repeat(32))).toEqual({ pids: [], complete: true });
    // All were new to the first one.
    expect(listings).toBe(2);
  });

  it.each(["ruled out", "a zombie"])(
    "reads a pid again that was %s, and is another process's by the next listing",
    (was) => {
      const [reused, exited] = [NONE + 1, NONE + 2];
      let listings = 0;
      listing.of = (names) => {
        if (listings++ === 0) {
          invent(reused, { start: 5 });
          if (was === "a zombie") contents.set(`/proc/${reused}/stat`, statLine(reused, 5).replace(" S ", " Z "));
          // Makes the look go on: whoever was listed there has exited.
          return [...own(names), String(reused), String(exited)];
        }
        invent(reused, { start: 6, token: TOKEN });
        return [...own(names), String(reused)];
      };
      expect(lookFor(TOKEN)).toEqual({ pids: [reused], complete: true });
    },
  );

  it.each([true, false])(
    "looks again when a process it may not read became a zombie meanwhile (it left a child: %s)",
    (leftAChild) => {
      const [parentPid, child] = [NONE + 1, NONE + 2];
      let [listings, stats] = [0, 0];
      contents.set(`/proc/${parentPid}/stat`, () => {
        const line = statLine(parentPid, 5);
        return stats++ === 0 ? line : line.replace(" S ", " Z ");
      });
      denied(parentPid);
      // Without this test's own processes: one that an earlier test killed would make the look go on as well.
      listing.of = () => {
        if (listings++ === 0 || !leftAChild) return ["1", String(parentPid)];
        invent(child, { start: 6, token: TOKEN });
        return ["1", String(parentPid), String(child)];
      };
      expect(lookFor(TOKEN)).toEqual({ pids: leftAChild ? [child] : [], complete: true });
      // The zombie that stays is no reason to go on.
      expect(listings).toBe(2);
    },
  );

  it("does not take what it read for a process's own when its pid changed hands meanwhile", () => {
    const pid = NONE + 1;
    let [listings, stats] = [0, 0];
    listing.of = (names) => {
      if (listings++ === 0) {
        invent(pid, { start: 5 });
        contents.set(`/proc/${pid}/stat`, () => statLine(pid, stats++ === 0 ? 5 : 6));
      } else invent(pid, { start: 6, token: TOKEN });
      return [...own(names), String(pid)];
    };
    expect(lookFor(TOKEN)).toEqual({ pids: [pid], complete: true });
  });

  it("finds what a process started that exited before it was read", async () => {
    const left = await waiting();
    const parentPid = String(NONE);
    let readings = 0;
    // The first listing was made before the child was there.
    listing.of = (names) =>
      readings++ === 0 ? [...own(names).filter((name) => name !== String(left.pid)), parentPid] : own(names);
    expect(claudeLaunchProcesses({ token: TOKEN, start: claudeLaunchStart(process.pid) })).toEqual({
      pids: [left.pid],
      complete: true,
    });
  });

  it("looks again at a process that has no environment while it starts another program", async () => {
    const starting = await waiting();
    const [environ, stat] = [`/proc/${starting.pid}/environ`, `/proc/${starting.pid}/stat`];
    const fields = readFileSync(stat, "latin1").trim().split(" ");
    let readings = 0;
    listing.of = (names) => {
      if (readings++ === 0) {
        // `env_start` and `env_end`, from the end of the line: the name can hold spaces.
        contents.set(stat, [...fields.slice(0, -3), "0", "0", fields.at(-1)].join(" "));
        contents.set(environ, "");
      } else contents.clear();
      return own(names);
    };
    const launch = { token: TOKEN, start: claudeLaunchStart(process.pid) };
    expect(claudeLaunchProcesses(launch)).toEqual({ pids: [starting.pid], complete: true });
    expect(readings).toBe(2);
    // While that lasts, it may be one of the launch's.
    listing.of = (names) => {
      contents.set(environ, "");
      contents.set(stat, [...fields.slice(0, -3), "0", "0", fields.at(-1)].join(" "));
      return own(names);
    };
    expect(claudeLaunchProcesses(launch)).toEqual({ pids: [], complete: false });
  });

  it("rules out a process that was started with an empty environment", async () => {
    const bare = spawn("/bin/sleep", ["600"], { env: {}, stdio: "ignore" });
    children.push(bare);
    // `env_end`: its environment is in place.
    const end = () => readFileSync(`/proc/${bare.pid}/stat`, "latin1").trim().split(" ").at(-2);
    await vi.waitFor(() => expect(end()).not.toBe("0"));
    let readings = 0;
    listing.of = () => {
      readings++;
      return ["1", String(bare.pid)];
    };
    const launch = { token: TOKEN, start: claudeLaunchStart(process.pid) };
    expect(claudeLaunchProcesses(launch)).toEqual({ pids: [], complete: true });
    expect(readings).toBe(1);
  });

  it("does not take a list for complete in which a new process had exited every time", () => {
    let readings = 0;
    listing.of = (names) => {
      return [...own(names), String(NONE + readings++)];
    };
    expect(claudeLaunchProcesses({ token: "b".repeat(32), start: claudeLaunchStart(process.pid) })).toEqual({
      pids: [],
      complete: false,
    });
  });
});
