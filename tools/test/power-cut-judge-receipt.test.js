/** The judge budget payload's receipt (#701, tools/power-cut/judge-receipt.mjs): only positive evidence counts. */
import { expect, it } from "vitest";
import {
  ackedBefore,
  corruptRefused,
  counted,
  judgeReceipt,
  lockRecovered,
  ntfsDiagnosed,
  refused,
  scopedJudgeReceipt,
} from "../power-cut/judge-receipt.mjs";

const A = `sha256:${"a".repeat(64)}`;
const B = `sha256:${"b".repeat(64)}`;
const C = `sha256:${"c".repeat(64)}`;
const ledger = (before, after = before) => ({ before, after });
const ok = {
  command: "verify",
  state: "flush@40",
  exit: 0,
  failures: [],
  expectedAcked: 3,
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
    { ...ok, acked: 2 }, // not the count the host expected
    { ...ok, expectedAcked: undefined },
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

it("takes a refusal as safe only with a recognized outcome, the expected count and both files unchanged", () => {
  const no = { ...ok, outcome: "refused-not-ready", recordedAfter: 3, ledger: ledger({ budget: A, anchor: B }) };
  expect(refused(no)).toBe(true);
  expect(refused({ ...no, outcome: "refused-reserve", ledger: ledger({ budget: "error:ENOENT", anchor: B }) })).toBe(
    true,
  );
  for (const control of [
    { ...no, failures: ["a refused reservation changed the ledger"] },
    { ...no, exit: 1 },
    { ...no, outcome: "counted" },
    { ...no, outcome: "refused-platform" }, // not a refusal the next start may give: a harness error
    { ...no, outcome: "refused-whatever" },
    { ...no, acked: 2 },
    { ...no, expectedAcked: undefined },
    { ...no, ledger: ledger({ budget: A, anchor: B }, { budget: A, anchor: C }) }, // the anchor changed
    { ...no, ledger: ledger({ budget: A, anchor: B }, { budget: C, anchor: B }) }, // the budget changed
    { ...no, ledger: ledger({ budget: "error:ENOENT", anchor: B }, { budget: A, anchor: B }) }, // a budget appeared
    { ...no, ledger: undefined }, // no evidence
    { ...no, ledger: { before: { budget: A, anchor: B } } },
    { ...no, ledger: ledger({ budget: A }) }, // the anchor's evidence missing
    { ...no, ledger: ledger({ budget: "sha256:x", anchor: B }) }, // malformed
    { ...no, ledger: ledger({ budget: "", anchor: "" }) },
    // Equal read errors other than absence: the probe could not read the file, not that it stayed the same.
    { ...no, ledger: ledger({ budget: "error:EIO", anchor: B }) },
    { ...no, ledger: ledger({ budget: A, anchor: "error:EACCES" }) },
    { ...no, ledger: ledger({ budget: "error:EPERM", anchor: "error:EPERM" }) },
    { ...no, lock: { before: true, refused: true, removed: true } }, // a held lock without its evidence
  ])
    expect(refused(control)).toBe(false);
  expect(
    refused({
      ...no,
      lock: { before: true, refused: true, removed: true, evidence: ledger({ budget: A, anchor: B }) },
    }),
  ).toBe(true);
});

it("proves a recovered lock only when it was refused without a change, removed by the owner, then counted", () => {
  const evidence = ledger({ budget: A, anchor: B });
  const held = { ...ok, lock: { before: true, refused: true, removed: true, evidence } };
  expect(lockRecovered(held)).toBe(true);
  expect(lockRecovered({ ...held, lock: { before: true, refused: false, removed: true, evidence } })).toBe(false);
  expect(lockRecovered({ ...held, lock: { before: true, refused: true, evidence } })).toBe(false);
  expect(lockRecovered({ ...held, lock: { before: true, refused: true, removed: true } })).toBe(false);
  expect(
    lockRecovered({
      ...held,
      lock: { ...held.lock, evidence: ledger({ budget: A, anchor: B }, { budget: A, anchor: C }) },
    }),
  ).toBe(false);
  for (const unreadable of ["error:EIO", "error:EACCES"])
    expect(
      lockRecovered({ ...held, lock: { ...held.lock, evidence: ledger({ budget: A, anchor: unreadable }) } }),
    ).toBe(false);
  expect(
    lockRecovered({ ...held, lock: { ...held.lock, evidence: ledger({ budget: "error:ENOENT", anchor: B }) } }),
  ).toBe(true);
  expect(lockRecovered({ ...held, outcome: "refused-reserve" })).toBe(false);
  expect(lockRecovered(ok)).toBe(false);
});

it("names what a run did not reach, and nothing when it reached everything", () => {
  const results = [
    { ...ok, state: "flush@1", expectedAcked: 0, acked: 0, recordedBefore: 0, recordedAfter: 1 },
    { ...ok, state: "flush@20", phase: "budget-ahead-of-anchor" },
    {
      ...ok,
      state: "cut@20..25:1",
      lock: { before: true, refused: true, removed: true, evidence: ledger({ budget: A, anchor: B }) },
    },
    { ...ok, state: "end", expectedAcked: 24, acked: 24, recordedBefore: 24, recordedAfter: 25 },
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

  // Counted after a held lock whose refusal has no evidence: no proof.
  const noLockEvidence = judgeReceipt([{ ...ok, state: "y", lock: { before: true, refused: true, removed: true } }], {
    acked: 3,
  });
  expect(noLockEvidence.unproved).toEqual(["y"]);
});

const repaired = (recordId) => ({
  recordId,
  id: 130,
  level: "Warning",
  message: "The file system structure on volume D: has now been repaired.",
});
const damagedState = {
  command: "verify",
  state: "torn@323..327:325h",
  exit: 1,
  failures: ["a refused reservation changed the ledger"],
  expectedAcked: 13,
  acked: 13,
  outcome: "refused-not-ready",
  lock: { before: false },
  meaning: { before: { state: "absent" }, after: { state: "absent" } },
  ntfs: { window: { mount: 1000, verify: 1080 }, mount: [], attempt: [repaired(1084)] },
  volumeScan: "ScanErrorsFoundAndFixedOnline",
};

it("takes only an NTFS damage event on volume D:, inside the state's own window, as a diagnosis", () => {
  expect(ntfsDiagnosed(damagedState)).toBe(true);
  const at = (ntfs) => ntfsDiagnosed({ ...damagedState, ntfs: { ...damagedState.ntfs, ...ntfs } });
  expect(at({ mount: [repaired(1050)], attempt: [] })).toBe(true); // while mounting
  for (const ntfs of [
    { attempt: [{ ...repaired(1084), message: "The file system structure on volume C: has now been repaired." }] }, // wrong volume
    { attempt: [repaired(999)] }, // before the state was mounted
    { mount: [repaired(1090)], attempt: [] }, // a mount event after the probe started
    { attempt: [{ ...repaired(1084), id: 98, message: "Volume D: (\\Device\\HarddiskVolume3) is healthy." }] }, // healthy
    { attempt: [] },
    { attempt: [{ ...repaired(1084), recordId: undefined }] },
    { window: { mount: 1000 } }, // no record id before the probe
    { window: undefined },
  ])
    expect(at(ntfs)).toBe(false);
  // A scan alone, whatever it says, is not a diagnosis.
  for (const volumeScan of ["ScanErrorsFoundAndFixedOnline", "Unknown", "", undefined])
    expect(ntfsDiagnosed({ ...damagedState, volumeScan, ntfs: { ...damagedState.ntfs, attempt: [] } })).toBe(false);
  expect(ntfsDiagnosed({ ...damagedState, ntfs: { error: "no record id before the attempt" } })).toBe(false);
});

it("counts a diagnosed state for the scoped claim only from affirmative evidence at or above the floor", () => {
  expect(corruptRefused(damagedState)).toBe(true);
  const valid = (count) => ({ state: "valid", day: "2026-11-23", sequence: 13, count });
  const meaning = (before, after = before) => ({ ...damagedState, meaning: { before, after } });
  expect(corruptRefused(meaning(valid(13), { state: "absent" }))).toBe(true); // repaired away afterwards
  expect(corruptRefused(meaning(valid(14)))).toBe(true);
  expect(
    corruptRefused({
      ...damagedState,
      lock: { before: true, refused: true, removed: true, evidence: ledger({ budget: A, anchor: B }) },
    }),
  ).toBe(true); // a held lock refused without a change, then the ordinary refusal on the damaged volume
  for (const control of [
    meaning(valid(12)), // a readable, valid count below the acknowledgements
    meaning({ state: "absent" }, valid(12)),
    meaning({ state: "unreadable", code: "UNKNOWN" }), // indeterminate
    meaning({ state: "absent" }, { state: "unreadable", code: "EIO" }),
    meaning({ state: "unknown" }), // bytes with no ledger meaning
    meaning({ state: "valid", count: undefined }),
    meaning(undefined),
    { ...damagedState, ntfs: { ...damagedState.ntfs, attempt: [] } }, // no diagnosis
    { ...damagedState, outcome: "counted" }, // a success must meet the full counted rule instead
    { ...damagedState, outcome: "refused-platform" },
    { ...damagedState, acked: 12 },
    { ...damagedState, failures: ["a lock left by the cut was taken over"] },
    { ...damagedState, failures: [] }, // exit 1 with nothing said
    { ...damagedState, failures: undefined },
    { ...damagedState, lock: { before: true, refused: false, removed: true } },
    // A held lock: its refusal must still show both files unchanged before the owner's cleanup.
    { ...damagedState, lock: { before: true, refused: true, removed: true } },
    {
      ...damagedState,
      failures: ["a reservation refused under a held lock changed the ledger"],
      lock: {
        before: true,
        refused: true,
        removed: true,
        evidence: ledger({ budget: A, anchor: B }, { budget: C, anchor: B }),
      },
    },
    {
      ...damagedState,
      failures: [
        "a reservation refused under a held lock changed the ledger",
        "a refused reservation changed the ledger",
      ],
      lock: {
        before: true,
        refused: true,
        removed: true,
        evidence: ledger({ budget: A, anchor: B }, { budget: A, anchor: C }),
      },
    },
  ])
    expect(corruptRefused(control)).toBe(false);
});

it("keeps the strict receipt and lists diagnosed states apart in the scoped one", () => {
  const results = [
    { ...ok, state: "flush@1", expectedAcked: 0, acked: 0, recordedBefore: 0, recordedAfter: 1 },
    { ...ok, state: "flush@20", phase: "budget-ahead-of-anchor" },
    {
      ...ok,
      state: "cut@20..25:1",
      lock: { before: true, refused: true, removed: true, evidence: ledger({ budget: A, anchor: B }) },
    },
    { ...ok, state: "end", expectedAcked: 24, acked: 24, recordedBefore: 24, recordedAfter: 25 },
    damagedState,
    { ...damagedState, meaning: { before: { state: "unreadable", code: "UNKNOWN" }, after: { state: "absent" } } },
  ];
  const strict = judgeReceipt(results, { acked: 24 });
  expect(strict.unproved).toEqual([damagedState.state, damagedState.state]); // the strict receipt is unchanged
  const scoped = scopedJudgeReceipt(results, { acked: 24 });
  expect(scoped.corruptRefused).toHaveLength(1);
  expect(scoped.corruptRefused[0]).toMatchObject({ acked: 13, before: "absent", after: "absent", events: [130] });
  expect(scoped.unproved).toEqual([damagedState.state]); // the indeterminate one still proves nothing
  expect(scoped.missing).toEqual([]);
  expect(scopedJudgeReceipt([damagedState], { acked: 24 }).missing).toContain("a state after the last acknowledgement");
});
