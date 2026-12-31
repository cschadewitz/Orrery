/** What the comparison must not take for the same: `node --test rust/conformance/compare/verdict.test.mjs`. */
import assert from "node:assert/strict";
import { randomBytes, randomUUID } from "node:crypto";
import { test } from "node:test";
import { onlyAsides } from "./asides.mjs";
import { half } from "./cuts.mjs";
import { receiptOf } from "./receipts.mjs";
import { compareRuns } from "./transcript.mjs";
import { isSame, notedLate } from "./verdict.mjs";

/** A play whose daemon could not note `lost` decisions any more, as its own log says. */
const play = (lost, code = "RUN_STATE") => {
  const line = "2026-12-31T08:34:17.444Z WARN  permission audit append failed";
  const stderr = Array.from({ length: lost }, () => ({ line, fields: { error: { code, message: "stopped" } } }));
  return {
    transcript: [{ step: "stopped by SIGTERM", value: { code: 0, stdout: [], stderr } }],
    files: [],
    troubles: [],
  };
};
const differences = (left, right) => compareRuns(left, right, new Set(), []).differences;

test("a decision that both daemons lost is no difference, and still not the same", () => {
  const [left, right] = [play(1), play(1)];
  assert.deepEqual(differences(left, right), []);
  assert.equal(notedLate(right), 1);
  assert.equal(isSame(right, [], true), false);
});

test("today's daemon beside itself may lose it twice", () => {
  assert.equal(isSame(play(1), [], false), true);
});

test("a decision that one of them lost is a difference", () => {
  for (const [left, right] of [
    [play(1), play(0)],
    [play(0), play(1)],
  ])
    assert.notDeepEqual(differences(left, right), []);
});

test("without a lost decision, only a difference or a trouble tells them apart", () => {
  const right = play(0);
  assert.equal(isSame(right, differences(play(0), right), true), true);
  assert.equal(isSame(right, [{ path: "x" }], true), false);
  assert.equal(isSame({ ...right, troubles: ["it panicked"] }, [], true), false);
});

/**
 * A run in which an agent asks for a command and is allowed it, as a play tells of it and leaves it: in the answer to
 * `runs.events`, in the last two events asked for by themselves, in the run's log and in the payloads of its events.
 * `asides` are what the agent says beside its work, `[kind, text]`, in the first step and in the second.
 */
function told(asides = [SETTINGS, TITLE, USAGE], later = [USAGE]) {
  const runId = `run_${randomUUID()}`;
  const steps = [0, 1].map(() => `step_${randomUUID()}`);
  const said = (step) => (type, more) => ({ type, payload: { stepRunId: steps[step], ...more } });
  const update = (step) => (kind, more) => said(step)("agent.update", { update: { kind, ...more } });
  const aside = (step) => (one) => update(step)(one[0], { text: one[1] });
  const events = [
    { type: "run.created", payload: {} },
    said(0)("step.started"),
    ...asides.map(aside(0)),
    update(0)("tool_call", { toolCallId: "call", title: "echo yes" }),
    said(0)("agent.permission", { toolCallId: "call", decision: "allow" }),
    update(0)("agent_message_chunk", { text: "I am done." }),
    said(1)("step.started"),
    ...later.map(aside(1)),
    update(1)("agent_message_chunk", { text: "So am I." }),
    { type: "run.completed", payload: {} },
  ].map((event, seq) => ({ id: `evt_${randomUUID()}`, seq, runId, ...event, executionPayloadRef: randomUUID() }));
  const copy = (value) => JSON.parse(JSON.stringify(value));
  const asked = JSON.stringify({ runId });
  return {
    transcript: [
      { step: `runs.get ${asked}`, value: { ok: true, result: { lastSeq: events.length - 1 } } },
      { step: "runs.events", value: copy(events) },
      { step: "the last two", value: { ok: true, result: { events: copy(events.slice(-2)) } } },
    ],
    files: [
      { step: `store: .orrery/runs/${runId}.jsonl`, value: { lines: copy(events) } },
      ...events.map(({ type, payload, executionPayloadRef }) => ({
        step: `store: .orrery/private-execution/${executionPayloadRef}.payload.json`,
        value: { sealed: { ciphertext: [copy({ type, payload, runId })] } },
      })),
      { step: "store: yes.txt", value: "yes" },
    ],
    troubles: [],
  };
}
const differ = (left, right) => differences(left, right).length > 0;
const COMMANDS = ["available_commands_update", "2 commands"];
const SETTINGS = ["config_option_update", "model=stand-in"];
const TITLE = ["session_info_update", "A title"];
const USAGE = ["usage_update", "10 tokens"];
const MORE_USAGE = ["usage_update", "11 tokens"];
/** Plays that differ from `told()` in where the asides are and in how many there are, and in nothing else. */
const ASIDE = {
  "in another order": [[SETTINGS, USAGE, TITLE]],
  "one more": [[COMMANDS, SETTINGS, TITLE, USAGE]],
  "one less": [[SETTINGS, TITLE]],
  "one more in one step and one less in the other": [[COMMANDS, SETTINGS, TITLE, USAGE], []],
  "one more of a kind that is there, before it": [[SETTINGS, TITLE, MORE_USAGE, USAGE]],
  "one more of a kind that is there, after it": [[SETTINGS, TITLE, USAGE, MORE_USAGE]],
};

