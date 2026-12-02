/**
 * Who a daemon actor is to project memory (#1395): decided from the exact credential that
 * authenticated it. Synthetic credential records only.
 */
import { describe, expect, it } from "vitest";
import {
  CredentialStore,
  DAEMON_OWNER_PERSON,
  holds,
  LOCAL_OWNER,
  LOCAL_PRINCIPAL,
  memoryPeople,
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
  it("are in the owner preset only, and never held by a restricted principal", () => {
    expect(PRESETS.owner.permissions).toEqual(expect.arrayContaining(["memory.read", "memory.write"]));
    for (const preset of ["operator", "viewer", "client"] as const) {
      expect(PRESETS[preset].permissions as readonly string[]).not.toContain("memory.read");
      expect(PRESETS[preset].permissions as readonly string[]).not.toContain("memory.write");
    }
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
