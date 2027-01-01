/**
 * Phones and browsers across the switch from one daemon to the other. Every second daemon is the one under
 * comparison, and each goes on with what the one before it left: pairings at every stage, a renewal that is
 * asked for and not proven, commands sent and only prepared, alerts on their way and alerts to send again. Two
 * answers to gates come along that a daemon recorded when a phone could answer any gate, one of them carried
 * out, and answers to gates that a phone may answer: sent, only prepared, and recorded by a daemon that ended
 * before it carried them out.
 */
import { mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { commandDigest, idempotencyKey } from "../../../../packages/daemon/dist/mobile-commands.js";
import { mobileCommandSigningMessage, mobileRenewProofMessage } from "../../../../packages/protocol/dist/mobile.js";
import { everyFeature } from "../features.mjs";
import { claimOf, deliveryProof, newPhone } from "../phone.mjs";
import { openRelay } from "../relay.mjs";
import { prepare as alerting } from "./phone-alerts.mjs";
import { PHONE_GATES } from "./phone-gates.mjs";
import { addWorkflows } from "./wire-auth.mjs";

export const about = "phones, their commands and alerts, and browsers that go from one daemon to the other and back";
export const env = everyFeature;

export function prepare(workspace, home) {
  alerting(workspace, home);
  addWorkflows(workspace, { release: PHONE_GATES.release });
}

const TURNS = [
  { by: "node", end: "SIGTERM" },
  { by: undefined, end: "SIGKILL" },
  { by: "node", end: "SIGKILL" },
  { by: undefined, end: "SIGTERM" },
  { by: "node", end: "SIGTERM" },
  { by: undefined, end: "SIGTERM" },
];

const API = "/dashboard/api";
const CREDENTIAL = "compare-relay-credential-0123456789";
/** How far a pairing has come when its daemon ends. The next one takes it a stage further. */
const STAGES = ["begun", "claimed", "confirmed", "challenged"];

const PHONES = new Map();
/** The keys of the phone called `name`, which are the same for both sides. */
const phoneOf = (name) => {
  if (!PHONES.has(name)) PHONES.set(name, newPhone());
  return PHONES.get(name);
};
/** Writes `answers`, each of its phone, where a daemon keeps them before it carries them out. */
function recordAsBefore(workspace, answers) {
  const file = join(workspace, "auth/devices.json");
  const kept = JSON.parse(readFileSync(file, "utf8"));
  for (const { phone, commandId, kind, target, payload, presentationRevision, nonce, basis } of answers) {
    const device = kept.devices.find(({ enrollmentId }) => enrollmentId === phone.enrollmentId);
    const digest = commandDigest(kind, target, payload, presentationRevision);
    const at = "2026-12-01T00:00:00.000Z";
    device.commands.push({ commandId, kind, digest, nonce, presentationRevision, basis, target, at });
  }
  writeFileSync(file, `${JSON.stringify(kept, null, 2)}\n`);
}
const hex = (name) => Buffer.from(name).toString("hex").padEnd(64, "0");
const later = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** What the daemons keep of phones, line for line, and who may read each file. */
const kept = (workspace) =>
  readdirSync(join(workspace, "auth"))
    .filter((name) => /^(devices|device-push|mobile-outbox|credentials)\.json$/.test(name))
    .sort()
    .map((name) => {
      const file = join(workspace, "auth", name);
      return { name, mode: statSync(file).mode.toString(8), lines: readFileSync(file, "utf8").split("\n") };
    });

export async function session({ start, workspace, home, record }) {
  const enrollments = new Map();
  const outbox = join(workspace, "auth/mobile-outbox.json");
  const look = (token) => {
    const { entries } = JSON.parse(readFileSync(outbox, "utf8"));
    return entries.filter(({ enrollmentId }) => enrollmentId === enrollments.get(token));
  };
  const relay = await openRelay({ dir: join(home, "../relay"), look });
  mkdirSync(join(home, "keys"));
  const credentialFile = join(home, "keys/relay");
  writeFileSync(credentialFile, CREDENTIAL);
  const push = { provider: "relay", url: relay.url, credentialFile };
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, `${readFileSync(config, "utf8")}mobile: ${JSON.stringify({ push })}\n`);
  /** What clients still hold from the turns before. */
  const left = { phones: [], pairings: [], commands: [], prepared: [], renewals: [], browsers: [], alerts: [] };
  left.answers = [];
  left.interrupted = [];
  left.answered = [];
  try {
    for (const [number, { by, end }] of TURNS.entries()) {
      const daemon = await start({ by, args: ["--dashboard"], env: { NODE_EXTRA_CA_CERTS: relay.certificate } });
      await turn({ daemon, number, killed: end === "SIGKILL", left, relay, enrollments });
      await daemon.stop(end);
      recordAsBefore(workspace, number === 0 ? [...left.answers, ...left.interrupted] : left.interrupted);
      record(`what turn ${number} keeps`, kept(workspace));
    }
  } finally {
    relay.close();
  }
}

