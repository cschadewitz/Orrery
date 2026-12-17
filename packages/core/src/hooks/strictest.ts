/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md): combining decisions at one gate.
 *
 * Each event's decisions are a chain (`HOOK_GATE_DECISION_ORDER`), so the strictest of any
 * decisions is the one highest in it: the join of the lattice the chain forms. It is
 * commutative, associative and idempotent, `continue` is its identity, and its result is never
 * weaker than any input. With no decisions it is `continue`. A value the event does not take is
 * a programming error and throws; parse a hook's answer with `hookDecisionSchema` first.
 */
import { hookDecisionOrder, type HookEventDecision } from "./decision.js";
import type { HookEventName } from "./events.js";

/** `decision`'s place in `event`'s chain: 0 for `continue`, higher is stricter. */
export function hookDecisionRank<E extends HookEventName>(event: E, decision: HookEventDecision<E>): number {
  const rank = hookDecisionOrder(event).indexOf(decision);
  if (rank < 0) throw new Error(`"${String(decision)}" is not a decision of the hook event "${event}"`);
  return rank;
}

/** Whether `candidate` is at least as strict as `current` at `event`. */
export function atLeastAsStrict<E extends HookEventName>(
  event: E,
  candidate: HookEventDecision<E>,
  current: HookEventDecision<E>,
): boolean {
  return hookDecisionRank(event, candidate) >= hookDecisionRank(event, current);
}

/** The strictest of `decisions` at `event`; `continue` when there are none. */
export function strictest<E extends HookEventName>(
  event: E,
  ...decisions: HookEventDecision<E>[]
): HookEventDecision<E> {
  let result = "continue" as HookEventDecision<E>;
  let rank = 0;
  for (const decision of decisions) {
    const next = hookDecisionRank(event, decision);
    if (next > rank) {
      result = decision;
      rank = next;
    }
  }
  return result;
}
