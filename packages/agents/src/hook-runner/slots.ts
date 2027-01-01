/**
 * Hooks (#1935, experimental flag `hooks`; docs/hooks.md "Durability, concurrency and limits"): the
 * daemon-wide limit on command hook processes running at once, `hooks.limits.maxConcurrent`. The
 * daemon makes one and gives it to every run; a run waits for a slot, and the wait spends that run's
 * own timeout (its signal aborts the wait).
 *
 * A hook at a gate event holds up the run that waits for its answer, and an answer that comes too
 * late is a refusal. So hooks that only observe never have every slot (#2681): `hookSlotsForGates`
 * of them are kept for gates, and a free slot goes to a waiting gate hook first. Within each
 * kind it is first-come first-served. A limit of 1 has nothing to keep: there a gate hook only goes first.
 */
import { isHookGateEvent, type HookEventName } from "@orrery/core";

/** How many of `limit` slots hooks that only observe never take: a quarter, and one at least. */
export function hookSlotsForGates(limit: number): number {
  return limit === 1 ? 0 : Math.max(1, Math.floor(limit / 4));
}

export interface HookProcessSlots {
  readonly limit: number;
  /** Slots held now. */
  readonly running: number;
  /** Runs waiting for one. */
  readonly waiting: number;
  /** A slot for a hook at `event`, as the function that gives it back (safe to call more than once). Rejects on abort. */
  acquire(signal: AbortSignal, event: HookEventName): Promise<() => void>;
}

interface Waiting {
  readonly grant: () => void;
  readonly signal: AbortSignal;
  readonly onAbort: () => void;
}

export function hookProcessSlots(limit: number): HookProcessSlots {
  if (!Number.isInteger(limit) || limit < 1) throw new RangeError("maxConcurrent is a whole number, at least 1");
  const gate = { running: 0, most: limit, queue: [] as Waiting[] };
  const observe = { running: 0, most: limit - hookSlotsForGates(limit), queue: [] as Waiting[] };
  type Kind = typeof gate;
  const free = (kind: Kind) => gate.running + observe.running < limit && kind.running < kind.most;

  const take = (kind: Kind) => {
    kind.running++;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      kind.running--;
      // One slot came free, so one waiting run at most may start.
      const next = [gate, observe].find((waiting) => waiting.queue.length > 0 && free(waiting))?.queue.shift();
      if (!next) return;
      next.signal.removeEventListener("abort", next.onAbort);
      next.grant();
    };
  };

  return {
    limit,
    get running() {
      return gate.running + observe.running;
    },
    get waiting() {
      return gate.queue.length + observe.queue.length;
    },
    acquire(signal, event) {
      if (signal.aborted) return Promise.reject(signal.reason as Error);
      const kind = isHookGateEvent(event) ? gate : observe;
      if (free(kind)) return Promise.resolve(take(kind));
      return new Promise((resolve, reject) => {
        const entry: Waiting = {
          grant: () => resolve(take(kind)),
          signal,
          onAbort: () => {
            const at = kind.queue.indexOf(entry);
            if (at >= 0) kind.queue.splice(at, 1);
            reject(signal.reason as Error);
          },
        };
        kind.queue.push(entry);
        signal.addEventListener("abort", entry.onAbort, { once: true });
      });
    },
  };
}
