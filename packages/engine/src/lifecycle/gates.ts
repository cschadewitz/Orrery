/**
 * The lifecycle bus (#1932, incubating flag `hooks`; docs/hooks.md): gates, the one interface every
 * decision point asks, and the check that a gate only ever makes Orrery stricter.
 *
 * A decision point (a step about to start, a tool call Orrery has decided, …) holds a `current`
 * decision in its event's chain (`HOOK_GATE_DECISION_ORDER`) and asks its gates in turn,
 * `gate(event, current)`. A gate answers with the decision it wants to stand, as a decision object
 * of its event (`hookDecisionSchema`): no answer, or no `decision`, leaves `current` as it is. The
 * answer must be at least as strict as `current` (`Stricter<E, C>` says so in the types, and
 * `runGates` checks it again at run time), so the result is never weaker than what Orrery decided.
 *
 * A gate fails when it throws, outlasts its timeout, answers something its event does not take,
 * or answers a weaker decision. A failed gate is recorded (`GateFailure`) and counts as its
 * event's failure decision (`hookFailureDecision`): `deny` at `tool.pre`, `continue` at
 * `permission.request` (the ask still reaches a person), the strongest decision at every other
 * gate. Once the decision is the event's strongest, no further gate is asked: nothing it says can
 * change the outcome.
 *
 * Plugins' gates (`plugin-lifecycle.ts`) and the hook dispatcher (#1937, #1939-#1941) are gates
 * of this kind; the dispatcher folds its hooks' answers with `strictest()` and answers with that.
 */
import {
  atLeastAsStrict,
  hookDecisionSchema,
  hookFailureDecision,
  strictest,
  strongestHookDecision,
  type HOOK_GATE_DECISION_ORDER,
  type HookDecision,
  type HookEventDecision,
  type HookGateEvent,
} from "@orrery/core";
import type { LifecycleEventOf } from "./event.js";

type AtOrAbove<Chain extends readonly unknown[], C> = Chain extends readonly [infer Head, ...infer Rest]
  ? C extends Head
    ? Chain[number]
    : AtOrAbove<Rest, C>
  : never;

/** The decisions of `E` at least as strict as `C`: `C` and everything above it in `E`'s chain. */
export type Stricter<E extends HookGateEvent, C extends HookEventDecision<E>> = C extends unknown
  ? AtOrAbove<(typeof HOOK_GATE_DECISION_ORDER)[E], C>
  : never;

/** What a gate may answer: a decision object of its event, or nothing for "no objection". */
export type GateAnswer<E extends HookGateEvent> = HookDecision<E> | undefined | void;

export interface Gate<E extends HookGateEvent = HookGateEvent> {
  /** Names the gate in failure records and in what a decision point says decided it. */
  readonly id: string;
  /**
   * Answer for `event`, given the decision that stands so far. `signal` is aborted at the gate's
   * timeout or when the decision point is abandoned (the run was cancelled).
   */
  gate(
    event: LifecycleEventOf<E>,
    current: HookEventDecision<E>,
    signal: AbortSignal,
  ): GateAnswer<E> | Promise<GateAnswer<E>>;
}

export type GateFailureReason = "threw" | "timeout" | "invalid" | "weaker";

/** A gate that failed, and what its failure counted as. */
export interface GateFailure {
  readonly gateId: string;
  readonly event: HookGateEvent;
  readonly runId?: string | undefined;
  readonly stepRunId?: string | undefined;
  readonly reason: GateFailureReason;
  readonly message: string;
  /** The decision the failure counted as (`hookFailureDecision`). */
  readonly counted: string;
}

/** One gate's accepted answer. */
export interface GateAnswerRecord<E extends HookGateEvent> {
  readonly gateId: string;
  readonly answer: HookDecision<E>;
}

export interface GateVerdict<E extends HookGateEvent, C extends HookEventDecision<E>> {
  readonly decision: Stricter<E, C>;
  /** The gate whose answer or failure last raised the decision, when one changed it. */
  readonly decidedBy?: { readonly gateId: string; readonly reason?: string | undefined; readonly failed: boolean };
  /** The answers gates gave that were accepted, in the order the gates were asked. */
  readonly answers: readonly GateAnswerRecord<E>[];
  readonly failures: readonly GateFailure[];
}

