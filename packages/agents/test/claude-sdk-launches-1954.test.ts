/**
 * What a stop of a local Claude Code reaches, and what a daemon stops after another crashed (#1954,
 * #1953), with a stand-in for `claude` that starts a program in a session of its own, as Claude Code
 * starts each command. Linux only, as the code is; the real Claude Code is in
 * `packages/cli/test/claude-sdk-left-running-real-1954.test.ts`.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { silentLogger } from "@orrery/core";
import { childBundle } from "@orrery/testing/child-bundle";
import { claudeLaunchProcesses, stopLeftClaudeCode } from "../src/claude-sdk/launches.js";
import { ownedClaudeProcess } from "../src/claude-sdk/process.js";
import { CLAUDE_SDK_LAUNCH_VARIABLE } from "../src/claude-sdk/remote.js";
import { CLAUDE_STARTER_STAND_IN } from "./claude-sdk-starter-stand-in.js";

let dir: string;
const pids: number[] = [];
const children: ChildProcess[] = [];
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "orrery-1954-"));
});
afterEach(() => {
  for (const pid of pids.splice(0))
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone.
    }
  for (const child of children.splice(0)) child.kill("SIGKILL");
  rmSync(dir, { recursive: true, force: true });
});

/** Runs, and is not a zombie whose parent has not reaped it yet. */
function runs(pid: number): boolean {
  try {
    const stat = readFileSync(`/proc/${pid}/stat`, "latin1");
    return stat.slice(stat.lastIndexOf(")") + 2)[0] !== "Z";
  } catch {
    return false;
  }
}

async function launch(env: NodeJS.ProcessEnv = {}) {
  const proc = ownedClaudeProcess({ agentId: "claude", executable: process.execPath, cwd: dir, launchesDir: dir });
  const child = proc.spawn({
    command: process.execPath,
    args: ["-e", CLAUDE_STARTER_STAND_IN],
    env: { PATH: process.env["PATH"], ...env },
    signal: new AbortController().signal,
  });
  const started = Number(
    await new Promise<string>((r) => child.stdout.once("data", (d: Buffer) => r(d.toString("utf8")))),
  );
  pids.push(proc.pid!, started);
  return { proc, started };
}

/** While another test file runs a process that Orrery may not read, one look can rightly answer `unknown`. */
const OFTEN = { timeout: 15_000, interval: 10 };

const records = () => readdirSync(dir).filter((name) => name.endsWith(".json"));

describe.runIf(process.platform === "linux")("what a stop of a local Claude Code reaches (#1954)", () => {
  it("killTree ends a command that has a session of its own; kill leaves it", async () => {
    const gentle = await launch();
    gentle.proc.kill("SIGTERM");
    await gentle.proc.exited;
    expect(runs(gentle.started)).toBe(true);
    // Its group is empty, and that is no proof: what it started still runs.
    expect(gentle.proc.probeTree()).toBe("alive");

    const forced = await launch();
    expect(forced.proc.probeTree()).toBe("alive");
    forced.proc.killTree();
    await forced.proc.exited;
    await vi.waitFor(() => expect(forced.proc.probeTree()).toBe("gone"), OFTEN);
    expect(runs(forced.started)).toBe(false);
    // Another launch's processes are not touched.
    expect(runs(gentle.started)).toBe(true);

    // Asked for after Claude Code has gone, it still finds what was left.
    gentle.proc.killTree();
    await vi.waitFor(() => expect(gentle.proc.probeTree()).toBe("gone"), OFTEN);
  });

  it("marks a launch as its own, whatever marker Orrery itself was started with", async () => {
    const outer = "f".repeat(32);
    const { proc, started } = await launch({ [CLAUDE_SDK_LAUNCH_VARIABLE]: outer });
    expect(claudeLaunchProcesses({ token: outer, start: undefined }).pids).toEqual([]);
    const token = records()[0]!.slice(0, -".json".length);
    expect(claudeLaunchProcesses({ token, start: undefined }).pids.sort()).toEqual([proc.pid!, started].sort());
  });

  it("records a launch only while it runs", async () => {
    const { proc } = await launch();
    expect(records()).toHaveLength(1);
    proc.kill("SIGTERM");
    await proc.exited;
    expect(records()).toEqual([]);
  });
});