/** What an answer, the log and the payloads say of the event that `which` finds. */
const answered = ({ transcript }) => transcript[1].value;
const asked = ({ transcript }) => transcript[2].value.result.events;
const logged = ({ files }) => files[0].value.lines;
const payloadOf = ({ files }, { executionPayloadRef }) =>
  files.findIndex(({ step }) => step.includes(executionPayloadRef));
const isKind = (kind) => (event) => event.payload.update?.kind === kind;
const isPermission = ({ type }) => type === "agent.permission";
/** Changes an event everywhere it is told. */
function everywhere(play, which, change) {
  const event = logged(play).find(which);
  for (const list of [answered(play), asked(play), logged(play)])
    for (const one of list) if (one.id === event.id) change(one);
  change(play.files[payloadOf(play, event)].value.sealed.ciphertext[0]);
}
/** Takes an event out of `list`, and the number that is then missing too. */
function lose(list, which) {
  const at = list.findIndex(which);
  list.splice(at, 1);
  for (const event of list.slice(at)) event.seq--;
}
function swap(list, at) {
  const [one, next] = [list.at(at), list.at(at + 1)];
  [list[list.length + at], list[list.length + at + 1]] = [
    { ...next, seq: one.seq },
    { ...one, seq: next.seq },
  ];
}

test("a daemon plays again where only what an agent says beside its work differs, and that is no match", () => {
  for (const [what, how] of Object.entries(ASIDE))
    for (const [left, right] of [
      [told(), told(...how)],
      [told(...how), told()],
    ]) {
      assert.equal(differ(left, right), true, what);
      assert.equal(onlyAsides(left, right, differ), true, what);
    }
  assert.equal(differ(told(), told()), false);
});

/** What a fault of a daemon could look like. None of it may ever be a reason to play again. */
const FAULTS = {
  "an update is missing in the answer": (play) => lose(answered(play), isKind("agent_message_chunk")),
  "an update is missing in the log": (play) => lose(logged(play), isKind("agent_message_chunk")),
  "an update says something else": (play) =>
    everywhere(play, isKind("agent_message_chunk"), ({ payload }) => (payload.update.text = "I am not.")),
  "an update came at another place": (play) => [answered(play), logged(play)].forEach((list) => swap(list, -3)),
  "an update belongs to another step": (play) =>
    everywhere(play, isKind("agent_message_chunk"), ({ payload }) => {
      payload.stepRunId = logged(play).findLast(({ type }) => type === "step.started").payload.stepRunId;
    }),
  "a permission is missing in the answer": (play) => lose(answered(play), isPermission),
  "a permission is missing in the log": (play) => lose(logged(play), isPermission),
  "a permission came twice": (play) => {
    const list = logged(play);
    list.push({ ...list.find(isPermission), seq: list.length });
  },
  "a permission says something else": (play) =>
    everywhere(play, isPermission, ({ payload }) => (payload.decision = "deny")),
  "the payload of a permission is missing": (play) =>
    play.files.splice(payloadOf(play, logged(play).find(isPermission)), 1),
  "a file says something else": ({ files }) => (files.at(-1).value = "no"),
  "a file is missing": ({ files }) => files.pop(),
  "the last number of the run is one more": ({ transcript }) => transcript[0].value.result.lastSeq++,
  "the last number of the run is one less": ({ transcript }) => transcript[0].value.result.lastSeq--,
  "an event near the end has a number of its own": (play) => (answered(play).at(-2).seq = 999),
  "the last event has a number of its own": (play) => (answered(play).at(-1).seq = 999),
  "an event has the number of the one before": (play) => answered(play).at(-2).seq--,
  "an event in the log has the number of the one before": (play) => logged(play).at(-2).seq--,
  "a number is left out": (play) =>
    answered(play)
      .slice(-3)
      .forEach((event) => event.seq++),
  "a number is left out in the log": (play) =>
    logged(play)
      .slice(-3)
      .forEach((event) => event.seq++),
  "two numbers are swapped": (play) => {
    const list = answered(play);
    [list.at(-1).seq, list.at(-2).seq] = [list.at(-2).seq, list.at(-1).seq];
  },
  "a part of the events has other numbers than the whole": (play) => asked(play).forEach((event) => event.seq++),
  "an event of a part has a number of its own": (play) => (asked(play).at(-1).seq = 999),
  "an event is missing in a part": (play) => asked(play).pop(),
};

