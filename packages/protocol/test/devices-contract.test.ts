/** The device pairing contract (#472, protocol 2.120): limits, shapes and the proof text. */
import { describe, expect, it } from "vitest";
import {
  DEVICE_METHODS,
  DEVICE_OWNER_METHODS,
  DEVICE_PAIRING_METHODS,
  DevicePolicySchema,
  DevicesPairBeginParamsSchema,
  DevicesPairClaimParamsSchema,
  DevicesPairConfirmParamsSchema,
  DevicesPairStatusResultSchema,
  DevicesRevokeParamsSchema,
  DevicesPairStatusParamsSchema,
  PAIRING_DELIVERY_NONCE_TTL_SECONDS,
  PAIRING_MAX_FAILED_ATTEMPTS,
  PAIRING_MAX_OPEN,
  PAIRING_MAX_TTL_SECONDS,
  PROTOCOL_VERSION,
  PairingEndpointSchema,
  pairingDeliveryProofMessage,
  pairingProofMessage,
} from "../src/index.js";

describe("the device methods", () => {
  it("are nine, in two audiences, numbered in the mobile companion's block", () => {
    // Eight from 2.120; `devices.setMode` joined the owner's at 2.171.
    expect(DEVICE_METHODS).toHaveLength(9);
    expect(new Set(DEVICE_METHODS).size).toBe(9);
    expect(DEVICE_OWNER_METHODS).toContain("devices.setMode");
    expect([...DEVICE_OWNER_METHODS, ...DEVICE_PAIRING_METHODS].sort()).toEqual([...DEVICE_METHODS].sort());
    expect(DEVICE_PAIRING_METHODS).toEqual(["devices.pairClaim", "devices.pairStatus"]);
    expect(PROTOCOL_VERSION.major).toBe(2);
    // Main has passed the block, so the branch carries main's minor with 2.120-2.125 below it.
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(125);
  });

  it("states the pairing limits", () => {
    expect(PAIRING_MAX_TTL_SECONDS).toBe(600);
    expect(PAIRING_MAX_OPEN).toBe(5);
    expect(PAIRING_MAX_FAILED_ATTEMPTS).toBe(3);
    expect(PAIRING_DELIVERY_NONCE_TTL_SECONDS).toBe(60);
  });
});

