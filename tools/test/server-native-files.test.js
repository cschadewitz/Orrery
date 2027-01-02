/** The Windows server bundle's native addons (#2413): one list, checked inputs, and the lock token the check plants. */
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it } from "vitest";
import { SERVER_NATIVE_FILES, checkedInput } from "../packaged-windows/server-native-files.js";
import { checkNative, lockToken } from "../deploy/server-bundle-native-check.mjs";

const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");

it("builds exactly the files the bundle requires", () => {
  const listed = read("tools/deploy/server-bundle.py").match(/^NATIVE_FILES = \(([^)]*)\)$/m)[1];
  expect([...listed.matchAll(/"([^"]+)"/g)].map((match) => match[1])).toEqual([...SERVER_NATIVE_FILES]);
});

it("accepts a download only by its one line in SHASUMS256.txt", () => {
  const bytes = Buffer.from("library");
  const line = `${createHash("sha256").update(bytes).digest("hex")}  win-x64/node.lib`;
  expect(checkedInput("win-x64/node.lib", bytes, `${line}\n`)).toBe(bytes);
  for (const sums of ["", `${line}\n${line}\n`, line.replace("win-x64", "win-arm64"), line.replace(/^./, "x")])
    expect(() => checkedInput("win-x64/node.lib", bytes, sums)).toThrow("SHASUMS256.txt");
  expect(() => checkedInput("win-x64/node.lib", Buffer.from("other"), line)).toThrow("SHASUMS256.txt");
});

it("plants a lock token of the shape the store recognises", () => {
  const source = read("packages/store/src/file-lock.ts");
  const uuid = source.match(/^const UUID = "([^"]+)";$/m)[1];
  const named = source.match(/^const NAMED = new RegExp\(`([^`]+)`\);$/m)[1];
  const pattern = new RegExp(named.replaceAll("\\\\", "\\").replace("${UUID}", uuid));
  const { name, machine } = lockToken({ bootCount: 26, machine: "ABC" }, 42, "host");
  expect(pattern.exec(name)?.slice(1)).toEqual(["1a".padStart(32, "0"), machine]);
});

it("runs the check on the pull request's bundle and on the signed one", () => {
  for (const workflow of ["windows-server-bundle.yml", "release-server-bundle-windows.yml"])
    expect(read(`.github/workflows/${workflow}`)).toContain("tools/deploy/server-bundle-native-check.ps1 -Bundle ");
});

it("refuses a bundle that disagrees with its release about hooks on Windows", async () => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-native-check-"));
  try {
    const native = join(dir, "native", "diagnostics", "win32-x64");
    mkdirSync(native, { recursive: true });
    writeFileSync(join(dir, "orrery-server.json"), JSON.stringify({ node: "node.exe", entry: "daemon.mjs" }));
    await expect(checkNative(dir)).rejects.toThrow("the bundle has no hook_job.node");
    writeFileSync(join(native, "hook_job.node"), "");
    await expect(checkNative(dir, { hooks: false })).rejects.toThrow("the bundle has hook_job.node");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

it("asks the release's own source whether its bundle runs hooks on Windows", () => {
  const workflow = read(".github/workflows/release-server-bundle-windows.yml");
  const looked = workflow.match(/grep -q -e '([^']+)' (tools\/packaged-windows\/\S+)/);
  expect(read(looked[2])).toContain(looked[1]);
  expect(workflow).toContain('-NoHooks:($env:HOOKS -eq "false")');
});
