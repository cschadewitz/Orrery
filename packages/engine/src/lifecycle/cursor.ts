/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): where a lifecycle event sits
 * in the record it came from, and the delivery a consumer is handed.
 *
 * A cursor names a source (`run`, `plan`, `memory`, `daemon`), the key of one ordered log in it
 * (a run id, a plan id, a memory journal id, the daemon), the record's `seq` in that log, and the
 * event's `index` among those one record yields (a consolidation yields one per entry). Cursors
 * of one log are totally ordered, and replaying the log after a cursor yields exactly what came
 * after it (`replay.ts`), so a consumer that keeps its last cursor durably can resume after a
 * restart. Cursors of different logs are not ordered against each other: the bus orders events
 * per log, never across logs.
 *
 * `daemon` records are not durable (their source is the daemon's own process), so a `daemon`
 * cursor orders them within one process only and cannot be replayed.
 */
import type { RawLifecycleEvent } from "./event.js";

/** The logs the bus reads. Another workstream adds its own kind with its source. */
export type LifecycleSourceKind = "run" | "plan" | "memory" | "daemon";

export interface LifecycleCursor {
  readonly source: LifecycleSourceKind;
  /** The log within the source: a run id, a plan id, a memory journal id, or `daemon`. */
  readonly key: string;
  /** The record's sequence number in that log. */
  readonly seq: number;
  /** The event's place among the events that one record yields, from 0. */
  readonly index: number;
}

/**
 * One lifecycle event, and where it came from. The event is raw (`RawLifecycleEvent`): in process
 * only, never sent anywhere as it is.
 */
export interface LifecycleDelivery {
  readonly cursor: LifecycleCursor;
  readonly event: RawLifecycleEvent;
}

/** The one log of a durable source a cursor walks. */
export type LifecycleLog =
  | { readonly source: "run"; readonly key: string }
  | { readonly source: "plan"; readonly key: string }
  | { readonly source: "memory"; readonly key: string };

/** Whether `a` and `b` walk the same log. */
export function sameLog(a: { source: string; key: string }, b: { source: string; key: string }): boolean {
  return a.source === b.source && a.key === b.key;
}

/**
 * Negative when `a` comes before `b`, 0 when they are the same place, positive after. Throws for
 * cursors of two different logs, which have no order.
 */
export function compareCursors(a: LifecycleCursor, b: LifecycleCursor): number {
  if (!sameLog(a, b)) throw new Error(`cursors of ${a.source}:${a.key} and ${b.source}:${b.key} have no order`);
  return a.seq - b.seq || a.index - b.index;
}

/** A stable key for one log, for maps. */
export function logKey(log: { source: string; key: string }): string {
  return `${log.source}\u0000${log.key}`;
}
