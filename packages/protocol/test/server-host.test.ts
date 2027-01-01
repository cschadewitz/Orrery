/**
 * Repositories and workflows on a Windows server (#2415), as this computer drives it. The "server"
 * is a temporary directory standing in for `C:/`, and its PowerShell is a stand-in that runs the
 * same words here, so what is checked is this side: which system is asked, the paths, the answers
 * read back and the refusals. The program itself runs in server-host-windows-live.test.ts.
 */
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CourierPackage } from "../src/server-courier.js";
import {
  sameServerRoot,
  serverRootCommand,
  serverTransport,
  windowsHostProgram,
  windowsTransport,
} from "../src/server-host.js";
import { bundleRepository, hostRepositories, localGit, pushRepository } from "../src/server-repository.js";
import { copiedWorkflowPath, copyWorkflowFiles, serverRoot } from "../src/server-workflows.js";

const box = vi.hoisted(() => ({ disk: "", programs: [] as string[][] }));
const HOME = "C:/Users/dev";
const ROOT = `${HOME}/AppData/Local/orrery-server`;
const env = {
  ...process.env,
  GIT_AUTHOR_NAME: "t",
  GIT_AUTHOR_EMAIL: "t@example.invalid",
  GIT_COMMITTER_NAME: "t",
  GIT_COMMITTER_EMAIL: "t@example.invalid",
  GIT_CONFIG_NOSYSTEM: "1",
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_COUNT: "2",
  GIT_CONFIG_KEY_0: "maintenance.auto",
  GIT_CONFIG_VALUE_0: "false",
  GIT_CONFIG_KEY_1: "gc.auto",
  GIT_CONFIG_VALUE_1: "0",
};

vi.mock("../src/windows-remote.js", async (original) => ({
  ...(await original<object>()),
  runWindowsProgram: async (_tunnel: unknown, program: string) => {
    const words = [...program.split("\n", 1)[0]!.matchAll(/'([^']*)'/g)].map((match) => match[1]!);
    box.programs.push(words);
    const here = words.map((word) =>
      word.replace("%LOCALAPPDATA%", "C:/Users/dev/AppData/Local").replaceAll("C:/", `${box.disk}/`),
    );
    const ran = spawnSync(here[0]!, here.slice(1), { cwd: box.disk, env, encoding: "utf8" });
    const out = Buffer.from((ran.stdout ?? "").replaceAll(`${box.disk}/`, "C:/").replaceAll("\n", "\r\n"));
    return {
      code: 0,
      stdout: `noise\r\nORRERY_HOST ${ran.status ?? 255} ${out.toString("base64")}\r\n`,
      serverLines: [],
    };
  },
}));
vi.mock("../src/server-courier.js", async (original) => ({
  ...(await original<object>()),
  pushCourier: async (_transport: unknown, pkg: CourierPackage, os: string) => {
    expect(os).toBe("windows");
    mkdirSync(join(box.disk, "scratch"), { recursive: true });
    for (const file of pkg.files) copyFileSync(file.path, join(box.disk, "scratch", file.name));
    return { relative: "", path: "C:\\scratch" };
  },
  dropCourier: async () => rmSync(join(box.disk, "scratch"), { recursive: true, force: true }),
}));

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
const tmp = () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-server-host-test-"));
  dirs.push(dir);
  return dir;
};
const result = (code: number, stdout = "") => ({ code, stdout, serverLines: [] });

function server(setUp = true) {
  box.disk = tmp();
  box.programs.length = 0;
  mkdirSync(join(box.disk, setUp ? ROOT.slice(3) : HOME.slice(3)), { recursive: true });
  const commands: string[][] = [];
  const tunnel = {
    exec: async (command: readonly string[]) => {
      commands.push([...command]);
      return command[0] === "ver"
        ? result(0, "\r\nMicrosoft Windows [Version 10.0.26100.1]\r\n")
        : result(0, "as it is");
    },
    upload: async () => {},
  };
  return { tunnel, commands };
}

const git = (cwd: string, ...args: string[]) => {
  const ran = spawnSync("git", args, { cwd, env, encoding: "utf8" });
  if (ran.status !== 0) throw new Error(ran.stderr);
  return ran.stdout.trim();
};
async function push(local: string, transport: Parameters<typeof pushRepository>[0], name = "app") {
  const refs = ["refs/heads/main"];
  const bundle = await bundleRepository(localGit, local, refs);
  try {
    return await pushRepository(transport, bundle, { name, refs });
  } finally {
    rmSync(bundle.dir, { recursive: true, force: true });
  }
}