test("a daemon does not play again where anything else differs as well", () => {
  for (const [what, fault] of Object.entries(FAULTS))
    for (const [aside, how] of [["as before", []], ...Object.entries(ASIDE)]) {
      const right = told(...how);
      fault(right);
      const both = `${what}, and the asides are ${aside}`;
      assert.equal(differ(told(), right), true, both);
      assert.equal(onlyAsides(told(), right, differ), false, both);
      assert.equal(onlyAsides(right, told(), differ), false, both);
    }
});

test("an aside that says something else is a difference, and no reason to play again", () => {
  const changes = {
    alone: [[SETTINGS, TITLE, MORE_USAGE]],
    "and there is one more": [[COMMANDS, SETTINGS, TITLE, MORE_USAGE]],
    "and there is one less": [[TITLE, MORE_USAGE]],
    "and they are in another order": [[MORE_USAGE, SETTINGS, TITLE]],
    "in the second step, and there is one more in the first": [[COMMANDS, SETTINGS, TITLE, USAGE], [MORE_USAGE]],
    "among more of its kind": [[SETTINGS, TITLE, MORE_USAGE, MORE_USAGE]],
  };
  for (const [what, how] of Object.entries(changes))
    for (const [left, right] of [
      [told(), told(...how)],
      [told(...how), told()],
    ]) {
      assert.equal(differ(left, right), true, what);
      assert.equal(onlyAsides(left, right, differ), false, what);
    }
  const two = [SETTINGS, TITLE, USAGE, MORE_USAGE];
  assert.equal(
    onlyAsides(told(two), told([SETTINGS, TITLE, MORE_USAGE, USAGE]), differ),
    false,
    "two in another order",
  );
});

test("an aside that a daemon itself tells in two ways is no reason to play again", () => {
  const isUsage = isKind("usage_update");
  const isCommands = isKind("available_commands_update");
  const faults = {
    "the answer says something else than the log": (play, which) =>
      (answered(play).find(which).payload.update.text = "something else"),
    "the answer goes without it": (play, which) => lose(answered(play), which),
    "the log goes without it": (play, which) => lose(logged(play), which),
    "it has a number of its own": (play, which) => (answered(play).find(which).seq = 999),
    "it has the number of the one before": (play, which) => answered(play).find(which).seq--,
    "its payload is missing": (play, which) => play.files.splice(payloadOf(play, logged(play).find(which)), 1),
    "its payload says something else": (play, which) => {
      const { sealed } = play.files[payloadOf(play, logged(play).find(which))].value;
      sealed.ciphertext[0].payload.update.text = "something else";
    },
    "it belongs to another run": (play, which) => (answered(play).find(which).runId = `run_${randomUUID()}`),
  };
  for (const [what, fault] of Object.entries(faults))
    for (const [whose, which] of Object.entries({ "one that both have": isUsage, "one more": isCommands })) {
      const right = told([COMMANDS, SETTINGS, TITLE, USAGE]);
      fault(right, which);
      assert.equal(onlyAsides(told(), right, differ), false, `${whose}: ${what}`);
      assert.equal(onlyAsides(right, told(), differ), false, `${whose}: ${what}`);
    }
});

test("a part of a run's events is as good as the whole, but where nothing tells how many asides came before it", () => {
  const plain = (play) => logged(play).forEach((event) => delete event.seq);
  const [left, right] = [told(), told([COMMANDS, SETTINGS, TITLE, USAGE])];
  [left, right].forEach(plain);
  assert.equal(onlyAsides(left, right, differ), true, "the whole answer has the numbers");
  const wrong = told();
  plain(wrong);
  for (const play of [left, right, wrong]) asked(play).pop();
  assert.equal(onlyAsides(wrong, right, differ), true);
  // That is the number of the aside before it.
  asked(wrong)[0].seq--;
  assert.equal(onlyAsides(wrong, right, differ), false, "a part of one event has a wrong number");
  assert.equal(onlyAsides(right, wrong, differ), false, "a part of one event has a wrong number");
  for (const { transcript } of [left, right]) transcript.splice(1, 1);
  assert.equal(onlyAsides(left, right, differ), false, "nothing has them");
});

