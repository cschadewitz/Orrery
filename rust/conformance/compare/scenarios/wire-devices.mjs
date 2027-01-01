/** What a phone's credential reaches and what it never does, and pairing by who may, what may go wrong, and its end. */
import { generateKeyPairSync, sign } from "node:crypto";
import { OPERATIONS } from "../../../../packages/daemon/dist/auth/operations.js";
import { pairingDeliveryProofMessage, pairingProofMessage } from "../../../../packages/protocol/dist/devices.js";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf, withWorkflows } from "./wire-auth.mjs";

export const about =
  "phones: every operation refused to them but their own, pairing under attack, revoked and replaced";
export const env = everyFeature;
export const prepare = (workspace) => withWorkflows(workspace);

export const ENDPOINT = "https://box.example.ts.net";

const p256 = () => {
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
  return {
    sign: (message) => sign("sha256", Buffer.from(message, "utf8"), privateKey).toString("base64"),
    spki: publicKey.export({ format: "der", type: "spki" }).toString("base64"),
  };
};
/** Keys by name, the same for both daemons: what both screens show is made of them. */
const keys = new Map();
export const keyOf = (name) => keys.get(name) ?? keys.set(name, p256()).get(name);

/** Pairs the phone `name` as the caller `as`, and answers what it holds. */
export async function pair(daemon, name, { as, confirm = false, scope, quiet = true } = {}) {
  const [device, second] = [keyOf(name), keyOf(`${name}, confirming`)];
  const { payload } = await daemon.must(
    "devices.pairBegin",
    { label: name, endpoint: ENDPOINT, ...(scope && { scope }) },
    { ...(as && { as }), quiet },
  );
  const { pairingId, workspaceId } = payload;
  const phone = { as: payload.pairingToken, quiet };
  const claim = {
    pairingId,
    workspaceId,
    deviceKey: device.spki,
    deviceName: name,
    platform: "ios",
    appVersion: "1.0.0",
    ...(confirm && { confirmKey: second.spki }),
  };
  const proof = device.sign(pairingProofMessage({ ...payload, ...(confirm && { confirmKey: second.spki }) }));
  await daemon.must("devices.pairClaim", { ...claim, proof }, phone);
  const { pairings } = await daemon.must("devices.list", {}, { ...(as && { as }), quiet: true });
  const { code } = pairings.find((one) => one.pairingId === pairingId).device;
  // Said by its key first: that is how the comparison knows it in the request that follows.
  if (!quiet) daemon.record("the code that both show", { code });
  await daemon.must("devices.pairConfirm", { pairingId, code }, { ...(as && { as }), quiet });
  const { enrollmentId, challenge } = await daemon.must("devices.pairStatus", { pairingId }, phone);
  const answer = device.sign(
    pairingDeliveryProofMessage({ pairingId, enrollmentId, workspaceId, nonce: challenge.nonce }),
  );
  const { credential } = await daemon.must("devices.pairStatus", { pairingId, proof: answer }, phone);
  return { ...credential, enrollmentId, workspaceId, pairingToken: payload.pairingToken, device, confirm: second };
}

const INVENTORY = [...Object.keys(OPERATIONS).sort(), "no.such.method"];
const UNPARSEABLE = { nothing: { like: ["it"] } };

