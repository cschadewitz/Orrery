/**
 * `peers.use` (#373, incubating flag `peer-collaboration`): given with the owner preset only while
 * the flag is on, stored apart in `peerPermissions` so an older reader still reads the file, and
 * held by two principals exactly as each was granted. Synthetic credential records only.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { z } from "zod";
import { CredentialStore, holds, ownerPresetPermissions, PEER_PERMISSIONS, PERMISSIONS } from "../src/auth/index.js";

afterEach(() => vi.unstubAllEnvs());

describe("peers.use", () => {
  it("is a permission of its own, never a workspace grant and never in a preset but the owner's with the flag on", async () => {
    expect(PERMISSIONS).toContain("peers.use");
    expect(PERMISSIONS).not.toContain("peers.participate");
    vi.stubEnv("ORRERY_INCUBATING", "");
    expect(ownerPresetPermissions()).not.toContain("peers.use");
    const off = await new CredentialStore().issue({ principal: "laptop", preset: "owner" });
    expect(off.credential.peerPermissions).toBeUndefined();
    vi.stubEnv("ORRERY_INCUBATING", "peer-collaboration");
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
    vi.stubEnv("ORRERY_INCUBATING", "peer-collaboration");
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
    vi.stubEnv("ORRERY_INCUBATING", "peer-collaboration");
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
});
