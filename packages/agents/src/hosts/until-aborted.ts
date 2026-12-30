/**
 * Stop waiting for host work when a signal aborts (#2535). The work itself is told by its own means,
 * where it has one; this makes sure the caller is not held by work that cannot be told.
 */
export async function untilAborted<T>(signal: AbortSignal | undefined, work: () => Promise<T>): Promise<T> {
  if (!signal) return work();
  signal.throwIfAborted();
  let stop!: () => void;
  const aborted = new Promise<never>((_, reject) => {
    stop = () => reject(signal.reason as Error);
    signal.addEventListener("abort", stop, { once: true });
  });
  try {
    // `race` observes both, so the one that loses is never an unhandled rejection.
    return await Promise.race([work(), aborted]);
  } finally {
    signal.removeEventListener("abort", stop);
  }
}
