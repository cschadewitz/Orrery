/**
 * #1933: a hook's program or interpreter whose real path lies inside a directory agents can write
 * is refused, on Linux (real symbolic links) and on Windows (a simulated file system with a
 * junction, since this suite runs on Linux too).
 */
import { mkdir, mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import {
  HookDefinitionSchema,
  hookCommandVariables,
  hookLoadIssues,
  hookPathContains,
  hookPathRules,
  hookProgramLocationIssues,
  hookRealPath,
  hookRefusedRoots,
  parseOrreryConfig,
  type HookDefinition,
  type RealPathOf,
} from "@orrery/core";

const posixRules = hookPathRules("linux");
const winRules = hookPathRules("win32");
const command = (program: string, interpreter?: string): HookDefinition =>
  HookDefinitionSchema.parse({
    id: "h",
    event: "run.finished",
    command: { program, ...(interpreter ? { interpreter } : {}) },
  });

describe("containment by whole path component (#1933)", () => {
  it.each([
    ["/a", "/a", true],
    ["/a", "/a/b", true],
    ["/a/", "/a/b/c", true],
    ["/a", "/ab", false],
    ["/a", "/", false],
    ["/a/b", "/a", false],
    ["/a", "/a/..b", true],
    ["/A", "/a/b", false],
  ])("on Linux %s holds %s: %s", (root, child, inside) => {
    expect(hookPathContains(root, child, posixRules)).toBe(inside);
  });

  it.each([
    ["C:\\Work", "c:\\work\\hooks\\x.cmd", true],
    ["C:\\Work", "C:\\Workshop\\x.cmd", false],
    ["C:\\Work", "D:\\Work\\x.cmd", false],
    ["\\\\server\\share\\repo", "\\\\SERVER\\share\\repo\\x.ps1", true],
  ])("on Windows %s holds %s: %s", (root, child, inside) => {
    expect(hookPathContains(root, child, winRules)).toBe(inside);
  });

  it("folds case on macOS and Windows only", () => {
    expect(hookPathRules("darwin").caseInsensitive).toBe(true);
    expect(hookPathContains("/Users/me/Repo", "/users/me/repo/x", hookPathRules("darwin"))).toBe(true);
    expect(hookPathRules("linux").caseInsensitive).toBe(false);
  });
});

// Real POSIX links and paths; the Windows rules are covered by the pure cases above.
describe.runIf(process.platform !== "win32")("on Linux, with real links (#1933)", () => {
  let base: string;
  let workspace: string;
  let outside: string;
  beforeAll(async () => {
    base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-1933-")));
    workspace = join(base, "workspace");
    outside = join(base, "outside");
    await mkdir(join(workspace, "hooks"), { recursive: true });
    await mkdir(join(outside, "hooks"), { recursive: true });
    await writeFile(join(workspace, "hooks", "deny.sh"), "#!/bin/sh\nexit 2\n");
    await writeFile(join(outside, "hooks", "ok.sh"), "#!/bin/sh\nexit 0\n");
    // A link outside the workspace to a program inside it, and a link to the workspace itself.
    await symlink(join(workspace, "hooks", "deny.sh"), join(outside, "hooks", "linked.sh"));
    await symlink(workspace, join(outside, "ws-link"));
  });
  afterAll(async () => {
    await rm(base, { recursive: true, force: true });
  });

  const issues = (definition: HookDefinition) =>
    hookProgramLocationIssues(
      [{ path: ["hooks", "list", 0], definition }],
      [{ source: "workspace.root", path: workspace }],
      {
        variables: hookCommandVariables(join(base, "config"), "posix"),
        rules: posixRules,
      },
    );

  it("accepts a program outside every workspace", async () => {
    expect(await issues(command(join(outside, "hooks", "ok.sh")))).toEqual([]);
  });

  it.each([
    ["directly", () => join(workspace, "hooks", "deny.sh")],
    ["through a symbolic link to the file", () => join(outside, "hooks", "linked.sh")],
    ["through a symbolic link to the directory", () => join(outside, "ws-link", "hooks", "deny.sh")],
    ["through ..", () => `${outside}/../workspace/hooks/deny.sh`],
    ["through .. after a link", () => `${outside}/ws-link/hooks/../hooks/deny.sh`],
    ["when it does not exist yet", () => join(workspace, "hooks", "later", "x.sh")],
  ])("refuses a program inside the workspace %s", async (_, program) => {
    const found = await issues(command(program()));
    expect(found).toEqual([
      {
        path: ["hooks", "list", 0, "command", "program"],
        message: expect.stringContaining("inside workspace.root"),
      },
    ]);
    expect(JSON.stringify(found)).not.toContain(base);
  });

  it("follows .. after a link the way the kernel does, not lexically", async () => {
    // outside/ws-link/.. is base (the link's target's parent), so this names base/outside/hooks/ok.sh.
    const program = `${outside}/ws-link/../outside/hooks/ok.sh`;
    expect(await hookRealPath(program, posixRules)).toBe(join(outside, "hooks", "ok.sh"));
    expect(await issues(command(program))).toEqual([]);
  });

  it("refuses an absolute interpreter inside the workspace and leaves a bare name to trust time", async () => {
    const found = await issues(command(join(outside, "hooks", "ok.sh"), join(outside, "ws-link", "hooks", "deny.sh")));
    expect(found.map((issue) => issue.path)).toEqual([["hooks", "list", 0, "command", "interpreter"]]);
    expect(await issues(command(join(outside, "hooks", "ok.sh"), "node"))).toEqual([]);
  });

  it("expands ${ORRERY_HOOKS_DIR} under the configuration's directory before checking", async () => {
    const found = await hookProgramLocationIssues(
      [{ path: [], definition: command("${ORRERY_HOOKS_DIR}/deny.sh") }],
      [{ source: "workspace.root", path: workspace }],
      { variables: hookCommandVariables(workspace, "posix"), rules: posixRules },
    );
    expect(found).toHaveLength(1);
  });

  it("refuses rather than guesses when a real path cannot be found", async () => {
    const realPathOf: RealPathOf = async (path) => {
      if (path.endsWith("loop")) throw Object.assign(new Error("loop"), { code: "ELOOP" });
      return path;
    };
    const found = await hookProgramLocationIssues(
      [{ path: [], definition: command("/x/loop") }],
      [{ source: "workspace.root", path: "/w" }],
      { variables: hookCommandVariables("/c", "posix"), rules: posixRules, realPathOf },
    );
    expect(found).toEqual([{ path: ["command", "program"], message: expect.stringContaining("cannot be found") }]);
  });

  it("checks a whole configuration and its workflows where they are loaded", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    try {
      const config = parseOrreryConfig({
        version: 3,
        workspace: { provider: "local", root: "../workspace" },
        hooks: {
          list: [
            command(join(outside, "hooks", "ok.sh")),
            { ...command(join(workspace, "hooks", "deny.sh")), id: "in" },
          ],
        },
      });
      const found = await hookLoadIssues({ config, workflows: [], configDir: join(base, "config") });
      expect(found).toEqual([
        { path: "hooks.list[1].command.program", message: expect.stringContaining("inside workspace.root") },
      ]);
    } finally {
      vi.unstubAllEnvs();
    }
  });
});