test("where the numbers of a run's events are all alike, that of its last event must still be the right one", () => {
  const plain = (play) => [...answered(play), ...asked(play), ...logged(play)].forEach((event) => (event.seq = 0));
  const [left, right, wrong] = [told(), told([COMMANDS, SETTINGS, TITLE, USAGE]), told()];
  [left, right, wrong].forEach(plain);
  assert.equal(onlyAsides(left, right, differ), true);
  wrong.transcript[0].value.result.lastSeq++;
  assert.equal(onlyAsides(wrong, right, differ), false, "it has the number that it would have with one more");
  assert.equal(onlyAsides(right, wrong, differ), false, "it has the number that it would have with one more");
  // Asked for in the middle of the run, it does not tell how many asides had come by then.
  for (const [play, lastSeq] of [
    [left, 5],
    [right, 6],
  ])
    play.transcript[0].value.result.lastSeq = lastSeq;
  assert.equal(onlyAsides(left, right, differ), false, "it is of an event in the middle");
});

test("what is kept of two plays that did not agree has no credential in it, and still tells them apart", () => {
  const drawn = (bytes) => `${randomBytes(bytes - 3).toString("base64url")}A1_z`;
  const daemon = (says) => {
    const [token, secret] = [`orca1.${drawn(9)}.${drawn(32)}`, drawn(32)];
    const value = {
      token,
      header: `Bearer ${token}`,
      credentialId: token.split(".")[1],
      code: "123456",
      at: "2026-12-31T14:19:38.276Z",
      url: `http://127.0.0.1:4000/?ticket=${secret}`,
      says,
      [secret]: 1,
    };
    const play = {
      transcript: [{ step: `with ${token}`, value }],
      files: [{ step: "x", value: secret }],
      troubles: [],
    };
    return { play, drawn: [token, token.split(".")[2], value.credentialId, secret, "123456"] };
  };
  const [left, right] = [daemon("yes"), daemon("no")];
  const receipt = receiptOf({
    why: "x",
    left: left.play,
    right: right.play,
    differences: [
      { path: `with ${left.drawn[0]}.says`, left: "yes", right: "no" },
      { path: "its token", left: left.drawn[0], right: right.drawn[0] },
    ],
  });
  const text = JSON.stringify(receipt);
  for (const one of [...left.drawn, ...right.drawn]) assert.equal(text.includes(one), false, one);
  const [{ step, value }] = receipt.left.transcript;
  assert.equal(step, `with ${value.token}`);
  assert.equal(value.header, `Bearer ${value.token}`);
  assert.equal(value.url, `http://127.0.0.1:4000/?ticket=${receipt.left.files[0].value}`);
  assert.notEqual(value.token, receipt.left.files[0].value);
  assert.equal(value.at, "2026-12-31T14:19:38.276Z");
  assert.deepEqual(receipt.right.transcript[0].value, { ...value, says: "no" });
  assert.deepEqual(receipt.differences, [
    { path: `${step}.says`, left: "yes", right: "no" },
    { path: "its token", left: value.token, right: value.token },
  ]);
});

test("a line is cut at the same place however long its trial took, and what became of the cut line is compared", () => {
  const line = (durationMs) => JSON.stringify({ v: 1, seq: 2, type: "trial.finished", trialId: "good.1", durationMs });
  assert.equal(half(line(999)), half(line(1_012)));
  assert.throws(() => JSON.parse(half(line(999))));
  const journal = (...lines) => ({ transcript: [{ step: "its journal", value: lines }], files: [], troubles: [] });
  const [before, after] = [{ type: "experiment.created" }, { type: "trial.started" }];
  const left = journal(before, half(line(999)), after);
  assert.equal(differ(left, journal(before, half(line(1_012)), after)), false);
  assert.equal(differ(left, journal(before, half(line(999)).slice(0, -1), after)), true, "another fragment is left");
  assert.equal(differ(left, journal(before, after)), true, "the fragment is gone");
  assert.equal(differ(left, journal(before, JSON.parse(line(999)), after)), true, "the line is whole again");
});
