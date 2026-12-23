/**
 * A call's write fence (#1855; experimental flag `peer-collaboration`): authority that must still hold
 * at the durable write itself, not only when the call started or when its answer is released.
 *
 * A route that runs a peer tool call on someone's authority (the stdio shim's session token, and
 * the turn it was captured in) runs the call inside `withPeerWriteFence`. `JournalPeerService`
 * then checks the fence under the journal's lock, beside the run's lease fence, just before every
 * event the call causes is written. A fence that throws refuses the write: nothing is appended,
 * even when the call passed every check before it and its write was already queued.
 *
 * What a write sets off that is not the call's own (change listeners, waiters woken in other
 * sessions) runs `outsidePeerWriteFence`, so another participant's work is never held to this
 * call's authority.
 */
import { AsyncLocalStorage } from "node:async_hooks";

const current = new AsyncLocalStorage<() => void>();

/**
 * Run `fn` with `fence` checked under the journal's lock before every peer event it causes to be
 * written. `fence` throws to refuse. Nested fences all hold.
 */
export function withPeerWriteFence<T>(fence: () => void, fn: () => Promise<T>): Promise<T> {
  const outer = current.getStore();
  const both = outer
    ? () => {
        outer();
        fence();
      }
    : fence;
  return current.run(both, fn);
}

/** The fence of the call this code runs for, if any. */
export function peerWriteFence(): (() => void) | undefined {
  return current.getStore();
}

/** Run `fn` outside any call's fence: for work a write sets off that is not that call's own. */
export function outsidePeerWriteFence<T>(fn: () => T): T {
  return current.exit(fn);
}
