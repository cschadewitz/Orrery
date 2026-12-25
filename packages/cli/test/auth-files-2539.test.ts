/**
 * `orrery auth issue` and the workspace file grant (#2539): given with a preset or by name while the
 * incubating flag `remote-files` is on, refused by name while it is off.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { openAuthDirectory } from "@orrery/daemon";
import { authCommand } from "../src/commands/auth.js";
import type { CommandContext } from "../src/commands/index.js";

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-auth-files-"));
  await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

const run = async (positionals: string[], flags: CommandContext["flags"] = {}) => {
  const out: string[] = [];
  await authCommand({ cwd: dir, flags, positionals, out: (line) => out.push(line), err: () => {} });
  return out.join("\n");
};
const stored = (principal: string) =>
  openAuthDirectory(join(dir, "auth"))
    .credentials.list()
    .find((c) => c.principal === principal);

it("is given with the presets that carry it, or by name, and shown in the list", async () => {
  vi.stubEnv("ORRERY_INCUBATING", "remote-files");
  await run(["issue", "laptop"]);
  await run(["issue", "desk"], { preset: "operator" });
  await run(["issue", "screen"], { preset: "viewer" });
  await run(["issue", "narrow"], { permission: ["runs.read", "files.read"] });
  for (const principal of ["laptop", "desk", "narrow"])
    expect(stored(principal)!.filePermissions, principal).toEqual(["files.read"]);
  expect(stored("narrow")!.permissions).toEqual(["runs.read"]);
  expect(stored("screen")!.filePermissions).toBeUndefined();
  const list = (await run(["list"])).split("\n");
  expect(list.filter((line) => / files\b/.test(line))).toHaveLength(3);
});

it("is refused by name while the flag is off, and in no preset", async () => {
  vi.stubEnv("ORRERY_INCUBATING", "");
  await expect(run(["issue", "narrow"], { permission: ["runs.read", "files.read"] })).rejects.toMatchObject({
    code: "CONFIG_INVALID",
    message: expect.stringContaining("remote-files"),
  });
  expect(stored("narrow")).toBeUndefined();
  await run(["issue", "laptop"]);
  expect(stored("laptop")!.filePermissions).toBeUndefined();
});
