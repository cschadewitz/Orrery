/**
 * Phones made up at random: pairing them in any order and with anything wrong, what each may read, renewing
 * and losing a credential, what the owner lets it do, and the commands it sends, repeats and spoils.
 */
import { mobileCommandSigningMessage, mobileRenewProofMessage } from "../../../../packages/protocol/dist/mobile.js";
import { chance } from "../chance.mjs";
import { everyFeature } from "../features.mjs";
import { claimOf, deliveryProof, newPhone } from "../phone.mjs";
import { withWorkflows } from "./wire-auth.mjs";

export const about = "pairing, phones, their reads and their commands, asked at random";
export const env = everyFeature;
export const prepare = (workspace) => withWorkflows(workspace, { marked: MARKED });

/** A run that waits at a gate which a phone may answer. The other workflow's stays on the desktop. */
const MARKED = {
  id: "marked",
  name: "It asks a phone",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    check: { type: "gate", question: "A secret?", options: ["approve", "reject"], phone: "continue-or-stop" },
    end: { type: "end", outcome: "success" },
    halt: { type: "end", outcome: "cancelled" },
  },
  edges: [
    { from: "start", to: "check" },
    { from: "check", to: "end", when: "choice == 'approve'" },
    { from: "check", to: "halt", when: "choice == 'reject'" },
  ],
};
const ROUNDS = 2;
const REQUESTS = 350;
const RUNS = 8;
const ENDPOINT = "https://box.example.ts.net";
/** The same phones for both daemons. */
const PHONES = Array.from({ length: 12 }, newPhone);
/** What an enrollment may ask in a minute. How soon it may again is a matter of speed. */
const ALLOWED = { renew: 6, prepare: 30, submit: 10, artifact: 20, read: 110 };

export async function session({ start }) {
  const random = chance();
  /** Everyone who ever had a credential. A daemon that starts again still knows them. */
  const people = [];
  for (let round = 0; round < ROUNDS; round++) {
    const daemon = await start();
    await play(daemon, random, people);
    await daemon.stop();
  }
}

