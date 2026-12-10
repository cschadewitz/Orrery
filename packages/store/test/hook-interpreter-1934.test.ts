/**
 * #1934: an interpreter or shell named by a bare name is resolved on PATH when a hook is trusted,
 * to the absolute path the trust records; never through the working directory, never guessed.
 */
import { chmod, mkdir, mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { hookPathRules, HookPathError } from "@orrery/core";
import { resolveHookInterpreter } from "../src/index.js";

const posixOnly = it.skipIf(process.platform === "win32");
let base: string;

beforeEach(async () => {
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-interpreter-")));
});
afterEach(async () => {
  await rm(base, { recursive: true, force: true });
});

async function executable(dir: string, name: string, mode = 0o755): Promise<string> {
  await mkdir(dir, { recursive: true });
  const path = join(dir, name);
  await writeFile(path, "#!/bin/sh\n");
  await chmod(path, mode);
  return path;
}

describe("resolveHookInterpreter (#1934)", () => {
  posixOnly("takes the first executable regular file on PATH, links resolved", async () => {
    const first = join(base, "first");
    const second = join(base, "second");
    await executable(first, "node", 0o644); // not executable: skipped
    await mkdir(join(first, "python3")); // a directory: skipped
    const real = await executable(join(base, "real"), "node-22");
    await mkdir(second);
    await symlink(real, join(second, "node"));
    await executable(join(base, "third"), "node");
    const env = { PATH: [first, second, join(base, "third")].join(":") };
    expect(await resolveHookInterpreter("node", { env })).toBe(real);
  });

  it("never looks in the working directory: empty and relative PATH entries are skipped", async () => {
    const tried: string[] = [];
    const executableAt = (path: string) => {
      tried.push(path);
      return Promise.resolve(false);
    };
    const env = { PATH: "::.:node_modules/.bin:/opt/tools" };
    await expect(
      resolveHookInterpreter("node", { env, rules: hookPathRules("linux"), executable: executableAt }),
    ).rejects.toBeInstanceOf(HookPathError);
    expect(tried).toEqual(["/opt/tools/node"]);
  });

  posixOnly("an absolute interpreter is its real path; a missing name is an error", async () => {
    const real = await executable(join(base, "bin"), "sh-real");
    await symlink(real, join(base, "bin", "sh-link"));
    expect(await resolveHookInterpreter(join(base, "bin", "sh-link"))).toBe(real);
    await expect(resolveHookInterpreter("no-such-interpreter", { env: { PATH: base } })).rejects.toThrow(
      "'no-such-interpreter' was not found on PATH",
    );
  });

  it("Windows: tries the name as written when it has an extension, then each PATHEXT extension", async () => {
    const files = new Set(["C:\\Tools\\pwsh.exe", "C:\\Python\\py.cmd", "D:\\Bin\\node.EXE"]);
    const seen: string[] = [];
    const options = {
      rules: hookPathRules("win32"),
      executable: (path: string) => {
        seen.push(path);
        return Promise.resolve(files.has(path));
      },
      realPathOf: (path: string) => Promise.resolve(path),
    };
    expect(
      await resolveHookInterpreter("pwsh", { ...options, env: { Path: "relative;C:\\Tools", PATHEXT: ".COM;.EXE" } }),
    ).toBe("C:\\Tools\\pwsh.exe");
    // `relative` was never tried; .com before .exe.
    expect(seen).toEqual(["C:\\Tools\\pwsh.com", "C:\\Tools\\pwsh.exe"]);
    expect(await resolveHookInterpreter("py.cmd", { ...options, env: { PATH: "C:\\Python" } })).toBe(
      "C:\\Python\\py.cmd",
    );
    // PATHEXT unset: .COM;.EXE;.BAT;.CMD.
    seen.length = 0;
    await expect(resolveHookInterpreter("node", { ...options, env: { PATH: "D:\\Elsewhere" } })).rejects.toThrow(
      "not found on PATH",
    );
    expect(seen).toEqual([
      "D:\\Elsewhere\\node.com",
      "D:\\Elsewhere\\node.exe",
      "D:\\Elsewhere\\node.bat",
      "D:\\Elsewhere\\node.cmd",
    ]);
  });
});
