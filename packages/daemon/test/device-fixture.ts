/** A phone for tests: a P-256 key, its SPKI encoding and pairing proofs signed with it. */
import { generateKeyPairSync, sign, type KeyObject } from "node:crypto";
import {
  pairingDeliveryProofMessage,
  pairingProofMessage,
  type DevicesPairClaimParams,
  type DevicesPairStatusResult,
  type PairingPayload,
} from "@orrery/protocol";

export interface TestPhone {
  privateKey: KeyObject;
  /** SubjectPublicKeyInfo, DER, base64: what `devices.pairClaim` takes. */
  deviceKey: string;
  der: Buffer;
  proof(pairing: { pairingId: string; workspaceId: string; endpoint: string }): string;
  /** The delivery proof: this key's signature over a confirmed pairing's challenge. */
  deliveryProof(delivery: { pairingId: string; enrollmentId: string; workspaceId: string; nonce: string }): string;
  /** The delivery proof that answers a `confirmed` status from `workspaceId`'s daemon. */
  answer(status: DevicesPairStatusResult, workspaceId: string): string;
  /** A well-formed claim for `payload`, with any field replaced. */
  claim(payload: PairingPayload, overrides?: Partial<DevicesPairClaimParams>): DevicesPairClaimParams;
}

export function testPhone(name = "Casey's iPhone"): TestPhone {
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
  const der = publicKey.export({ format: "der", type: "spki" });
  const proof: TestPhone["proof"] = (pairing) =>
    sign("sha256", Buffer.from(pairingProofMessage(pairing), "utf8"), privateKey).toString("base64");
  const deliveryProof: TestPhone["deliveryProof"] = (delivery) =>
    sign("sha256", Buffer.from(pairingDeliveryProofMessage(delivery), "utf8"), privateKey).toString("base64");
  return {
    privateKey,
    der,
    deviceKey: der.toString("base64"),
    proof,
    deliveryProof,
    answer: (status, workspaceId) => {
      if (status.state !== "confirmed") throw new Error(`expected a confirmed pairing, got ${status.state}`);
      return deliveryProof({
        pairingId: status.pairingId,
        enrollmentId: status.enrollmentId,
        workspaceId,
        nonce: status.challenge.nonce,
      });
    },
    claim: (payload, overrides = {}) => ({
      pairingId: payload.pairingId,
      workspaceId: payload.workspaceId,
      deviceKey: der.toString("base64"),
      deviceName: name,
      platform: "ios",
      appVersion: "1.0.0",
      proof: proof(payload),
      ...overrides,
    }),
  };
}