describe("serverTransport", () => {
  it("leaves a Linux server's tunnel as it is", async () => {
    const tunnel = { exec: async () => result(127), upload: async () => {} };
    expect(await serverTransport(tunnel)).toBe(tunnel);
  });

  it("runs only the file and git commands in PowerShell on Windows", async () => {
    const { tunnel, commands } = server();
    const host = await serverTransport(tunnel);
    expect(host.os).toBe("windows");
    expect((await host.exec(["C:/x/orrery.cmd", "auth"])).stdout).toBe("as it is");
    expect((await host.exec(["git", "--version"])).stdout).toMatch(/^git version .*\n$/);
    expect(commands).toEqual([["ver"], ["C:/x/orrery.cmd", "auth"]]);
    expect(box.programs).toEqual([["git", "--version"]]);
  });

  it("refuses a word that PowerShell could read as anything else", async () => {
    for (const word of ["it's", "a\nb", "a\\b", 'a"b', "$x", "\u2019", "`n", "a;b", ""])
      expect(() => windowsHostProgram(["test", "-e", word]), word).toThrow(/unsupported characters/);
    await expect(windowsTransport(server().tunnel).exec(["rm", "-f", "--", "a;b"])).rejects.toThrow(/unsupported/);
  });
});

describe("a Windows server's root", () => {
  it("names its launcher, and is one directory in either form", () => {
    expect(serverRootCommand("C:\\Users\\dev\\orrery-server")).toBe("C:/Users/dev/orrery-server/orrery.cmd");
    expect(serverRootCommand(ROOT)).toBe(`${ROOT}/orrery.cmd`);
    expect(serverRootCommand("/home/dev/orrery-server")).toBe("/home/dev/orrery-server/orrery");
    expect(serverRootCommand("C:\\Users\\a b\\orrery-server")).toBeUndefined();
    expect(sameServerRoot("c:\\users\\Dev\\orrery-server", "C:/Users/dev/orrery-server")).toBe(true);
    expect(sameServerRoot("/home/Dev", "/home/dev")).toBe(false);
  });
});

describe("a repository on a Windows server", () => {
  it("is pushed, moved forward, listed, and never overwritten", async () => {
    const local = tmp();
    const commit = (text: string, ...more: string[]) => {
      writeFileSync(join(local, "README.md"), text);
      git(local, "add", ".");
      git(local, "commit", "-q", "-m", text, ...more);
    };
    git(local, "init", "-q", "-b", "main");
    commit("one");
    const host = await serverTransport(server().tunnel);
    expect(await push(local, host)).toMatchObject({
      hub: `${ROOT}/repos/app.git`,
      checkout: `${ROOT}/checkouts/app`,
      checkoutState: { kind: "created" },
    });
    commit("two");
    expect((await push(local, host)).checkoutState).toEqual({ kind: "updated" });
    expect(await hostRepositories(host)).toMatchObject([
      { name: "app", branches: ["refs/heads/main"], workspace: { repo: `${ROOT}/checkouts/app` } },
    ]);
    commit("other", "--amend");
    await expect(push(local, host)).rejects.toThrow(/Nothing was overwritten/);
  });

  it("is refused on a machine that is not an Orrery server", async () => {
    const host = await serverTransport(server(false).tunnel);
    await expect(serverRoot(host)).rejects.toThrow(/not an Orrery server yet/);
  });
});

describe("a workflow on a Windows server", () => {
  const TEXT =
    "id: hello\nname: Hello\nstart: s\nnodes:\n  s: { type: start }\n  e: { type: end }\nedges: [{ from: s, to: e }]\n";
  const sha256 = createHash("sha256").update(TEXT).digest("hex");

  it("is copied under the root once, and refused where the directory leads elsewhere", async () => {
    const file = join(tmp(), "hello.yaml");
    writeFileSync(file, TEXT);
    const host = await serverTransport(server().tunnel);
    const root = await serverRoot(host);
    expect(root).toBe(ROOT);
    const dest = copiedWorkflowPath(root, "hello", sha256);
    for (let run = 0; run < 2; run++)
      expect(await copyWorkflowFiles(host, [{ file, sha256, dest }])).toEqual({ installed: [dest], notInstalled: [] });

    const copied = join(box.disk, ROOT.slice(3), "copied");
    rmSync(copied, { recursive: true });
    symlinkSync(tmp(), copied);
    await expect(copyWorkflowFiles(host, [{ file, sha256, dest }])).rejects.toThrow(/not a directory of/);
  });
});
