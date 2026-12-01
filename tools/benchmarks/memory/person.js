/**
 * The memory benchmark's scripted person (#1388): what a person would answer at the gate, decided
 * from the task's deterministic checks and never typed by anyone.
 *
 * - Every check passes: accept.
 * - Some fail and at least one of them has something to say: send the corrections of the failing
 *   checks back, once each, in the task's order. That is one correction, however many checks it
 *   covers, because a person sends one message.
 * - Some fail and the person has already corrected `maxCorrections` times, or none of the failing
 *   checks has a correction: give up and reject.
 *
 * The count of corrections is the benchmark's measure of how much a person had to repeat
 * themselves, so it is decided here by rule and is the same for every arm.
 */
export function decide({ checks, results, corrections, maxCorrections }) {
  const failing = checks.filter((check) => results.find((result) => result.id === check.id)?.passed !== true);
  if (failing.length === 0) return { action: "approve" };
  const said = [...new Set(failing.map((check) => check.correction).filter(Boolean))];
  if (said.length === 0 || corrections >= maxCorrections) return { action: "reject" };
  return { action: "changes", text: said.join("\n\n"), checks: failing.map((check) => check.id) };
}
