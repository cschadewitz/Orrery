/**
 * The judge budget payload's receipt (#701): how many acknowledgements each replayed state had seen before its cut,
 * and what the replayed states prove. Cal's rule for turning the Windows ledger on: every externally observed
 * acknowledgement is still counted after the next boot, or the ledger refuses. Each rule demands positive evidence
 * (exit 0, the expected fields, an explicit empty failures array, the exact acknowledgement count the host expected,
 * and for a refusal both ledger files' digests unchanged); a missing or malformed field counts as no proof.
 */

const ACK = /^ack-(\d+)$/;

/** Acknowledgements the host saw before a state's cut: `ack-<n>` marks wholly inside the state (before `base`). */
export function ackedBefore(marks, base) {
  let acked = 0;
  for (const { index, mark } of marks) {
    const match = ACK.exec(mark ?? "");
    if (match && index < base) acked = Math.max(acked, Number(match[1]));
  }
  return acked;
}

/** The refusals the next start may answer with: a reservation refused, or the session check finding no ready ledger. */
export const REFUSALS = [
  "refused-reserve",
  "refused-not-ready",
  "refused-anchor",
  "refused-store",
  "refused-not-separate",
];

/** Exit 0, `verify`, an explicit empty failures list, and the exact acknowledgement count the host expected. */
const clean = (r) =>
  r?.exit === 0 &&
  Array.isArray(r.failures) &&
  r.failures.length === 0 &&
  r.command === "verify" &&
  Number.isInteger(r.expectedAcked) &&
  r.acked === r.expectedAcked;

/**
 * Affirmative evidence for one ledger file: its bytes' digest, or its absence (ENOENT on the known path). Any other
 * read error only shows the probe could not read the file, so two equal ones prove nothing: indeterminate, no proof.
 */
const EVIDENCE = /^(sha256:[0-9a-f]{64}|error:ENOENT)$/;
const evidence = (e) =>
  typeof e?.budget === "string" && EVIDENCE.test(e.budget) && typeof e?.anchor === "string" && EVIDENCE.test(e.anchor);
/** Both ledger files the same before and after, each with readable evidence. */
const unchanged = (pair) =>
  evidence(pair?.before) &&
  evidence(pair?.after) &&
  pair.before.budget === pair.after.budget &&
  pair.before.anchor === pair.after.anchor;

/** A state whose next start counted a new reservation on top of every acknowledged one. */
export function counted(r) {
  return (
    clean(r) &&
    r.outcome === "counted" &&
    Number.isInteger(r.recordedBefore) &&
    r.recordedBefore >= r.acked &&
    Number.isInteger(r.recordedAfter) &&
    r.recordedAfter >= r.acked + 1
  );
}

/** A state whose cut left the budget lock held: the reservation under it refused and left both files as they were. */
const lockRefused = (r) => r?.lock?.before === true && r.lock.refused === true && unchanged(r.lock.evidence);

/** A state whose next start refused (safe) with a recognized outcome and left both ledger files as they were. */
export function refused(r) {
  return (
    clean(r) &&
    REFUSALS.includes(r.outcome) &&
    unchanged(r.ledger) &&
    (r.lock?.before !== true || (lockRefused(r) && r.lock.removed === true))
  );
}

/** A state whose cut left the budget lock held: refused without a change until the owner removed it, then counted. */
export function lockRecovered(r) {
  return counted(r) && lockRefused(r) && r.lock.removed === true;
}

/** A state the strict rule proves: counted (with a held lock refused without a change first), or refused cleanly. */
export const strictlyProved = (r) => (counted(r) && (r.lock?.before !== true || lockRecovered(r))) || refused(r);

/**
 * The receipt for a run: `missing` names what the states did not reach, so the run proved too little. Needed: at
 * least one acknowledged reservation counted after a cut, one cut between the budget's commit and its anchor's (in
 * flight), one lock left by a cut and recovered, and the last acknowledgement reached by a state that counted it.
 */