async function turn({ daemon, number, killed, left, relay, enrollments }) {
  const { call, must, until, record, url } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("devices.list", {});

  // Renewals that were asked for: the challenge still counts, once. First, because it counts for a minute.
  for (const { phone, asked } of left.renewals.splice(0)) {
    const as = { as: phone.token };
    await call("mobile.renew", {}, as);
    const message = (nonce) =>
      mobileRenewProofMessage({
        enrollmentId: asked.enrollmentId,
        workspaceId: phone.workspaceId,
        credentialId: asked.credentialId,
        nonce,
      });
    const { signed } = phoneOf(phone.name);
    const renewed = await call("mobile.renew", { proof: signed(message(asked.challenge.nonce)) }, as);
    await call("mobile.attention", {}, as);
    if (renewed.ok) phone.token = renewed.result.credential.token;
    await call("mobile.renew", { proof: signed(message(asked.challenge.nonce)) }, { as: phone.token });
  }

  // Alerts that the daemon before could not send, or was sending when it ended.
  for (const { name, token, times } of left.alerts.splice(0)) {
    record(`${name} was told again`, await relay.until(() => relay.came(token) >= times));
    record(`${name}: what it was told`, relay.take(token));
  }

  // Phones of the daemons before.
  for (const phone of left.phones) {
    const as = { as: phone.token };
    await call("mobile.attention", {}, as);
    await call("mobile.runs", {}, as);
    await call("mobile.runs", { cursor: phone.cursor ?? "none" }, as);
  }
  const submit = ({ phone, kind, target, payload, presentationRevision, nonce, commandId }, changed = {}) => {
    const command = { commandId, kind, target, payload, presentationRevision, ...changed };
    const { enrollmentId, workspaceId } = phone;
    const message = mobileCommandSigningMessage({ ...command, workspaceId, enrollmentId, nonce });
    const signature = phoneOf(phone.name).confirmed(message);
    return call("mobile.commandSubmit", { ...command, signature }, { as: phone.token });
  };
  for (const command of left.commands) {
    await call("mobile.commandGet", { commandId: command.commandId }, { as: command.phone.token });
    await submit(command);
    await submit(command, { target: { runId: "run_none" } });
    await submit({ ...command, nonce: "A".repeat(43) });
    const other = left.phones.find((phone) => phone !== command.phone);
    if (other) await call("mobile.commandGet", { commandId: command.commandId }, { as: other.token });
  }
  // Prepared for a daemon that is gone, so it is prepared again.
  const ask = async (phone, params) => (await call("mobile.commandPrepare", params, { as: phone.token })).result;
  const prepare = async (phone, params, commandId) => ({ phone, commandId, ...params, ...(await ask(phone, params)) });
  for (const command of left.prepared.splice(0)) {
    await submit(command);
    await call("mobile.commandGet", { commandId: command.commandId }, { as: command.phone.token });
    const { phone, kind, target, payload, commandId } = command;
    const again = await prepare(phone, { kind, target, payload }, commandId);
    await submit(again);
    left.commands.push(again);
    if (kind === "answer") left.answered.push(target);
  }
  const answers = async (step, runId) => {
    const { result } = await call("runs.events", { runId, limit: 500 }, { quiet: true });
    const told = result.events.filter(({ type }) => type === "human.answered");
    record(
      step,
      told.map(({ payload, actor }) => ({ payload, actor })),
    );
  };
  // What a daemon recorded and did not carry out is carried out now, once.
  for (const answer of left.interrupted.splice(0)) {
    const { commandId, target } = answer;
    await call("mobile.commandGet", { commandId }, { as: answer.phone.token });
    await submit(answer);
    await submit(answer);
    await answers(`an answer that was interrupted: ${commandId}`, target.runId);
    left.answered.push(target);
  }
  // A phone's answer does not take a run further. The desktop does, whichever daemon took the answer.
  for (const { runId } of left.answered.splice(0)) {
    await answers("what a phone answered", runId);
    await must("runs.resume", { runId });
    await until("runs.get", { runId }, ({ run }) => ["succeeded", "cancelled"].includes(run.status));
  }
  // A phone answers no such gate. What one answered before is told as long as it is kept, and never done again.
  for (const answer of left.answers) {
    const { commandId, target } = answer;
    await submit(answer);
    await call("mobile.commandGet", { commandId }, { as: answer.phone.token });
    await answers(`answers to ${commandId}`, target.runId);
  }

  // Pairings, each a stage further, and to its end from the last.
  const stages = {
    begun: async (one) => {
      const own = phoneOf(one.name);
      const claim = claimOf(one.payload, one.name, { confirmKey: own.confirmKey }, own);
      await must("devices.pairClaim", claim, { as: one.payload.pairingToken });
    },
    claimed: async (one) => {
      const { pairings } = await must("devices.list", {});
      const { code } = pairings.find(({ pairingId }) => pairingId === one.payload.pairingId).device;
      await must("devices.pairConfirm", { pairingId: one.payload.pairingId, code });
    },
    confirmed: async (one) => {
      const { pairingId, pairingToken } = one.payload;
      one.confirmed = await must("devices.pairStatus", { pairingId }, { as: pairingToken });
    },
    challenged: async (one) => {
      const { pairingId, pairingToken, workspaceId } = one.payload;
      const as = { as: pairingToken };
      const proof = deliveryProof(one.payload, one.confirmed, phoneOf(one.name));
      const { credential } = await must("devices.pairStatus", { pairingId, proof }, as);
      await call("devices.pairStatus", { pairingId, proof }, as);
      const { enrollmentId } = one.confirmed;
      const phone = { name: one.name, enrollmentId, workspaceId, token: credential.token };
      left.phones.push(phone);
      return phone;
    },
  };
  const begin = async (name) => {
    const { payload } = await must("devices.pairBegin", { label: name, endpoint: "https://box.example.ts.net" });
    return { name, payload, stage: "begun" };
  };
  const further = async (one) => {
    await call("devices.pairStatus", { pairingId: one.payload.pairingId }, { as: one.payload.pairingToken });
    const phone = await stages[one.stage](one);
    one.stage = STAGES[STAGES.indexOf(one.stage) + 1];
    return phone;
  };
  for (const one of left.pairings) await further(one);
  left.pairings = left.pairings.filter(({ stage }) => stage !== undefined);
  // Two from start to end, and one that stops at each stage in turn. The second is the one that is told of runs: an
  // alert may come again to a phone whose credential is renewed just when the daemon looks at what waits.
  const pairWhole = async (name) => {
    const whole = await begin(name);
    let phone;
    while (whole.stage) phone = await further(whole);
    return phone;
  };
  const phone = await pairWhole(`whole ${number}`);
  const told = await pairWhole(`told ${number}`);
  const gatekeeper = await pairWhole(`gatekeeper ${number}`);
  const half = await begin(`half ${number}`);
  for (let i = 0; i < number % STAGES.length; i++) await further(half);
  left.pairings.push(half);

  // The owner changes what the phones before may do, each in its own way.
  const first = left.phones.findLast((one) => one !== phone && !/^(told|gatekeeper)/.test(one.name));
  if (first !== undefined) {
    await call("devices.rename", { enrollmentId: first.enrollmentId, label: `Renamed in ${number}` });
    if (number % 2 === 0) await call("devices.setMode", { enrollmentId: first.enrollmentId, mode: "read-only" });
    if (number % 3 === 2) await call("devices.revoke", { enrollmentId: first.enrollmentId });
  }

  // An answer that a phone could once send. The one that is `sent` is carried out as it was then, under the phone's key.
  const answeredBefore = async (phone, which, answer, basis) => {
    const commandId = `answer-${which}`.padEnd(24, "0");
    if (which === "sent") {
      const { target } = await must("operator.discover", {});
      const decision = { lifetime: "durable", ...answer.target, ...answer.payload, presentationRevision: basis };
      const retry = { idempotencyKey: idempotencyKey(phone.enrollmentId, commandId) };
      await must("operator.answer", { target, decision: { ...decision, resume: false }, retry });
    }
    const [presentationRevision, nonce] = [`mp1_${"L".repeat(43)}`, "N".repeat(43)];
    return { phone, commandId, ...answer, presentationRevision, nonce, basis };
  };

  // Commands: one is sent, and the daemon ends with another only prepared. A phone's answer to this gate is refused.
  for (const { enrollmentId } of [phone, gatekeeper]) await must("devices.setMode", { enrollmentId, mode: "commands" });
  const waiting = async (workflowId, which, optionId) => {
    const { runId } = await must("runs.admit", { workflowId, idempotencyKey: `${workflowId}-${which}-${number}` });
    const { inputs } = (await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0)).result;
    const [{ stepRunId, id: requestId, presentationRevision }] = inputs;
    const answer = { kind: "answer", target: { runId, stepRunId, requestId }, payload: { optionId } };
    return { runId, answer, presentationRevision };
  };
  for (const which of ["sent", "prepared"]) {
    const { runId, answer, presentationRevision } = await waiting("waits", which, "approve");
    await ask(phone, answer);
    if (number === 0) left.answers.push(await answeredBefore(phone, which, answer, presentationRevision));
    const cancel = { kind: "cancel", target: { runId }, payload: {} };
    const command = await prepare(phone, cancel, `command-${which}-${number}`.padEnd(24, "0"));
    if (which === "prepared") left.prepared.push(command);
    else {
      await submit(command);
      left.commands.push(command);
      await call("runs.get", { runId });
    }
  }
  // The same with answers to a gate that a phone may answer, and one that is recorded once this daemon has ended.
  for (const [which, optionId] of [
    ["sent", number % 2 === 0 ? "ship" : "hold"],
    ["prepared", "ship"],
    ["interrupted", "hold"],
  ]) {
    const { runId, answer, presentationRevision } = await waiting("release", which, optionId);
    const command = await prepare(gatekeeper, answer, `gate-${which}-${number}`.padEnd(24, "0"));
    if (which === "prepared") left.prepared.push(command);
    else if (which === "interrupted")
      left.interrupted.push({ ...command, basis: `phone-gate-v1:${presentationRevision}` });
    else {
      await submit(command);
      left.commands.push(command);
      left.answered.push(answer.target);
      await call("runs.get", { runId });
    }
  }
  const page = (await call("mobile.runs", { limit: 1 }, { as: phone.token })).result;
  phone.cursor = page?.data?.nextCursor ?? undefined;

  // A browser that the owner lets in. Its session ends with the daemon, and its credential does not.
  await browsers({ daemon, url, number, left });

  // Alerts to send again, and one on its way when the daemon is killed. One that ends as it should waits for that.
  const register = async (name, one) => {
    enrollments.set(hex(name), one.enrollmentId);
    const address = { token: hex(name), environment: "production", topic: "com.example.app" };
    await call("mobile.pushRegister", address, { as: one.token });
    return { name, token: hex(name), times: 1 };
  };
  const refused = [];
  if (left.told !== undefined) {
    const known = await register(`refuses in ${number}`, left.told);
    relay.expect(known.token, ["server-error"]);
    refused.push(known);
  }
  const held = await register(`held in ${number}`, told);
  relay.expect(held.token, [killed ? "silent" : "bad-gateway"]);
  left.told = told;
  await must("runs.admit", { workflowId: "fails", idempotencyKey: `fails-${number}` });
  await relay.until(() => [held, ...refused].every(({ token }) => relay.came(token) > 0));
  await later(300);
  for (const { name, token } of [...refused, held]) record(`${name}: before the end`, relay.take(token));
  left.alerts = [...refused, held];

  // Last, so that its challenge is good for as long as it can be.
  const asked = await call("mobile.renew", {}, { as: phone.token });
  if (asked.ok) left.renewals.push({ phone, asked: asked.result });
  await call("devices.list", {});
}

