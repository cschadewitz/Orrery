/** What the comparison must not take for the same: `node --test rust/conformance/compare/workspace.test.mjs`. */
import assert from "node:assert/strict";
import { test } from "node:test";
import { compareRuns } from "./transcript.mjs";
import { isSame, notedLate } from "./workspace.mjs";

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
