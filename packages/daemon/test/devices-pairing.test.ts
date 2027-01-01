/**
 * Device pairing, inventory and revocation (#472) against the model itself, with a clock the
 * test moves: every way a claim can be refused, what voids a pairing, that a different key
 * changes the code, and that the registry and the credential store stay in step.
 */
import { mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  DevicesPairStatusResultSchema,
  DevicesListResultSchema,
  PAIRING_MAX_OPEN,
  PairingPayloadSchema,
  type PairingPayload,
} from "@orrery/protocol";
import { DevicesModel, type DeviceAdminAuthority, type DevicePairingAuthority } from "@orrery/daemon";
import {
  CredentialStore,
  DeviceRegistry,
  MemoryAuditSink,
  holdsMobile,
  pairingCode,
  parseDeviceKey,
} from "../src/auth/index.js";
import { testPhone } from "./device-fixture.js";

const WORKSPACE = "11111111-1111-4111-8111-111111111111";
const ENDPOINT = "https://daemon.example.test";

interface Fixture {
  model: DevicesModel;
  credentials: CredentialStore;
  registry: DeviceRegistry;
  audit: MemoryAuditSink;
  owner: DeviceAdminAuthority;
  /** What the transport would bind for a bearer: the credential behind `token`, as it is now. */
  phone(token: string): DevicePairingAuthority;
  begin(label?: string): Promise<PairingPayload>;
  advance(ms: number): void;
  pushFile: string;
}

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-devices-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

function fixture(): Fixture {
  let at = Date.parse("2026-12-10T10:00:00.000Z");
  const now = () => new Date(at);
  const credentials = new CredentialStore({ file: join(dir, "credentials.json"), now });
  const registry = new DeviceRegistry({ file: join(dir, "devices.json") });
  const audit = new MemoryAuditSink();
  const pushFile = join(dir, "device-push.json");
  const model = new DevicesModel({ registry, credentials, workspaceId: WORKSPACE, pushFile, audit, now });
  const owner: DeviceAdminAuthority = {
    principalId: "local-owner",
    credentialId: "owner-cred",
    recheck: () => undefined,
  };
  const phone = (token: string): DevicePairingAuthority => {
    const check = () => {
      const result = credentials.authenticate(token);
      if (!result.ok) throw Object.assign(new Error("invalid credentials"), { code: "AUTH_INVALID" });
      if (!holdsMobile(result.principal, "mobile.pair"))
        throw Object.assign(new Error("not permitted"), { code: "AUTH_FORBIDDEN" });
      return result.principal.credentialId!;
    };
    return { credentialId: check(), recheck: () => void check() };
  };
  return {
    model,
    credentials,
    registry,
    audit,
    owner,
    phone,
    pushFile,
    begin: async (label = "Casey's iPhone") =>
      PairingPayloadSchema.parse((await model.pairBegin({ label, endpoint: ENDPOINT }, owner)).payload),
    advance: (ms) => {
      at += ms;
    },
  };
}

const refused = { code: "DEVICE_PAIRING", details: { reason: "refused" } };