describe("the directories agents can write (#1933)", () => {
  it("are the workspace's roots and local agents' sandbox write paths, resolved against the configuration", () => {
    const config = parseOrreryConfig({
      hosts: [
        { id: "local", type: "local" },
        { id: "box", type: "ssh", host: "box.example" },
      ],
      workspace: { provider: "git-worktree", repo: "../repo" },
      agents: [
        {
          id: "a",
          command: "x",
          driver: "claude-agent-sdk",
          claudeCode: { settingSources: [], sandbox: { writePaths: ["/tmp/scratch"] } },
        },
        {
          id: "b",
          command: "x",
          hostId: "box",
          driver: "claude-agent-sdk",
          claudeCode: { settingSources: [], sandbox: { writePaths: ["/srv/out"] } },
        },
      ],
    });
    expect(
      hookRefusedRoots(config, { configDir: "/etc/orrery", rules: posixRules, additionalDirectories: ["/extra"] }),
    ).toEqual([
      { source: "workspace.repo", path: "/etc/repo" },
      { source: "workspace.worktreeRoot", path: "/etc/repo-worktrees" },
      { source: "agents[0].claudeCode.sandbox.writePaths[0]", path: "/tmp/scratch" },
      { source: "additionalDirectories[0]", path: "/extra" },
    ]);
  });

  it("are none for a workspace on another machine", () => {
    const config = parseOrreryConfig({
      hosts: [{ id: "box", type: "ssh", host: "box.example" }],
      workspace: { provider: "local", root: "/srv/work", hostId: "box" },
    });
    expect(hookRefusedRoots(config, { configDir: "/etc/orrery", rules: posixRules })).toEqual([]);
  });

  it("include a kepler task directory from the environment as the workspace provider reads it", () => {
    const config = parseOrreryConfig({ workspace: { provider: "kepler" } });
    expect(hookRefusedRoots(config, { configDir: "/c", env: { KEPLER_TASK_DIR: "/task" }, rules: posixRules })).toEqual(
      [{ source: "workspace.taskDir", path: "/task" }],
    );
    expect(hookRefusedRoots(config, { configDir: "/c", env: {}, rules: posixRules })).toEqual([
      { source: "workspace.taskDir", path: "/c" },
    ]);
  });
});

