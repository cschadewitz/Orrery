/**
 * What makes a gate one that a phone may answer, as each is read: one that is marked and is none keeps the daemon
 * from starting, and says why. A run asks as the workflow says with which it began, whatever the file says since.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { mobileCommandSigningMessage } from "../../../../packages/protocol/dist/mobile.js";
import { everyFeature } from "../features.mjs";
import { claimOf, deliveryProof, newPhone } from "../phone.mjs";
import { addWorkflows, paused } from "./wire-auth.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "gates marked for a phone, refused as they are read, and changed after a run began";
export const env = everyFeature;

/** The same for both daemons. */
const KEYS = newPhone();
const OPTIONS = [
  { id: "ship", label: "Ship the zebrafish" },
  { id: "hold", label: "Hold the zebrafish" },
];
const SHIPS = { to: "done", when: "choice == 'ship'" };
const HOLDS = { to: "halt", when: 'choice == "hold"' };
/** A workflow with one gate, `step`, and the edges `from` it. */
const asks = (id, { step = "ask", gate = {}, nodes = {}, version = "1", from = [SHIPS, HOLDS] } = {}) => ({
  id,
  name: `Workflow ${id}`,
  version,
  start: "start",
  nodes: {
    start: { type: "start" },
    [step]: { type: "gate", question: "Ship it?", options: OPTIONS, phone: "continue-or-stop", ...gate },
    done: { type: "end", outcome: "success" },
    halt: { type: "end", outcome: "cancelled" },
    ...nodes,
  },
  edges: [{ from: "start", to: step }, ...from.map((edge) => ({ from: step, ...edge }))],
});
const REFUSED = {
  "three-options": { gate: { options: [...OPTIONS, { id: "later", label: "Later" }] } },
  "same-options": { gate: { options: [OPTIONS[0], OPTIONS[0]] } },
  "one-edge": { from: [SHIPS] },
  "no-when": { from: [{ to: "done" }, { to: "halt" }] },
  "says-it-otherwise": { from: [{ ...SHIPS, when: "choice != 'hold'" }, HOLDS] },
  "says-one-twice": { from: [SHIPS, { ...HOLDS, when: SHIPS.when }] },
  "names-none": { from: [SHIPS, { ...HOLDS, when: "choice == 'later'" }] },
  "stops-nothing": { nodes: { halt: { type: "end", outcome: "success" } } },
  "stops-twice": { nodes: { done: { type: "end", outcome: "failure" } } },
  "another-shape": { gate: { phone: "yes-or-no" } },
  "long-name": { step: "s".repeat(81) },
  "everything-wrong": { step: "s".repeat(81), gate: { phone: "" }, from: [{ to: "done", when: "true" }] },
};

export function prepare(workspace) {
  gated(workspace);
  addWorkflows(workspace, { release: asks("release") });
}

export async function session({ start, attempt, workspace }) {
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8");
  for (const [id, more] of Object.entries(REFUSED)) {
    writeFileSync(config, text);
    addWorkflows(workspace, { [id]: asks(id, more) });
    await attempt(id, []);
  }
  writeFileSync(config, text);

  const phone = { turn: 0 };
  const runs = {};
  const plays = async (part) => {
    const daemon = await start();
    await part(clientsOf(daemon, phone));
    await daemon.stop();
  };
  await plays(async ({ pairs, begins, look }) => {
    await pairs();
    runs.marked = await begins("release");
    await look(runs);
  });
  // The same workflow, another version: its gate is not marked any more.
  addAgain(workspace, asks("release", { version: "2", gate: { phone: undefined } }));
  await plays(async ({ begins, look, answers }) => {
    runs.plain = await begins("release");
    await look(runs);
    await answers(runs.plain, "ship");
    await answers(runs.marked, "ship");
  });
  // And it is marked again, with its two ends exchanged.
  const exchanged = [
    { ...SHIPS, to: "halt" },
    { ...HOLDS, to: "done" },
  ];
  addAgain(workspace, asks("release", { version: "3", from: exchanged }));
  await plays(async ({ begins, look, answers }) => {
    runs.exchanged = await begins("release");
    await look(runs);
    await answers(runs.plain, "ship");
    await answers(runs.exchanged, "ship");
  });
}

/** Writes a workflow that the workspace has already. */
const addAgain = (workspace, workflow) =>
  writeFileSync(join(workspace, `${workflow.id}.yaml`), JSON.stringify(workflow, undefined, 2));

/** What `phone` does with this daemon, and the desktop beside it. */
function clientsOf(daemon, phone) {
  const { call, must, until, record } = daemon;
  const as = (method, params = {}) => call(method, params, { as: phone.token });
  const pairs = async () => {
    const { payload } = await must("devices.pairBegin", { label: "A phone", endpoint: "https://box.example.ts.net" });
    const pairing = { as: payload.pairingToken };
    const { pairingId, workspaceId } = payload;
    await must("devices.pairClaim", claimOf(payload, "A phone", { confirmKey: KEYS.confirmKey }, KEYS), pairing);
    const { pairings } = await must("devices.list", {});
    await must("devices.pairConfirm", { pairingId, code: pairings[0].device.code });
    const confirmed = await must("devices.pairStatus", { pairingId }, pairing);
    const proof = deliveryProof(payload, confirmed, KEYS);
    const { credential } = await must("devices.pairStatus", { pairingId, proof }, pairing);
    const { enrollmentId } = confirmed;
    Object.assign(phone, { enrollmentId, workspaceId, token: credential.token });
    await must("devices.setMode", { enrollmentId, mode: "commands" });
  };
  const begins = async (workflowId) => {
    const { runId } = await must("runs.start", { workflowId });
    const { result } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    await paused(daemon, runId);
    const [{ id: requestId, stepRunId }] = result.inputs;
    return { runId, stepRunId, requestId };
  };
  const look = async (runs) => {
    await call("workflows.get", { id: "release" });
    await call("inputs.list", {});
    await as("mobile.attention");
    for (const target of Object.values(runs))
      for (const optionId of ["ship", "hold"])
        await as("mobile.commandPrepare", { kind: "answer", target, payload: { optionId } });
  };
  /** Shown once more, signed as it is shown and sent. Then the desktop goes on with the run. */
  const answers = async (target, optionId) => {
    const { runId } = target;
    const { enrollmentId, workspaceId } = phone;
    const { result } = await as("mobile.commandPrepare", { kind: "answer", target, payload: { optionId } });
    const { kind, payload, presentationRevision, nonce = "N".repeat(43) } = result;
    const commandId = `answer${String(++phone.turn).padStart(14, "0")}`;
    const command = { commandId, kind, target, payload, presentationRevision };
    const message = mobileCommandSigningMessage({ ...command, workspaceId, enrollmentId, nonce });
    const { ok } = await as("mobile.commandSubmit", { ...command, signature: KEYS.confirmed(message) });
    if (ok) await call("runs.resume", { runId });
    const { run } = (await until("runs.get", { runId }, ({ run }) => !ok || run.outcome !== undefined)).result;
    record(`${commandId} left its run`, { status: run.status, outcome: run.outcome });
  };
  return { pairs, begins, look, answers };
}
