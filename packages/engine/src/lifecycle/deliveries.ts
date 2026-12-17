/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): turning the events one record
 * yields into deliveries, each with its cursor and checked against its schema.
 *
 * Shared by the live bus and by replay, so both number and check events the same way: an event's
 * `index` is its place among everything the record yielded, so a refused event leaves a hole in
 * the numbering rather than shifting the cursors of the events after it.
 */
import type { LifecycleEvent } from "@orrery/core";
import { checkLifecycleEvent } from "./event.js";
import type { LifecycleDelivery, LifecycleSourceKind } from "./cursor.js";

/** An event a record yielded that is not a valid version 1 lifecycle event, and so was not delivered. */
export interface LifecycleRefusal {
  readonly cursor: LifecycleDelivery["cursor"];
  readonly name: string;
}

export function recordDeliveries(
  source: LifecycleSourceKind,
  key: string,
  seq: number,
  events: readonly LifecycleEvent[],
  refused?: (refusal: LifecycleRefusal) => void,
): LifecycleDelivery[] {
  const out: LifecycleDelivery[] = [];
  events.forEach((candidate, index) => {
    const cursor = Object.freeze({ source, key, seq, index });
    const event = checkLifecycleEvent(candidate);
    if (event) out.push(Object.freeze({ cursor, event }));
    else refused?.({ cursor, name: candidate.name });
  });
  return out;
}
