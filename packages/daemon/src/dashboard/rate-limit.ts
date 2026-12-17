/**
 * The dashboard's read limit (#2005): a token bucket for each caller, in memory.
 *
 * A caller is a credential or a browser session. Each holds up to
 * `DASHBOARD_READS_PER_MINUTE` reads and earns them back evenly over a minute, so a page that
 * polls steadily is never refused and one that loops is, without a timer and without a count of
 * what anyone read. Callers do not share a bucket: one that spends its own leaves every other as
 * it was.
 *
 * The buckets are not written anywhere. A restart gives every caller a full one, which is the
 * safe direction for a limit whose job is to bound load on this process.
 */
import { DASHBOARD_RATE_WINDOW_MS, DASHBOARD_READS_PER_MINUTE } from "@orrery/protocol";

/** Callers whose bucket is kept. Past it, a bucket that has refilled goes first, then the oldest. */
const KEPT = 1024;

export class ReadLimiter {
  /** Each caller's credit in milliseconds of the window: a read costs `costMs`, and time earns it back. */
  private readonly buckets = new Map<string, { creditMs: number; at: number }>();
  private readonly costMs: number;

  constructor(
    /** A monotonic clock in milliseconds. */
    private readonly monotonicMs: () => number,
    capacity: number = DASHBOARD_READS_PER_MINUTE,
    private readonly windowMs: number = DASHBOARD_RATE_WINDOW_MS,
  ) {
    this.costMs = windowMs / capacity;
  }

  /**
   * Spend one read of `key`'s. `undefined` when it had one; otherwise the milliseconds until it
   * next will, and nothing is spent.
   */
  take(key: string): number | undefined {
    const now = this.monotonicMs();
    const held = this.buckets.get(key);
    const creditMs = held ? Math.min(this.windowMs, held.creditMs + Math.max(0, now - held.at)) : this.windowMs;
    if (creditMs < this.costMs) {
      this.buckets.set(key, { creditMs, at: now });
      return Math.ceil(this.costMs - creditMs);
    }
    // Re-inserted, so the map's order is the order callers last read in.
    this.buckets.delete(key);
    this.buckets.set(key, { creditMs: creditMs - this.costMs, at: now });
    if (this.buckets.size > KEPT) this.forget(now);
    return undefined;
  }

  private forget(now: number): void {
    // A caller that has rested a whole window has a full bucket again: forgetting it changes nothing.
    for (const [key, bucket] of this.buckets) if (now - bucket.at >= this.windowMs) this.buckets.delete(key);
    for (const key of this.buckets.keys()) {
      if (this.buckets.size <= KEPT) break;
      this.buckets.delete(key);
    }
  }
}
