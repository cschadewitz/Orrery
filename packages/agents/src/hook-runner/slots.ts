/**
 * Hooks (#1935, experimental flag `hooks`; docs/hooks.md "Durability, concurrency and limits"): the
 * daemon-wide limit on command hook processes running at once, `hooks.limits.maxConcurrent`. The
 * daemon makes one and gives it to every run; a run waits for a slot first-come first-served, and
 * the wait spends that run's own timeout (its signal aborts the wait).
 */

export interface HookProcessSlots {
  readonly limit: number;
  /** Slots held now. */
  readonly running: number;
  /** Runs waiting for one. */
  readonly waiting: number;
  /** A slot, as the function that gives it back (safe to call more than once). Rejects on abort. */
  acquire(signal: AbortSignal): Promise<() => void>;
}

export function hookProcessSlots(limit: number): HookProcessSlots {
  if (!Number.isInteger(limit) || limit < 1) throw new RangeError("maxConcurrent is a whole number, at least 1");
  let running = 0;
  const queue: { grant: () => void; signal: AbortSignal; onAbort: () => void }[] = [];

  const releaser = () => {
    let released = false;
    return () => {
      if (released) return;
      released = true;
      running--;
      const next = queue.shift();
      if (next) {
        next.signal.removeEventListener("abort", next.onAbort);
        running++;
        next.grant();
      }
    };
  };

  return {
    limit,
    get running() {
      return running;
    },
    get waiting() {
      return queue.length;
    },
    acquire(signal) {
      if (signal.aborted) return Promise.reject(signal.reason as Error);
      if (running < limit) {
        running++;
        return Promise.resolve(releaser());
      }
      return new Promise((resolve, reject) => {
        const entry = {
          grant: () => resolve(releaser()),
          signal,
          onAbort: () => {
            const at = queue.indexOf(entry);
            if (at >= 0) queue.splice(at, 1);
            reject(signal.reason as Error);
          },
        };
        queue.push(entry);
        signal.addEventListener("abort", entry.onAbort, { once: true });
      });
    },
  };
}
