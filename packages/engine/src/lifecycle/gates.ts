/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): gates, the one interface every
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
 * What a failure or an answer may leave behind. A failure is recorded by a fixed code
 * (`GATE_FAILURE_CODES`) and a fixed message (`gateFailureMessage`): never a thrown error's
 * message, a schema issue's text or anything else the gate wrote, which could hold a secret. A
 * gate's `reason` is free text, so it is kept in the verdict (`decidedBy.reason`) only for a gate
 * that opted in (`Gate.retainReason`), as the schema bounded it; a decision point that records it
 * passes it through `retainedGateReason`, which redacts first and only then cuts to
 * `HOOK_LIMITS.reasonChars`. `answers` are the decision point's raw input, in process only, and
 * never recorded.
 *
 * Plugins' gates (`plugin-lifecycle.ts`) and the hook dispatcher (#1937, #1939-#1941) are gates
 * of this kind; the dispatcher folds its hooks' answers with `strictest()` and answers with that.
 */
import {
  atLeastAsStrict,
  HOOK_LIMITS,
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
   * Keep this gate's `reason` in the verdict, so a decision point may record it (bounded and
   * redacted, `retainedGateReason`). Off by default: the reason is then dropped.
   */
  readonly retainReason?: boolean | undefined;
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

/** The fixed code a gate failure is recorded by, one per reason. */
export const GATE_FAILURE_CODES = {
  threw: "HOOK_GATE_THREW",
  timeout: "HOOK_GATE_TIMEOUT",
  invalid: "HOOK_GATE_INVALID",
  weaker: "HOOK_GATE_WEAKER",
} as const satisfies Record<GateFailureReason, string>;

export type GateFailureCode = (typeof GATE_FAILURE_CODES)[GateFailureReason];

/**
 * The fixed message of a gate failure. It is made only of Orrery's own values (the event's name,
 * its decision values, the timeout), never of what the gate threw or wrote.
 */
export function gateFailureMessage(
  reason: GateFailureReason,
  detail: {
    readonly event: HookGateEvent;
    readonly timeoutMs?: number;
    readonly wanted?: string;
    readonly current?: string;
  },
): string {
  switch (reason) {
    case "threw":
      return "the gate threw";
    case "timeout":
      return `no answer within ${detail.timeoutMs ?? 0} ms`;
    case "invalid":
      return `not a ${detail.event} decision`;
    case "weaker":
      return `answered ${detail.wanted ?? "(unknown)"}, weaker than ${detail.current ?? "(unknown)"}`;
  }
}

/**
 * A retained gate reason as a decision point records it: redacted by the run's redaction first
 * (`RunContext.redactSecrets`), then cut to `HOOK_LIMITS.reasonChars`. Redaction comes first so
 * the cut can never leave part of a secret behind.
 */
export function retainedGateReason(reason: string, redact: (text: string) => string): string {
  const redacted = redact(reason);
  return redacted.length > HOOK_LIMITS.reasonChars ? redacted.slice(0, HOOK_LIMITS.reasonChars) : redacted;
}

/** A gate that failed, and what its failure counted as. Holds nothing the gate wrote. */
export interface GateFailure {
  readonly gateId: string;
  readonly event: HookGateEvent;
  readonly runId?: string | undefined;
  readonly stepRunId?: string | undefined;
  readonly reason: GateFailureReason;
  readonly code: GateFailureCode;
  /** `gateFailureMessage`: fixed text, never a thrown error's message. */
  readonly message: string;
  /** The decision the failure counted as (`hookFailureDecision`). */
  readonly counted: string;
}

/** One gate's accepted answer: the decision point's raw input, in process only and never recorded. */
export interface GateAnswerRecord<E extends HookGateEvent> {
  readonly gateId: string;
  readonly answer: HookDecision<E>;
}

export interface GateVerdict<E extends HookGateEvent, C extends HookEventDecision<E>> {
  readonly decision: Stricter<E, C>;
  /**
   * The gate whose answer or failure last raised the decision, when one changed it. `failure` is
   * the failure's code when it failed; `reason` is the gate's own reason, present only when the
   * gate opted in (`retainReason`), as the schema bounded it and not yet redacted; it is cut to
   * `HOOK_LIMITS.reasonChars` only after redaction, when it is recorded.
   */
  readonly decidedBy?: {
    readonly gateId: string;
    readonly failed: boolean;
    readonly failure?: GateFailureCode | undefined;
    readonly reason?: string | undefined;
  };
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
    const code = GATE_FAILURE_CODES[reason];
    const failure: GateFailure = {
      gateId,
      event: name,
      ...(ids.runId === undefined ? {} : { runId: ids.runId }),
      ...(ids.stepRunId === undefined ? {} : { stepRunId: ids.stepRunId }),
      reason,
      code,
      message,
      counted,
    };
    failures.push(failure);
    options.failed?.(failure);
    const next = strictest(name, decision, counted);
    if (next !== decision) decidedBy = { gateId, failed: true, failure: code };
    decision = next;
  };
  const accept = (gate: Gate<E>, to: HookEventDecision<E>, reason: string | undefined) => {
    const next = strictest(name, decision, to);
    const kept = gate.retainReason === true ? reason : undefined;
    if (next !== decision)
      decidedBy = { gateId: gate.id, failed: false, ...(kept === undefined ? {} : { reason: kept }) };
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
      // What the gate threw is dropped here: its message may hold anything, a secret included.
      const reason: GateFailureReason = error instanceof GateTimeout ? "timeout" : "threw";
      fail(gate.id, reason, gateFailureMessage(reason, { event: name, timeoutMs: options.timeoutMs }));
      continue;
    }
    const parsed = schema.safeParse(raw ?? {});
    if (!parsed.success) {
      // Not the schema's issues either: they can quote the gate's own keys.
      fail(gate.id, "invalid", gateFailureMessage("invalid", { event: name }));
      continue;
    }
    const answer = parsed.data;
    const wanted = answer.decision ?? decision;
    if (!atLeastAsStrict(name, wanted, decision)) {
      fail(gate.id, "weaker", gateFailureMessage("weaker", { event: name, wanted, current: decision }));
      continue;
    }
    answers.push({ gateId: gate.id, answer });
    accept(gate, wanted, answer.reason);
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