async function browsers({ daemon, url, number, left }) {
  const { must, call, http } = daemon;
  const page = {
    origin: url.origin,
    "x-orrery-dashboard": "1",
    "content-type": "application/json",
    "sec-fetch-site": "same-origin",
  };
  const ask = (step, method, path, cookie, body) =>
    http(step, { method, path: `${API}${path}`, headers: { ...page, ...(cookie && { cookie }) }, body });
  const cookieOf = ({ headers }) =>
    headers
      .find((line) => /^set-cookie: /i.test(line))
      ?.slice("set-cookie: ".length)
      .split(";")[0];
  // One of these was in, and the other waited.
  for (const { name, cookie, waits } of left.browsers.splice(0)) {
    await ask(`${name} asks who it is`, "GET", "/session", cookie);
    await ask(`${name} waits`, "POST", "/signin/wait", waits, "{}");
  }
  const signIn = async (name) => {
    const started = await ask(`${name} asks to sign in`, "POST", "/signin", undefined, "{}");
    return { name, waits: cookieOf(started), code: started.body.code };
  };
  const one = await signIn(`browser ${number}`);
  await must("dashboard.signin.approve", { code: one.code });
  one.cookie = cookieOf(await ask(`${one.name} is in`, "POST", "/signin/wait", one.waits, "{}"));
  await ask(`${one.name}: its session`, "GET", "/session", one.cookie);
  await call("dashboard.sessions.list", {});
  // This one is not answered before the daemon ends.
  left.browsers.push(one, await signIn(`waiting browser ${number}`));
}
