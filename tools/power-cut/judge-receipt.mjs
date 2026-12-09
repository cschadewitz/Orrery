/**
 * The judge budget payload's receipt (#701): how many acknowledgements each replayed state had seen before its cut,
 * and what the replayed states prove. Cal's rule for turning the Windows ledger on: every externally observed
 * acknowledgement is still counted after the next boot, or the ledger refuses. Each rule demands positive evidence
 * (exit 0, the expected fields, an explicit empty failures array); a missing or malformed field counts as no proof.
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

const clean = (r) => r?.exit === 0 && Array.isArray(r.failures) && r.failures.length === 0 && r.command === "verify";

/** A state whose next start counted a new reservation on top of every acknowledged one. */
export function counted(r) {
  return (
    clean(r) &&
    r.outcome === "counted" &&
    Number.isInteger(r.acked) &&
    Number.isInteger(r.recordedBefore) &&
    r.recordedBefore >= r.acked &&
    Number.isInteger(r.recordedAfter) &&
    r.recordedAfter >= r.acked + 1
  );
}

/** A state whose next start refused (safe) and changed nothing. */
export function refused(r) {
  return clean(r) && typeof r.outcome === "string" && r.outcome.startsWith("refused-");
}

/** A state whose cut left the budget lock held: refused until the owner removed it, then counted. */
export function lockRecovered(r) {
  return counted(r) && r.lock?.before === true && r.lock?.refused === true && r.lock?.removed === true;
}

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
    unproved: results.filter((r) => !counted(r) && !refused(r)).map((r) => r.state),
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
