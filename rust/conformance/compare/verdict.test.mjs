/** What the comparison must not take for the same: `node --test rust/conformance/compare/verdict.test.mjs`. */
import assert from "node:assert/strict";
import { test } from "node:test";
import { onlyAsides } from "./asides.mjs";
import { half } from "./cuts.mjs";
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

/** A run in which an agent asks for a command and is allowed it, as a play tells of it and leaves it. */
function told({ asides = ["config_option_update", "session_info_update", "usage_update"], usage = "10 tokens" } = {}) {
  const update = (kind, more) => ({ type: "agent.update", payload: { update: { kind, ...more } } });
  const events = [
    { type: "run.created", payload: {} },
    ...asides.map((kind) => update(kind, kind === "usage_update" ? { text: usage } : {})),
    update("tool_call", { toolCallId: "call", title: "echo yes" }),
    { type: "agent.permission", payload: { toolCallId: "call", decision: "allow" } },
    update("agent_message_chunk", { text: "I am done." }),
    { type: "run.completed", payload: {} },
  ].map((event, seq) => ({
    ...event,
    seq,
    executionPayloadRef: `payload of ${event.payload.update?.kind ?? event.type}`,
  }));
  return {
    transcript: [
      { step: 'runs.get {"runId":"run_1"}', value: { ok: true, result: { lastSeq: events.length - 1 } } },
      { step: 'runs.events {"runId":"run_1"}', value: { ok: true, result: events } },
    ],
    files: [
      { step: "store: .orrery/runs/run_1.jsonl", value: { lines: events.map(({ seq: _, ...event }) => event) } },
      ...events.map(({ type, payload, executionPayloadRef }) => ({
        step: `store: .orrery/private-execution/${executionPayloadRef}.payload.json`,
        value: { type, payload },
      })),
      { step: "store: yes.txt", value: "yes" },
    ],
    troubles: [],
  };
}
const differ = (left, right) => differences(left, right).length > 0;
const COMMANDS = "available_commands_update";
const [SETTINGS, TITLE, USAGE] = ["config_option_update", "session_info_update", "usage_update"];
/** Plays that differ from `told()` in what an agent says beside its work, and in nothing else. */
const ASIDE = {
  "in another order": { asides: [SETTINGS, USAGE, TITLE] },
  "one more": { asides: [COMMANDS, SETTINGS, TITLE, USAGE] },
  "one less": { asides: [SETTINGS, TITLE] },
};

test("a daemon plays again where only what an agent says beside its work differs, and that is no match", () => {
  for (const [what, how] of Object.entries(ASIDE))
    for (const [left, right] of [
      [told(), told(how)],
      [told(how), told()],
    ]) {
      assert.equal(differ(left, right), true, what);
      assert.equal(onlyAsides(left, right, differ), true, what);
    }
});

test("a daemon does not play again where anything else differs as well", () => {
  const changes = {
    "an update is missing": ({ transcript }) => transcript[1].value.result.splice(-2, 1),
    "an update is missing in the log": ({ files }) => files[0].value.lines.splice(-2, 1),
    "an update says something else": ({ files }) => (files[0].value.lines.at(-2).payload.update.text = "I am not."),
    "an update came at another place": ({ files }) => files[0].value.lines.push(...files[0].value.lines.splice(-3, 1)),
    "a permission is missing": ({ files }) => files[0].value.lines.splice(-3, 1),
    "a permission came twice": ({ files }) => files[0].value.lines.push(files[0].value.lines.at(-3)),
    "a permission says something else": ({ files }) => (files[0].value.lines.at(-3).payload.decision = "deny"),
    "the payload of a permission is missing": ({ files }) =>
      files.splice(
        files.findIndex(({ step }) => step.includes("agent.permission")),
        1,
      ),
    "a file says something else": ({ files }) => (files.at(-1).value = "no"),
    "a file is missing": ({ files }) => files.pop(),
    "the last number of the run is another one": ({ transcript }) => transcript[0].value.result.lastSeq++,
  };
  for (const [aside, how] of Object.entries(ASIDE))
    for (const [what, change] of Object.entries(changes)) {
      const right = told(how);
      change(right);
      assert.equal(onlyAsides(told(), right, differ), false, `${what}, and an aside ${aside}`);
      assert.equal(onlyAsides(right, told(), differ), false, `${what}, and an aside ${aside}`);
    }
});

test("an aside that says something else is a difference, and no reason to play again", () => {
  const right = told({ usage: "11 tokens" });
  assert.equal(differ(told(), right), true);
  assert.equal(onlyAsides(told(), right, differ), false);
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