describe("pairing a device", () => {
  it("claims, shows the same code on both sides, confirms and delivers the credential once", async () => {
    const f = fixture();
    const phone = testPhone();
    const begun = await f.model.pairBegin({ label: "Casey's iPhone", endpoint: ENDPOINT }, f.owner);
    const payload = PairingPayloadSchema.parse(begun.payload);
    expect(payload).toMatchObject({ v: 1, endpoint: ENDPOINT, workspaceId: WORKSPACE, pairingId: begun.pairingId });
    expect(Date.parse(payload.expiresAt) - Date.parse("2026-12-10T10:00:00.000Z")).toBe(600_000);

    // The pairing token is a device credential whose only grant is mobile.pair.
    const pairingPrincipal = f.credentials.authenticate(payload.pairingToken);
    if (!pairingPrincipal.ok) throw new Error("expected the pairing token to authenticate");
    expect([...pairingPrincipal.principal.permissions]).toEqual([]);
    expect([...pairingPrincipal.principal.mobilePermissions!]).toEqual(["mobile.pair"]);
    expect(pairingPrincipal.principal.device).toEqual({ enrollmentId: begun.enrollmentId, audience: "mobile" });

    expect(await f.model.pairStatus({ pairingId: payload.pairingId }, f.phone(payload.pairingToken))).toMatchObject({
      state: "open",
    });
    expect(await f.model.pairClaim(phone.claim(payload), f.phone(payload.pairingToken))).toMatchObject({
      state: "claimed",
    });
    // No device credential exists until the owner confirms.
    expect((await f.model.list(f.owner)).devices).toEqual([]);
    expect(f.credentials.list().filter((c) => c.mobilePermissions?.includes("mobile.read"))).toEqual([]);

    const listed = DevicesListResultSchema.parse(await f.model.list(f.owner));
    const code = listed.pairings[0]!.device!.code;
    expect(code).toBe(pairingCode(phone.der, payload.pairingId));
    expect(listed.pairings[0]).toMatchObject({ state: "claimed", device: { name: "Casey's iPhone", platform: "ios" } });
    expect(await f.model.pairStatus({ pairingId: payload.pairingId }, f.phone(payload.pairingToken))).toMatchObject({
      state: "claimed",
    });

    expect(await f.model.pairConfirm({ pairingId: payload.pairingId, code }, f.owner)).toEqual({
      pairingId: payload.pairingId,
      enrollmentId: begun.enrollmentId,
      state: "confirmed",
    });
    // Confirmed is not delivered: the poll answers with a challenge and issues nothing.
    const challenged = DevicesPairStatusResultSchema.parse(
      await f.model.pairStatus({ pairingId: payload.pairingId }, f.phone(payload.pairingToken)),
    );
    expect(challenged).toMatchObject({ state: "confirmed", enrollmentId: begun.enrollmentId });
    expect(challenged).not.toHaveProperty("credential");
    expect((await f.model.list(f.owner)).devices).toEqual([]);
    expect(f.credentials.list().filter((c) => c.mobilePermissions?.includes("mobile.read"))).toEqual([]);
    const status = DevicesPairStatusResultSchema.parse(
      await f.model.pairStatus(
        { pairingId: payload.pairingId, proof: phone.answer(challenged, WORKSPACE) },
        f.phone(payload.pairingToken),
      ),
    );
    if (status.state !== "paired") throw new Error("expected the credential");
    expect(status.credential).toMatchObject({
      enrollmentId: begun.enrollmentId,
      workspaceId: WORKSPACE,
      principalId: "local-owner",
    });
    expect(Date.parse(status.credential.expiresAt) - Date.parse("2026-12-10T10:00:00.000Z")).toBe(30 * 86_400_000);

    // Delivered once: the pairing credential is revoked, so the phone cannot ask again.
    expect(f.credentials.authenticate(payload.pairingToken)).toMatchObject({ ok: false, reason: "revoked" });
    expect(() => f.phone(payload.pairingToken)).toThrow("invalid credentials");

    const device = f.credentials.authenticate(status.credential.token);
    if (!device.ok) throw new Error("expected the device token to authenticate");
    expect([...device.principal.mobilePermissions!]).toEqual(["mobile.read"]);
    expect([...device.principal.permissions]).toEqual([]);
    expect(device.principal.id).toBe("local-owner");

    const after = await f.model.list(f.owner);
    expect(after.pairings).toEqual([]);
    expect(after.devices).toHaveLength(1);
    expect(after.devices[0]).toMatchObject({
      enrollmentId: begun.enrollmentId,
      label: "Casey's iPhone",
      state: "active",
      // A new enrollment is sent no artifact body until its owner grants it.
      policy: { mode: "read-only", artifactBodies: "none" },
      scope: { workflows: "*", runs: "all" },
    });
    expect(JSON.stringify(after)).not.toContain(status.credential.token);
    expect(f.audit.records.map((r) => r.reason)).toContain("credential-delivered");

    // The registry is private, and holds no token and no secret hash.
    expect((await stat(join(dir, "devices.json"))).mode & 0o777).toBe(0o600);
    const onDisk = await readFile(join(dir, "devices.json"), "utf8");
    expect(onDisk).not.toContain(status.credential.token.split(".")[2]);
    expect(onDisk).not.toContain("secretSha256");
  });

  it("gives a different code for a different key, so a substituted key is seen before confirmation", async () => {
    const f = fixture();
    const owners = testPhone("Casey's iPhone");
    const attacker = testPhone("Casey's iPhone");
    const payload = await f.begin();
    // Someone who photographed the QR code claims first, with a key of their own.
    await f.model.pairClaim(attacker.claim(payload), f.phone(payload.pairingToken));
    const shownOnDesktop = (await f.model.list(f.owner)).pairings[0]!.device!.code;
    const shownOnOwnersPhone = pairingCode(owners.der, payload.pairingId);
    expect(shownOnDesktop).toBe(pairingCode(attacker.der, payload.pairingId));
    expect(shownOnDesktop).not.toBe(shownOnOwnersPhone);
    // Confirming with the code the owner's phone shows is refused, and nothing is issued.
    await expect(
      f.model.pairConfirm({ pairingId: payload.pairingId, code: shownOnOwnersPhone }, f.owner),
    ).rejects.toMatchObject({ code: "DEVICE_PAIRING", details: { reason: "code" } });
    expect(await f.model.pairStatus({ pairingId: payload.pairingId }, f.phone(payload.pairingToken))).toMatchObject({
      state: "claimed",
    });
    expect((await f.model.list(f.owner)).devices).toEqual([]);
    // The code also depends on the pairing, so it cannot be replayed into another one.
    expect(pairingCode(owners.der, payload.pairingId)).not.toBe(pairingCode(owners.der, "another-pairing-id"));
  });

  it("voids a pairing when it is claimed a second time", async () => {
    const f = fixture();
    const payload = await f.begin();
    const first = testPhone();
    await f.model.pairClaim(first.claim(payload), f.phone(payload.pairingToken));
    await expect(f.model.pairClaim(testPhone().claim(payload), f.phone(payload.pairingToken))).rejects.toMatchObject(
      refused,
    );
    // Voided: the token is dead, the first claim is gone too, and the owner cannot confirm it.
    expect(f.credentials.authenticate(payload.pairingToken)).toMatchObject({ ok: false, reason: "revoked" });
    expect((await f.model.list(f.owner)).pairings).toEqual([]);
    await expect(
      f.model.pairConfirm({ pairingId: payload.pairingId, code: pairingCode(first.der, payload.pairingId) }, f.owner),
    ).rejects.toMatchObject({ code: "DEVICE_PAIRING", details: { reason: "not-found" } });
    expect(f.audit.records.map((r) => r.reason)).toContain("claim-reused");
  });

  it("lets exactly one of two concurrent claims through, then voids the pairing", async () => {
    const f = fixture();
    const payload = await f.begin();
    const a = testPhone("A");
    const b = testPhone("B");
    const results = await Promise.allSettled([
      f.model.pairClaim(a.claim(payload), f.phone(payload.pairingToken)),
      f.model.pairClaim(b.claim(payload), f.phone(payload.pairingToken)),
    ]);
    expect(results.map((r) => r.status).sort()).toEqual(["fulfilled", "rejected"]);
    expect(results.find((r) => r.status === "rejected")).toMatchObject({ reason: refused });
    expect((await f.model.list(f.owner)).pairings).toEqual([]);
    expect((await f.model.list(f.owner)).devices).toEqual([]);
    expect(f.credentials.authenticate(payload.pairingToken)).toMatchObject({ ok: false });
  });

  it("refuses a claim after the pairing expired, and removes the pairing", async () => {
    const f = fixture();
    const payload = await f.begin();
    const authority = f.phone(payload.pairingToken);
    f.advance(600_000);
    // The transport refuses the expired token; a call already past it is refused by the model.
    expect(f.credentials.authenticate(payload.pairingToken)).toMatchObject({ ok: false, reason: "expired" });
    await expect(
      f.model.pairClaim(testPhone().claim(payload), { credentialId: authority.credentialId, recheck: () => undefined }),
    ).rejects.toMatchObject(refused);
    expect((await f.model.list(f.owner)).pairings).toEqual([]);
    expect(f.credentials.list().find((c) => c.id === authority.credentialId)?.revokedAt).toBeDefined();
    expect(f.audit.records.map((r) => r.reason)).toContain("expired");
  });

  it("caps the time a pairing lives at ten minutes", async () => {
    const f = fixture();
    const begun = await f.model.pairBegin({ label: "short", endpoint: ENDPOINT, ttlSeconds: 60 }, f.owner);
    expect(Date.parse(begun.expiresAt) - Date.parse("2026-12-10T10:00:00.000Z")).toBe(60_000);
    const { DevicesPairBeginParamsSchema } = await import("@orrery/protocol");
    expect(DevicesPairBeginParamsSchema.safeParse({ label: "x", endpoint: ENDPOINT, ttlSeconds: 601 }).success).toBe(
      false,
    );
    expect(DevicesPairBeginParamsSchema.safeParse({ label: "x", endpoint: "http://daemon.example.test" }).success).toBe(
      false,
    );
    expect(DevicesPairBeginParamsSchema.safeParse({ label: "x", endpoint: `${ENDPOINT}/path` }).success).toBe(false);
  });

  it("voids a pairing claimed for another workspace", async () => {
    const f = fixture();
    const payload = await f.begin();
    const phone = testPhone();
    const elsewhere = "99999999-9999-4999-8999-999999999999";
    await expect(
      f.model.pairClaim(
        phone.claim(payload, { workspaceId: elsewhere, proof: phone.proof({ ...payload, workspaceId: elsewhere }) }),
        f.phone(payload.pairingToken),
      ),
    ).rejects.toMatchObject(refused);
    expect(f.credentials.authenticate(payload.pairingToken)).toMatchObject({ ok: false, reason: "revoked" });
    expect(f.audit.records.map((r) => r.reason)).toContain("claim-wrong-workspace");
  });

  it("refuses a proof for another workspace or endpoint even when the claim names this one", async () => {
    const f = fixture();
    const payload = await f.begin();
    const phone = testPhone();
    for (const proof of [
      phone.proof({ ...payload, workspaceId: "99999999-9999-4999-8999-999999999999" }),
      phone.proof({ ...payload, endpoint: "https://other.example.test" }),
    ])
      await expect(
        f.model.pairClaim(phone.claim(payload, { proof }), f.phone(payload.pairingToken)),
      ).rejects.toMatchObject(refused);
    // Two failures leave it open for the real phone.
    expect(await f.model.pairClaim(phone.claim(payload), f.phone(payload.pairingToken))).toMatchObject({
      state: "claimed",
    });
  });

  it("voids a pairing after three claims that fail their proof", async () => {
    const f = fixture();
    const payload = await f.begin();
    const phone = testPhone();
    const other = testPhone();
    const bad = [
      phone.claim(payload, { proof: other.proof(payload) }),
      phone.claim(payload, { deviceKey: "AAAA" }),
      phone.claim(payload, { proof: "AAAA" }),
    ];
    for (const claim of bad.slice(0, 2))
      await expect(f.model.pairClaim(claim, f.phone(payload.pairingToken))).rejects.toMatchObject(refused);
    expect((await f.model.list(f.owner)).pairings[0]).toMatchObject({ state: "open" });
    await expect(f.model.pairClaim(bad[2]!, f.phone(payload.pairingToken))).rejects.toMatchObject(refused);
    expect((await f.model.list(f.owner)).pairings).toEqual([]);
    expect(f.credentials.authenticate(payload.pairingToken)).toMatchObject({ ok: false, reason: "revoked" });
    expect(f.audit.records.map((r) => r.reason)).toContain("claim-attempts");
  });

  it("voids a pairing whose token is used to name another pairing", async () => {
    const f = fixture();
    const mine = await f.begin("mine");
    const theirs = await f.begin("theirs");
    const phone = testPhone();
    await expect(f.model.pairClaim(phone.claim(theirs), f.phone(mine.pairingToken))).rejects.toMatchObject(refused);
    await expect(f.model.pairStatus({ pairingId: mine.pairingId }, f.phone(theirs.pairingToken))).rejects.toMatchObject(
      refused,
    );
    expect((await f.model.list(f.owner)).pairings).toEqual([]);
  });

  it("accepts only a canonical P-256 key", async () => {
    const { generateKeyPairSync } = await import("node:crypto");
    const spki = (type: "ec" | "rsa" | "ed25519", options: object = {}) =>
      generateKeyPairSync(type as "ec", options as { namedCurve: string })
        .publicKey.export({ format: "der", type: "spki" })
        .toString("base64");
    expect(parseDeviceKey(testPhone().deviceKey)).toBeDefined();
    expect(parseDeviceKey(spki("ec", { namedCurve: "secp384r1" }))).toBeUndefined();
    expect(parseDeviceKey(spki("ec", { namedCurve: "secp256k1" }))).toBeUndefined();
    expect(parseDeviceKey(spki("ed25519"))).toBeUndefined();
    expect(parseDeviceKey(spki("rsa", { modulusLength: 2048 }))).toBeUndefined();
    expect(parseDeviceKey("not base64!")).toBeUndefined();
    expect(parseDeviceKey(`${testPhone().deviceKey}AAAA`)).toBeUndefined();
  });

  it("opens at most five pairings, and frees a place when one expires or is revoked", async () => {
    const f = fixture();
    const begun = [];
    for (let i = 0; i < PAIRING_MAX_OPEN; i++)
      begun.push(
        await f.model.pairBegin({ label: `phone ${i}`, endpoint: ENDPOINT, ttlSeconds: i === 0 ? 60 : 600 }, f.owner),
      );
    await expect(f.model.pairBegin({ label: "one too many", endpoint: ENDPOINT }, f.owner)).rejects.toMatchObject({
      code: "DEVICE_PAIRING",
      details: { reason: "limit" },
    });
    expect(await f.model.revoke({ enrollmentId: begun[1]!.enrollmentId }, f.owner)).toEqual({
      enrollmentId: begun[1]!.enrollmentId,
      kind: "pairing",
      revoked: true,
    });
    expect(f.credentials.authenticate(begun[1]!.payload.pairingToken)).toMatchObject({ ok: false, reason: "revoked" });
    await f.model.pairBegin({ label: "sixth", endpoint: ENDPOINT }, f.owner);
    await expect(f.model.pairBegin({ label: "seventh", endpoint: ENDPOINT }, f.owner)).rejects.toMatchObject({
      details: { reason: "limit" },
    });
    f.advance(60_000);
    await f.model.pairBegin({ label: "after the first expired", endpoint: ENDPOINT }, f.owner);
  });

  it("voids a pairing after three wrong confirmation codes, and lets only its own principal confirm", async () => {
    const f = fixture();
    const payload = await f.begin();
    const phone = testPhone();
    await expect(f.model.pairConfirm({ pairingId: payload.pairingId, code: "000000" }, f.owner)).rejects.toMatchObject({
      details: { reason: "not-claimed" },
    });
    await f.model.pairClaim(phone.claim(payload), f.phone(payload.pairingToken));
    const code = pairingCode(phone.der, payload.pairingId);
    const wrong = code === "000000" ? "000001" : "000000";
    const stranger: DeviceAdminAuthority = { principalId: "someone-else", recheck: () => undefined };
    await expect(f.model.pairConfirm({ pairingId: payload.pairingId, code }, stranger)).rejects.toMatchObject({
      details: { reason: "not-found" },
    });
    for (let i = 0; i < 3; i++)
      await expect(f.model.pairConfirm({ pairingId: payload.pairingId, code: wrong }, f.owner)).rejects.toMatchObject({
        details: { reason: "code" },
      });
    await expect(f.model.pairConfirm({ pairingId: payload.pairingId, code }, f.owner)).rejects.toMatchObject({
      details: { reason: "not-found" },
    });
    expect(f.credentials.authenticate(payload.pairingToken)).toMatchObject({ ok: false, reason: "revoked" });
  });

  it("rechecks the caller under the lock, and changes nothing when the recheck refuses", async () => {
    const f = fixture();
    const gone: DeviceAdminAuthority = {
      principalId: "local-owner",
      recheck: () => {
        throw Object.assign(new Error("not permitted"), { code: "AUTH_FORBIDDEN" });
      },
    };
    await expect(f.model.pairBegin({ label: "x", endpoint: ENDPOINT }, gone)).rejects.toMatchObject({
      code: "AUTH_FORBIDDEN",
    });
    await expect(f.model.list(gone)).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    expect(f.credentials.list()).toEqual([]);
    expect(f.registry.read()).toEqual({ version: 1, devices: [], pairings: [] });
  });
});

