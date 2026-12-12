/**
 * A coordinator read's handoff (#1890): what a read leaves undone until its answer actually reaches
 * the coordinator. A read that leases something durable (a principal participant's inbox claim) does
 * not settle it itself when the gateway gives it a handoff: it defers the settlement here, and the
 * gateway commits it only once the answer has passed every check that could still withhold it (the
 * credential still in force, the result's schema and its size bound), and aborts it on any refusal
 * or failure. So nothing is marked delivered that the coordinator never got.
 */

/** One deferred settlement: `commit` once the answer is handed over, `abort` when it is not. */
export interface ReadSettlement {
  /** The answer reached the coordinator. Throws when it could not be settled (then it was aborted). */
  commit(): Promise<void>;
  /** The answer did not reach the coordinator. Never throws. */
  abort(): Promise<void>;
}

/** What a read sees: where it defers a settlement. */
export interface ReadHandoff {
  defer(settlement: ReadSettlement): void;
}

/** What the gateway holds: the read's deferred settlements, settled once, together. */
export interface ReadHandoffControl extends ReadHandoff {
  /**
   * Commit every deferred settlement, in order. If one throws, the rest are aborted and the error is
   * thrown: the answer must then be withheld.
   */
  commit(): Promise<void>;
  /** Abort every deferred settlement not yet settled. Never throws. Idempotent. */
  abort(): Promise<void>;
}

export function readHandoff(): ReadHandoffControl {
  const pending: ReadSettlement[] = [];
  let settled = false;
  const abortAll = async () => {
    for (const settlement of pending.splice(0)) await settlement.abort().catch(() => undefined);
  };
  return {
    defer(settlement) {
      // A read that defers after the handoff settled (it outlived its call) is given back at once.
      if (settled) void settlement.abort().catch(() => undefined);
      else pending.push(settlement);
    },
    async commit() {
      settled = true;
      while (pending.length) {
        const next = pending.shift()!;
        try {
          await next.commit();
        } catch (error) {
          await abortAll();
          throw error;
        }
      }
    },
    async abort() {
      settled = true;
      await abortAll();
    },
  };
}
