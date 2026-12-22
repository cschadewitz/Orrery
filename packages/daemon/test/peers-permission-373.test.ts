/**
 * `peers.use` (#373, experimental flag `peer-collaboration`): given with the owner preset only while
 * the flag is on, stored apart in `peerPermissions` so an older reader still reads the file, and
 * held by two principals exactly as each was granted. Synthetic credential records only.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { z } from "zod";
import {
  CredentialError,
  CredentialStore,
  holds,
  ownerPresetPermissions,
  PEER_PERMISSIONS,
  PERMISSIONS,
} from "../src/auth/index.js";

afterEach(() => vi.unstubAllEnvs());

describe("peers.use", () => {
  it("is a permission of its own, never a workspace grant and never in a preset but the owner's with the flag on", async () => {
    expect(PERMISSIONS).toContain("peers.use");
    // `peers.participate` is principal participation's own grant (#1890), never `peers.use`.
    expect(PERMISSIONS).toContain("peers.participate");
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    expect(ownerPresetPermissions()).not.toContain("peers.use");
    const off = await new CredentialStore().issue({ principal: "laptop", preset: "owner" });
    expect(off.credential.peerPermissions).toBeUndefined();
    vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
    expect(ownerPresetPermissions()).toEqual(expect.arrayContaining([...PEER_PERMISSIONS]));
    const credentials = new CredentialStore();
    const owner = await credentials.issue({ principal: "laptop", preset: "owner" });
    expect(owner.credential.peerPermissions).toEqual(["peers.use"]);
    expect(owner.credential.permissions).not.toContain("peers.use");
    for (const preset of ["operator", "viewer", "client"] as const) {
      const other = await credentials.issue({ principal: preset, preset });
      expect(other.credential.peerPermissions).toBeUndefined();
    }
  });

  it("two principals, overlapping and disjoint grants: each holds exactly what it was given, restricted scopes included", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
    const credentials = new CredentialStore();
    const alice = await credentials.issue({
      principal: "alice",
      permissions: ["runs.read", "runs.start", "peers.use"],
      scope: { workflows: ["team"], runs: "owned" },
    });
    const bob = await credentials.issue({
      principal: "bob",
      permissions: ["runs.read", "runs.start"],
      scope: { workflows: ["team", "solo"], runs: "owned" },
    });
    const a = credentials.current(alice.credential.id);
    const b = credentials.current(bob.credential.id);
    expect(a.ok && holds(a.principal, "peers.use")).toBe(true);
    expect(b.ok && holds(b.principal, "peers.use")).toBe(false);
    // Both hold the grants they share.
    expect(a.ok && holds(a.principal, "runs.start")).toBe(true);
    expect(b.ok && holds(b.principal, "runs.start")).toBe(true);
    // Revoking the credential ends the grant at the next check.
    await credentials.revoke(alice.credential.id);
    expect(credentials.current(alice.credential.id).ok).toBe(false);
  });

  it("issued with the flag on, stays out of what a release from before it reads", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
    const dir = await mkdtemp(join(tmpdir(), "orrery-peer-grants-"));
    try {
      const file = join(dir, "credentials.json");
      const credentials = new CredentialStore({ file });
      await credentials.issue({ principal: "laptop", preset: "owner" });
      // A reader from before `peers.use`: its permission list (today's less the new one) and a
      // non-strict record schema that drops unknown keys.
      const OLD = PERMISSIONS.filter((p) => p !== "peers.use") as [string, ...string[]];
      const OldFile = z.object({
        version: z.literal(1),
        credentials: z.array(z.object({ id: z.string(), permissions: z.array(z.enum(OLD)) })),
      });
      const old = OldFile.parse(JSON.parse(await readFile(file, "utf8")));
      expect(old.credentials).toHaveLength(1);
      expect(JSON.stringify(old.credentials[0])).not.toContain("peers");
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  describe("the dark-launch rule holds on the resolved grant, not only on --peers", () => {
    const holdsPeers = (credentials: CredentialStore, id: string) => {
      const current = credentials.current(id);
      return current.ok && holds(current.principal, "peers.use");
    };

    it("refuses a new peer grant on every issuance path while the flag is off, and issues nothing", async () => {
      vi.stubEnv("ORRERY_EXPERIMENTAL", "");
      const credentials = new CredentialStore();
      await expect(
        credentials.issue({
          principal: "bot",
          permissions: ["runs.read", "peers.use"],
          scope: { workflows: "*", runs: "owned" },
        }),
      ).rejects.toBeInstanceOf(CredentialError);
      await expect(
        credentials.issue({ principal: "bot", permissions: ["peers.use"], scope: { workflows: "*", runs: "owned" } }),
      ).rejects.toThrow(/peer-collaboration/);
      expect(credentials.list()).toEqual([]);
    });

    it("keeps a stored grant dormant while the flag is off and live while it is on", async () => {
      vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
      const credentials = new CredentialStore();
      const { credential } = await credentials.issue({
        principal: "bot",
        permissions: ["runs.read", "peers.use"],
        scope: { workflows: "*", runs: "owned" },
      });
      expect(holdsPeers(credentials, credential.id)).toBe(true);
      vi.stubEnv("ORRERY_EXPERIMENTAL", "");
      expect(holdsPeers(credentials, credential.id)).toBe(false);
      vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
      expect(holdsPeers(credentials, credential.id)).toBe(true);
    });

    it("rotation copies a stored grant verbatim, dormant while the flag is off, and never adds one", async () => {
      vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
      const credentials = new CredentialStore();
      const granted = await credentials.issue({
        principal: "bot",
        permissions: ["runs.read", "peers.use"],
        scope: { workflows: "*", runs: "owned" },
      });
      // An older-format record: issued with no peer grant at all.
      const older = await credentials.issue({
        principal: "old",
        permissions: ["runs.read"],
        scope: { workflows: "*", runs: "owned" },
      });
      vi.stubEnv("ORRERY_EXPERIMENTAL", "");
      const rotated = await credentials.rotate(granted.credential.id);
      expect(rotated.credential.peerPermissions).toEqual(["peers.use"]);
      expect(rotated.credential.permissions).not.toContain("peers.use");
      expect(holdsPeers(credentials, rotated.credential.id)).toBe(false);
      vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
      expect(holdsPeers(credentials, rotated.credential.id)).toBe(true);
      // Rotating the older record with the flag on gives it nothing new.
      const rotatedOlder = await credentials.rotate(older.credential.id);
      expect(rotatedOlder.credential.peerPermissions).toBeUndefined();
      expect(holdsPeers(credentials, rotatedOlder.credential.id)).toBe(false);
      // And the owner preset issued with the flag off holds none even after the flag is turned on.
      vi.stubEnv("ORRERY_EXPERIMENTAL", "");
      const owner = await credentials.issue({ principal: "laptop", preset: "owner" });
      vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
      expect(holdsPeers(credentials, owner.credential.id)).toBe(false);
      expect((await credentials.rotate(owner.credential.id)).credential.peerPermissions).toBeUndefined();
    });
  });
});
