/**
 * The power-cut test's lock receipt (#947): which replayed states prove that a format lock left by
 * the interrupted start is recovered, and whether the deliberate empty-lock check proved a refusal.
 * Each rule demands positive evidence (exit 0, the expected fields, an explicit empty failures
 * array); a missing or malformed field counts as no proof.
 */

/** Outcomes of a next start that completed: it carried the store forward or found it current. */
export const COMPLETED = ["carried", "current"];

const clean = (r) => Array.isArray(r?.failures) && r.failures.length === 0;

/** A state whose cut left the lock held by the interrupted start, which the next start cleared and completed. */
export function recoveredLock(r) {
  return (
    r?.exit === 0 &&
    clean(r) &&
    r.command === "verify" &&
    ["token", "torn"].includes(r.lock?.before) &&
    r.lock?.after === "none" &&
    COMPLETED.includes(r.outcome)
  );
}

/** A state whose cut left an empty lock directory, refused and left as it was. */
export function refusedEmptyLock(r) {
  return r?.exit === 0 && clean(r) && r.lock?.before === "empty" && r.outcome === "refused-empty-lock";
}

/** The deliberate empty-lock check: exit 0, `empty-lock`, refused by STORE_LOCK_TIMEOUT, no failures. */
export function emptyLockProved(check) {
  return check?.exit === 0 && clean(check) && check.command === "empty-lock" && check.outcome === "STORE_LOCK_TIMEOUT";
}

/** The receipt for a run's results and its deliberate empty-lock check. */
export function lockReceipt(results, emptyCheck) {
  return {
    recovered: results
      .filter(recoveredLock)
      .map((r) => ({ state: r.state, kind: r.lock.before, entries: r.lock.entries, outcome: r.outcome })),
    emptyInReplay: results
      .filter((r) => r?.lock?.before === "empty")
      .map((r) => ({ state: r.state, outcome: r.outcome, refused: refusedEmptyLock(r) })),
    emptyOnPurpose: { ...(emptyCheck ?? { failures: ["not run"] }), proved: emptyLockProved(emptyCheck) },
  };
}