export async function run(daemon) {
  const { record, call, must } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const owner = await issue("carol", { preset: "owner" });
  const viewer = await issue("victor", { preset: "viewer" });
  const as = (who, method, params = {}, more = {}) => call(method, params, { as: who.token, ...more });

  // Every method there is, asked by a phone, and by one that has only begun to pair.
  const walk = async (step, ask) => {
    const answers = {};
    for (const method of INVENTORY)
      for (const params of [UNPARSEABLE, {}]) {
        const { ok, error } = await ask(method, params);
        (answers[ok ? "answered" : `${error.code}: ${error.message}`] ??= []).push(
          params === UNPARSEABLE ? method : `${method} {}`,
        );
      }
    record(step, answers);
  };
  const phone = await pair(daemon, "A phone", { as: owner.token, quiet: false });
  await audit("a phone paired");
  await walk("a phone asks for everything", (method, params) => as(phone, method, params, { quiet: true }));
  await audit("a phone asked for everything", { counted: true });
  const begun = (await must("devices.pairBegin", { label: "Another", endpoint: ENDPOINT })).payload;
  await walk("a pairing token asks for everything", (method, params) =>
    call(method, params, { as: begun.pairingToken, quiet: true }),
  );
  await as(phone, "hello", { nothing: "like it" });
  for (const [name, who] of Object.entries({ owner, viewer, "the pairing": { token: begun.pairingToken }, phone })) {
    const { result, error } = await as(who, "hello", HELLO, { quiet: true });
    record(
      `what ${name} may call of devices`,
      error ?? result.methods.filter((one) => /^(devices|mobile)\./.test(one)),
    );
  }
  for (const who of [owner, viewer])
    for (const method of INVENTORY.filter((one) => /^(devices|mobile)\./.test(one))) await as(who, method, UNPARSEABLE);

  // A socket of its own hears of nothing but itself.
  const headers = (who) => ({ authorization: `Bearer ${who.token}` });
  const socket = await daemon.socket("the phone opens a socket", { headers: headers(phone) });
  const said = {};
  for (const method of INVENTORY.filter((one) => !one.startsWith("mobile."))) {
    const { error } = (await socket.request(`asks ${method}`, method, {})) ?? {};
    (said[error?.code ?? "none"] ??= []).push(method);
  }
  record("what the phone may ask on its socket", said);
  socket.messages.splice(0);
  await must("runs.start", { workflowId: "wire-gate" });
  await socket.request("done", "hello", HELLO);
  socket.drain("what the phone's socket saw");

  // A claim with another's key, for another workspace, twice, or late.
  const claimOf = (payload, more = {}, key = keyOf("Another phone")) => ({
    pairingId: payload.pairingId,
    workspaceId: payload.workspaceId,
    deviceKey: key.spki,
    deviceName: "Another phone",
    platform: "android",
    appVersion: "1.0.0",
    proof: key.sign(pairingProofMessage(payload)),
    ...more,
  });
  const token = { as: begun.pairingToken };
  for (const more of [
    { deviceKey: "AAAA" },
    { deviceKey: keyOf("A thief").spki },
    { platform: "A PHONE" },
    { deviceName: "" },
    { pairingId: "none" },
    { confirmKey: keyOf("Another phone").spki },
  ])
    await call("devices.pairClaim", claimOf(begun, more), token);
  await call("devices.pairClaim", claimOf(begun), token);
  const taken = (await must("devices.pairBegin", { label: "Taken", endpoint: ENDPOINT })).payload;
  const its = { as: taken.pairingToken };
  await must("devices.pairClaim", claimOf(taken), its);
  await call("devices.pairStatus", { pairingId: taken.pairingId, proof: "AAAA" }, its);
  await call("devices.pairClaim", claimOf(taken, {}, keyOf("A thief")), its);
  await call("devices.pairStatus", { pairingId: taken.pairingId }, its);
  await call("devices.pairConfirm", { pairingId: taken.pairingId, code: "123456" });
  await audit("a claim taken twice");

  // Confirmed with the wrong code, begun and left, answered by another key.
  const next = (await must("devices.pairBegin", { label: "Another", endpoint: ENDPOINT })).payload;
  await must("devices.pairClaim", claimOf(next), { as: next.pairingToken });
  const { pairings } = await must("devices.list", {});
  const { code } = pairings.find(({ pairingId }) => pairingId === next.pairingId).device;
  const other = String((Number(code) + 1) % 1_000_000).padStart(6, "0");
  record("a code that neither shows", { code: other });
  for (let turn = 0; turn < 6; turn++) await call("devices.pairConfirm", { pairingId: next.pairingId, code: other });
  await call("devices.pairConfirm", { pairingId: next.pairingId, code });
  const last = (await must("devices.pairBegin", { label: "Last", endpoint: ENDPOINT, ttlSeconds: 60 })).payload;
  await must("devices.pairClaim", claimOf(last), { as: last.pairingToken });
  const shown = (await must("devices.list", {})).pairings.find(({ pairingId }) => pairingId === last.pairingId);
  await must("devices.pairConfirm", { pairingId: last.pairingId, code: shown.device.code });
  const { enrollmentId, challenge } = await must(
    "devices.pairStatus",
    { pairingId: last.pairingId },
    { as: last.pairingToken },
  );
  const { pairingId, workspaceId } = last;
  const thiefs = keyOf("A thief").sign(
    pairingDeliveryProofMessage({ pairingId, enrollmentId, workspaceId, nonce: challenge.nonce }),
  );
  await call("devices.pairStatus", { pairingId, proof: thiefs }, { as: last.pairingToken });
  await call("devices.pairStatus", { pairingId }, { as: last.pairingToken });
  await as({ token: phone.pairingToken }, "devices.pairStatus", { pairingId });
  await audit("pairings");

  // Two phones: one is revoked, and only its socket goes. A new socket takes the place of the older.
  const second = await pair(daemon, "A second phone", { as: owner.token });
  const seconds = await daemon.socket("the second opens a socket", { headers: headers(second) });
  await seconds.request("watches", "mobile.watch", {});
  const again = await daemon.socket("the first opens another", { headers: headers(phone) });
  await again.request("watches", "mobile.watch", {});
  await must("devices.revoke", { enrollmentId: phone.enrollmentId });
  for (const one of [socket, again]) {
    await one.wait((message) => message.closed !== undefined);
    one.drain("a socket of the first");
  }
  await seconds.request("still there", "mobile.session", {});
  seconds.drain("the second's socket");
  await as(phone, "mobile.session");
  await revoke(second.credentialId);
  await as(second, "mobile.session");
  await seconds.wait((message) => message.closed !== undefined);
  seconds.drain("its credential is revoked");
  // Whoever began a pairing and is revoked since cannot finish it.
  const leaver = await issue("lee", { preset: "owner" });
  const left = (await must("devices.pairBegin", { label: "Left", endpoint: ENDPOINT }, { as: leaver.token })).payload;
  await revoke(leaver.id);
  await as(leaver, "devices.list");
  await call("devices.pairClaim", claimOf(left), { as: left.pairingToken });
  await call("devices.list", {});
  await audit("phones revoked");
  // So many pairings wait at once, no more.
  const waiting = [];
  for (let turn = 0; turn < 12; turn++) {
    const { error } = await call("devices.pairBegin", { label: `${turn}`, endpoint: ENDPOINT }, { quiet: true });
    waiting.push(error?.code ?? "begun");
  }
  record("pairings that wait at once", waiting);
}
