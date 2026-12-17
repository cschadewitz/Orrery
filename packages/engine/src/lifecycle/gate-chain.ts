/**
 * Gates (#1940, experimental flag `hooks`; docs/hooks.md): several gate runners asked as one, so a
 * decision point holds one `LifecycleGateRunner` whether its gates are plugins', configured hooks'
 * (`HookGates`), or both. Each runner is asked in turn from the decision the last one left, so the
 * chain is never weaker than any runner in it, and once the decision is the event's strongest no
 * further runner is asked. A runner with nothing registered at an event is passed over.
 */
import { atLeastAsStrict, strongestHookDecision, type HookEventDecision, type HookGateEvent } from "@orrery/core";
import type { LifecycleEventOf } from "./event.js";
import type { GateAnswerRecord, GateFailure, GateVerdict, LifecycleGateRunner } from "./gates.js";

/** `runners` as one runner; `undefined` when none is given, so a decision point stays as it was. */
export function chainGateRunners(
  ...runners: readonly (LifecycleGateRunner | undefined)[]
): LifecycleGateRunner | undefined {
  const present = runners.filter((runner): runner is LifecycleGateRunner => runner !== undefined);
  if (present.length === 0) return undefined;
  if (present.length === 1) return present[0];
  return {
    has: (name) => present.some((runner) => runner.has(name)),
    decide: async <E extends HookGateEvent, C extends HookEventDecision<E>>(
      event: LifecycleEventOf<E>,
      current: C,
      signal?: AbortSignal,
    ): Promise<GateVerdict<E, C>> => {
      const strongest = strongestHookDecision(event.name);
      let decision: HookEventDecision<E> = current;
      let decidedBy: GateVerdict<E, C>["decidedBy"];
      const answers: GateAnswerRecord<E>[] = [];
      const failures: GateFailure[] = [];
      for (const runner of present) {
        if (decision === strongest) break;
        if (!runner.has(event.name)) continue;
        const verdict = await runner.decide<E, HookEventDecision<E>>(event, decision, signal);
        const next = verdict.decision as unknown as HookEventDecision<E>;
        // A runner that answers weaker than it was asked is not believed: the decision stands.
        if (atLeastAsStrict(event.name, next, decision) && next !== decision) {
          decidedBy = verdict.decidedBy;
          decision = next;
        }
        answers.push(...verdict.answers);
        failures.push(...verdict.failures);
      }
      return {
        decision: decision as unknown as GateVerdict<E, C>["decision"],
        ...(decidedBy ? { decidedBy } : {}),
        answers,
        failures,
      };
    },
  };
}
