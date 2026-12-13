/**
 * The per-principal limit on `ui.data.query` (#1968): a token bucket, 60 calls a minute by
 * default (`UI_DATA_LIMITS.callsPerMinute`). The daemon has no general request limiter, and a
 * view is the one place a stored document decides how many reads a refresh costs, so the bucket
 * lives here.
 *
 * A bucket starts full, so a person opening a view is never refused, and refills evenly, so a
 * refresh storm settles at one call a second. It is keyed by principal: every credential of one
 * person shares a bucket, and one person's storm never spends another's.
 */
import { UI_DATA_LIMITS } from "@orrery/protocol";

interface Bucket {
  tokens: number;
  at: number;
}

/** Buckets kept before the full ones (principals who have not called in a minute) are dropped. */
const SWEEP_AT = 1024;

export interface UiDataRateLimitOptions {
  /** Calls a principal may make in a minute, and the most it may make at once. */
  callsPerMinute?: number;
  /** Milliseconds; the daemon's clock by default. */
  now?: () => number;
}

export class UiDataRateLimiter {
  private readonly capacity: number;
  private readonly now: () => number;
  private readonly buckets = new Map<string, Bucket>();

  constructor(options: UiDataRateLimitOptions = {}) {
    this.capacity = Math.max(1, Math.floor(options.callsPerMinute ?? UI_DATA_LIMITS.callsPerMinute));
    this.now = options.now ?? Date.now;
  }

  /** Milliseconds one token takes to come back. */
  private get interval(): number {
    return 60_000 / this.capacity;
  }

  /**
   * Spend one call of `principalId`'s. `undefined` when it had one; otherwise how many
   * milliseconds until it will, and nothing is spent.
   */
  take(principalId: string): { retryAfterMs: number } | undefined {
    const now = this.now();
    let bucket = this.buckets.get(principalId);
    if (!bucket) {
      if (this.buckets.size >= SWEEP_AT) this.sweep(now);
      bucket = { tokens: this.capacity, at: now };
      this.buckets.set(principalId, bucket);
    } else {
      // A clock that stepped back refills nothing, and never takes tokens away.
      const elapsed = Math.max(0, now - bucket.at);
      bucket.tokens = Math.min(this.capacity, bucket.tokens + elapsed / this.interval);
      bucket.at = now;
    }
    if (bucket.tokens < 1) return { retryAfterMs: Math.max(1, Math.ceil((1 - bucket.tokens) * this.interval)) };
    bucket.tokens -= 1;
    return undefined;
  }

  /** Forget every bucket that would be full by `now`: forgetting it changes no answer. */
  private sweep(now: number): void {
    for (const [principalId, bucket] of this.buckets)
      if (bucket.tokens + Math.max(0, now - bucket.at) / this.interval >= this.capacity)
        this.buckets.delete(principalId);
  }
}
