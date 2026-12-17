/**
 * Who a daemon actor is to project memory (#1395): decided from the exact credential that
 * authenticated it. Synthetic credential records only.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { z } from "zod";
import {
  CredentialStore,
  DAEMON_OWNER_PERSON,
  holds,
  LOCAL_OWNER,
  LOCAL_PRINCIPAL,
  memoryPeople,
  PRESET_NAMES,
  PRESETS,
} from "../src/index.js";

describe("memoryPeople under token authentication", () => {
  it("an owner credential is the daemon owner; a bounded credential on the same principal is nobody", async () => {
    const credentials = new CredentialStore();
    const ownerCred = (await credentials.issue({ principal: "laptop", preset: "owner" })).credential.id;
    const clientCred = (await credentials.issue({ principal: "laptop", preset: "client" })).credential.id;
    const people = memoryPeople(credentials);
    expect(people.personFor({ principalId: "laptop", credentialId: ownerCred })).toBe(DAEMON_OWNER_PERSON);
    expect(people.personFor({ principalId: "laptop", credentialId: clientCred })).toBeUndefined();
    // No credential, or one that belongs to another principal, is nobody.
    expect(people.personFor({ principalId: "laptop" })).toBeUndefined();
    expect(people.personFor({ principalId: "someone", credentialId: ownerCred })).toBeUndefined();
    expect(people.personFor({ principalId: "laptop", credentialId: "unknown-cred" })).toBeUndefined();
  });

  it("every other preset is nobody, and so is a revoked owner credential", async () => {
    const credentials = new CredentialStore();
    const issue = async (principal: string, preset: keyof typeof PRESETS) =>
      (await credentials.issue({ principal, preset })).credential.id;
    const people = memoryPeople(credentials);
    for (const preset of ["operator", "viewer", "client"] as const)
      expect(people.personFor({ principalId: preset, credentialId: await issue(preset, preset) })).toBeUndefined();
    const revoked = await issue("old-laptop", "owner");
    await credentials.revoke(revoked);
    expect(people.personFor({ principalId: "old-laptop", credentialId: revoked })).toBeUndefined();
  });

  it("the local bootstrap credential is the owner while current, and its name alone is not", async () => {
    const credentials = new CredentialStore();
    const bootstrap = (await credentials.issue({ principal: LOCAL_OWNER, preset: "owner", bootstrap: true })).credential
      .id;
    const people = memoryPeople(credentials);
    expect(people.personFor({ principalId: LOCAL_OWNER, credentialId: bootstrap })).toBe(DAEMON_OWNER_PERSON);
    expect(people.personFor({ principalId: LOCAL_OWNER })).toBeUndefined();
    expect(people.personFor({ principalId: LOCAL_PRINCIPAL.id })).toBeUndefined();
  });
});

describe("memoryPeople in the loopback compatibility mode", () => {
  it("the loopback principal is the daemon owner, and nothing else is", () => {
    const people = memoryPeople();
    expect(people.personFor({ principalId: LOCAL_PRINCIPAL.id })).toBe(DAEMON_OWNER_PERSON);
    expect(people.personFor({ principalId: LOCAL_OWNER })).toBeUndefined();
    expect(people.personFor({ principalId: "laptop", credentialId: "x" })).toBeUndefined();
  });
});

describe("memory grants", () => {
  afterEach(() => vi.unstubAllEnvs());

  it("are never in a preset's record, so a credential issued with the flag off stays readable by an older release", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    for (const preset of PRESET_NAMES) {
      expect(PRESETS[preset].permissions as readonly string[]).not.toContain("memory.read");
      expect(PRESETS[preset].permissions as readonly string[]).not.toContain("memory.write");
    }
    const credentials = new CredentialStore();
    const issued = await credentials.issue({ principal: "laptop", preset: "owner" });
    expect(issued.credential.permissions).not.toContain("memory.read");
    expect(issued.credential.permissions).not.toContain("memory.write");
  });

  it("are given with the owner preset only while project memory is on", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
    const credentials = new CredentialStore();
    const owner = await credentials.issue({ principal: "laptop", preset: "owner" });
    expect(owner.credential.memoryPermissions).toEqual(["memory.read", "memory.write"]);
    expect(owner.credential.permissions).not.toContain("memory.read");
    for (const preset of ["operator", "viewer", "client"] as const) {
      const other = await credentials.issue({ principal: preset, preset });
      expect(other.credential.permissions).not.toContain("memory.read");
      expect(other.credential.memoryPermissions).toBeUndefined();
    }
  });

  it("issued with the flag on, stay out of what a release from before them reads (#1395)", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
    const dir = await mkdtemp(join(tmpdir(), "orrery-memory-grants-"));
    try {
      const file = join(dir, "credentials.json");
      const credentials = new CredentialStore({ file });
      const ownerCred = (await credentials.issue({ principal: "laptop", preset: "owner" })).credential.id;
      const botCred = (await credentials.issue({ principal: "bot", preset: "client" })).credential.id;
      // The new reader grants them.
      const current = credentials.current(ownerCred);
      expect(current.ok && holds(current.principal, "memory.read")).toBe(true);
      expect(current.ok && holds(current.principal, "memory.write")).toBe(true);
      // The 0.8.2 reader, frozen here: its permission list and its (non-strict) record schema.
      const OLD_PERMISSIONS = [
        "host.telemetry.read",
        "runs.read",
        "artifacts.read",
        "workflows.read",
        "runs.start",
        "runs.control",
        "inputs.answer",
        "permissions.grant",
        "claims.release",
        "plan.read",
        "plan.write",
        "agents.read",
        "agents.ping",
        "config.read",
        "config.write",
        "daemon.maintenance",
        "secrets.read",
        "secrets.use",
        "capabilities.use",
      ] as const;
      const OldFile = z.object({
        version: z.literal(1),
        credentials: z.array(
          z.object({ id: z.string(), principal: z.string(), permissions: z.array(z.enum(OLD_PERMISSIONS)) }),
        ),
      });
      const old = OldFile.parse(JSON.parse(await readFile(file, "utf8")));
      expect(old.credentials.map((c) => c.id)).toEqual([ownerCred, botCred]);
      for (const record of old.credentials) expect(JSON.stringify(record)).not.toContain("memory");
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  it("are never held by a restricted principal", () => {
    const restricted = {
      id: "bot",
      kind: "credential" as const,
      permissions: new Set(["memory.read", "memory.write"] as const),
      scope: { workflows: "*" as const, runs: "owned" as const },
    };
    expect(holds(restricted, "memory.read")).toBe(false);
    expect(holds(restricted, "memory.write")).toBe(false);
  });
});