async function play(daemon, random, people) {
  const { call, must, until, record, token: owner } = daemon;
  const { below, one, maybe, mostly } = random;
  const { runs: before } = await must("runs.list", {});
  const runs = before.map(({ id }) => id);
  const cursors = ["none"];
  const pairings = [];
  const presentations = [];
  const submitted = [];
  let asked = 0;
  let started = 0;
  for (const person of people) person.spent = {};

  /** Ask, and write down what was asked but for a signature: another one each time, and one in 500 is 4 letters shorter. */
  const ask = async (method, params, as) => {
    const answer = await call(method, params, { as, quiet: true });
    const shown = { ...params };
    for (const name of ["proof", "signature"])
      if (typeof shown[name] === "string") shown[name] = shown[name].length > 80;
    record(`${method} #${++asked}`, { shown, answer });
    return answer.ok ? answer.result : undefined;
  };
  /** Whether `person` may still ask for `what` in this round. */
  const spend = (person, what) => {
    const spent = (person.spent[what] ?? 0) + 1;
    if (spent > ALLOWED[what]) return false;
    person.spent[what] = spent;
    return true;
  };
  /** `params` with one of them replaced, left out or added in `share` of the cases. */
  const spoiled = (params, share) => {
    if (!maybe(share)) return params;
    const name = one([...Object.keys(params), "more", "__proto__"]);
    if (maybe(0.2)) {
      const { [name]: _, ...rest } = params;
      return rest;
    }
    return { ...params, [name]: one(JUNK) };
  };
  const signature = (sign, message) =>
    mostly(0.12, [
      sign(message),
      sign(`${message}\n`),
      one(PHONES).signed(message),
      sign(message).slice(0, -4),
      `${sign(message)}====`,
      "AAAA",
    ]);

  const begin = async () => {
    const scope = one([
      undefined,
      undefined,
      { workflows: "*", runs: "all" },
      { workflows: "*", runs: "owned" },
      { workflows: ["compare"], runs: "all" },
      { workflows: ["marked"], runs: "all" },
      { workflows: ["demo", "none"], runs: "all" },
    ]);
    const params = { label: one(["A phone", " Älex' phone ", "x".repeat(100)]), endpoint: ENDPOINT };
    if (scope) params.scope = scope;
    if (maybe(0.5)) params.ttlSeconds = 300 + below(301);
    const result = await ask("devices.pairBegin", spoiled(params, 0.15));
    if (result) pairings.push({ payload: result.payload, enrollmentId: result.enrollmentId });
    // There are as many as may be open at once. The owner gives one up.
    else if (pairings.length > 0) await ask("devices.revoke", { enrollmentId: one(pairings.slice(-6)).enrollmentId });
  };
  const claim = async () => {
    const pairing = pairings.length > 0 ? one(pairings.slice(-4)) : undefined;
    if (!pairing) return begin();
    const phone = one(PHONES);
    const { payload } = pairing;
    const confirming = maybe(0.7);
    const extra = confirming ? { confirmKey: mostly(0.05, [phone.confirmKey, phone.deviceKey]) } : {};
    const params = { ...claimOf(payload, one(["A phone", "Another"]), extra, phone) };
    if (maybe(0.1)) params.proof = signature(phone.signed, "something else");
    const as = mostly(0.06, [payload.pairingToken, owner, one(pairings).payload.pairingToken]);
    if (await ask("devices.pairClaim", spoiled(params, 0.12), as)) Object.assign(pairing, { phone, confirming });
  };
  const status = async () => {
    const pairing = pairings.length > 0 ? one(pairings.slice(-4)) : undefined;
    if (!pairing) return begin();
    const { payload, phone, challenge } = pairing;
    const { pairingId } = payload;
    const as = mostly(0.05, [payload.pairingToken, owner, one(pairings).payload.pairingToken]);
    const params = { pairingId };
    if (phone && challenge && maybe(0.8))
      params.proof = maybe(0.1)
        ? signature(phone.signed, "something else")
        : deliveryProof(payload, { enrollmentId: pairing.enrollmentId, challenge }, phone);
    const result = await ask("devices.pairStatus", spoiled(params, 0.05), as);
    if (result?.state === "confirmed") pairing.challenge = result.challenge;
    if (result?.credential) people.push({ ...pairing, ...result.credential, spent: {} });
  };
  const confirm = async () => {
    const { pairings: open } = await must("devices.list", {});
    const claimed = open.filter(({ device }) => device);
    if (claimed.length === 0) return claim();
    const { pairingId, device } = one(claimed);
    const wrong = device.code === "000000" ? "000001" : "000000";
    await ask("devices.pairConfirm", { pairingId, code: mostly(0.2, [device.code, wrong, "", ` ${wrong}`]) });
  };

  const anyone = () => (people.length > 0 ? one(maybe(0.8) ? people.slice(-6) : people) : undefined);
  const manage = async () => {
    const { enrollmentId } = anyone() ?? {};
    const target = mostly(0.1, [enrollmentId ?? "enrollment-none", "enrollment-none", pairings.at(-1)?.enrollmentId]);
    const policy = { mode: one(["read-only", "commands"]) };
    if (maybe(0.5)) policy.artifactBodies = one(["none", "allowlisted"]);
    if (maybe(0.1)) policy.launch = one([[], [{ workflowId: "compare", workflowRevision: "1" }], "x"]);
    const [method, params] = one([
      ["rename", { enrollmentId: target, label: one(["Renamed", "  spaced ", ""]) }],
      ["setMode", { enrollmentId: target, mode: "commands" }],
      ["setMode", { enrollmentId: target, mode: one(["read-only", "commands"]) }],
      ["setPolicy", { enrollmentId: target, policy: spoiled(policy, 0.1) }],
      ...(people.length > 3 && maybe(0.3) ? [["revoke", { enrollmentId: target }]] : []),
    ]);
    await ask(`devices.${method}`, spoiled(params, 0.05));
  };
  const read = async () => {
    const person = anyone();
    if (!person) return begin();
    const page = () => ({
      ...(maybe(0.4) && { limit: 1 + below(60) }),
      ...(maybe(0.3) && { cursor: one(cursors) }),
    });
    const [method, params] = one([
      ["mobile.session", {}],
      ["mobile.catalog", {}],
      ["mobile.attention", page()],
      ["mobile.runs", page()],
      ["mobile.runs", { ...page(), status: one(["waiting", "succeeded", "cancelled", "none"]) }],
      ["mobile.run", { runId: one(runs) }],
      ["mobile.artifact", { runId: one(runs), artifactId: "none" }],
      ["mobile.commandGet", { commandId: submitted.length > 0 ? one(submitted).commandId : "c".repeat(20) }],
      ["runs.list", {}],
      ["devices.list", {}],
      ["mobile.watch", {}],
      ["hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" }],
    ]);
    if (!spend(person, method === "mobile.artifact" ? "artifact" : "read")) return;
    const result = await ask(method, spoiled(params, 0.08), person.token);
    if (result?.nextCursor) cursors.push(result.nextCursor);
    const artifact = result?.data?.artifacts?.[0] ?? result?.artifacts?.[0];
    if (artifact && spend(person, "artifact"))
      await ask(
        "mobile.artifact",
        { runId: params.runId, artifactId: artifact.id ?? artifact.artifactId },
        person.token,
      );
  };
  const renew = async () => {
    const person = anyone();
    if (!person || !spend(person, "renew")) return;
    const asks = await ask("mobile.renew", spoiled({}, 0.05), person.token);
    if (asks?.state !== "challenge" || !spend(person, "renew")) return;
    const { enrollmentId, credentialId, challenge } = asks;
    const message = mobileRenewProofMessage({
      enrollmentId,
      workspaceId: person.workspaceId,
      credentialId,
      nonce: challenge.nonce,
    });
    const result = await ask("mobile.renew", { proof: signature(person.phone.signed, message) }, person.token);
    // Its old credential is over, but somebody may still try it.
    if (result?.credential && maybe(0.9)) Object.assign(person, { token: result.credential.token });
  };

  const presentation = async () => {
    const person = anyone();
    if (!person || !spend(person, "prepare")) return;
    const { inputs } = await must("inputs.list", {});
    const input = inputs.length > 0 ? one(inputs) : undefined;
    const target = input && { runId: input.runId, stepRunId: input.stepRunId, requestId: input.id };
    const [kind, on, payload] = one([
      ["answer", target ?? { runId: one(runs) }, { optionId: mostly(0.1, ["approve", "reject", "none", ""]) }],
      ["cancel", { runId: input?.runId ?? one(runs) }, {}],
      ["cancel", { runId: mostly(0.2, [input?.runId ?? one(runs), one(runs), "run_none"]) }, {}],
      ["launch", { workflowId: "compare" }, {}],
      ["coordinator.ask", {}, {}],
      ["nothing", {}, {}],
    ]);
    const params = { kind, target: spoiled(on, 0.08), payload: spoiled(payload, 0.08) };
    const result = await ask("mobile.commandPrepare", spoiled(params, 0.03), person.token);
    if (result) presentations.push({ person, ...params, ...result });
  };
  const submit = async () => {
    const usable = presentations.slice(-3);
    const again = submitted.length > 0 && maybe(0.25) ? one(submitted) : undefined;
    const prepared = again?.prepared ?? (usable.length > 0 ? one(usable) : undefined);
    if (!prepared) return presentation();
    const person = mostly(0.05, [prepared.person, anyone()]);
    if (!spend(person, "submit")) return;
    const commandId = again && maybe(0.8) ? again.commandId : `command-${asked}-${"0".repeat(16)}`.slice(0, 40);
    const command = {
      commandId,
      kind: prepared.kind,
      target: prepared.target,
      payload: spoiled(prepared.payload, 0.06),
      presentationRevision: mostly(0.05, [prepared.presentationRevision, "none"]),
    };
    let proof = "AAAA";
    try {
      proof = signature(
        person.phone.confirmed,
        mobileCommandSigningMessage({
          ...command,
          workspaceId: person.workspaceId,
          enrollmentId: person.enrollmentId,
          nonce: prepared.nonce ?? "none",
        }),
      );
    } catch {
      // What was spoiled has no message to sign.
    }
    await ask("mobile.commandSubmit", spoiled({ ...command, signature: proof }, 0.04), person.token);
    submitted.push({ commandId, prepared });
    const known = await ask("mobile.commandGet", { commandId }, person.token);
    // An answer takes its effect when the desktop goes on with the run.
    if (known?.state === "resolved" && prepared.kind === "answer") await ask("runs.resume", { runId: known.runId });
  };
  const run = async () => {
    if (started >= RUNS) return;
    const slug = `random-${started++}`;
    const workflowId = one(["compare", "marked"]);
    const result = await ask("runs.start", { workflowId, vars: { topic: { slug, title: slug } } });
    if (!result) return;
    runs.push(result.runId);
    await until("inputs.list", { runId: result.runId }, ({ inputs }) => inputs.length > 0);
  };
  /** One phone from start to end, so that there are always some. */
  const pairWhole = async () => {
    const phone = one(PHONES);
    const { payload, enrollmentId } = await must("devices.pairBegin", { label: "Whole", endpoint: ENDPOINT });
    const as = { as: payload.pairingToken };
    const extra = { confirmKey: phone.confirmKey };
    const { pairingId } = payload;
    if (!(await call("devices.pairClaim", claimOf(payload, "Whole", extra, phone), as)).ok) return;
    const { pairings: open } = await must("devices.list", {});
    const { code } = open.find((pairing) => pairing.pairingId === pairingId).device;
    await must("devices.pairConfirm", { pairingId, code });
    const confirmed = await must("devices.pairStatus", { pairingId }, as);
    const proof = deliveryProof(payload, confirmed, phone);
    const { credential } = await must("devices.pairStatus", { pairingId, proof }, as);
    people.push({ payload, enrollmentId, phone, ...credential, spent: {} });
    if (maybe(0.7)) await ask("devices.setMode", { enrollmentId, mode: "commands" });
  };

  const room = async () => (await must("devices.list", {})).pairings.length < 5;
  if (await room()) await pairWhole();
  await run();
  for (let turn = 0; turn < REQUESTS; turn++) {
    const share = below(100);
    if (share < 6) await begin();
    else if (share < 17) await claim();
    else if (share < 25) await confirm();
    else if (share < 40) await status();
    else if (share < 50) await manage();
    else if (share < 68) await read();
    else if (share < 72) await renew();
    else if (share < 82) await presentation();
    else if (share < 94) await submit();
    else if (share < 97) await run();
    else if (await room()) await pairWhole();
  }
  await call("devices.list", {});
  await call("runs.list", {});
  await call("inputs.list", {});
}

/** What no parameter is. */
const JUNK = [
  null,
  true,
  0,
  -1,
  1.5,
  1e21,
  "",
  " ",
  "x",
  "x\ny",
  "é\u0000",
  "\ud800",
  "y".repeat(300),
  "A".repeat(64),
  [],
  {},
  [[]],
  { mode: "commands" },
];
