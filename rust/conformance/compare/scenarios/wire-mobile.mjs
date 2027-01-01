/** What a phone reads, confirms with its second key, watches and renews, each within its own grant and allowance. */
import { mobileCommandSigningMessage, mobileRenewProofMessage } from "../../../../packages/protocol/dist/mobile.js";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf, paused, withWorkflows } from "./wire-auth.mjs";
import { keyOf, pair } from "./wire-devices.mjs";

export const about = "a phone's reads, commands it signs, its watch, push address and renewal, and the limits of each";
export const env = everyFeature;
export const prepare = (workspace) => withWorkflows(workspace);

export async function run(daemon) {
  const { record, call } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const carol = await issue("carol", { preset: "owner" });
  const robin = await issue("robin", { preset: "owner" });
  const as = (who, method, params = {}, more = {}) => call(method, params, { as: who.token, ...more });
  const must = (method, params = {}) => daemon.must(method, params, { as: carol.token });
  const gated = async (who, slug, workflowId = "wire-gate") => {
    const { runId } = await daemon.must(
      "runs.start",
      { workflowId, vars: { topic: { slug, title: slug } } },
      { as: who.token },
    );
    const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    await paused(daemon, runId);
    const [{ id: requestId, stepRunId }] = result.inputs;
    return { runId, stepRunId, requestId };
  };
  const hers = [await gated(carol, "one"), await gated(carol, "two"), await gated(carol, "three")];
  const his = await gated(robin, "his");

  const everything = { workflows: "*", runs: "all" };
  const phones = {
    all: await pair(daemon, "Sees all", { as: carol.token, scope: everything }),
    own: await pair(daemon, "Sees its own", { as: carol.token, confirm: true }),
    narrow: await pair(daemon, "Sees one workflow", {
      as: carol.token,
      confirm: true,
      scope: { workflows: ["ai-sdlc"], runs: "all" },
    }),
  };
  await must("devices.list");

  // What each may read. A cursor is good only for whom, and for what, it was given.
  for (const phone of Object.values(phones)) {
    await as(phone, "mobile.session");
    await as(phone, "mobile.attention");
    const { result } = await as(phone, "mobile.runs", { limit: 2 });
    const cursor = result?.data.nextCursor ?? "none";
    await as(phone, "mobile.runs", { limit: 2, cursor });
    await as(phone, "mobile.runs", { limit: 2, cursor, status: "failed" });
    await as(phones.narrow, "mobile.runs", { limit: 2, cursor });
    for (const { runId } of [hers[0], his]) await as(phone, "mobile.run", { runId });
  }
  for (const [method, params] of [
    ["session", { x: 1 }],
    ["runs", { status: "nothing" }],
    ["runs", { limit: 0 }],
    ["runs", { limit: 10_000 }],
    ["runs", { cursor: "x" }],
    ["run", {}],
    ["run", { runId: "run_none" }],
    ["attention", { limit: 1 }],
    ["attention", { cursor: "x" }],
    ["artifact", { runId: "run_none", artifactId: "none" }],
    ["artifact", {}],
    ["watch", {}],
    ["watch", { x: 1 }],
    ["catalog", {}],
  ])
    await as(phones.all, `mobile.${method}`, params);
  for (const status of ["succeeded", "failed", "waiting", "cancelled", "paused"])
    await as(phones.all, "mobile.runs", { status, limit: 1 });

  // The words of an artifact stay where they are until the owner says otherwise for this phone.
  const { runs } = await must("runs.list", { limit: 50 });
  const found = [];
  for (const { id: runId } of runs) {
    const { result } = await call("artifacts.list", { runId }, { quiet: true });
    for (const { id: artifactId, mediaType } of result?.artifacts ?? [])
      if (!found.some((one) => one.mediaType === mediaType)) found.push({ runId, artifactId, mediaType });
  }
  const artifacts = async (phone) => {
    for (const { runId, artifactId } of found.slice(0, 4)) await as(phone, "mobile.artifact", { runId, artifactId });
  };
  await artifacts(phones.all);
  const { enrollmentId } = phones.all;
  const policy = (more, who = phones.all) => ({
    enrollmentId: who.enrollmentId,
    policy: { mode: "read-only", ...more },
  });
  await must("devices.setPolicy", policy({ artifactBodies: "allowlisted" }));
  await artifacts(phones.all);
  if (found[0]) await as(phones.all, "mobile.artifact", { runId: hers[0].runId, artifactId: found[0].artifactId });
  // Its mode alone is another thing than its whole policy.
  await as(carol, "devices.setMode", { enrollmentId, mode: "read-only" });
  await must("devices.setPolicy", policy());
  if (found[0]) await as(phones.all, "mobile.artifact", { runId: found[0].runId, artifactId: found[0].artifactId });
  for (const [method, params] of [
    ["setPolicy", policy({ mode: "commands" })],
    ["setMode", { enrollmentId, mode: "commands" }],
    ["setMode", { enrollmentId, mode: "anything" }],
    ["setMode", { enrollmentId: "none", mode: "commands" }],
    ["setPolicy", policy({ launch: [] })],
    ["setPolicy", policy({ artifactBodies: "all" })],
    ["setPolicy", { enrollmentId }],
  ])
    await as(carol, `devices.${method}`, params);
  await as(phones.all, "devices.setMode", { enrollmentId, mode: "commands" });
  await audit("a phone reads");

  // A command is shown first, and holds only with the second key over exactly what was shown.
  const { own, narrow } = phones;
  const target = ({ runId, stepRunId, requestId }) => ({ runId, stepRunId, requestId });
  const ask = (phone, kind, on, payload = {}, more = {}) =>
    as(phone, "mobile.commandPrepare", { kind, target: on, payload }, more);
  await ask(own, "cancel", { runId: hers[0].runId });
  for (const phone of [own, narrow]) await must("devices.setPolicy", policy({ mode: "commands" }, phone));
  await as(own, "mobile.session");
  await as(own, "mobile.catalog");
  let turn = 0;
  const sign = (
    phone,
    shown,
    { commandId, key = phone.confirm, nonce = shown?.nonce, payload = shown?.payload } = {},
  ) => {
    const id = commandId ?? `command${String(++turn).padStart(12, "0")}`;
    const { kind, target: on, presentationRevision } = shown;
    const said = { kind, presentationRevision, target: on, payload };
    const { workspaceId, enrollmentId: enrollment } = phone;
    const message = mobileCommandSigningMessage({
      workspaceId,
      enrollmentId: enrollment,
      commandId: id,
      nonce,
      ...said,
    });
    return { commandId: id, ...said, signature: key.sign(message) };
  };
  const submit = (phone, params) => as(phone, "mobile.commandSubmit", params);
  const ship = { optionId: "ship" };
  const shown = async ({ runId }) => (await ask(own, "cancel", { runId })).result;
  const answered = async (step, { runId }) => {
    const { result } = await call("runs.events", { runId, limit: 500 }, { quiet: true });
    const told = result.events.filter(({ type }) => ["human.answered", "run.cancelled"].includes(type));
    record(
      step,
      told.map(({ type, payload }) => ({ type, payload })),
    );
  };
  // A gate is answered on the desktop: whatever option a phone names it is shown none, and none is left to confirm.
  const asks = await pair(daemon, "Asks to answer", { as: carol.token, confirm: true });
  await must("devices.list");
  await must("devices.setPolicy", policy({ mode: "commands" }, asks));
  for (const optionId of ["ship", "hold", "orrery-phone-options"]) {
    const { result } = await ask(asks, "answer", target(hers[0]), { optionId });
    await submit(asks, sign(asks, result, { nonce: "a".repeat(43) }));
    await submit(asks, sign(asks, result, { nonce: "a".repeat(43), payload: {} }));
  }
  const one = await shown(hers[0]);
  await submit(own, sign(own, one, { key: keyOf("A thief") }));
  await submit(own, sign(own, one));
  const two = await shown(hers[0]);
  await submit(own, sign(own, two, { nonce: "a".repeat(43) }));
  const { signature: _, ...unsigned } = sign(own, two);
  await submit(own, unsigned);
  await answered("nothing was cancelled yet", hers[0]);
  const three = sign(own, await shown(hers[0]));
  await submit(own, three);
  await submit(own, three);
  await submit(own, sign(own, await shown(hers[1]), { commandId: three.commandId }));
  await answered("cancelled once", hers[0]);
  await answered("not cancelled in its place", hers[1]);
  for (const phone of [own, narrow, phones.all]) await as(phone, "mobile.commandGet", { commandId: three.commandId });
  await as(own, "mobile.commandGet", { commandId: "x" });
  await as(own, "mobile.commandGet", { commandId: "a".repeat(20) });
  // Cancelled meanwhile, or shown before the owner changed what the phone may do.
  const stale = await shown(hers[1]);
  await must("runs.cancel", { runId: hers[1].runId });
  await submit(own, sign(own, stale));
  await shown(hers[1]);
  const before = await shown(hers[2]);
  await must("devices.setPolicy", policy({ mode: "commands" }, own));
  await submit(own, sign(own, before));
  const cancel = await ask(own, "cancel", { runId: hers[2].runId });
  await submit(own, sign(own, cancel.result));
  await ask(own, "cancel", { runId: hers[2].runId });
  await answered("ended once", hers[2]);
  await audit("a phone commands");

  // What is no command, and what is another's.
  for (const [kind, on, payload] of [
    ["coordinator.ask", { runId: his.runId }],
    ["runs.revise", { runId: his.runId }],
    ["launch", { workflowId: "wire-gate" }],
    ["cancel", { runId: his.runId }, { reason: "Because." }],
    ["cancel", { runId: his.runId }],
    ["cancel", { runId: "run_none" }],
    ["answer", target(his), { optionId: "nothing" }],
    ["answer", target(his), ship],
    ["answer", { runId: his.runId }, ship],
  ])
    await ask(own, kind, on, payload);
  await ask(narrow, "cancel", { runId: his.runId });
  await ask(phones.all, "cancel", { runId: his.runId });
  const launch = [{ workflowId: "wire-gate", workflowRevision: "x" }];
  await as(carol, "devices.setPolicy", policy({ mode: "commands", launch }, own));

  // It watches: told at once that something moved, never what, and nothing of a run it does not see.
  const sockets = {};
  for (const [name, phone] of Object.entries(phones)) {
    const headers = { authorization: `Bearer ${phone.token}` };
    sockets[name] = await daemon.socket(`${name} opens a socket`, { headers });
    await sockets[name].request("watches", "mobile.watch", {});
    await sockets[name].request("again", "mobile.watch", {});
    sockets[name].drain(`${name} watches`);
  }
  const moved = await gated(robin, "moved");
  const about = (runId) => (message) => message.method === "mobile.invalidated" && message.params.runId === runId;
  await sockets.all.wait(about(moved.runId));
  await must("devices.setMode", { enrollmentId: narrow.enrollmentId, mode: "read-only" });
  const session = (message) => message.method === "mobile.invalidated" && JSON.stringify(message).includes("session");
  await sockets.narrow.wait(session);
  for (const [name, socket] of Object.entries(sockets)) {
    const told = socket.messages.splice(0);
    record(`what ${name} was told`, {
      methods: [...new Set(told.map(({ method }) => method))],
      ofHisRun: told.some(about(moved.runId)),
      ofItsSession: told.some(session),
      members: [...new Set(told.flatMap(({ params }) => Object.keys(params ?? {})))].sort(),
    });
  }

  // An address for alerts, which nothing repeats; and what an address is not.
  const apns = { token: "ab".repeat(32), environment: "sandbox", topic: "com.example.orrery" };
  const fcm = { provider: "fcm", token: `fcm:${"A1b2".repeat(35)}`, topic: "com.example.orrery" };
  for (const params of [
    apns,
    { ...apns, provider: "apns", token: "cd".repeat(32) },
    fcm,
    { ...apns, token: "x" },
    { ...apns, environment: "test" },
    { ...apns, topic: "nothing" },
    { ...fcm, environment: "sandbox" },
    { ...fcm, token: "short" },
    { ...fcm, provider: "other" },
    {},
  ])
    await as(own, "mobile.pushRegister", params);
  await as(carol, "mobile.pushRegister", apns);
  await must("devices.list");
  await as(own, "mobile.pushUnregister", { x: 1 });
  await as(own, "mobile.pushUnregister");
  await as(own, "mobile.pushUnregister");

  // A new credential, only for who holds the first key, and once for each challenge.
  const renew = (phone, more) => as(phone, "mobile.renew", more);
  const proof = (phone, nonce, key = phone.device) => {
    const { enrollmentId: enrollment, workspaceId, credentialId } = phone;
    return key.sign(mobileRenewProofMessage({ enrollmentId: enrollment, workspaceId, credentialId, nonce }));
  };
  await renew(own, { proof: proof(own, "never-given") });
  const { challenge } = (await renew(own)).result;
  await renew(own, { proof: proof(own, challenge.nonce, keyOf("A thief")) });
  await renew(own, { proof: proof(own, challenge.nonce) });
  const { nonce } = (await renew(own)).result.challenge;
  const good = proof(own, nonce);
  const renewed = { ...own, ...(await renew(own, { proof: good })).result.credential };
  await sockets.own.wait((message) => message.closed !== undefined);
  sockets.own.drain("the socket of the old credential");
  await as(own, "mobile.session");
  await as(renewed, "mobile.session");
  await renew(renewed, { proof: good });
  await as(renewed, "hello", HELLO);
  await audit("a phone renewed");

  // So many in a minute, each kind by itself and each phone by itself. The allowance comes back evenly over the
  // minute, so a slow machine is let through a few more, never fewer.
  const many = async (step, phone, { least, most }, method, params) => {
    for (let count = 0; count < most; count++) {
      const { error } = await as(phone, method, params, { quiet: true });
      if (error?.code !== "MOBILE_RATE_LIMITED") continue;
      const { retryAfterMs, ...details } = error.details ?? {};
      const soon = retryAfterMs === undefined || retryAfterMs <= 60_000;
      return record(`${step}: the first refusal`, { ...error, details, soon, early: count < least });
    }
    record(`${step}: never refused`, most);
  };
  const junk = {
    commandId: "a".repeat(20),
    kind: "nope",
    target: {},
    payload: {},
    presentationRevision: "x",
    signature: "AAAA",
  };
  await many("commands", narrow, { least: 8, most: 30 }, "mobile.commandSubmit", junk);
  await many("artifacts", narrow, { least: 15, most: 60 }, "mobile.artifact", {
    runId: "run_none",
    artifactId: "none",
  });
  await many("reads", narrow, { least: 60, most: 400 }, "mobile.session", {});
  await many("renewals", narrow, { least: 5, most: 20 }, "mobile.renew", {});
  await as(phones.all, "mobile.session");
  await revoke(phones.all.credentialId);
  await must("devices.revoke", { enrollmentId: narrow.enrollmentId });
  for (const name of ["all", "narrow"]) {
    await sockets[name].wait((message) => message.closed !== undefined);
    record(`${name}'s socket`, sockets[name].messages.at(-1));
  }
  await as(phones.all, "mobile.session");
  await as(narrow, "mobile.session");
  await must("devices.list");
}