describe("delivering the credential", () => {
  /** A pairing the owner has confirmed for `phone`'s key. Nothing has been delivered. */
  async function confirmed(f: Fixture, phone = testPhone()) {
    const begun = await f.model.pairBegin({ label: "Casey's iPhone", endpoint: ENDPOINT }, f.owner);
    const payload = PairingPayloadSchema.parse(begun.payload);
    await f.model.pairClaim(phone.claim(payload), f.phone(payload.pairingToken));
    await f.model.pairConfirm(
      { pairingId: payload.pairingId, code: pairingCode(phone.der, payload.pairingId) },
      f.owner,
    );
    const poll = async () => {
      const status = await f.model.pairStatus({ pairingId: payload.pairingId }, f.phone(payload.pairingToken));
      if (status.state !== "confirmed") throw new Error("expected a challenge");
      return status;
    };
    const prove = (proof: string) =>
      f.model.pairStatus({ pairingId: payload.pairingId, proof }, f.phone(payload.pairingToken));
    return { phone, payload, enrollmentId: begun.enrollmentId, poll, prove };
  }
  /** No device credential exists and no enrollment is recorded. */
  async function nothingIssued(f: Fixture) {
    expect(f.credentials.list().filter((c) => c.mobilePermissions?.includes("mobile.read"))).toEqual([]);
    expect(f.registry.read().devices).toEqual([]);
    expect(f.audit.records.map((r) => r.reason)).not.toContain("credential-delivered");
  }

  it("gives a caller with the pairing token and pairing id, but no proof, a challenge and never a credential", async () => {
    const f = fixture();
    const p = await confirmed(f);
    const seen = new Set<string>();
    const stored = () => f.registry.read().pairings[0]?.delivery;
    for (let i = 0; i < 5; i++) {
      // Each poll is a few seconds after the last: the challenge keeps its first expiry.
      if (i > 0) f.advance(5_000);
      const status = await p.poll();
      expect(DevicesPairStatusResultSchema.parse(status)).toMatchObject({
        state: "confirmed",
        pairingId: p.payload.pairingId,
        enrollmentId: p.enrollmentId,
      });
      expect(JSON.stringify(status)).not.toContain("orca1.");
      seen.add(status.challenge.nonce);
      expect(Date.parse(status.challenge.expiresAt) - Date.parse("2026-12-10T10:00:00.000Z")).toBe(60_000);
    }
    // Overlapping polls get the one live nonce, and polling is not a failed attempt.
    expect(seen.size).toBe(1);
    expect(stored()?.nonce).toBe([...seen][0]);
    expect(f.registry.read().pairings[0]).toMatchObject({ state: "confirmed", failedDeliveries: 0 });
    await nothingIssued(f);
  });

  it("refuses a proof by any key but the confirmed one", async () => {
    const f = fixture();
    const p = await confirmed(f);
    const thief = testPhone();
    const challenge = await p.poll();
    await expect(p.prove(thief.answer(challenge, WORKSPACE))).rejects.toMatchObject(refused);
    await nothingIssued(f);
    expect(f.audit.records.map((r) => r.reason)).toContain("delivery-proof");
    // The failed proof spent the challenge: the right key cannot answer it afterwards either.
    await expect(p.prove(p.phone.answer(challenge, WORKSPACE))).rejects.toMatchObject(refused);
    await nothingIssued(f);
    // The real phone still finishes with a new challenge.
    expect(await p.prove(p.phone.answer(await p.poll(), WORKSPACE))).toMatchObject({ state: "paired" });
  });

  it("refuses the claim's signature and a malformed proof", async () => {
    const f = fixture();
    const p = await confirmed(f);
    await p.poll();
    await expect(p.prove(p.phone.proof(p.payload))).rejects.toMatchObject(refused);
    await p.poll();
    await expect(p.prove("AAAA")).rejects.toMatchObject(refused);
    await nothingIssued(f);
  });

  it("refuses a proof bound to another enrollment, pairing or workspace", async () => {
    const f = fixture();
    const phone = testPhone();
    // The same key is confirmed in two pairings; a proof for one is offered to the other.
    const mine = await confirmed(f, phone);
    const other = await confirmed(f, phone);
    const challenge = await mine.poll();
    const bound = {
      pairingId: mine.payload.pairingId,
      enrollmentId: mine.enrollmentId,
      workspaceId: WORKSPACE,
      nonce: challenge.challenge.nonce,
    };
    await expect(mine.prove(phone.deliveryProof({ ...bound, enrollmentId: other.enrollmentId }))).rejects.toMatchObject(
      refused,
    );
    const second = (await mine.poll()).challenge.nonce;
    await expect(
      mine.prove(phone.deliveryProof({ ...bound, nonce: second, workspaceId: "99999999-9999-4999-8999-999999999999" })),
    ).rejects.toMatchObject(refused);
    // A proof that is valid for the other pairing's challenge earns nothing here.
    const theirs = await other.poll();
    await mine.poll();
    await expect(mine.prove(phone.answer(theirs, WORKSPACE))).rejects.toMatchObject(refused);
    await nothingIssued(f);
    // Three failed proofs voided this pairing. The other is untouched and still finishes.
    expect(f.registry.read().pairings.map((x) => x.pairingId)).toEqual([other.payload.pairingId]);
    expect(await other.prove(phone.answer(await other.poll(), WORKSPACE))).toMatchObject({
      state: "paired",
      credential: { enrollmentId: other.enrollmentId },
    });
  });

  it("delivers against a proof made before a second, overlapping poll", async () => {
    const f = fixture();
    const p = await confirmed(f);
    const first = await p.poll();
    const proof = p.phone.answer(first, WORKSPACE);
    f.advance(10_000);
    const second = await p.poll();
    expect(second.challenge).toEqual(first.challenge);
    expect(await p.prove(proof)).toMatchObject({ state: "paired" });
    expect(f.registry.read().devices).toHaveLength(1);
  });

  it("makes a new nonce once the live one has expired, and never past the pairing's expiry", async () => {
    const f = fixture();
    const p = await confirmed(f);
    const first = await p.poll();
    f.advance(59_999);
    expect((await p.poll()).challenge).toEqual(first.challenge);
    f.advance(1);
    const second = await p.poll();
    expect(second.challenge.nonce).not.toBe(first.challenge.nonce);
    expect(Date.parse(second.challenge.expiresAt) - Date.parse(first.challenge.expiresAt)).toBe(60_000);
    // The expired one earns nothing; the attempt spends the new one too, so the next is new again.
    await expect(p.prove(p.phone.answer(first, WORKSPACE))).rejects.toMatchObject(refused);
    const third = await p.poll();
    expect(third.challenge.nonce).not.toBe(second.challenge.nonce);
    expect(Date.parse(third.challenge.expiresAt)).toBeLessThanOrEqual(Date.parse(third.expiresAt));
    expect(await p.prove(p.phone.answer(third, WORKSPACE))).toMatchObject({ state: "paired" });
  });

  it("answers a nonce once: a replayed proof, a spent nonce and an expired one earn nothing", async () => {
    const f = fixture();
    const p = await confirmed(f);
    // Spent: a failed proof rotates the nonce, so the right key's answer to it is too late.
    const first = await p.poll();
    await expect(p.prove(testPhone().answer(first, WORKSPACE))).rejects.toMatchObject(refused);
    expect(f.registry.read().pairings[0]).toMatchObject({ failedDeliveries: 1 });
    expect(f.registry.read().pairings[0]?.delivery).toBeUndefined();
    await expect(p.prove(p.phone.answer(first, WORKSPACE))).rejects.toMatchObject(refused);
    expect(f.audit.records.map((r) => r.reason)).toContain("delivery-no-challenge");
    // The next poll never hands the consumed nonce out again.
    const next = await p.poll();
    expect(next.challenge.nonce).not.toBe(first.challenge.nonce);
    await expect(p.prove(p.phone.answer(first, WORKSPACE))).rejects.toMatchObject(refused);
    await nothingIssued(f);

    // Expired: a correct proof that arrives after the nonce's minute.
    const g = fixture();
    const q = await confirmed(g);
    const stale = await q.poll();
    g.advance(60_000);
    await expect(q.prove(q.phone.answer(stale, WORKSPACE))).rejects.toMatchObject(refused);
    expect(g.audit.records.map((r) => r.reason)).toContain("delivery-challenge-expired");
    await nothingIssued(g);

    // Replayed after a delivery: the proof that worked is refused, and no second credential exists.
    const proof = q.phone.answer(await q.poll(), WORKSPACE);
    const authority = g.phone(q.payload.pairingToken);
    const delivered = await q.prove(proof);
    expect(delivered).toMatchObject({ state: "paired" });
    await expect(
      g.model.pairStatus(
        { pairingId: q.payload.pairingId, proof },
        { credentialId: authority.credentialId, recheck: () => undefined },
      ),
    ).rejects.toMatchObject(refused);
    expect(
      g.credentials.list().filter((c) => c.mobilePermissions?.includes("mobile.read") && !c.revokedAt),
    ).toHaveLength(1);
  });

  it("refuses a proof before the owner has confirmed", async () => {
    const f = fixture();
    const phone = testPhone();
    const begun = await f.model.pairBegin({ label: "phone", endpoint: ENDPOINT }, f.owner);
    const payload = PairingPayloadSchema.parse(begun.payload);
    await f.model.pairClaim(phone.claim(payload), f.phone(payload.pairingToken));
    const guess = phone.deliveryProof({
      pairingId: payload.pairingId,
      enrollmentId: begun.enrollmentId,
      workspaceId: WORKSPACE,
      nonce: "A".repeat(43),
    });
    await expect(
      f.model.pairStatus({ pairingId: payload.pairingId, proof: guess }, f.phone(payload.pairingToken)),
    ).rejects.toMatchObject(refused);
    expect(f.audit.records.map((r) => r.reason)).toContain("delivery-not-confirmed");
    await nothingIssued(f);
  });

  it("voids the pairing after three proofs that fail, and the right key is then too late", async () => {
    const f = fixture();
    const p = await confirmed(f);
    const thief = testPhone();
    for (let i = 0; i < 2; i++)
      await expect(p.prove(thief.answer(await p.poll(), WORKSPACE))).rejects.toMatchObject(refused);
    expect(f.registry.read().pairings[0]).toMatchObject({ state: "confirmed", failedDeliveries: 2 });
    const last = await p.poll();
    const authority = f.phone(p.payload.pairingToken);
    await expect(p.prove(thief.answer(last, WORKSPACE))).rejects.toMatchObject(refused);
    expect(f.registry.read().pairings).toEqual([]);
    expect(f.credentials.authenticate(p.payload.pairingToken)).toMatchObject({ ok: false, reason: "revoked" });
    expect(f.audit.records.map((r) => r.reason)).toContain("delivery-attempts");
    await expect(
      f.model.pairStatus(
        { pairingId: p.payload.pairingId, proof: p.phone.answer(last, WORKSPACE) },
        { credentialId: authority.credentialId, recheck: () => undefined },
      ),
    ).rejects.toMatchObject(refused);
    await nothingIssued(f);
  });

  it("delivers to exactly one of two concurrent calls with the same valid proof", async () => {
    const f = fixture();
    const p = await confirmed(f);
    const proof = p.phone.answer(await p.poll(), WORKSPACE);
    const results = await Promise.allSettled([p.prove(proof), p.prove(proof)]);
    expect(results.map((r) => r.status).sort()).toEqual(["fulfilled", "rejected"]);
    expect(
      f.credentials.list().filter((c) => c.mobilePermissions?.includes("mobile.read") && !c.revokedAt),
    ).toHaveLength(1);
    expect(f.registry.read().devices).toHaveLength(1);
  });
});

