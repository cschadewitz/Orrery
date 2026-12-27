/**
 * What the Claude Agent SDK route does differently on Windows (#1803): which `claude` it takes,
 * the environment it hands over, which file paths it decides, and what a stop ends. The first
 * three run anywhere; the last needs a real Windows, and `claude-sdk-acceptance.yml` runs it there,
 * with a real Claude Code beside it (`packages/cli/test/claude-sdk-windows-1803.test.ts`).
 */
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { childBundle } from "@orrery/testing/child-bundle";
import { claudeSdkEnvironment, resolveClaudeExecutable } from "../src/claude-sdk/launch.js";
import { probeProcessGroup } from "../src/claude-sdk/host-grants.js";
import { ownedClaudeProcess } from "../src/claude-sdk/process.js";
import { windowsPathCheckable, windowsSessionShares } from "../src/claude-sdk/windows-paths.js";
import { CLAUDE_STARTER_STAND_IN } from "./claude-sdk-starter-stand-in.js";
import { alive } from "./process-alive.js";

let dir: string;
beforeEach(async () => {
  dir = realpathSync.native(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-windows-")));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
});

async function file(...parts: string[]): Promise<string> {
  const path = join(dir, ...parts);
  await mkdir(join(path, ".."), { recursive: true });
  await writeFile(path, "x");
  return path;
}

describe("which claude (#1803)", () => {
  const find = (command: string, path = "") =>
    resolveClaudeExecutable({ id: "claude", command }, { Path: path }, dir, "win32");
  const NPM = ["node_modules", "@anthropic-ai", "claude-code", "bin", "claude.exe"];

  it("takes claude.exe, never the script of that name beside it", async () => {
    await file("bin", "claude");
    await file("bin", "claude.cmd");
    const exe = await file("bin", "claude.exe");
    expect(await find("", join(dir, "bin"))).toBe(exe);
    expect(await find(join(dir, "bin", "claude"))).toBe(exe);
  });

  it("takes the claude.exe behind npm's scripts, in PATH order", async () => {
    await file("npm", "claude");
    await file("npm", "claude.cmd");
    const exe = await file("npm", ...NPM);
    await file("later", "claude.exe");
    expect(await find("", [join(dir, "npm"), join(dir, "later")].join(";"))).toBe(exe);
    expect(await find(join(dir, "npm", "claude.cmd"))).toBe(exe);
  });

  it("says a script cannot be started, and to name the program", async () => {
    const script = await file("shim", "claude.cmd");
    await expect(find("", join(dir, "shim"))).rejects.toMatchObject({
      code: "AGENT_TRANSPORT",
      message: expect.stringMatching(/is a script.*full path of your claude\.exe/),
      details: { script },
    });
    await expect(find("", join(dir, "none"))).rejects.toThrow(/not an executable on PATH/);
  });

  it("still refuses the SDK's bundled CLI", async () => {
    const exe = await file("node_modules", "@anthropic-ai", "claude-agent-sdk-win32-x64", "claude.exe");
    await expect(find(exe)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  });
});

it("lets the agent's PATH replace the daemon's Path, whatever the case, on Windows only (#1803)", () => {
  const agent = { id: "claude", env: { PATH: "C:\\agent" } };
  const base = { Path: "C:\\daemon", SystemRoot: "C:\\Windows", Anthropic_Api_Key: "no" };
  expect(claudeSdkEnvironment(agent, base, {}, undefined, "win32")).toEqual({
    PATH: "C:\\agent",
    SystemRoot: "C:\\Windows",
  });
  expect(claudeSdkEnvironment(agent, base, {}, undefined, "linux")).toEqual({
    PATH: "C:\\agent",
    Path: "C:\\daemon",
    SystemRoot: "C:\\Windows",
  });
});

describe("which file paths it decides on Windows (#1803)", () => {
  const none = new Set<string>();
  it.each(["C:\\repo\\a.txt", "c:/repo/a.txt", "C:\\repo\\..\\.\\a.txt", "C:\\repo\\.env", "C:\\repo\\a b.c.txt"])(
    "decides %s",
    (path) => expect(windowsPathCheckable(path, none)).toBe(true),
  );
  it.each([
    ["Git Bash's form", "/c/repo/a.txt"],
    ["no drive", "\\repo\\a.txt"],
    ["drive-relative", "C:a.txt"],
    ["drive-relative, joined to the workspace", "C:\\repo\\C:a.txt"],
    ["a stream", "C:\\repo\\a.txt::$DATA"],
    ["a trailing dot", "C:\\repo\\a.txt."],
    ["a trailing space", "C:\\repo\\a.txt "],
    ["a folder with a trailing dot", "C:\\repo.\\a.txt"],
    ["the home folder", "C:\\repo\\~\\a.txt"],
    ["a device path", "\\\\?\\C:\\repo\\a.txt"],
    ["this computer's disk as a share", "\\\\localhost\\C$\\repo\\a.txt"],
    ["a NUL", "C:\\repo\\a\0.txt"],
  ])("refuses %s", (_, path) => expect(windowsPathCheckable(path, none)).toBe(false));

  it("decides a share only when the session's own directories are on it", () => {
    const shares = windowsSessionShares(["\\\\NAS\\code\\repo", "C:\\repo"]);
    expect([...shares]).toEqual(["\\\\nas\\code\\"]);
    expect(windowsPathCheckable("\\\\nas\\Code\\repo\\a.txt", shares)).toBe(true);
    expect(windowsPathCheckable("//nas/code/repo/a.txt", shares)).toBe(true);
    expect(windowsPathCheckable("\\\\nas\\other\\a.txt", shares)).toBe(false);
    expect(windowsPathCheckable("\\\\nas\\code\\repo\\a.txt::$DATA", shares)).toBe(false);
  });
});

/** Ends what a test left behind; one already gone is fine. */
function end(...pids: number[]): void {
  for (const pid of pids)
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone.
    }
}

describe.runIf(process.platform === "win32")("what a stop ends on Windows (#1803)", () => {
  it.each(["kill", "killGroup"] as const)(
    "%s ends Claude Code's own process, and what it started can keep running",
    async (how) => {
      const proc = ownedClaudeProcess({ agentId: "claude", executable: process.execPath, cwd: dir });
      const child = proc.spawn({
        command: process.execPath,
        args: ["-e", CLAUDE_STARTER_STAND_IN],
        env: { ...process.env },
        signal: new AbortController().signal,
      });
      const started = Number(
        await new Promise<string>((resolve) => child.stdout.once("data", (d: Buffer) => resolve(d.toString()))),
      );
      const pid = proc.pid!;
      try {
        expect(alive(pid)).toBe(true);
        expect(alive(started)).toBe(true);
        proc[how](how === "kill" ? "SIGTERM" : "SIGKILL");
        await proc.exited;
        expect(alive(pid)).toBe(false);
        expect(alive(started)).toBe(true);
        // Which is why nothing here may be taken for proof that all of it is gone.
        expect(probeProcessGroup(pid)).toBe("unknown");
      } finally {
        end(pid, started);
      }
    },
  );

  it("a daemon that dies without closing takes Claude Code with it, and what Claude started can remain", async () => {
    const { owner } = childBundle("claude-sdk-owner-1803", {
      entries: { owner: fileURLToPath(new URL("./claude-sdk-owner-child.ts", import.meta.url)) },
    })!;
    const daemon = spawn(process.execPath, [owner!], { cwd: dir, stdio: ["ignore", "pipe", "inherit"] });
    const line = await new Promise<string>((resolve, reject) => {
      daemon.stdout.once("data", (d: Buffer) => resolve(d.toString()));
      daemon.once("exit", (code) => reject(new Error(`the daemon stand-in exited with ${code}`)));
    });
    const { claude, started } = JSON.parse(line) as { claude: number; started: number };
    try {
      expect([alive(claude), alive(started)]).toEqual([true, true]);
      // TerminateProcess: no handler, exit hook or cleanup of the daemon's runs.
      const gone = new Promise((resolve) => daemon.once("exit", resolve));
      daemon.kill("SIGKILL");
      await gone;
      const until = Date.now() + 5_000;
      while (alive(claude) && Date.now() < until) await new Promise((r) => setTimeout(r, 50));
      expect(alive(claude)).toBe(false);
      expect(alive(started)).toBe(true);
    } finally {
      end(claude, started);
    }
  });
});