describe.runIf(process.platform === "linux")("Claude Code left by a daemon that crashed (#1953)", () => {
  /** A daemon's stand-in that owns one launch recorded in `dir`. */
  async function daemon(): Promise<{ child: ChildProcess; claude: number; started: number }> {
    const { owner } = childBundle("claude-sdk-owner-1954", {
      entries: { owner: fileURLToPath(new URL("./claude-sdk-owner-child.ts", import.meta.url)) },
    })!;
    const child = spawn(process.execPath, [owner!, dir], { cwd: dir, stdio: ["ignore", "pipe", "inherit"] });
    children.push(child);
    const line = await new Promise<string>((resolve, reject) => {
      child.stdout.once("data", (d: Buffer) => resolve(d.toString()));
      child.once("exit", (code) => reject(new Error(`the daemon stand-in exited with ${code}`)));
    });
    const { claude, started } = JSON.parse(line) as { claude: number; started: number };
    pids.push(claude, started);
    return { child, claude, started };
  }
  async function crash(child: ChildProcess): Promise<void> {
    const gone = new Promise((r) => child.once("exit", r));
    child.kill("SIGKILL");
    await gone;
  }
  const change = (edit: (record: Record<string, never>) => void) => {
    const path = join(dir, records()[0]!);
    const record = JSON.parse(readFileSync(path, "utf8")) as Record<string, never>;
    edit(record);
    writeFileSync(path, JSON.stringify(record));
  };

  it("stops it, says so, and signals nothing it started", async () => {
    const { child, claude, started } = await daemon();
    // Its daemon still runs: another daemon's start leaves it alone.
    expect(await stopLeftClaudeCode(dir, silentLogger)).toEqual({ stopped: 0, left: 0 });
    expect(runs(claude)).toBe(true);

    await crash(child);
    expect(runs(claude)).toBe(true);
    const warn = vi.fn();
    expect(await stopLeftClaudeCode(dir, { ...silentLogger, warn })).toEqual({ stopped: 1, left: 0 });
    expect(runs(claude)).toBe(false);
    expect(runs(started)).toBe(true);
    expect(warn).toHaveBeenCalledExactlyOnceWith(expect.stringContaining("left running"), {
      agentId: "claude",
      pid: claude,
    });
    expect(records()).toEqual([]);
    expect(await stopLeftClaudeCode(dir, silentLogger)).toEqual({ stopped: 0, left: 0 });
  });

  it("never signals a process the record does not prove to be that Claude Code", async () => {
    const { child, claude } = await daemon();
    await crash(child);
    const kept = readFileSync(join(dir, records()[0]!), "utf8");

    // Another container's pids: left alone, and the record kept for that container's own daemon.
    change((r) => Object.assign(r, { pidNamespace: "pid:[1]" }));
    expect(await stopLeftClaudeCode(dir, silentLogger)).toEqual({ stopped: 0, left: 0 });
    expect(records()).toHaveLength(1);
    // The pid was reused by a process that started at another time; or the machine restarted.
    for (const edit of [{ claude: { pid: claude, start: "1" } }, { boot: "another-boot" }]) {
      // All of them, by name: a launch's own token can begin with any letter.
      for (const name of records()) rmSync(join(dir, name));
      writeFileSync(join(dir, `${"a".repeat(32)}.json`), kept);
      change((r) => Object.assign(r, edit));
      expect(await stopLeftClaudeCode(dir, silentLogger)).toEqual({ stopped: 0, left: 0 });
      expect(records()).toEqual([]);
    }
    // That very process, but not carrying the token the record is named for.
    writeFileSync(join(dir, `${"b".repeat(32)}.json`), kept);
    expect(await stopLeftClaudeCode(dir, silentLogger)).toMatchObject({ stopped: 0 });
    expect(runs(claude)).toBe(true);
    // No record at all, one that would name a process group, and no directory.
    writeFileSync(join(dir, `${"c".repeat(32)}.json`), "{");
    writeFileSync(join(dir, `${"d".repeat(32)}.json`), kept.replace(`"pid":${claude}`, `"pid":-1`));
    await stopLeftClaudeCode(dir, silentLogger);
    expect(existsSync(join(dir, `${"c".repeat(32)}.json`))).toBe(false);
    expect(existsSync(join(dir, `${"d".repeat(32)}.json`))).toBe(false);
    expect(await stopLeftClaudeCode(join(dir, "none"), silentLogger)).toEqual({ stopped: 0, left: 0 });
    expect(runs(claude)).toBe(true);
  });
});