describe("the inventory and revocation", () => {
  async function paired(f: Fixture, label = "Casey's iPhone") {
    const phone = testPhone(label);
    const payload = await f.begin(label);
    await f.model.pairClaim(phone.claim(payload), f.phone(payload.pairingToken));
    await f.model.pairConfirm(
      { pairingId: payload.pairingId, code: pairingCode(phone.der, payload.pairingId) },
      f.owner,
    );
    const challenged = await f.model.pairStatus({ pairingId: payload.pairingId }, f.phone(payload.pairingToken));
    const status = await f.model.pairStatus(
      { pairingId: payload.pairingId, proof: phone.answer(challenged, WORKSPACE) },
      f.phone(payload.pairingToken),
    );
    if (status.state !== "paired") throw new Error("expected the credential");
    return status.credential;
  }

  it("renames a device and sets its policy, changing the policy revision", async () => {
    const f = fixture();
    const credential = await paired(f);
    const renamed = await f.model.rename({ enrollmentId: credential.enrollmentId, label: "Work phone" }, f.owner);
    expect(renamed.device).toMatchObject({ label: "Work phone", policyRevision: credential.policyRevision });
    const set = await f.model.setPolicy(
      { enrollmentId: credential.enrollmentId, policy: { mode: "read-only" } },
      f.owner,
    );
    expect(set.device.policyRevision).not.toBe(credential.policyRevision);
    expect(set.device.policy).toEqual({ mode: "read-only", artifactBodies: "none" });
    // The artifact body grant is the owner's to give, and each change is a new revision.
    const grant = await f.model.setPolicy(
      { enrollmentId: credential.enrollmentId, policy: { mode: "read-only", artifactBodies: "allowlisted" } },
      f.owner,
    );
    expect(grant.device.policy).toEqual({ mode: "read-only", artifactBodies: "allowlisted" });
    expect(grant.device.policyRevision).not.toBe(set.device.policyRevision);
    expect(f.registry.read().devices[0]!.policy.artifactBodies).toBe("allowlisted");
    // A policy set without it withdraws it: the call replaces the whole policy.
    const withdrawn = await f.model.setPolicy(
      { enrollmentId: credential.enrollmentId, policy: { mode: "read-only" } },
      f.owner,
    );
    expect(withdrawn.device.policy).toEqual({ mode: "read-only", artifactBodies: "none" });
    // Commands are not served, so the policy cannot be stored ahead of them.
    await expect(
      f.model.setPolicy({ enrollmentId: credential.enrollmentId, policy: { mode: "commands" } }, f.owner),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(f.model.rename({ enrollmentId: "no-such-enrollment", label: "x" }, f.owner)).rejects.toMatchObject({
      code: "DEVICE_NOT_FOUND",
    });
    // Setting a policy never widens the credential.
    const check = f.credentials.authenticate(credential.token);
    expect(check.ok && [...check.principal.mobilePermissions!]).toEqual(["mobile.read"]);
  });

  it("setPolicy keeps its full-replacement contract: an older caller that omits the grant still withdraws it", async () => {
    const f = fixture();
    const credential = await paired(f);
    await f.model.setPolicy(
      { enrollmentId: credential.enrollmentId, policy: { mode: "read-only", artifactBodies: "allowlisted" } },
      f.owner,
    );
    // A v0.10.0-style caller relies on omission to take artifact bodies away; on this daemon it still does.
    const replaced = await f.model.setPolicy(
      { enrollmentId: credential.enrollmentId, policy: { mode: "read-only" } },
      f.owner,
    );
    expect(replaced.device.policy).toEqual({ mode: "read-only", artifactBodies: "none" });
    expect(f.registry.read().devices[0]!.policy.artifactBodies).toBe("none");
  });

  it("setMode changes the mode alone and keeps the grant held now, so a stale list cannot restore or withdraw it", async () => {
    const f = fixture();
    const credential = await paired(f);
    const granted = await f.model.setPolicy(
      { enrollmentId: credential.enrollmentId, policy: { mode: "read-only", artifactBodies: "allowlisted" } },
      f.owner,
    );
    // One client lists the device, with the grant...
    const stale = (await f.model.list(f.owner)).devices.find((d) => d.enrollmentId === credential.enrollmentId)!;
    expect(stale.policy.artifactBodies).toBe("allowlisted");
    // ...another withdraws it afterwards...
    await f.model.setPolicy(
      { enrollmentId: credential.enrollmentId, policy: { mode: "read-only", artifactBodies: "none" } },
      f.owner,
    );
    // ...and the first switches the mode with setMode, which reads the grant in its own transaction.
    const toggled = await f.model.setMode({ enrollmentId: credential.enrollmentId, mode: "read-only" }, f.owner);
    expect(toggled.device.policy).toEqual({ mode: "read-only", artifactBodies: "none" });
    expect(toggled.device.policyRevision).not.toBe(granted.device.policyRevision);
    expect(f.registry.read().devices[0]!.policy.artifactBodies).toBe("none");
    // The same the other way: a grant made after the list is not withdrawn by the toggle.
    await f.model.setPolicy(
      { enrollmentId: credential.enrollmentId, policy: { mode: "read-only", artifactBodies: "allowlisted" } },
      f.owner,
    );
    const again = await f.model.setMode({ enrollmentId: credential.enrollmentId, mode: "read-only" }, f.owner);
    expect(again.device.policy).toEqual({ mode: "read-only", artifactBodies: "allowlisted" });
    // Its other checks are setPolicy's: commands are not served here, an unknown or revoked device is refused.
    await expect(
      f.model.setMode({ enrollmentId: credential.enrollmentId, mode: "commands" }, f.owner),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(
      f.model.setMode({ enrollmentId: "no-such-enrollment", mode: "read-only" }, f.owner),
    ).rejects.toMatchObject({ code: "DEVICE_NOT_FOUND" });
    await f.model.revoke({ enrollmentId: credential.enrollmentId }, f.owner);
    await expect(
      f.model.setMode({ enrollmentId: credential.enrollmentId, mode: "read-only" }, f.owner),
    ).rejects.toMatchObject({ code: "DEVICE_NOT_FOUND" });
  });

  it("revokes the credential and deletes the push address, and only that device's", async () => {
    const f = fixture();
    const lost = await paired(f, "Lost phone");
    const kept = await paired(f, "Kept phone");
    await writeFile(
      f.pushFile,
      JSON.stringify({
        version: 1,
        addresses: { [lost.enrollmentId]: { token: "apns-lost" }, [kept.enrollmentId]: { token: "apns-kept" } },
      }),
    );
    expect(await f.model.revoke({ enrollmentId: lost.enrollmentId }, f.owner)).toEqual({
      enrollmentId: lost.enrollmentId,
      kind: "device",
      revoked: true,
    });
    expect(f.credentials.authenticate(lost.token)).toMatchObject({ ok: false, reason: "revoked" });
    expect(f.credentials.authenticate(kept.token)).toMatchObject({ ok: true });
    const push = JSON.parse(await readFile(f.pushFile, "utf8")) as { addresses: Record<string, unknown> };
    expect(Object.keys(push.addresses)).toEqual([kept.enrollmentId]);
    expect((await stat(f.pushFile)).mode & 0o777).toBe(0o600);
    const { devices } = await f.model.list(f.owner);
    expect(devices.find((d) => d.enrollmentId === lost.enrollmentId)).toMatchObject({ state: "revoked" });
    expect(devices.find((d) => d.enrollmentId === kept.enrollmentId)).toMatchObject({ state: "active" });
    // Again is not an error, and a revoked device takes no new policy.
    expect(await f.model.revoke({ enrollmentId: lost.enrollmentId }, f.owner)).toMatchObject({ revoked: false });
    await expect(
      f.model.setPolicy({ enrollmentId: lost.enrollmentId, policy: { mode: "read-only" } }, f.owner),
    ).rejects.toMatchObject({ code: "DEVICE_NOT_FOUND" });
    await expect(f.model.revoke({ enrollmentId: "no-such-enrollment" }, f.owner)).rejects.toMatchObject({
      code: "DEVICE_NOT_FOUND",
    });
  });

  it("marks a device revoked when its credential was revoked another way", async () => {
    const f = fixture();
    const credential = await paired(f);
    await writeFile(f.pushFile, JSON.stringify({ version: 1, addresses: { [credential.enrollmentId]: {} } }));
    await f.credentials.revoke(credential.credentialId);
    expect((await f.model.list(f.owner)).devices[0]).toMatchObject({ state: "revoked" });
    expect(JSON.parse(await readFile(f.pushFile, "utf8"))).toEqual({ version: 1, addresses: {} });
  });

  it("revokes a device credential that no enrollment names", async () => {
    const f = fixture();
    const credential = await paired(f);
    // What a crash between issuing and recording leaves, and what a rotation by hand leaves.
    const orphan = await f.credentials.issue({
      principal: "local-owner",
      scope: { workflows: "*", runs: "all" },
      device: { enrollmentId: "orphan-enrollment", audience: "mobile" },
      mobilePermissions: ["mobile.read"],
      ttlMs: 60_000,
    });
    const rotated = await f.credentials.rotate(credential.credentialId, { ttlMs: 60_000 });
    await f.model.list(f.owner);
    expect(f.credentials.authenticate(orphan.token)).toMatchObject({ ok: false, reason: "revoked" });
    expect(f.credentials.authenticate(rotated.token)).toMatchObject({ ok: false, reason: "revoked" });
    expect((await f.model.list(f.owner)).devices[0]).toMatchObject({ state: "revoked" });
  });

  it("shows an expired device as expired, and fails closed on a registry it cannot read", async () => {
    const f = fixture();
    await paired(f);
    f.advance(30 * 86_400_000);
    expect((await f.model.list(f.owner)).devices[0]).toMatchObject({ state: "expired" });
    await writeFile(join(dir, "devices.json"), "{ not json");
    await expect(f.model.list(f.owner)).rejects.toThrow(/device registry is not valid/);
    await expect(f.model.pairBegin({ label: "x", endpoint: ENDPOINT }, f.owner)).rejects.toThrow(/not valid/);
    expect(() => new DeviceRegistry({ file: join(dir, "devices.json") })).toThrow(/not valid/);
  });
});

describe("a confirmation key at pairing (protocol 2.124)", () => {
  it("is registered only as the device key's proof covers it, and must be a key of its own", async () => {
    const { generateKeyPairSync, sign } = await import("node:crypto");
    const { pairingProofMessage } = await import("@orrery/protocol");
    const f = fixture();
    const phone = testPhone();
    const confirm = generateKeyPairSync("ec", { namedCurve: "prime256v1" })
      .publicKey.export({ format: "der", type: "spki" })
      .toString("base64");
    const proofWith = (payload: PairingPayload, confirmKey?: string) =>
      sign(
        "sha256",
        Buffer.from(pairingProofMessage({ ...payload, ...(confirmKey ? { confirmKey } : {}) }), "utf8"),
        phone.privateKey,
      ).toString("base64");

    // A confirmation key the proof does not cover is refused: nobody can add one in transit.
    let payload = await f.begin();
    await expect(
      f.model.pairClaim(phone.claim(payload, { confirmKey: confirm }), f.phone(payload.pairingToken)),
    ).rejects.toMatchObject(refused);
    // The device key itself is not a confirmation key.
    payload = await f.begin();
    await expect(
      f.model.pairClaim(
        phone.claim(payload, { confirmKey: phone.deviceKey, proof: proofWith(payload, phone.deviceKey) }),
        f.phone(payload.pairingToken),
      ),
    ).rejects.toMatchObject(refused);

    // Covered by the proof: claimed, confirmed and delivered with the key on the enrollment.
    payload = await f.begin();
    await f.model.pairClaim(
      phone.claim(payload, { confirmKey: confirm, proof: proofWith(payload, confirm) }),
      f.phone(payload.pairingToken),
    );
    const code = (await f.model.list(f.owner)).pairings.find((p) => p.pairingId === payload.pairingId)!.device!.code;
    await f.model.pairConfirm({ pairingId: payload.pairingId, code }, f.owner);
    const challenged = await f.model.pairStatus({ pairingId: payload.pairingId }, f.phone(payload.pairingToken));
    const paired = await f.model.pairStatus(
      { pairingId: payload.pairingId, proof: phone.answer(challenged, WORKSPACE) },
      f.phone(payload.pairingToken),
    );
    expect(paired).toMatchObject({ state: "paired" });
    const enrollmentId = (paired as { credential: { enrollmentId: string } }).credential.enrollmentId;
    expect(f.registry.read().devices.find((d) => d.enrollmentId === enrollmentId)!.confirmKey).toBe(confirm);
    const view = (await f.model.list(f.owner)).devices.find((d) => d.enrollmentId === enrollmentId)!;
    expect(view.confirmKeyFingerprint).toMatch(/^sha256:[0-9a-f]{64}$/);
    // This daemon serves no commands: the owner cannot store the mode, key or not.
    await expect(f.model.setPolicy({ enrollmentId, policy: { mode: "commands" } }, f.owner)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
  });
});
