/** What daemons keep beside the runs, written by one and used by the next: every kind of file there is. */
import { generateKeyPairSync, sign } from "node:crypto";
import { pairingDeliveryProofMessage, pairingProofMessage } from "../../../../packages/protocol/dist/devices.js";
import { UI_EXAMPLE_SPEC } from "../../../../packages/protocol/dist/agent-ui-example.js";
import { patient, steady } from "../../mixed/hands.mjs";
import { env as everything, prepare as hooked } from "./hooks.mjs";

export const about = "credentials, phones, drafts, memory, hooks, views and threads from daemon to daemon";
export const env = everything;
export const prepare = hooked;

const greet = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
const deviceKey = publicKey.export({ format: "der", type: "spki" }).toString("base64");
const signed = (message) => sign("sha256", Buffer.from(message, "utf8"), privateKey).toString("base64");

export async function session({ transcript, start, cli }) {
  steady(transcript);
  const workflowId = "compare";
  const kept = {};
  /** Each kind as a daemon reads it that did not write it. */
  const show = async ({ call }) => {
    await call("hello", greet);
    if (kept.reader) await call("runs.list", { limit: 1 }, { as: kept.reader });
    if (kept.phone) await call("mobile.session", {}, { as: kept.phone });
    await call("devices.list", {});
    await call("workflowDrafts.get", { workflowId });
    await call("workflowDrafts.listNew", {});
    await call("memory.list", {});
    await call("hooks.list", {});
    await call("ui.views.list", {});
    if (kept.viewId) await call("ui.views.get", { viewId: kept.viewId });
    await call("coordinator.threads.list", {});
    // Hook by hook, because those of one event go side by side and are listed as they end.
    for (const hookRef of kept.runId ? ["daemon/note", "daemon/fail", "daemon/talk", "daemon/untrusted"] : [])
      await call("hooks.deliveries.list", { runId: kept.runId, hookRef });
  };
  const edit = async ({ must }, question) => {
    const { revision: expectedRevision } = await must("workflowDrafts.open", { workflowId });
    const op = { op: "updateNode", graph: [], id: "ask", set: { question } };
    await must("workflowDrafts.apply", { workflowId, expectedRevision, ops: [op] });
  };

  // One begins all of it.
  const first = patient(await start());
  const issued = JSON.parse(await cli(["auth", "issue", "reader", "--preset", "viewer", "--json"]));
  kept.reader = issued.token;
  Object.assign(kept, await pair(first));
  await edit(first, "Sure?");
  await first.must("workflowDrafts.create", { workflowId: "brand-new", name: "Brand new" });
  const { entry } = await first.must("memory.add", { kind: "convention", text: "Tabs, never spaces." });
  await first.must("memory.add", { kind: "preference", text: "Short answers.", owner: "user", place: "everywhere" });
  const trust = async ({ must }, hookRef) => {
    const { definitionDigest, programDigest, interpreterPath } = (await must("hooks.trust", { hookRef })).review;
    await must("hooks.trust", { hookRef, reviewed: { definitionDigest, programDigest, interpreterPath } });
  };
  await trust(first, "daemon/note");
  kept.viewId = (await first.must("ui.views.save", { spec: UI_EXAMPLE_SPEC, note: "The first one." })).view.id;
  kept.threadId = (await first.call("coordinator.threads.open", { title: "Handed on" })).result?.thread.id;
  await show(first);
  await first.stop();

  // The next one goes on with it, and a run tells the hook that the first was told to trust.
  const second = patient(await start());
  await show(second);
  await edit(second, "Quite sure?");
  await second.call("memory.supersede", { id: entry.id, kind: "convention", text: "Spaces, never tabs." });
  await second.call("devices.rename", { enrollmentId: kept.enrollmentId, label: "Another name" });
  const { viewId } = kept;
  await second.call("ui.views.save", { viewId, expectedRevision: 1, spec: { ...UI_EXAMPLE_SPEC, title: "Second" } });
  const vars = { topic: { slug: "told", title: "told" } };
  kept.runId = (await second.must("runs.admit", { workflowId, vars, idempotencyKey: "told" })).runId;
  await second.until("inputs.list", { runId: kept.runId }, ({ inputs }) => inputs.length > 0);
  const delivered = ({ deliveries }) => deliveries.length > 0 && deliveries.every(({ state }) => state === "succeeded");
  await second.until("hooks.deliveries.list", { runId: kept.runId, hookRef: "daemon/note" }, delivered);
  await second.stop();

  // The third ends it.
  const third = patient(await start());
  await show(third);
  const { inputs } = await third.must("inputs.list", { runId: kept.runId });
  await third.call("inputs.answer", { requestId: inputs[0].id, optionId: "approve" });
  await third.call("runs.resume", { runId: kept.runId });
  const twice = ({ deliveries }) => deliveries.length > 1 && delivered({ deliveries });
  await third.until("hooks.deliveries.list", { runId: kept.runId, hookRef: "daemon/note" }, twice);
  const { revision } = await third.must("workflowDrafts.open", { workflowId });
  const reviewed = await third.call("workflowDrafts.review", { workflowId, expectedRevision: revision });
  await third.call("workflowDrafts.publish", {
    workflowId,
    expectedRevision: revision,
    reviewToken: reviewed.result?.reviewToken ?? "none",
  });
  await third.call("memory.forget", { id: entry.id });
  await third.call("devices.revoke", { enrollmentId: kept.enrollmentId });
  await cli(["auth", "revoke", issued.credential.id]);
  await third.call("hooks.revoke", { hookRef: "daemon/note" });
  await third.call("ui.views.activate", { viewId, revision: 1 });
  if (kept.threadId) await third.call("coordinator.threads.close", { threadId: kept.threadId });
  await third.stop();

  const fourth = patient(await start());
  await show(fourth);
  await fourth.call("workflows.get", { id: workflowId });
  await fourth.stop();
}

/** Pair a phone with `daemon`: `{ enrollmentId, phone }`, the latter its token. */
async function pair({ call, must }) {
  const endpoint = "https://box.example.ts.net";
  const { payload } = await must("devices.pairBegin", { label: "A phone", endpoint });
  const phone = { as: payload.pairingToken };
  const { pairingId, workspaceId } = payload;
  const about = { deviceName: "A phone", platform: "ios", appVersion: "1.0.0" };
  const proof = signed(pairingProofMessage(payload));
  await call("devices.pairClaim", { pairingId, workspaceId, deviceKey, ...about, proof }, phone);
  const { pairings } = await must("devices.list", {});
  const { code } = pairings.find((pairing) => pairing.pairingId === pairingId).device;
  await must("devices.pairConfirm", { pairingId, code });
  const { enrollmentId, challenge } = await must("devices.pairStatus", { pairingId }, phone);
  const { nonce } = challenge;
  const delivery = signed(pairingDeliveryProofMessage({ pairingId, enrollmentId, workspaceId, nonce }));
  const { credential } = await must("devices.pairStatus", { pairingId, proof: delivery }, phone);
  return { enrollmentId, phone: credential.token };
}