describe("pairing parameters", () => {
  const endpoint = "https://daemon.example.test";

  it("take an https origin and nothing else as the endpoint", () => {
    for (const ok of [endpoint, "https://daemon.example.test:8443", "http://127.0.0.1:6722", "http://localhost:6722"])
      expect(PairingEndpointSchema.safeParse(ok).success, ok).toBe(true);
    for (const bad of [
      "http://daemon.example.test",
      `${endpoint}/`,
      `${endpoint}/rpc`,
      `${endpoint}?token=x`,
      "https://user:pass@daemon.example.test",
      "orrery://pair",
      "daemon.example.test",
      "",
    ])
      expect(PairingEndpointSchema.safeParse(bad).success, bad).toBe(false);
  });

  it("bound the lifetime, and refuse keys nobody declared", () => {
    expect(DevicesPairBeginParamsSchema.safeParse({ label: "phone", endpoint }).success).toBe(true);
    expect(DevicesPairBeginParamsSchema.safeParse({ label: "phone", endpoint, ttlSeconds: 600 }).success).toBe(true);
    expect(DevicesPairBeginParamsSchema.safeParse({ label: "phone", endpoint, ttlSeconds: 601 }).success).toBe(false);
    expect(DevicesPairBeginParamsSchema.safeParse({ label: "phone", endpoint, ttlSeconds: 0 }).success).toBe(false);
    expect(DevicesPairBeginParamsSchema.safeParse({ label: "", endpoint }).success).toBe(false);
    // The principal a device acts as is the caller's, never a parameter.
    expect(DevicesPairBeginParamsSchema.safeParse({ label: "phone", endpoint, principal: "someone" }).success).toBe(
      false,
    );
    expect(
      DevicesPairBeginParamsSchema.safeParse({ label: "phone", endpoint, scope: { workflows: ["a"], runs: "owned" } })
        .success,
    ).toBe(true);
    expect(
      DevicesPairBeginParamsSchema.safeParse({
        label: "phone",
        endpoint,
        scope: { workflows: "*", runs: "all", plans: ["p"] },
      }).success,
    ).toBe(false);
    expect(DevicesPairConfirmParamsSchema.safeParse({ pairingId: "pairing-0001", code: "012345" }).success).toBe(true);
    expect(DevicesPairConfirmParamsSchema.safeParse({ pairingId: "pairing-0001", code: "12345" }).success).toBe(false);
    expect(DevicesRevokeParamsSchema.safeParse({ enrollmentId: "-leading-dash" }).success).toBe(false);
    expect(DevicePolicySchema.safeParse({ mode: "everything" }).success).toBe(false);
  });

  it("bound a claim's fields", () => {
    const claim = {
      pairingId: "pairing-0001",
      workspaceId: "w",
      deviceKey: "AAAA",
      deviceName: "Casey's iPhone",
      platform: "ios",
      appVersion: "1.0.0",
      proof: "AAAA",
    };
    expect(DevicesPairClaimParamsSchema.safeParse(claim).success).toBe(true);
    expect(DevicesPairClaimParamsSchema.safeParse({ ...claim, deviceKey: "A".repeat(201) }).success).toBe(false);
    expect(DevicesPairClaimParamsSchema.safeParse({ ...claim, deviceKey: "not base64!" }).success).toBe(false);
    expect(DevicesPairClaimParamsSchema.safeParse({ ...claim, platform: "iOS 18" }).success).toBe(false);
    expect(DevicesPairClaimParamsSchema.safeParse({ ...claim, principal: "owner" }).success).toBe(false);
  });

  it("carry a credential only in the paired answer", () => {
    expect(
      DevicesPairStatusResultSchema.safeParse({ pairingId: "pairing-0001", state: "claimed", expiresAt: "t" }).success,
    ).toBe(true);
    expect(DevicesPairStatusResultSchema.safeParse({ pairingId: "pairing-0001", state: "paired" }).success).toBe(false);
  });

  it("answer a confirmed pairing with a challenge, and take the proof only as base64", () => {
    const confirmed = {
      pairingId: "pairing-0001",
      state: "confirmed",
      enrollmentId: "enrollment-0001",
      challenge: { nonce: "n".repeat(43), expiresAt: "t" },
      expiresAt: "t",
    };
    expect(DevicesPairStatusResultSchema.safeParse(confirmed).success).toBe(true);
    // Confirmed without a challenge is not an answer: the device would have nothing to sign.
    expect(DevicesPairStatusResultSchema.safeParse({ ...confirmed, challenge: undefined }).success).toBe(false);
    expect(
      DevicesPairStatusResultSchema.safeParse({ ...confirmed, challenge: { nonce: "short", expiresAt: "t" } }).success,
    ).toBe(false);
    expect(DevicesPairStatusParamsSchema.safeParse({ pairingId: "pairing-0001" }).success).toBe(true);
    expect(DevicesPairStatusParamsSchema.safeParse({ pairingId: "pairing-0001", proof: "AAAA" }).success).toBe(true);
    expect(DevicesPairStatusParamsSchema.safeParse({ pairingId: "pairing-0001", proof: "" }).success).toBe(false);
    expect(DevicesPairStatusParamsSchema.safeParse({ pairingId: "pairing-0001", proof: "not base64!" }).success).toBe(
      false,
    );
    expect(DevicesPairStatusParamsSchema.safeParse({ pairingId: "pairing-0001", nonce: "x" }).success).toBe(false);
  });
});

describe("the delivery proof", () => {
  it("signs the pairing, the enrollment, the workspace and the nonce, and is never a claim's text", () => {
    const delivery = {
      pairingId: "pairing-0001",
      enrollmentId: "enrollment-0001",
      workspaceId: "workspace-1",
      nonce: "nonce-1",
    };
    expect(pairingDeliveryProofMessage(delivery)).toBe(
      "orrery-pairing-delivery-v1\npairing-0001\nenrollment-0001\nworkspace-1\nnonce-1",
    );
    for (const other of [
      { pairingId: "pairing-0002" },
      { enrollmentId: "enrollment-0002" },
      { workspaceId: "workspace-2" },
      { nonce: "nonce-2" },
    ])
      expect(pairingDeliveryProofMessage({ ...delivery, ...other })).not.toBe(pairingDeliveryProofMessage(delivery));
    expect(pairingDeliveryProofMessage(delivery).split("\n")[0]).not.toBe(
      pairingProofMessage({ pairingId: "p", workspaceId: "w", endpoint: "e" }).split("\n")[0],
    );
  });
});

describe("the pairing proof", () => {
  it("signs the pairing, the workspace and the endpoint, each on its own line", () => {
    const pairing = { pairingId: "pairing-0001", workspaceId: "workspace-1", endpoint: "https://daemon.example.test" };
    expect(pairingProofMessage(pairing)).toBe(
      "orrery-pairing-v1\npairing-0001\nworkspace-1\nhttps://daemon.example.test",
    );
    expect(pairingProofMessage({ ...pairing, workspaceId: "workspace-2" })).not.toBe(pairingProofMessage(pairing));
    expect(pairingProofMessage({ ...pairing, endpoint: "https://other.example.test" })).not.toBe(
      pairingProofMessage(pairing),
    );
  });
});
