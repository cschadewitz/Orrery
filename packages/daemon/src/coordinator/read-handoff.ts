/**
 * A coordinator read's handoff (#1890): what a read leaves undone until its answer actually reaches
 * the coordinator. A read that leases something durable (a principal participant's inbox claim) does
 * not settle it itself when the gateway gives it a handoff: it defers the settlement here.
 *
 * The contract. The gateway aborts the handoff on any refusal or failure of its own (the credential
 * no longer in force, the result's schema or size bound) and otherwise returns it unsettled with the
 * answer (`GatewayAnswer.handoff`): the gateway is not the delivery boundary. The coordinator service
 * owns it from there: it commits it only once the result is journaled and has passed the last turn,
 * session and authority check, immediately before handing it to the session, and aborts it on every
 * path that withholds the result (a commit that fails aborts the rest and withholds it too). So
 * nothing is marked delivered that the coordinator never got. If the daemon goes away in between, the
 * handoff is lost with it and nothing is committed: the leased claim lapses at its deadline as
 * possibly seen, and the same messages (same ids) answer a later read flagged `redelivery`.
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
