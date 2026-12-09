/** The power-cut test's lock receipt (#947, tools/power-cut/receipt.mjs): only positive evidence counts. */
import { expect, it } from "vitest";
import { emptyLockProved, lockReceipt, recoveredLock, refusedEmptyLock } from "../power-cut/receipt.mjs";

const recovered = {
  command: "verify",
  state: "flush@40",
  exit: 0,
  outcome: "carried",
  failures: [],
  lock: { before: "token", entries: [["owner.1.x.json", 90]], after: "none" },
};
const emptyCheck = { command: "empty-lock", outcome: "STORE_LOCK_TIMEOUT", exit: 0, failures: [] };

it("counts a held lock as recovered only when the next start completed cleanly and released it", () => {
  expect(recoveredLock(recovered)).toBe(true);
  expect(recoveredLock({ ...recovered, outcome: "current", lock: { ...recovered.lock, before: "torn" } })).toBe(true);
  for (const control of [
    { ...recovered, outcome: "INTERRUPTED" }, // a refusal is not a recovery
    { ...recovered, outcome: "error" },
    { ...recovered, outcome: undefined },
    { ...recovered, exit: 1 }, // nonzero exit
    { ...recovered, exit: undefined },
    { ...recovered, failures: ["x"] },
    { ...recovered, failures: undefined }, // missing, not empty
    { ...recovered, command: undefined },
    { ...recovered, lock: { ...recovered.lock, after: "token" } },
    { ...recovered, lock: { ...recovered.lock, before: "empty" } },
    { ...recovered, lock: undefined },
    undefined,
  ])
    expect(recoveredLock(control)).toBe(false);
});

it("proves the deliberate empty-lock refusal only from exit 0, the right command and outcome, and no failures", () => {
  expect(emptyLockProved(emptyCheck)).toBe(true);
  for (const control of [
    { ...emptyCheck, exit: 1 },
    { ...emptyCheck, exit: undefined },
    { ...emptyCheck, failures: undefined },
    { ...emptyCheck, failures: ["the empty format lock became token"] },
    { ...emptyCheck, outcome: "reclaimed" },
    { ...emptyCheck, outcome: "not-run" },
    { ...emptyCheck, outcome: undefined },
    { ...emptyCheck, command: "verify" },
    { failures: [] },
    undefined,
  ])
    expect(emptyLockProved(control)).toBe(false);
});

it("counts an empty directory in the replay as refused only on a clean refusal", () => {
  const refused = { exit: 0, failures: [], outcome: "refused-empty-lock", lock: { before: "empty", after: "empty" } };
  expect(refusedEmptyLock(refused)).toBe(true);
  expect(refusedEmptyLock({ ...refused, outcome: "carried" })).toBe(false);
  expect(refusedEmptyLock({ ...refused, exit: 2 })).toBe(false);
  expect(refusedEmptyLock({ ...refused, failures: undefined })).toBe(false);
});

it("builds the receipt from the states and the deliberate check", () => {
  const receipt = lockReceipt(
    [
      recovered,
      { ...recovered, state: "cut@1", outcome: "INTERRUPTED" },
      { state: "flush@2", lock: { before: "none" } },
    ],
    undefined,
  );
  expect(receipt.recovered.map((r) => r.state)).toEqual(["flush@40"]);
  expect(receipt.emptyOnPurpose).toMatchObject({ proved: false, failures: ["not run"] });
  expect(lockReceipt([], emptyCheck).emptyOnPurpose.proved).toBe(true);
});
