/**
 * Hooks (#1938, protocol 2.131; experimental flag `hooks`, docs/hooks.md "Observability"): a final
 * hook delivery as the run log's `hook.ran` event. A pure function of the journal's fold, so it
 * holds what the journal holds and nothing else: ids, the event's name, an outcome, the fixed reason
 * code, attempt numbers, completion, exit code and duration. Never an envelope, a hook's output, a
 * reason it wrote or an error's message.
 *
 * Only a delivery about a run has a run log to go to; a daemon, plan or memory delivery stays in the
 * hook journal, and `undefined` is returned for it, and for one not yet final.
 */
import { HookRanPayloadSchema, type HookRanOutcome, type HookRanPayload } from "@orrery/core";
import type { HookRan } from "./dispatcher.js";

/** Where a `hook.ran` event goes, and what it says. */
export interface HookRanEvent {
  readonly runId: string;
  readonly payload: HookRanPayload;
}

function outcomeOf(state: "succeeded" | "failed" | "skipped", reason: string | undefined): HookRanOutcome {
  if (state === "succeeded") return "ok";
  if (state === "skipped") return "skipped";
  return reason === "timeout" ? "timeout" : "failed";
}

/** The `hook.ran` event for a final run delivery; `undefined` for any other. */
export function hookRanEvent({ delivery, handler }: HookRan): HookRanEvent | undefined {
  const { state } = delivery;
  if (state === "pending" || state === "running") return undefined;
  if (delivery.runId === undefined || delivery.cursor.source !== "run") return undefined;
  const outcome = delivery.outcome;
  const payload = HookRanPayloadSchema.parse({
    hookRef: delivery.hook.ref,
    hookId: delivery.hook.id,
    event: delivery.event,
    deliveryId: delivery.deliveryId,
    ...(delivery.stepRunId === undefined ? {} : { stepRunId: delivery.stepRunId }),
    ...(handler === undefined ? {} : { handler }),
    outcome: outcomeOf(state, delivery.reason),
    ...(delivery.reason === undefined ? {} : { reasonCode: delivery.reason }),
    attempts: delivery.attempts,
    ...(delivery.attempts > 1 || delivery.redeliveries > 0 ? { redelivery: true } : {}),
    ...(outcome?.completion === undefined ? {} : { completion: outcome.completion }),
    ...(outcome?.assurance === undefined ? {} : { assurance: outcome.assurance }),
    ...(outcome?.exitCode === undefined ? {} : { exitCode: outcome.exitCode }),
    ...(outcome?.durationMs === undefined ? {} : { durationMs: outcome.durationMs }),
  });
  return { runId: delivery.runId, payload };
}
