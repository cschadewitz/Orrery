/**
 * Writes pairing-vectors.json: the bytes the phone builds for pairing and renewal, computed by the
 * daemon's own TypeScript, so the Swift tests (OrreryVaultTests, OrreryPairingTests) prove the
 * phone builds the same bytes without running any crypto on Linux.
 *
 * Needs `devices.ts` (protocol 2.120, #472; `confirmKey` in the claim's proof as of 2.124) and
 * `mobile.ts` with `mobileRenewProofMessage` (protocol 2.122) and `mobileCommandSigningMessage`
 * (protocol 2.124, #476) in packages/protocol/src, and the daemon's `auth/devices.ts`. From the
 * repository root, after `pnpm install --frozen-lockfile`:
 *
 *     pnpm exec tsx apps/ios/OrreryKit/Tests/Vectors/generate-pairing-vectors.ts
 *
 * The keys are made fresh on each run and are test keys only. Only their public halves and the
 * signatures they made are written; a test double hands those signatures back for the same bytes.
 */
import { generateKeyPairSync, sign, verify } from "node:crypto";
import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  PairingEndpointSchema,
  PairingPayloadSchema,
  pairingDeliveryProofMessage,
  pairingProofMessage,
} from "../../../../../packages/protocol/src/devices.js";
import { mobileCommandSigningMessage, mobileRenewProofMessage } from "../../../../../packages/protocol/src/mobile.js";
import { deviceKeyFingerprint, pairingCode, parseDeviceKey } from "../../../../../packages/daemon/src/auth/devices.js";

const here = dirname(fileURLToPath(import.meta.url));

