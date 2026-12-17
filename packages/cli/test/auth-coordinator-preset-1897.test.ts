/**
 * `orrery auth issue --preset coordinator` and `orrery remote enroll|unenroll --coordinator`
 * (#1897; incubating flag `coordinator`): the preset only with the flag on, never widened, and the
 * enrollment purpose refused before anything is read or sent with the flag off.
 */
import { existsSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { openAuthDirectory, PRESETS } from "@orrery/daemon";
import { authCommand } from "../src/commands/auth.js";
import type { CommandContext } from "../src/commands/index.js";
import { remoteEnrollCommand, remoteUnenrollCommand } from "../src/commands/remote-enroll.js";

let dir: string;
beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "coordinator");
  dir = await mkdtemp(join(tmpdir(), "orrery-auth-coordinator-"));
  await writeFile(
    join(dir, "orrery.config.yaml"),
    [
      "version: 1",
      "workflows: []",
      "templates: []",
      "secrets:",
      "  npm: { host: local, provider: env, name: NPM_TOKEN }",
      "remotes:",
      "  - { id: box, name: Box, destination: me@127.0.0.1, remotePort: 6722 }",
      "",
    ].join("\n"),
    "utf8",
  );
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

const ctx = (positionals: string[], flags: CommandContext["flags"]): CommandContext => ({
  cwd: dir,
  flags: { json: true, ...flags },
  positionals,
  out: () => {},
  err: () => {},
});
const issue = (principal: string, flags: CommandContext["flags"]) =>
  authCommand(ctx(["issue", principal], { preset: "coordinator", ...flags }));
const stored = (principal: string) =>
  openAuthDirectory(join(dir, "auth"))
    .credentials.list()
    .find((c) => c.principal === principal);

describe("auth issue --preset coordinator", () => {
  it("issues exactly the preset, unrestricted", async () => {
    expect(await issue("coordinator-ws", {})).toBe(0);
    const c = stored("coordinator-ws")!;
    expect([...c.permissions].sort()).toEqual([...PRESETS.coordinator.permissions].sort());
    expect(c.scope).toEqual({ workflows: "*", runs: "all" });
    expect(c.secrets).toBeUndefined();
    expect(c.capabilities).toBeUndefined();
  });

  it("is not offered with the coordinator flag off", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    await expect(issue("coordinator-ws", {})).rejects.toThrow(
      /--preset must be one of owner, operator, viewer, client$/,
    );
    expect(stored("coordinator-ws")).toBeUndefined();
  });

  it("narrows with --permission, and never widens", async () => {
    expect(await issue("looker", { permission: ["runs.read", "workflows.read"] })).toBe(0);
    expect([...stored("looker")!.permissions].sort()).toEqual(["runs.read", "workflows.read"]);
    for (const extra of ["config.write", "config.read", "permissions.grant", "memory.read", "secrets.read"])
      await expect(issue("wide", { permission: ["runs.read", extra] })).rejects.toThrow(
        /not in the coordinator preset/,
      );
    expect(stored("wide")).toBeUndefined();
  });

  it("refuses a secret, capability, judge-disclosure or plan grant", async () => {
    for (const flags of [
      { secret: ["npm@local"] },
      { secret: ["*"] },
      { "mcp-server": ["*"] },
      { skill: ["*"] },
      { "judge-disclosure": true },
      { "plan-scope": ["p1"] },
    ])
      await expect(issue("grantee", flags)).rejects.toThrow(/holds no secret, capability/);
    expect(stored("grantee")).toBeUndefined();
  });

  it("refuses a workflow or run scope, which would leave its workspace reads unusable", async () => {
    await expect(issue("narrow", { "workflow-scope": ["w1"] })).rejects.toThrow(/cover the whole workspace/);
    await expect(issue("owned", { "runs-scope": "owned" })).rejects.toThrow(/cover the whole workspace/);
  });
});

describe("remote enroll|unenroll --coordinator", () => {
  it("refuses to enroll with the coordinator flag off, before reading the config or connecting", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    await expect(remoteEnrollCommand(ctx(["enroll", "box"], { coordinator: true }))).rejects.toThrow(
      /incubating coordinator feature/,
    );
    expect(existsSync(join(dir, "auth"))).toBe(false);
  });

  it("unenrolls only with --coordinator, and with nothing enrolled has nothing to revoke", async () => {
    await expect(remoteUnenrollCommand(ctx(["unenroll", "box"], {}))).rejects.toThrow(/pass --coordinator/);
    const out: string[] = [];
    // Taking authority back is not gated by the flag.
    vi.stubEnv("ORRERY_INCUBATING", "");
    expect(
      await remoteUnenrollCommand({ ...ctx(["unenroll", "box"], { coordinator: true }), out: (l) => out.push(l) }),
    ).toBe(0);
    expect(JSON.parse(out.join("\n"))).toEqual({ removed: null, pending: [] });
  });
});
