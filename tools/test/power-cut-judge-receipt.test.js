/** The judge budget payload's receipt (#701, tools/power-cut/judge-receipt.mjs): only positive evidence counts. */
import { expect, it } from "vitest";
import { ackedBefore, counted, judgeReceipt, lockRecovered, refused } from "../power-cut/judge-receipt.mjs";

const ok = {
  command: "verify",
  state: "flush@40",
  exit: 0,
  failures: [],
  acked: 3,
  outcome: "counted",
  recordedBefore: 3,
  recordedAfter: 4,
  phase: "agreed",
  lock: { before: false },
};

it("counts the acknowledgements whose marks lie wholly before a state's cut", () => {
  const marks = [
    { index: 2, mark: "workload-start" },
    { index: 10, mark: "ack-1" },
    { index: 20, mark: "ack-2" },
    { index: 30, mark: "ack-3" },
    { index: 40, mark: "workload-end" },
  ];
  expect(ackedBefore(marks, 0)).toBe(0);
  expect(ackedBefore(marks, 10)).toBe(0); // the mark itself is not inside a state based at its index
  expect(ackedBefore(marks, 11)).toBe(1);
  expect(ackedBefore(marks, 25)).toBe(2);
  expect(ackedBefore(marks, 1000)).toBe(3);
  expect(ackedBefore([{ index: 1, mark: "ack-x" }, { index: 2 }], 10)).toBe(0);
});

it("counts a state only when the next start counted a new reservation on top of every acknowledged one", () => {
  expect(counted(ok)).toBe(true);
  for (const control of [
    { ...ok, recordedBefore: 2 }, // an acknowledged reservation lost
    { ...ok, recordedAfter: 3 }, // the new one not on top
    { ...ok, recordedBefore: undefined },
    { ...ok, acked: undefined },
    { ...ok, outcome: "refused-not-ready" },
    { ...ok, exit: 1 },
    { ...ok, exit: undefined },
    { ...ok, failures: undefined },
    { ...ok, failures: ["x"] },
    { ...ok, command: "workload" },
    undefined,
  ])
    expect(counted(control)).toBe(false);
});

it("takes a refusal as safe only when it is clean", () => {
  const no = { ...ok, outcome: "refused-not-ready", recordedAfter: 3 };
  expect(refused(no)).toBe(true);
  expect(refused({ ...no, failures: ["a refused reservation changed the budget"] })).toBe(false);
  expect(refused({ ...no, exit: 1 })).toBe(false);
  expect(refused({ ...no, outcome: "counted" })).toBe(false);
});

it("proves a recovered lock only when it was refused, removed by the owner, then counted", () => {
  const held = { ...ok, lock: { before: true, refused: true, removed: true } };
  expect(lockRecovered(held)).toBe(true);
  expect(lockRecovered({ ...held, lock: { before: true, refused: false, removed: true } })).toBe(false);
  expect(lockRecovered({ ...held, lock: { before: true, refused: true } })).toBe(false);
  expect(lockRecovered({ ...held, outcome: "refused-reserve" })).toBe(false);
  expect(lockRecovered(ok)).toBe(false);
});

it("names what a run did not reach, and nothing when it reached everything", () => {
  const results = [
    { ...ok, state: "flush@1", acked: 0, recordedBefore: 0, recordedAfter: 1 },
    { ...ok, state: "flush@20", phase: "budget-ahead-of-anchor" },
    { ...ok, state: "cut@20..25:1", lock: { before: true, refused: true, removed: true } },
    { ...ok, state: "end", acked: 24, recordedBefore: 24, recordedAfter: 25 },
  ];
  const receipt = judgeReceipt(results, { acked: 24 });
  expect(receipt.missing).toEqual([]);
  expect(receipt).toMatchObject({ states: 4, counted: 4, countedAfterAcks: 3, inFlight: 1, maxAcked: 24 });
  expect(receipt.unproved).toEqual([]);

  const thin = judgeReceipt([results[0], { ...ok, state: "x", exit: 1 }], undefined);
  expect(thin.missing).toEqual([
    "a workload that acknowledged reservations",
    "an acknowledged reservation counted after a cut",
    "a cut between the budget's commit and its anchor's",
    "a budget lock left by a cut, refused, then recovered",
    "a state after the last acknowledgement",
  ]);
  expect(thin.unproved).toEqual(["x"]);
});
