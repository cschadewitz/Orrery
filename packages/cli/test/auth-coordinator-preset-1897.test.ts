/**
 * `orrery auth issue --preset coordinator` and `orrery remote enroll|unenroll --coordinator`
 * (#1897): the coordinator's remote use, behind the incubating `coordinator-remote` flag (#1908; the
 * coordinator itself is experimental). The preset only with that flag on, never widened, and the
 * enrollment purpose refused, naming the flag, before anything is read or sent with either flag off.
 */
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setProcessOptIns } from "@orrery/core";
import { openAuthDirectory, PRESETS } from "@orrery/daemon";
import { authCommand } from "../src/commands/auth.js";
import type { CommandContext } from "../src/commands/index.js";
import { remoteEnrollCommand, remoteUnenrollCommand } from "../src/commands/remote-enroll.js";

let dir: string;
beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "coordinator-remote");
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
  setProcessOptIns({});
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

  it("is not offered with the coordinator-remote flag off, and says which flag it needs", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    await expect(issue("coordinator-ws", {})).rejects.toThrow(
      /--preset coordinator needs the incubating 'coordinator-remote' flag: set ORRERY_INCUBATING=coordinator-remote$/,
    );
    await expect(authCommand(ctx(["issue", "x"], { preset: "nope" }))).rejects.toThrow(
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
  it("refuses to enroll with either flag off, naming it, before connecting or writing anything", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    await expect(remoteEnrollCommand(ctx(["enroll", "box"], { coordinator: true }))).rejects.toThrow(
      /--coordinator needs the incubating 'coordinator-remote' flag: set ORRERY_INCUBATING=coordinator-remote/,
    );
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "coordinator-remote");
    await expect(remoteEnrollCommand(ctx(["enroll", "box"], { coordinator: true }))).rejects.toThrow(
      /--coordinator needs the experimental 'coordinator' flag/,
    );
    expect(existsSync(join(dir, "auth"))).toBe(false);
  });

  it("reads the coordinator's opt-in from the workspace's own configuration", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "");
    await writeFile(
      join(dir, "orrery.config.yaml"),
      ["version: 1", "workflows: []", "templates: []", "experimental: { coordinator: true }", ""].join("\n"),
      "utf8",
    );
    // The coordinator is on from the file; remote use still needs its incubating flag.
    await expect(remoteEnrollCommand(ctx(["enroll", "box"], { coordinator: true }))).rejects.toThrow(
      /needs the incubating 'coordinator-remote' flag/,
    );
    expect(existsSync(join(dir, "auth"))).toBe(false);
  });

  it("unenrolls only with --coordinator, and with nothing enrolled has nothing to revoke", async () => {
    await expect(remoteUnenrollCommand(ctx(["unenroll", "box"], {}))).rejects.toThrow(/pass --coordinator/);
    const out: string[] = [];
    // Taking authority back is not gated by the flag.
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "");
    expect(
      await remoteUnenrollCommand({ ...ctx(["unenroll", "box"], { coordinator: true }), out: (l) => out.push(l) }),
    ).toBe(0);
    expect(JSON.parse(out.join("\n"))).toEqual({ removed: null, pending: [] });
  });

  it("takes an existing enrollment back even when the local store refuses to start", async () => {
    // A store from before 0.7 (unmarked, holding data): ordinary startup and enrollment refuse it
    // (CARRYOVER_REQUIRED). Taking authority back works from the auth record alone.
    await mkdir(join(dir, ".orrery", "runs"), { recursive: true });
    await writeFile(join(dir, ".orrery", "runs", "old.json"), "{}\n", "utf8");
    const remotes = join(dir, "auth", "remotes");
    await mkdir(remotes, { recursive: true });
    const record = join(remotes, "box.coordinator.json");
    await writeFile(
      record,
      JSON.stringify({
        version: 1,
        profile: "box",
        route: {
          destination: "me@127.0.0.1",
          sshPort: null,
          jump: null,
          remotePort: 6722,
          serverCommand: null,
          serverConfig: null,
        },
        keys: "SHA256:test",
        workspaceId: "w-remote",
        principalId: "coordinator-w-local",
        credentialId: "AAAAAAAAAAAA",
        enrolledAt: new Date().toISOString(),
        purpose: "coordinator",
      }),
      "utf8",
    );
    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
    vi.stubEnv("ORRERY_INCUBATING", "coordinator-remote");
    await expect(remoteEnrollCommand(ctx(["enroll", "box"], { coordinator: true }))).rejects.toMatchObject({
      reason: "CARRYOVER_REQUIRED",
    });
    const out: string[] = [];
    expect(
      await remoteUnenrollCommand({ ...ctx(["unenroll", "box"], { coordinator: true }), out: (l) => out.push(l) }),
    ).toBe(0);
    expect(JSON.parse(out.join("\n"))).toMatchObject({ removed: "AAAAAAAAAAAA", pending: [] });
    expect(existsSync(record)).toBe(false);
  });
});