function key() {
  const { publicKey, privateKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
  const spki = publicKey.export({ format: "der", type: "spki" });
  if (!parseDeviceKey(spki.toString("base64"))) throw new Error("the daemon refuses its own key");
  return { publicKey, privateKey, spki };
}

const hex = (bytes: Buffer) => bytes.toString("hex");
const utf8Hex = (text: string) => hex(Buffer.from(text, "utf8"));

const pairingIds = ["pair_0123456789abcdef", "pair-ZZZZZZZZ", "p1234567", "PAIR_" + "x".repeat(59)];
const codes = [] as unknown[];
for (let i = 0; i < 6; i++) {
  const { spki } = key();
  for (const pairingId of i === 0 ? pairingIds : [pairingIds[i % pairingIds.length]!]) {
    codes.push({
      deviceKey: spki.toString("base64"),
      pairingId,
      code: pairingCode(spki, pairingId),
      fingerprint: deviceKeyFingerprint(spki.toString("base64")),
    });
  }
}

const device = key();
// The confirmation key (#476): a second key, which signs commands only.
const confirm = key();
const signedBy = (holder: ReturnType<typeof key>, message: string) => {
  const signature = sign("sha256", Buffer.from(message, "utf8"), { key: holder.privateKey, dsaEncoding: "der" });
  if (!verify("sha256", Buffer.from(message, "utf8"), { key: holder.publicKey, dsaEncoding: "der" }, signature))
    throw new Error("signature does not verify");
  return signature.toString("base64");
};
const signed = (message: string) => signedBy(device, message);
const claim = {
  pairingId: "pair_0123456789abcdef",
  workspaceId: "ws-7f3a",
  endpoint: "https://orrery-host.tail1234.ts.net",
};
const delivery = {
  pairingId: claim.pairingId,
  enrollmentId: "enr_0123456789abcdef",
  workspaceId: claim.workspaceId,
  nonce: "Q2hhbGxlbmdlTm9uY2VfMDEyMzQ1Njc4OWFiY2RlZg",
};
const renewal = {
  enrollmentId: delivery.enrollmentId,
  workspaceId: claim.workspaceId,
  credentialId: "cred_42",
  nonce: "UmVuZXdOb25jZV8wMTIzNDU2Nzg5YWJjZGVmMDEyMzQ1",
};
const claimWithConfirmKey = { ...claim, confirmKey: confirm.spki.toString("base64") };
const command = {
  workspaceId: claim.workspaceId,
  enrollmentId: delivery.enrollmentId,
  commandId: "cmd_0123456789abcdefABCD",
  kind: "answer",
  presentationRevision: "mp1_0123456789abcdef",
  nonce: "Q29tbWFuZE5vbmNlXzAxMjM0NTY3ODlhYmNkZWYwMTIzNDU2",
  target: { stepRunId: "step_1", runId: "run_1", requestId: "input_1" },
  payload: { optionId: "approve" },
};
const messages = {
  deviceKey: device.spki.toString("base64"),
  confirmKey: confirm.spki.toString("base64"),
  claimWithConfirmKey: {
    ...claimWithConfirmKey,
    message: pairingProofMessage(claimWithConfirmKey),
    hex: utf8Hex(pairingProofMessage(claimWithConfirmKey)),
    proof: signed(pairingProofMessage(claimWithConfirmKey)),
  },
  command: {
    ...command,
    message: mobileCommandSigningMessage(command),
    hex: utf8Hex(mobileCommandSigningMessage(command)),
    signature: signedBy(confirm, mobileCommandSigningMessage(command)),
  },
  claim: {
    ...claim,
    message: pairingProofMessage(claim),
    hex: utf8Hex(pairingProofMessage(claim)),
    proof: signed(pairingProofMessage(claim)),
  },
  delivery: {
    ...delivery,
    message: pairingDeliveryProofMessage(delivery),
    hex: utf8Hex(pairingDeliveryProofMessage(delivery)),
    proof: signed(pairingDeliveryProofMessage(delivery)),
  },
  renewal: {
    ...renewal,
    message: mobileRenewProofMessage(renewal),
    hex: utf8Hex(mobileRenewProofMessage(renewal)),
    proof: signed(mobileRenewProofMessage(renewal)),
  },
};

const endpointCandidates = [
  "https://orrery-host.tail1234.ts.net",
  "https://host",
  "https://host:8443",
  "https://10.0.0.7",
  "https://host:443",
  "https://host/",
  "https://host/rpc",
  "https://host?x=1",
  "https://host#x",
  "https://HOST",
  "https://user@host",
  "https://user:pw@host",
  "http://host",
  "http://127.0.0.1:7777",
  "http://localhost:7777",
  "http://[::1]:7777",
  "wss://host",
  "ftp://host",
  "https://",
  "host",
  "",
  " https://host",
  "https://host ",
  "https://ho st",
  "https://host:0",
  "https://host:65535",
  "https://host:65536",
  "https://host:08443",
  "https://host.",
  "https://-host",
  "https://ho_st",
  "https://xn--bcher-kva.example",
  "https://bücher.example",
  "https://[::1]",
  "https://" + "a".repeat(290),
];
const endpoints = endpointCandidates.map((value) => ({ value, valid: PairingEndpointSchema.safeParse(value).success }));

const basePayload = {
  v: 1,
  endpoint: claim.endpoint,
  workspaceId: claim.workspaceId,
  pairingId: claim.pairingId,
  pairingToken: "orrery_pair_abcdefghijklmnopqrstuvwxyz0123456789",
  expiresAt: "2026-12-11T10:10:00.000Z",
};
const payloadCases: Array<{ name: string; text: string }> = [
  { name: "canonical", text: JSON.stringify(basePayload) },
  { name: "v2", text: JSON.stringify({ ...basePayload, v: 2 }) },
  { name: "v-string", text: JSON.stringify({ ...basePayload, v: "1" }) },
  { name: "unknown-member", text: JSON.stringify({ ...basePayload, extra: true }) },
  { name: "missing-token", text: JSON.stringify({ ...basePayload, pairingToken: undefined }) },
  { name: "empty-token", text: JSON.stringify({ ...basePayload, pairingToken: "" }) },
  { name: "http-endpoint", text: JSON.stringify({ ...basePayload, endpoint: "http://host" }) },
  { name: "endpoint-path", text: JSON.stringify({ ...basePayload, endpoint: "https://host/rpc" }) },
  { name: "short-pairing-id", text: JSON.stringify({ ...basePayload, pairingId: "short" }) },
  { name: "pairing-id-symbol", text: JSON.stringify({ ...basePayload, pairingId: "pair.0123456789" }) },
  { name: "workspace-empty", text: JSON.stringify({ ...basePayload, workspaceId: "" }) },
  { name: "token-201", text: JSON.stringify({ ...basePayload, pairingToken: "t".repeat(201) }) },
  { name: "array", text: JSON.stringify([basePayload]) },
  { name: "url", text: "https://orrery-host.tail1234.ts.net/pair?token=x" },
];
const payloads = payloadCases.map(({ name, text }) => {
  let json: unknown;
  try {
    json = JSON.parse(text);
  } catch {
    json = undefined;
  }
  return { name, text, valid: json !== undefined && PairingPayloadSchema.safeParse(json).success };
});

const out = {
  note: "Generated by generate-pairing-vectors.ts from the daemon's TypeScript. Test keys only.",
  codes,
  messages,
  endpoints,
  payloads,
};
writeFileSync(join(here, "pairing-vectors.json"), `${JSON.stringify(out, null, 2)}\n`);