describe("on Windows (#1933)", () => {
  /** A Windows file system: `C:\Work` holds the workspace, `D:\Hooks\link` is a junction to it. */
  const real: RealPathOf = async (path) => {
    const lower = path.toLowerCase().replaceAll("/", "\\");
    const targets: [string, string][] = [
      ["d:\\hooks\\link", "C:\\Work"],
      ["c:\\work", "C:\\Work"],
      ["d:\\hooks", "D:\\Hooks"],
      ["c:\\", "C:\\"],
      ["d:\\", "D:\\"],
    ];
    for (const [from, to] of targets)
      if (lower === from || lower.startsWith(`${from}\\`)) {
        const rest = path.slice(from.length);
        const known = ["", "\\ok.cmd", "\\hooks", "\\hooks\\deny.cmd"].map((tail) => to.toLowerCase() + tail);
        const resolved = to + rest.replaceAll("/", "\\");
        if (!known.includes(resolved.toLowerCase()) && rest !== "")
          throw Object.assign(new Error("missing"), { code: "ENOENT" });
        return resolved;
      }
    throw Object.assign(new Error("missing"), { code: "ENOENT" });
  };
  const issues = (program: string) =>
    hookProgramLocationIssues(
      [
        {
          path: [],
          definition: HookDefinitionSchema.parse({
            id: "h",
            event: "run.finished",
            command: { program, shell: "cmd" },
          }),
        },
      ],
      [{ source: "workspace.root", path: "c:\\WORK" }],
      { variables: hookCommandVariables("D:\\Config", "win32"), rules: winRules, realPathOf: real },
    );

  it("accepts a program on another drive", async () => {
    expect(await issues("D:\\Hooks\\ok.cmd")).toEqual([]);
  });

  it.each([
    ["directly, in another case", "c:\\work\\hooks\\deny.cmd"],
    ["through a junction", "D:\\Hooks\\link\\hooks\\deny.cmd"],
    ["through ..", "C:\\Work\\hooks\\..\\hooks\\deny.cmd"],
    ["through .. folded the Windows way", "C:\\Other\\..\\Work\\hooks\\deny.cmd"],
    ["with forward slashes", "C:/Work/hooks/deny.cmd"],
    ["when it does not exist yet", "C:\\Work\\new\\x.cmd"],
  ])("refuses a program inside the workspace %s", async (_, program) => {
    expect((await issues(program)).map((issue) => issue.message)).toEqual([
      expect.stringContaining("inside workspace.root"),
    ]);
  });

  it("refuses a path that does not name its drive, rather than assume the current one", async () => {
    await expect(hookRealPath("\\Work\\hooks\\deny.cmd", winRules, real)).rejects.toThrow(/drive or share/);
    expect((await issues("/Work/hooks/deny.cmd")).map((issue) => issue.message)).toEqual([
      expect.stringContaining("drive or share"),
    ]);
  });

  it("expands ${ORRERY_HOOKS_DIR} with a backslash", () => {
    expect(hookCommandVariables("D:\\Config", "win32").ORRERY_HOOKS_DIR).toBe("D:\\Config\\hooks");
    expect(hookCommandVariables("D:\\", "win32").ORRERY_HOOKS_DIR).toBe("D:\\hooks");
    expect(hookCommandVariables("/", "posix").ORRERY_HOOKS_DIR).toBe("/hooks");
  });
});
