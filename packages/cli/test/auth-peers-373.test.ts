/** `orrery auth issue --peers` grants `peers.use` (#373), and is refused while the flag is off. */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { openAuthDirectory } from "@orrery/daemon";
import { authCommand } from "../src/commands/auth.js";
import type { CommandContext } from "../src/commands/index.js";

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-auth-peers-"));
  await writeFile(join(dir, "orrery.config.yaml"), "version: 1\nworkflows: []\ntemplates: []\n", "utf8");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

const issue = (principal: string, flags: CommandContext["flags"]) =>
  authCommand({
    cwd: dir,
    flags: { json: true, ...flags },
    positionals: ["issue", principal],
    out: () => {},
    err: () => {},
  });
const stored = (principal: string) =>
  openAuthDirectory(join(dir, "auth"))
    .credentials.list()
    .find((c) => c.principal === principal);

describe("auth issue --peers", () => {
  it("is refused while peer collaboration is off, and issues nothing", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    await expect(issue("bot", { peers: true })).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    expect(stored("bot")).toBeUndefined();
    // The generic spelling is refused the same way.
    await expect(issue("bot", { permission: ["runs.read", "peers.use"] })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    expect(stored("bot")).toBeUndefined();
  });

  it("adds peers.use to the preset's grants, kept in peerPermissions; without it a client holds none", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "peer-collaboration");
    expect(await issue("bot", { peers: true })).toBe(0);
    expect(stored("bot")!.peerPermissions).toEqual(["peers.use"]);
    expect(stored("bot")!.permissions).not.toContain("peers.use");
    expect(stored("bot")!.scope.runs).toBe("owned");
    expect(await issue("plain", {})).toBe(0);
    expect(stored("plain")!.peerPermissions).toBeUndefined();
    expect(await issue("narrow", { permission: ["runs.read"], peers: true })).toBe(0);
    expect(stored("narrow")).toMatchObject({ permissions: ["runs.read"], peerPermissions: ["peers.use"] });
  });
});
