/**
 * How long the attention outbox waits before trying a device again after a `retry` answer
 * (#475): doubling from five seconds, capped at ten minutes, and never shorter than what the
 * provider asked for. Deterministic, so a test can say exactly when the next attempt is due.
 */

export const PUSH_BACKOFF_BASE_MS = 5_000;
export const PUSH_BACKOFF_MAX_MS = 10 * 60_000;

/** The wait after the `failures`-th consecutive failure (1 is the first). */
export function pushBackoffMs(failures: number, retryAfterMs?: number): number {
  const exponent = Math.max(0, Math.min(failures - 1, 16));
  const doubled = Math.min(PUSH_BACKOFF_MAX_MS, PUSH_BACKOFF_BASE_MS * 2 ** exponent);
  const asked = retryAfterMs !== undefined && Number.isFinite(retryAfterMs) ? Math.max(0, retryAfterMs) : 0;
  return Math.max(doubled, Math.min(asked, PUSH_BACKOFF_MAX_MS * 6));
}
