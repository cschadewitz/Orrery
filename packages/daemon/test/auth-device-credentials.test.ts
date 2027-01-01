/**
 * Device credentials as records (#472): what may be issued, what a record grants, and what a
 * daemon from before the fields reads when it opens the same file after a rollback.
 */
import { mkdtemp, readFile, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { z } from "zod";
import {
  CredentialError,
  CredentialRecordSchema,
  CredentialStore,
  PERMISSIONS,
  PRESETS,
  WORKSPACE_PERMISSIONS,
  grantedMobilePermissions,
  grantedPermissions,
  holds,
  holdsMobile,
  holdsPlan,
  ownerPresetPermissions,
} from "../src/auth/index.js";

const device = { enrollmentId: "enrollment-0001", audience: "mobile" as const };
const scope = { workflows: "*" as const, runs: "all" as const };

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-device-credentials-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

describe("issuing a device credential", () => {
  it("stores mobile grants beside an empty permission list, and needs an expiry", async () => {
    const store = new CredentialStore({ file: join(dir, "credentials.json") });
    const { credential, token } = await store.issue({
      principal: "local-owner",
      scope,
      device,
      mobilePermissions: ["mobile.read"],
      ttlMs: 60_000,
    });
    expect(credential).toMatchObject({ permissions: [], device, mobilePermissions: ["mobile.read"] });
    expect(credential.expiresAt).toBeDefined();
    expect((await stat(join(dir, "credentials.json"))).mode & 0o777).toBe(0o600);
    const check = store.authenticate(token);
    if (!check.ok) throw new Error("expected the device token to authenticate");
    expect(check.principal.device).toEqual(device);
    expect([...check.principal.permissions]).toEqual([]);
    expect(holdsMobile(check.principal, "mobile.read")).toBe(true);
    expect(holdsMobile(check.principal, "mobile.pair")).toBe(false);
    await expect(
      store.issue({ principal: "local-owner", scope, device, mobilePermissions: ["mobile.read"] }),
    ).rejects.toThrow(/must expire/);
  });

  it("refuses to mix a device with any other kind of grant", async () => {
    const store = new CredentialStore();
    const base = { principal: "p", scope, device, ttlMs: 1000 };
    await expect(store.issue({ ...base, mobilePermissions: [] })).rejects.toThrow(CredentialError);
    await expect(
      store.issue({ ...base, mobilePermissions: ["mobile.read"], permissions: ["runs.read"] }),
    ).rejects.toThrow(/mobile grants only/);
    await expect(store.issue({ ...base, mobilePermissions: ["mobile.read"], preset: "viewer" })).rejects.toThrow(
      /mobile grants only/,
    );
    await expect(store.issue({ ...base, mobilePermissions: ["mobile.read"], secrets: "*" })).rejects.toThrow(
      /mobile grants only/,
    );
    await expect(store.issue({ ...base, mobilePermissions: ["mobile.read"], bootstrap: true })).rejects.toThrow(
      CredentialError,
    );
    // And the other way round: a mobile grant never rides on an ordinary credential.
    await expect(store.issue({ principal: "p", preset: "viewer", mobilePermissions: ["mobile.read"] })).rejects.toThrow(
      /belong to a device/,
    );
  });

  it("grants a device nothing but its mobile grants, whatever its record lists", () => {
    const forged = CredentialRecordSchema.parse({
      id: "abcdefghijkl",
      principal: "local-owner",
      secretSha256: "0".repeat(64),
      permissions: [...PRESETS.owner.permissions],
      planPermissions: ["plan.read", "plan.write"],
      memoryPermissions: ["memory.read", "memory.write"],
      devicePermissions: ["devices.manage"],
      scope,
      device,
      mobilePermissions: ["mobile.read"],
      createdAt: new Date(0).toISOString(),
    });
    expect(grantedPermissions(forged)).toEqual([]);
    expect(grantedMobilePermissions(forged)).toEqual(["mobile.read"]);
    // Even a principal object carrying permissions holds none once it is a device.
    const principal = {
      id: "local-owner",
      kind: "credential" as const,
      permissions: new Set(PERMISSIONS),
      scope: { ...scope, plans: ["p"] },
      device,
      mobilePermissions: new Set(["mobile.read" as const]),
    };
    for (const permission of PERMISSIONS) {
      expect(holds(principal, permission)).toBe(false);
      expect(holdsPlan(principal, permission)).toBe(false);
    }
    // And a principal that is not a device holds no mobile grant, whatever it carries.
    expect(holdsMobile({ ...principal, device: undefined }, "mobile.read")).toBe(false);
  });

  it("keeps a device's grants through a rotation and never lists it among its principal's records", async () => {
    const store = new CredentialStore();
    await store.issue({ principal: "local-owner", preset: "owner" });
    const issued = await store.issue({
      principal: "local-owner",
      scope,
      device,
      mobilePermissions: ["mobile.read"],
      ttlMs: 60_000,
    });
    expect(store.currentForPrincipal("local-owner").map((p) => p.device)).toEqual([undefined]);
    const rotated = await store.rotate(issued.credential.id, { ttlMs: 60_000 });
    expect(rotated.credential).toMatchObject({ permissions: [], device, mobilePermissions: ["mobile.read"] });
    expect(store.authenticate(issued.token)).toMatchObject({ ok: false, reason: "revoked" });
    expect(store.currentForPrincipal("local-owner")).toHaveLength(1);
  });
});

describe("devices.manage", () => {
  const saved = process.env.ORRERY_EXPERIMENTAL;
  afterEach(() => {
    if (saved === undefined) delete process.env.ORRERY_EXPERIMENTAL;
    else process.env.ORRERY_EXPERIMENTAL = saved;
  });

  it("is a workspace permission the owner preset holds only with the flag on, stored apart", async () => {
    expect(WORKSPACE_PERMISSIONS).toContain("devices.manage");
    for (const preset of Object.values(PRESETS)) expect(preset.permissions).not.toContain("devices.manage");
    delete process.env.ORRERY_EXPERIMENTAL;
    expect(ownerPresetPermissions()).not.toContain("devices.manage");
    process.env.ORRERY_EXPERIMENTAL = "mobile-companion";
    expect(ownerPresetPermissions()).toContain("devices.manage");

    const store = new CredentialStore();
    const { credential, token } = await store.issue({ principal: "local-owner", preset: "owner" });
    expect(credential.permissions).not.toContain("devices.manage");
    expect(credential.devicePermissions).toEqual(["devices.manage"]);
    const check = store.authenticate(token);
    expect(check.ok && holds(check.principal, "devices.manage")).toBe(true);
    await expect(
      store.issue({ principal: "x", permissions: ["devices.manage"], scope: { workflows: "*", runs: "owned" } }),
    ).rejects.toThrow(/cover the whole workspace/);
  });
});

describe("a rollback to a daemon from before device credentials", () => {
  /**
   * The record schema as it was before #472, copied here on purpose: the permission enum without
   * `devices.manage`, and no `device`, `mobilePermissions` or `devicePermissions` key. A plain
   * `z.object`, so unknown keys are dropped, as the shipped reader drops them.
   */
  const OldPermission = z.enum(PERMISSIONS.filter((p) => p !== "devices.manage") as [string, ...string[]]);
  const OldRecord = z.object({
    id: z.string(),
    principal: z.string(),
    label: z.string().optional(),
    secretSha256: z.string(),
    permissions: z.array(OldPermission),
    scope: z.object({
      workflows: z.union([z.literal("*"), z.array(z.string())]),
      runs: z.enum(["all", "owned"]),
      plans: z.union([z.literal("*"), z.array(z.string())]).optional(),
    }),
    planPermissions: z.array(z.enum(["plan.read", "plan.write"])).optional(),
    memoryPermissions: z.array(z.enum(["memory.read", "memory.write"])).optional(),
    secrets: z.unknown().optional(),
    capabilities: z.unknown().optional(),
    disclosures: z.unknown().optional(),
    createdAt: z.string(),
    expiresAt: z.string().optional(),
    revokedAt: z.string().optional(),
    bootstrap: z.literal(true).optional(),
  });
  const OldFile = z.object({ version: z.literal(1), credentials: z.array(OldRecord) });
  /** `grantedPermissions` as the old reader computed it. */
  const oldGrants = (record: z.infer<typeof OldRecord>): string[] => [
    ...record.permissions.filter((p) => !p.startsWith("memory.")),
    ...(Array.isArray(record.scope.plans) ? (record.planPermissions ?? []) : []),
    ...(record.scope.workflows === "*" && record.scope.runs === "all" && (record.scope.plans ?? "*") === "*"
      ? (record.memoryPermissions ?? [])
      : []),
  ];

  const saved = process.env.ORRERY_EXPERIMENTAL;
  afterEach(() => {
    if (saved === undefined) delete process.env.ORRERY_EXPERIMENTAL;
    else process.env.ORRERY_EXPERIMENTAL = saved;
  });

  it("reads the whole file, drops the new fields, and finds no grant in a device or pairing record", async () => {
    process.env.ORRERY_EXPERIMENTAL = "mobile-companion";
    const file = join(dir, "credentials.json");
    const store = new CredentialStore({ file });
    const owner = await store.issue({ principal: "local-owner", preset: "owner" });
    const pairing = await store.issue({
      principal: "local-owner",
      scope,
      device,
      mobilePermissions: ["mobile.pair"],
      ttlMs: 60_000,
    });
    const phone = await store.issue({
      principal: "local-owner",
      scope: { workflows: ["gated"], runs: "owned" },
      device,
      mobilePermissions: ["mobile.read"],
      ttlMs: 60_000,
    });
    const text = await readFile(file, "utf8");
    expect(text).toContain('"devicePermissions"');
    expect(text).toContain('"mobilePermissions"');

    // The old reader does not refuse the file: no permission it does not know is in `permissions`.
    const old = OldFile.parse(JSON.parse(text));
    const byId = new Map(old.credentials.map((record) => [record.id, record]));
    for (const id of [pairing.credential.id, phone.credential.id]) {
      const record = byId.get(id)!;
      expect(record).not.toHaveProperty("device");
      expect(record).not.toHaveProperty("mobilePermissions");
      expect(record.permissions).toEqual([]);
      expect(oldGrants(record)).toEqual([]);
    }
    // The owner keeps what it had before, and loses only device administration.
    const oldOwner = byId.get(owner.credential.id)!;
    expect(oldOwner).not.toHaveProperty("devicePermissions");
    expect(oldGrants(oldOwner)).not.toContain("devices.manage");
    expect(oldGrants(oldOwner).sort()).toEqual([...PRESETS.owner.permissions].sort());
  });
});
