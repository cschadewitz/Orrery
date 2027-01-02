/** What the comparison must not take for the same: `node --test rust/conformance/compare/verdict.test.mjs`. */
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { test } from "node:test";
import { onlyAsides, onlyOpenings } from "./asides.mjs";
import { besideInOrder } from "./beside.mjs";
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
  assert.equal(isSame(left, right, []), false);
});

test("a decision that one of them lost is a difference", () => {
  for (const [left, right] of [
    [play(1), play(0)],
    [play(0), play(1)],
  ])
    assert.notDeepEqual(differences(left, right), []);
});

test("without a lost decision, only a difference or a trouble tells them apart", () => {
  const [left, right] = [play(0), play(0)];
  assert.equal(isSame(left, right, differences(left, right)), true);
  assert.equal(isSame(left, right, [{ path: "x" }]), false);
  assert.equal(isSame(left, { ...right, troubles: ["it panicked"] }, []), false);
});

test("lines beside the rest that say the same go by the names of their fields, and a missing name is a difference", () => {
  const line = "2026-12-31T08:34:17.444Z WARN  the Claude Code this session runs is not one Orrery verified";
  const judge = { line, fields: { agentId: "claude" } };
  const step = { line, fields: { runId: "run_x", agentId: "claude" } };
  const stopped = (...lines) => {
    const beside = besideInOrder(structuredClone(lines));
    return { ...play(0), transcript: [{ step: "stopped by SIGKILL", value: { code: null, beside } }] };
  };
  assert.deepEqual(differences(stopped(step, judge), stopped(judge, step)), []);
  for (const other of [
    [judge, judge],
    [step, step],
    [step],
    [{ ...step, fields: { ...step.fields, agentId: "x" } }, judge],
  ])
    assert.notDeepEqual(differences(stopped(step, judge), stopped(...other)), []);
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

/** `told()`, where the first step begins with opening its agent's session. */
function opened(...how) {
  const play = told(...how);
  everywhere(
    play,
    ({ type }) => type === "step.started",
    (event) => (event.type = "agent.session.opened"),
  );
  return play;
}
const LISTED = [COMMANDS, SETTINGS, TITLE, USAGE];

test("a list of commands that one daemon alone heard as its agent opened a session is all that may differ in the end", () => {
  assert.equal(differ(opened(), opened(LISTED)), true);
  assert.deepEqual(onlyOpenings(opened(), opened(LISTED), differ), [0, 1]);
  assert.deepEqual(onlyOpenings(opened(LISTED), opened(), differ), [1, 0]);
  const others = {
    "it is not the first that the agent said": [[SETTINGS, COMMANDS, TITLE, USAGE]],
    "it came in a step that opened no session": [undefined, [COMMANDS, USAGE]],
    "there are two": [[COMMANDS, ...LISTED]],
    "the one more is something else, and it is the first": [
      [["session_info_update", "No title"], SETTINGS, TITLE, USAGE],
    ],
    "another aside is missing": [[COMMANDS, SETTINGS, TITLE]],
    "there is one more aside": [[...LISTED, MORE_USAGE]],
    "another aside says something else": [[COMMANDS, SETTINGS, TITLE, MORE_USAGE]],
    "the other asides are in another order": [[COMMANDS, TITLE, SETTINGS, USAGE]],
    "another aside is missing in the other step": [LISTED, []],
    "only another aside is there": [[SETTINGS, TITLE, USAGE, MORE_USAGE]],
    "only the order of the asides differs": [[TITLE, SETTINGS, USAGE]],
  };
  for (const [what, how] of Object.entries(others)) {
    assert.equal(onlyOpenings(opened(), opened(...how), differ), undefined, what);
    assert.equal(onlyOpenings(opened(...how), opened(), differ), undefined, what);
  }
  const fewer = opened([["available_commands_update", "1 command"], SETTINGS, TITLE, USAGE]);
  assert.equal(onlyOpenings(opened(LISTED), fewer, differ), undefined, "both have one, and they say two things");
  assert.equal(onlyOpenings(told(), told(LISTED), differ), undefined, "no session was opened");
});

test("a list of commands that one daemon alone heard excuses nothing else", () => {
  const isCommands = isKind("available_commands_update");
  const faults = {
    ...FAULTS,
    "the list is not in the answer": (play) => lose(answered(play), isCommands),
    "the list is not in the log": (play) => lose(logged(play), isCommands),
    "the list has a number of its own": (play) => (answered(play).find(isCommands).seq = 999),
    "the payload of the list is missing": (play) =>
      play.files.splice(payloadOf(play, logged(play).find(isCommands)), 1),
    "the list came after the agent's first call": (play) =>
      [answered(play), logged(play)].forEach((list) => {
        for (let at = list.findIndex(isCommands) - list.length; !isCommands(list.at(-7)); at++) swap(list, at);
      }),
  };
  for (const [what, fault] of Object.entries(faults)) {
    const right = opened(LISTED);
    fault(right);
    assert.equal(onlyOpenings(opened(), right, differ), undefined, what);
    assert.equal(onlyOpenings(right, opened(), differ), undefined, what);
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

/** The changes that put `text` into one place of `value` each: for a text, within one, for a number and as a name. */
function* everywhereIn(value, text, number) {
  for (const [name, item] of Object.entries(value)) {
    if (typeof item === "string") {
      yield () => (value[name] = text);
      yield () => (value[name] = `${item} ${text}`);
    } else if (typeof item === "number") yield () => (value[name] = number);
    else if (item && typeof item === "object") yield* everywhereIn(item, text, number);
    if (Array.isArray(value)) continue;
    yield () => {
      delete value[name];
      value[text] = item;
    };
    yield () => (value[`${name}.${text}[1] keys`] = item);
  }
}

/** The same for a play: what it calls its steps and files, and all that is in them. */
function* everywhereInPlay({ transcript, files }, text, number) {
  for (const one of [...transcript, ...files]) {
    yield () => (one.step = text);
    yield () => (one.step = `${one.step} ${text}`);
    yield () => (one.step = `${text}/${one.step}`);
    yield () => (one.value = text);
    yield () => (one.value = number);
    if (typeof one.value === "object") yield* everywhereIn(one.value, text, number);
  }
}

test("what is kept of two plays that did not agree holds nothing that is in them, wherever it is", () => {
  // As a credential may look by chance: no pattern would find it.
  const [secret, code] = ["abcdefghijklmnopqrstuvwxyzabcdefghijklmnopq", 123456];
  const places = [...everywhereInPlay(told([USAGE], []), secret, code)].length;
  assert.ok(places > 400, `${places} places`);
  for (let at = 0; at < places; at++) {
    const [one, other] = [told([USAGE], []), told([], [])];
    [...everywhereInPlay(one, secret, code)][at]();
    const [left, right] = at % 2 === 0 ? [one, other] : [other, one];
    const text = JSON.stringify(receiptOf({ why: "x", left, right, differences: differences(left, right) }));
    assert.equal(/[a-z]{25}|\d{6}/.test(text), false, text);
  }
  // As a name that both have, on the way to where they differ.
  const [left, right] = [told(), told()];
  const under = (name) => (says) => ({ [name]: { text: says } });
  for (const [name, way] of [
    [secret, ".other.text"],
    [`text.${secret}[7]x[123456] keys`, ".text.other.other.other.text"],
  ]) {
    [left.files.at(-1).value, right.files.at(-1).value] = ["yes", "no"].map(under(name));
    const [{ at }] = receiptOf({ why: "x", left, right, differences: differences(left, right) }).differences;
    assert.equal(at, way);
  }
});

test("what is kept of two plays that did not agree tells what each did and where they differ", () => {
  const [left, right] = [told([SETTINGS, USAGE]), told([SETTINGS, MORE_USAGE])];
  answered(right).at(-1).seq = 99;
  const receipt = receiptOf({ why: "x", left, right, differences: differences(left, right) });
  assert.deepEqual(receipt.differences, [
    { in: "step 2", at: "[3].payload.update.text" },
    { in: "step 2", at: "[10].seq", numbers: [10, 99] },
    { in: "the log of run 1", at: ".lines[3].payload.update.text" },
    { in: "the payload of event 4 of run 1", at: ".sealed.ciphertext[0].payload.update.text" },
  ]);
  const events = [
    "0 run.created, says 1",
    "1 step.started, step 1, says 2",
    "2 agent.update config_option_update, step 1, says 3",
    "3 agent.update usage_update, step 1, says 4",
    "4 agent.update tool_call, step 1, says 5",
    "5 agent.permission, step 1, says 6",
    "6 agent.update agent_message_chunk, step 1, says 7",
    "7 step.started, step 2, says 2",
    "8 agent.update usage_update, step 2, says 4",
    "9 agent.update agent_message_chunk, step 2, says 8",
    "10 run.completed, says 9",
  ];
  assert.deepEqual(receipt.left.runs, [{ last: 10, events, notes: [], files: [] }]);
  assert.deepEqual(receipt.left.answers[1], { step: 2, method: "runs.events", lists: [events] });
  assert.equal(receipt.right.runs[0].events[3], "3 agent.update usage_update, step 1, says 10");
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

test("one kill excuses one claim on a lock, as a daemon makes it, and nothing else that is left of one", () => {
  const claim = () => `store: .orrery/runs/.orrery-host-9bd6f3b7d67e0c15-${randomUUID()}.lock/`;
  const token = () => `owner.73474.${randomUUID()}.json`;
  const killed = { step: "stopped by SIGKILL", value: { code: null } };
  const left = (steps, { kills = 1, before = [] } = {}) => {
    const transcript = Array.from({ length: kills }, () => killed);
    const files = steps.map((step) => ({ step, value: { mode: "755" } }));
    const unfinished = [];
    const plays = [
      { transcript, files: [] },
      { transcript, files },
    ];
    const both = plays.map((_, i) => compareRuns(plays[i], plays[1 - i], new Set(before), (unfinished[i] = [])));
    const many = both.map(({ differences }) => differences.length);
    assert.equal(many[0], many[1], "whichever daemon it is");
    return [many[0], unfinished[0]];
  };
  const [one, two] = [claim(), claim()];
  const [mine, other] = [token(), token()];
  assert.deepEqual(left([one]), [0, [one]], "it had not written its token");
  assert.deepEqual(left([one, one + mine]), [0, [one]]);
  assert.deepEqual(left([one + mine, one]), [0, [one]], "in any order");
  assert.deepEqual(left([one, one + mine], { kills: 0 }), [2, []], "nobody was killed");
  assert.deepEqual(left([one, one + mine, one + other]), [3, []], "two owners");
  assert.deepEqual(left([one, `${one}owner.mine.json`]), [2, []], "no such token");
  assert.deepEqual(left([one, one + mine, `${one}more`]), [3, []], "something beside the token");
  assert.deepEqual(left([one, `${one}${mine}/`, `${one}${mine}/deep`]), [3, []], "a folder for a token");
  assert.deepEqual(left([one, one + mine, two, two + other]), [2, [one]], "two claims, one kill");
  assert.deepEqual(left([one, one + mine, two, two + other], { kills: 2 }), [0, [one, two]]);
  assert.deepEqual(left([one, one + mine, "store: a.json.x.tmp"]), [1, [one]], "a claim and a file, one kill");
  assert.deepEqual(left([one, one + mine], { before: [one] }), [2, []], "it was there before");
  assert.deepEqual(left([one + mine]), [1, []], "a token without its claim");
  assert.deepEqual(left(["store: .orrery/runs/run_1.lock/"]), [1, []], "the lock itself");
});
