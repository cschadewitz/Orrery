/** `agents.detect` (#1370): resolves and stats agent commands on this machine, and never runs one. */
import { chmod, mkdir, mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AGENTS_DETECT_METHOD, AGENT_METHODS, AgentsDetectParamsSchema, KNOWN_AGENT_COMMANDS } from "@orca/protocol";

const spawned = vi.hoisted(() => ({ calls: 0 }));
vi.mock("node:child_process", async (original) => {
  const actual = await original<typeof import("node:child_process")>();
  const refuse = (() => {
    spawned.calls++;
    throw new Error("agents.detect must not start a process");
  }) as never;
  return {
    ...actual,
    spawn: refuse,
    spawnSync: refuse,
    exec: refuse,
    execSync: refuse,
    execFile: refuse,
    execFileSync: refuse,
    fork: refuse,
  };
});

const { detectAgentCommand, detectAgentCommands, machOArchitectureMismatch } = await import("../src/agent-detect.js");
const { agentMethods } = await import("../src/methods.js");
const { OPERATIONS } = await import("../src/auth/operations.js");

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
async function bin() {
  const root = await mkdtemp(join(tmpdir(), "orca-agent-detect-"));
  dirs.push(root);
  const dir = join(root, "bin");
  await mkdir(dir);
  const marker = join(root, "ran");
  return {
    root,
    dir,
    marker,
    /** An executable that would leave a marker behind if anything ran it. */
    tool: async (name: string, mode = 0o755, text = `#!/bin/sh\ntouch '${marker}'\n`) => {
      const path = join(dir, name);
      await writeFile(path, text);
      await chmod(path, mode);
      return path;
    },
  };
}
const env = (path: string, platform: NodeJS.Platform = "linux", arch = "x64") => ({
  path,
  pathExt: undefined,
  platform,
  arch,
});

describe.skipIf(process.platform === "win32")("agents.detect (#1370)", () => {
  it("finds an installed agent CLI on PATH with its path, and says the others are missing", async () => {
    const f = await bin();
    const path = await f.tool("codex-acp");
    const result = await detectAgentCommands({}, env(`/nonexistent${delimiter}${f.dir}`), () => new Date(0));
    expect(result.host).toEqual({ platform: "linux", arch: "x64" });
    expect(result.commands.map((c) => c.command)).toEqual([...KNOWN_AGENT_COMMANDS]);
    expect(result.commands.find((c) => c.command === "codex-acp")).toEqual({
      command: "codex-acp",
      state: "found",
      path,
    });
    expect(result.commands.filter((c) => c.state === "found")).toHaveLength(1);
    expect(result.commands.find((c) => c.command === "gemini")).toEqual({ command: "gemini", state: "missing" });
    expect(result.asOf).toBe(new Date(0).toISOString());
  });

  it("only resolves and stats: nothing is spawned and the found file never runs", async () => {
    const f = await bin();
    const path = await f.tool("claude-agent-acp");
    expect(await detectAgentCommand(path, env(""))).toEqual({ command: path, state: "found", path });
    await detectAgentCommands({ commands: ["claude-agent-acp"] }, env(f.dir));
    expect(spawned.calls).toBe(0);
    expect(await readdir(f.root)).not.toContain("ran");
  });

  it("tells unreadable, relative and non-executable entries apart from missing ones", async () => {
    const f = await bin();
    await f.tool("gemini", 0o644);
    await mkdir(join(f.dir, "opencode"));
    expect((await detectAgentCommand("gemini", env(f.dir))).state).toBe("unavailable");
    expect((await detectAgentCommand("opencode", env(f.dir))).state).toBe("unavailable");
    expect((await detectAgentCommand("./tools/agent", env(f.dir))).state).toBe("unavailable");
    expect((await detectAgentCommand(join(f.dir, "absent"), env(""))).state).toBe("missing");
    // A PATH entry that is not absolute is never searched.
    expect((await detectAgentCommand("gemini", env("relative/bin"))).state).toBe("missing");
  });

  it("reports a Mach-O build for another CPU as the wrong architecture", async () => {
    const f = await bin();
    const header = Buffer.alloc(16);
    header.writeUInt32LE(0xfeedfacf, 0);
    header.writeUInt32LE(0x1000007, 4); // x86_64
    await writeFile(join(f.dir, "cline"), header);
    await chmod(join(f.dir, "cline"), 0o755);
    expect(await detectAgentCommand("cline", env(f.dir, "darwin", "arm64"))).toMatchObject({
      state: "architecture",
      path: join(f.dir, "cline"),
    });
    expect((await detectAgentCommand("cline", env(f.dir, "darwin", "x64"))).state).toBe("found");
    expect(machOArchitectureMismatch(header, "linux", "arm64")).toBe(false);
  });

  it("tries Windows extensions in PATHEXT order", async () => {
    const f = await bin();
    const path = await f.tool("pi-acp.CMD");
    expect(
      await detectAgentCommand("pi-acp", { path: f.dir, pathExt: ".EXE;.CMD", platform: "win32", arch: "x64" }),
    ).toEqual({
      command: "pi-acp",
      state: "found",
      path,
    });
  });

  it("is an agent method under agents.read that takes only bounded, absolute or bare commands", () => {
    expect(AGENT_METHODS).toContain(AGENTS_DETECT_METHOD);
    expect(agentMethods[AGENTS_DETECT_METHOD]).toBeDefined();
    expect(OPERATIONS[AGENTS_DETECT_METHOD]).toEqual({ permission: "agents.read", resource: "none" });
    expect(AgentsDetectParamsSchema.safeParse({}).success).toBe(true);
    expect(AgentsDetectParamsSchema.safeParse({ commands: [] }).success).toBe(false);
    expect(AgentsDetectParamsSchema.safeParse({ commands: Array(33).fill("x") }).success).toBe(false);
    expect(AgentsDetectParamsSchema.safeParse({ commands: ["a\0b"] }).success).toBe(false);
    expect(AgentsDetectParamsSchema.safeParse({ commands: ["codex-acp"], extra: 1 }).success).toBe(false);
  });
});
