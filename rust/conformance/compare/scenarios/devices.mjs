/** Phones (the `mobile-companion` flag): pairing one by its key, what it may read, and losing it. */
import { generateKeyPairSync, sign } from "node:crypto";
import { pairingDeliveryProofMessage, pairingProofMessage } from "../../../../packages/protocol/dist/devices.js";
import { everyFeature } from "../features.mjs";

export const about = "pairing a phone, reading as it, renaming and revoking it";
export const env = everyFeature;

const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const MOBILE = ["session", "runs", "attention", "catalog", "watch", "renew"];
/** One phone for both daemons, so that the code both screens show is the same for the same pairing. */
const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
const deviceKey = publicKey.export({ format: "der", type: "spki" }).toString("base64");
const signed = (message) => sign("sha256", Buffer.from(message, "utf8"), privateKey).toString("base64");

export async function run(daemon) {
  const { call, must } = daemon;
  await call("hello", HELLO);
  await call("devices.list", {});
  const endpoint = "https://box.example.ts.net";
  await call("devices.pairBegin", { label: "A phone", endpoint: "http://example.com" });
  await call("devices.pairBegin", { label: "A phone", endpoint: `${endpoint}/path` });
  await call("devices.pairBegin", { label: " ", endpoint });
  const begin = async (more = {}) => (await must("devices.pairBegin", { label: "A phone", endpoint, ...more })).payload;
  const claim = (payload, more = {}) =>
    call(
      "devices.pairClaim",
      {
        pairingId: payload.pairingId,
        workspaceId: payload.workspaceId,
        deviceKey,
        deviceName: "A phone",
        platform: "ios",
        appVersion: "1.0.0",
        proof: signed(pairingProofMessage(payload)),
        ...more,
      },
      { as: payload.pairingToken },
    );

  // Three claims that fail their proof end a pairing.
  const spoiled = await begin();
  for (let turn = 0; turn < 4; turn++) await claim(spoiled, { proof: signed("something else") });
  await claim(await begin(), { workspaceId: "another" });

  const payload = await begin({ ttlSeconds: 120, scope: { workflows: "*", runs: "all" } });
  const phone = { as: payload.pairingToken };
  const { pairingId, workspaceId } = payload;
  await call("hello", HELLO, phone);
  await call("runs.list", {}, phone);
  await call("devices.pairStatus", { pairingId }, phone);
  await claim(payload);
  await call("devices.pairStatus", { pairingId }, phone);
  const { pairings } = await must("devices.list", {});
  const { code } = pairings.find((pairing) => pairing.pairingId === pairingId).device;
  await call("devices.pairConfirm", { pairingId, code: code === "000000" ? "000001" : "000000" });
  await must("devices.pairConfirm", { pairingId, code });
  const { enrollmentId, challenge } = await must("devices.pairStatus", { pairingId }, phone);
  const { nonce } = challenge;
  const proof = signed(pairingDeliveryProofMessage({ pairingId, enrollmentId, workspaceId, nonce }));
  const { credential } = await must("devices.pairStatus", { pairingId, proof }, phone);
  await call("devices.pairStatus", { pairingId, proof }, phone);
  const as = { as: credential.token };

  await call("hello", HELLO, as);
  for (const method of MOBILE) await call(`mobile.${method}`, {}, as);
  await call("mobile.runs", { status: "succeeded", limit: 1 }, as);
  const { runs } = await must("runs.list", {});
  await call("mobile.run", { runId: runs[0].id }, as);
  await call("mobile.run", { runId: "run_none" }, as);
  const { artifacts } = await must("artifacts.list", { runId: runs[0].id });
  await call("mobile.artifact", { runId: runs[0].id, artifactId: artifacts[0]?.id ?? "none" }, as);
  await call("runs.list", {}, as);
  await call("mobile.command.get", { commandId: "none" }, as);

  await call("devices.rename", { enrollmentId, label: "Another name" });
  for (const mode of ["commands", "read-only"]) await call("devices.setMode", { enrollmentId, mode });
  await call("mobile.session", {}, as);
  await call("devices.list", {});
  await call("devices.revoke", { enrollmentId });
  await call("devices.revoke", { enrollmentId });
  await call("mobile.session", {}, as);
  await call("devices.list", {});
}
