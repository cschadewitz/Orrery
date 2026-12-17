/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): the bus's own bounds. Each is
 * a count, not a time: nothing in the bus waits for a while to see whether more arrives.
 */
import { HOOK_LIMITS } from "@orrery/core";

export const LIFECYCLE_LIMITS = {
  /**
   * Deliveries one subscription holds for a consumer that has not taken them yet. Past it, the
   * subscription stops holding that log's events and reads them from the log once the consumer
   * catches up (`subscription.ts`); for the daemon's own records, which have no log, it records
   * each one it could not hold as lost.
   */
  queue: 1_024,
  /**
   * Runs whose fold the live bus keeps. One more lets the least recently used idle one go; it is
   * folded again from the run's log the next time that run appends.
   */
  runFolds: 256,
  /** Subscriptions on one bus. */
  subscriptions: 64,
  /** Plugin observers of one event. */
  observersPerEvent: 32,
  /** Plugin gates at one gate event: as many as hooks may run there. */
  gatesPerEvent: HOOK_LIMITS.hooksPerGate,
} as const;

export type LifecycleLimits = { readonly [K in keyof typeof LIFECYCLE_LIMITS]: number };
