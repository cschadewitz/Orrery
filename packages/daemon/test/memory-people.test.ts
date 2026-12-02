/** Who a daemon principal is to project memory (#1395): the daemon owner, or nobody. */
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

describe("memoryPeople", () => {
  it("maps the bootstrap and loopback principals to the daemon owner, and nothing else without credentials", () => {
    const people = memoryPeople();
    expect(people.personFor(LOCAL_OWNER)).toBe(DAEMON_OWNER_PERSON);
    expect(people.personFor(LOCAL_PRINCIPAL.id)).toBe(DAEMON_OWNER_PERSON);
    expect(people.personFor("laptop")).toBeUndefined();
  });

  it("maps a principal with a current owner-preset credential to the daemon owner, and every other preset to nobody", async () => {
    const credentials = new CredentialStore();
    await credentials.issue({ principal: "laptop", preset: "owner" });
    await credentials.issue({ principal: "ops", preset: "operator" });
    await credentials.issue({ principal: "watcher", preset: "viewer" });
    await credentials.issue({ principal: "bot", preset: "client" });
    const revoked = await credentials.issue({ principal: "old-laptop", preset: "owner" });
    await credentials.revoke(revoked.credential.id);
    const people = memoryPeople(credentials);
    expect(people.personFor("laptop")).toBe(DAEMON_OWNER_PERSON);
    expect(people.personFor("ops")).toBeUndefined();
    expect(people.personFor("watcher")).toBeUndefined();
    expect(people.personFor("bot")).toBeUndefined();
    expect(people.personFor("old-laptop")).toBeUndefined();
    expect(people.personFor("nobody")).toBeUndefined();
  });

  it("gives the memory grants to the owner preset only, and never to a restricted principal", () => {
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