export interface RunGatesOptions {
  /** How long one gate may take, in milliseconds. */
  readonly timeoutMs: number;
  /** Abandons the decision point: `runGates` rejects with its reason. */
  readonly signal?: AbortSignal | undefined;
  /** Told of each failure as it happens. */
  readonly failed?: ((failure: GateFailure) => void) | undefined;
}

/** What a decision point holds: something that asks the gates registered for an event. */
export interface LifecycleGateRunner {
  /** Whether any gate is registered for `name`: a decision point with none need build no event. */
  has(name: HookGateEvent): boolean;
  decide<E extends HookGateEvent, C extends HookEventDecision<E>>(
    event: LifecycleEventOf<E>,
    current: C,
    signal?: AbortSignal,
  ): Promise<GateVerdict<E, C>>;
}

class GateTimeout extends Error {}

/** Ask `gates` in order about `event`, starting from `current`. Never returns a weaker decision. */
export async function runGates<E extends HookGateEvent, C extends HookEventDecision<E>>(
  event: LifecycleEventOf<E>,
  current: C,
  gates: readonly Gate<E>[],
  options: RunGatesOptions,
): Promise<GateVerdict<E, C>> {
  const name = event.name;
  const strongest = strongestHookDecision(name);
  const schema = hookDecisionSchema(name);
  let decision: HookEventDecision<E> = current;
  let decidedBy: GateVerdict<E, C>["decidedBy"];
  const answers: GateAnswerRecord<E>[] = [];
  const failures: GateFailure[] = [];
  const ids = event as { runId?: string; stepRunId?: string };

  const fail = (gateId: string, reason: GateFailureReason, message: string) => {
    const counted = hookFailureDecision(name);
    const failure: GateFailure = {
      gateId,
      event: name,
      ...(ids.runId === undefined ? {} : { runId: ids.runId }),
      ...(ids.stepRunId === undefined ? {} : { stepRunId: ids.stepRunId }),
      reason,
      message,
      counted,
    };
    failures.push(failure);
    options.failed?.(failure);
    raise(gateId, counted, message, true);
  };
  const raise = (gateId: string, to: HookEventDecision<E>, reason: string | undefined, failed: boolean) => {
    const next = strictest(name, decision, to);
    if (next !== decision) decidedBy = { gateId, ...(reason === undefined ? {} : { reason }), failed };
    decision = next;
  };

  for (const gate of gates) {
    if (decision === strongest) break;
    options.signal?.throwIfAborted();
    let raw: unknown;
    try {
      raw = await ask(gate, event, decision, options);
    } catch (error) {
      options.signal?.throwIfAborted();
      if (error instanceof GateTimeout) fail(gate.id, "timeout", `no answer within ${options.timeoutMs} ms`);
      else fail(gate.id, "threw", error instanceof Error ? error.message : String(error));
      continue;
    }
    const parsed = schema.safeParse(raw ?? {});
    if (!parsed.success) {
      fail(
        gate.id,
        "invalid",
        `not a ${name} decision: ${parsed.error.issues.map((issue) => issue.message).join("; ")}`,
      );
      continue;
    }
    const answer = parsed.data;
    const wanted = answer.decision ?? decision;
    if (!atLeastAsStrict(name, wanted, decision)) {
      fail(gate.id, "weaker", `answered ${String(wanted)}, weaker than ${String(decision)}`);
      continue;
    }
    answers.push({ gateId: gate.id, answer });
    raise(gate.id, wanted, answer.reason, false);
  }
  return {
    decision: decision as unknown as Stricter<E, C>,
    ...(decidedBy ? { decidedBy } : {}),
    answers,
    failures,
  };
}

/** One gate's answer, within its timeout; abandoned with the decision point. */
async function ask<E extends HookGateEvent>(
  gate: Gate<E>,
  event: LifecycleEventOf<E>,
  current: HookEventDecision<E>,
  options: RunGatesOptions,
): Promise<unknown> {
  const controller = new AbortController();
  const abandon = () => controller.abort(options.signal?.reason);
  options.signal?.addEventListener("abort", abandon, { once: true });
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      Promise.resolve().then(() => gate.gate(event, current, controller.signal)),
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => {
          controller.abort(new GateTimeout());
          reject(new GateTimeout());
        }, options.timeoutMs);
        controller.signal.addEventListener("abort", () => reject(controller.signal.reason as Error), { once: true });
      }),
    ]);
  } finally {
    clearTimeout(timer);
    options.signal?.removeEventListener("abort", abandon);
  }
}