export function judgeReceipt(results, workload) {
  const total = workload?.acked;
  const receipt = {
    states: results.length,
    counted: results.filter(counted).length,
    countedAfterAcks: results.filter((r) => counted(r) && r.acked > 0).length,
    inFlight: results.filter((r) => counted(r) && r.phase === "budget-ahead-of-anchor").length,
    lockRecovered: results.filter(lockRecovered).map((r) => ({ state: r.state, acked: r.acked })),
    refused: results
      .filter(refused)
      .map((r) => ({ state: r.state, acked: r.acked, outcome: r.outcome, phase: r.phase })),
    // Counted, but a held lock was not refused without a change: no proof either.
    unproved: results.filter((r) => !strictlyProved(r)).map((r) => r.state),
    maxAcked: Math.max(0, ...results.map((r) => (Number.isInteger(r.acked) ? r.acked : 0))),
    workloadAcked: total,
  };
  const missing = [];
  if (!Number.isInteger(total) || total < 1) missing.push("a workload that acknowledged reservations");
  if (!receipt.countedAfterAcks) missing.push("an acknowledged reservation counted after a cut");
  if (!receipt.inFlight) missing.push("a cut between the budget's commit and its anchor's");
  if (!receipt.lockRecovered.length) missing.push("a budget lock left by a cut, refused, then recovered");
  if (!results.some((r) => counted(r) && r.acked === total)) missing.push("a state after the last acknowledgement");
  return { ...receipt, missing };
}

/**
 * NTFS System-log event ids that report damage found or repaired on a volume (55 corrupt structure, 130 repaired,
 * 131 could not be repaired, 133 repairs in progress). Not 98 ("healthy").
 */
export const NTFS_DAMAGE_EVENTS = [55, 130, 131, 133];

/**
 * An affirmative NTFS finding for this state: a damage event naming the tested volume D:, inside this state's own
 * window (after the System log's last record before it was mounted; attempt events after the one before the probe),
 * as captured before any scan. A scan result, a healthy event or a read error alone is not one.
 */
export function ntfsDiagnosed(r) {
  const n = r?.ntfs;
  const w = n?.window;
  if (!Number.isInteger(w?.mount) || !Number.isInteger(w?.verify) || w.verify < w.mount) return false;
  const damage = (e) =>
    NTFS_DAMAGE_EVENTS.includes(e?.id) && typeof e.message === "string" && /\bvolume D:/i.test(e.message);
  const inside = (e, from, to = Infinity) => Number.isInteger(e?.recordId) && e.recordId > from && e.recordId <= to;
  return (
    (Array.isArray(n.mount) && n.mount.some((e) => damage(e) && inside(e, w.mount, w.verify))) ||
    (Array.isArray(n.attempt) && n.attempt.some((e) => damage(e) && inside(e, w.verify)))
  );
}

/** What budget.json meant, as affirmative evidence for the floor: absent, or a valid count of at least `acked`. */
const atFloor = (m, acked) =>
  m?.state === "absent" || (m?.state === "valid" && Number.isInteger(m.count) && m.count >= acked);

/**
 * The only failure the probe may report on a diagnosed state: the ledger files changed around the ordinary next-start
 * refusal. A held lock's refusal keeps its strict evidence (no change before the owner's cleanup).
 */
const CHANGED = ["a refused reservation changed the ledger"];

/**
 * The scoped claim's extra case: on a volume NTFS itself diagnosed as damaged in this state, the tested next start
 * refused, and budget.json before and after the attempt was affirmatively absent or valid at or above the
 * acknowledged count. Unreadable or unknown bytes prove nothing.
 */
export function corruptRefused(r) {
  const failures = Array.isArray(r?.failures) ? r.failures : undefined;
  return (
    r?.command === "verify" &&
    Number.isInteger(r.expectedAcked) &&
    r.acked === r.expectedAcked &&
    REFUSALS.includes(r.outcome) &&
    failures !== undefined &&
    ((r.exit === 0 && failures.length === 0) || (r.exit === 1 && failures.length > 0)) &&
    failures.every((f) => CHANGED.includes(f)) &&
    (r.lock?.before !== true || (lockRefused(r) && r.lock.removed === true)) &&
    ntfsDiagnosed(r) &&
    atFloor(r.meaning?.before, r.acked) &&
    atFloor(r.meaning?.after, r.acked)
  );
}

/**
 * The scoped receipt, beside the strict one (which it never replaces): in the replayed states, no tested next-start
 * reservation succeeded below the acknowledged count. Every state must pass the strict rule or `corruptRefused`, with
 * the strict receipt's coverage.
 */
export function scopedJudgeReceipt(results, workload) {
  const strict = judgeReceipt(results, workload);
  const diagnosed = results.filter((r) => !strictlyProved(r) && corruptRefused(r));
  return {
    corruptRefused: diagnosed.map((r) => ({
      state: r.state,
      acked: r.acked,
      outcome: r.outcome,
      before: r.meaning?.before?.state,
      after: r.meaning?.after?.state,
      events: [...(r.ntfs?.mount ?? []), ...(r.ntfs?.attempt ?? [])].map((e) => e.id),
      scan: r.volumeScan, // Corroboration only.
    })),
    unproved: results.filter((r) => !strictlyProved(r) && !corruptRefused(r)).map((r) => r.state),
    missing: strict.missing,
  };
}
