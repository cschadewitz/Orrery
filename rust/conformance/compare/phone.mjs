/** One phone for both daemons, so that the code both screens show is the same for the same pairing. */
import { generateKeyPairSync, sign } from "node:crypto";
import { pairingDeliveryProofMessage, pairingProofMessage } from "../../../packages/protocol/dist/devices.js";

const key = () => generateKeyPairSync("ec", { namedCurve: "prime256v1" });
const inBase64 = ({ publicKey }) => publicKey.export({ format: "der", type: "spki" }).toString("base64");
const own = key();

export const deviceKey = inBase64(own);
/** The key behind Face ID, with which the phone confirms each command. */
export const confirmKey = inBase64(key());
/** `message` signed with the phone's own key. */
export const signed = (message) => sign("sha256", Buffer.from(message, "utf8"), own.privateKey).toString("base64");

/** What a phone called `deviceName` claims a pairing with, from the `payload` its camera read. */
export const claimOf = (payload, deviceName, more = {}) => ({
  pairingId: payload.pairingId,
  workspaceId: payload.workspaceId,
  deviceKey,
  deviceName,
  platform: "ios",
  appVersion: "1.0.0",
  proof: signed(pairingProofMessage({ ...payload, ...more })),
  ...more,
});

/** Proves to the daemon that the phone which claimed is the one that takes the credential. */
export const deliveryProof = ({ pairingId, workspaceId }, { enrollmentId, challenge }) =>
  signed(pairingDeliveryProofMessage({ pairingId, enrollmentId, workspaceId, nonce: challenge.nonce }));

/** Pairs a phone with `daemon` from start to end. Answers its enrollment and its credential. */
export async function pair({ must }, deviceName, { confirming = false } = {}) {
  const { payload } = await must("devices.pairBegin", { label: deviceName, endpoint: "https://box.example.ts.net" });
  const phone = { as: payload.pairingToken };
  const { pairingId } = payload;
  await must("devices.pairClaim", claimOf(payload, deviceName, confirming ? { confirmKey } : {}), phone);
  const { pairings } = await must("devices.list", {});
  const { code } = pairings.find((pairing) => pairing.pairingId === pairingId).device;
  await must("devices.pairConfirm", { pairingId, code });
  const confirmed = await must("devices.pairStatus", { pairingId }, phone);
  const proof = deliveryProof(payload, confirmed);
  const { credential } = await must("devices.pairStatus", { pairingId, proof }, phone);
  return { enrollmentId: confirmed.enrollmentId, token: credential.token };
}
