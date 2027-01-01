/**
 * Gates that a phone may answer (`phone: continue-or-stop`): what the desktop and each phone see of them, an
 * answer that is shown, signed and sent, once and again, and everything that keeps one from being recorded.
 */
import { mobileCommandSigningMessage } from "../../../../packages/protocol/dist/mobile.js";
import { everyFeature } from "../features.mjs";
import { auditOf, credentialsOf, paused, withWorkflows } from "./wire-auth.mjs";
import { keyOf, pair } from "./wire-devices.mjs";

export const about = "gates that a phone may answer, and what keeps an answer from being recorded";
export const env = everyFeature;

const gate = (more = {}) => ({
  type: "gate",
  question: "Ship it, zebrafish?",
  phone: "continue-or-stop",
  options: [
    { id: "ship", label: "Ship, zebrafish" },
    { id: "hold", label: "Hold", consequence: "Nothing ships, zebrafish." },
  ],
  ...more,
});
const end = (outcome) => ({ type: "end", outcome });
const workflow = (id, nodes, edges) => ({
  id,
  name: `Wire ${id}`,
  version: "1",
  start: "start",
  nodes: { start: { type: "start" }, ...nodes },
  edges: edges.map(([from, to, when]) => ({ from, to, ...(when && { when }) })),
});

/** Runs that wait at a gate which a phone may answer, or at one much like it. */
export const PHONE_GATES = {
  release: workflow("release", { deploy: gate(), done: end("success"), stopped: end("cancelled") }, [
    ["start", "deploy"],
    ["deploy", "done", "choice == 'ship'"],
    ["deploy", "stopped"],
  ]),
  // The option that stops comes first and is named by its edge, and past the other a second gate waits.
  "release-twice": workflow(
    "release-twice",
    {
      "first-look": gate({ options: gate().options.toReversed() }),
      again: gate(),
      done: end("success"),
      failed: end("failure"),
      stopped: end("cancelled"),
    },
    [
      ["start", "first-look"],
      ["first-look", "failed", 'choice == "hold"'],
      ["first-look", "again"],
      ["again", "stopped", " choice=='hold' "],
      ["again", "done", "choice == 'ship'"],
    ],
  ),
  // The same gate without the mark, as a run of its own and as a child of another.
  desk: workflow("desk", { deploy: gate({ phone: undefined }), done: end("success"), stopped: end("cancelled") }, [
    ["start", "deploy"],
    ["deploy", "done", "choice == 'ship'"],
    ["deploy", "stopped"],
  ]),
  "release-parent": workflow(
    "release-parent",
    { child: { type: "subworkflow", workflow: "release" }, done: end("success") },
    [
      ["start", "child"],
      ["child", "done"],
    ],
  ),
};

export const prepare = (workspace) => withWorkflows(workspace, PHONE_GATES);

export async function run(daemon) {
  const { record, call } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const carol = await issue("carol", { preset: "owner" });
  const as = (who, method, params = {}, more = {}) => call(method, params, { as: who.token, ...more });
  const must = (method, params = {}) => daemon.must(method, params, { as: carol.token });

  /** The gate at which `runId` waits now, once the run has said that it does. */
  const waiting = async (runId, last) => {
    const other = ({ inputs }) => inputs.length > 0 && inputs[0].id !== last;
    const { result } = await daemon.until("inputs.list", { runId }, other);
    const [{ id: requestId, stepRunId, runId: of, presentationRevision }] = result.inputs;
    await paused(daemon, of);
    return { runId: of, stepRunId, requestId, presentationRevision };
  };
  const started = async (workflowId) => waiting((await must("runs.start", { workflowId })).runId);
  const policy = (phone, more) =>
    must("devices.setPolicy", { enrollmentId: phone.enrollmentId, policy: { mode: "commands", ...more } });
  /** How a run went on: what was answered, and by whom, and the end of it. */
  const went = async (step, { runId }) => {
    const { result } = await call("runs.events", { runId, limit: 500 }, { quiet: true });
    const told = result.events.filter(({ type }) => /^(human\.|run\.(cancelled|completed|failed|resumed))/.test(type));
    record(
      step,
      told.map(({ type, payload, actor }) => ({ type, payload, actor })),
    );
    await call("runs.get", { runId }, { as: carol.token });
  };
  const over = async ({ runId }) =>
    daemon.until("runs.get", { runId }, ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status));

  const everything = { workflows: "*", runs: "all" };
  const setMode = ({ enrollmentId }, mode) => must("devices.setMode", { enrollmentId, mode });
  /** A phone that may answer. Each may do so much in a minute, so there is one for each part of this. */
  const another = async (name) => {
    const phone = await pair(daemon, name, { as: carol.token, confirm: true, scope: everything });
    await must("devices.list");
    await setMode(phone, "commands");
    return phone;
  };
  const phones = {
    answers: await pair(daemon, "Answers", { as: carol.token, confirm: true, scope: everything }),
    looks: await pair(daemon, "Only looks", { as: carol.token, confirm: true, scope: everything }),
    keyless: await pair(daemon, "Has no second key", { as: carol.token, scope: everything }),
    narrow: await pair(daemon, "Sees another workflow", {
      as: carol.token,
      confirm: true,
      scope: { workflows: ["desk"], runs: "all" },
    }),
  };
  const { answers, looks, keyless, narrow } = phones;

  const ask = async (phone, on, payload = {}, kind = "answer") => {
    const { runId, stepRunId, requestId } = on;
    return (await as(phone, "mobile.commandPrepare", { kind, target: { runId, stepRunId, requestId }, payload }))
      .result;
  };
  let turn = 0;
  const sign = (phone, shown, { key = phone.confirm, nonce = shown?.nonce ?? "N".repeat(43), ...changed } = {}) => {
    const { kind, target, payload, presentationRevision } = shown;
    const commandId = `answer${String(++turn).padStart(14, "0")}`;
    const said = { commandId, kind, target, payload, presentationRevision, ...changed };
    const { workspaceId, enrollmentId } = phone;
    const message = mobileCommandSigningMessage({ ...said, workspaceId, enrollmentId, nonce });
    return { ...said, signature: key.sign(message) };
  };
  const submit = (phone, params) => as(phone, "mobile.commandSubmit", params);
  const receipt = (phone, { commandId }) => as(phone, "mobile.commandGet", { commandId });
  const [ship, hold] = [{ optionId: "ship" }, { optionId: "hold" }];

  const first = await started("release");
  const twice = await started("release-twice");
  const desk = await started("desk");
  const child = await started("release-parent");

  // Who sees which of them as a gate for a phone: the desktop does, and a phone only once it may answer.
  await as(carol, "inputs.list");
  const look = async () => {
    for (const phone of Object.values(phones)) await as(phone, "mobile.attention");
  };
  await look();
  for (const optionId of ["ship", "hold"]) await ask(answers, first, { optionId });
  for (const phone of [answers, narrow]) await setMode(phone, "commands");
  await as(carol, "devices.setMode", { enrollmentId: keyless.enrollmentId, mode: "commands" });
  await look();
  await as(answers, "mobile.session");
  await audit("who sees which gate");

  // Each phone names each option of each gate, and what is none.
  for (const on of [first, twice, desk, child])
    for (const phone of on === first ? Object.values(phones) : [answers])
      for (const payload of [ship, hold]) await ask(phone, on, payload);
  await ask(narrow, desk, ship);
  for (const payload of [{}, { optionId: "" }, { optionId: "Ship, zebrafish" }, { optionId: "orrery-phone-options" }])
    await ask(answers, first, payload);
  await ask(answers, first, { ...ship, comment: "Because." });
  await ask(answers, { ...first, requestId: twice.requestId }, ship);
  await ask(answers, { ...first, stepRunId: twice.stepRunId }, ship);
  await ask(answers, { runId: first.runId }, ship);
  await ask(answers, { ...first, runId: "run_none" }, ship);
  await audit("what is shown");

  // Shown, and signed as something else than what was shown.
  const signs = await another("Signs something else");
  const shown = await ask(signs, first, ship);
  await submit(signs, sign(signs, shown, { key: keyOf("A thief") }));
  await submit(signs, sign(signs, shown, { nonce: "a".repeat(43) }));
  await submit(signs, sign(signs, await ask(signs, first, ship), { payload: hold }));
  await submit(signs, sign(signs, await ask(signs, first, ship), { payload: {} }));
  await submit(signs, sign(signs, await ask(signs, first, ship), { kind: "cancel" }));
  const elsewhere = { runId: child.runId, stepRunId: child.stepRunId, requestId: child.requestId };
  await submit(signs, sign(signs, await ask(signs, first, ship), { target: elsewhere }));
  await submit(looks, sign(looks, await ask(signs, first, ship)));
  await submit(signs, sign(signs, await ask(signs, desk, ship)));
  await went("nothing was answered yet", first);

  // One continues. It is recorded once, whoever asks again, and the run waits for the desktop to go on.
  const sends = await another("Sends one");
  const good = sign(sends, await ask(sends, first, ship));
  const also = sign(sends, await ask(sends, first, hold));
  await submit(sends, good);
  await submit(sends, good);
  await submit(sends, also);
  await submit(sends, { ...good, payload: hold });
  await submit(sends, { ...good, target: elsewhere });
  for (const phone of [sends, ...Object.values(phones)]) await receipt(phone, good);
  await receipt(sends, also);
  await ask(sends, first, ship);
  await as(sends, "mobile.attention");
  await went("answered once", first);
  await must("runs.resume", { runId: first.runId });
  await over(first);
  await went("went on", first);
  await submit(sends, good);

  // Of two gates the first is passed from a phone and the second stops the run.
  const passes = await another("Passes two gates");
  await submit(passes, sign(passes, await ask(passes, twice, ship)));
  await must("runs.resume", { runId: twice.runId });
  const second = await waiting(twice.runId, twice.requestId);
  await as(passes, "mobile.attention");
  await ask(passes, twice, ship);
  await submit(passes, sign(passes, await ask(passes, second, hold)));
  await must("runs.resume", { runId: twice.runId });
  await over(twice);
  await went("stopped at the second", twice);
  await audit("two runs were answered");

  // Something else happens between what is shown and what is sent.
  const late = await another("Is late");
  const between = async (what) => {
    const on = await started("release");
    const command = sign(late, await ask(late, on, hold));
    await what(on);
    await submit(late, command);
    await receipt(late, command);
    await ask(late, on, hold);
    return on;
  };
  const desktop = ({ requestId }, optionId) => as(carol, "inputs.answer", { requestId, optionId });
  await went("the desktop was first", await between((on) => desktop(on, "ship")));
  await went("cancelled meanwhile", await between(({ runId }) => must("runs.cancel", { runId })));
  const kept = await between(() => policy(late, { artifactBodies: "allowlisted" }));
  await went("it may do something else now", kept);
  await between(() => setMode(late, "read-only"));
  await as(late, "mobile.attention");
  await audit("something happened between");

  // A phone that watches is told when a gate for it comes and goes, and not what became of it.
  const leaves = await another("Watches, and is gone");
  const socket = await daemon.socket("it opens a socket", { headers: { authorization: `Bearer ${leaves.token}` } });
  await socket.request("watches", "mobile.watch", {});
  const comes = await started("release");
  const about = ({ method, params }) => method === "mobile.invalidated" && params.runId === comes.runId;
  await socket.wait(about);
  socket.messages.splice(0);
  const last = sign(leaves, await ask(leaves, comes, hold));
  await submit(leaves, last);
  await socket.wait(about);
  const members = socket.messages.filter(about).flatMap(({ params }) => Object.keys(params));
  record("what it is told of a run", [...new Set(members)].sort());

  // The phone answered, and then it is gone: what it said stays.
  await revoke(leaves.credentialId);
  await receipt(leaves, last);
  await as(leaves, "mobile.attention");
  await must("runs.resume", { runId: comes.runId });
  await over(comes);
  await went("stopped by a phone that is gone", comes);
  await must("devices.list");
  await must("inputs.list");
  await audit("at the end");
}
