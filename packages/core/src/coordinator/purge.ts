/**
 * Purging a closed coordinator thread (incubating flag `coordinator`; ADR 0014): every event of
 * its journal becomes a content-free `thread.redacted` event at the same `seq`, `id` and `at`, so
 * the journal stays gap-free and still replays, to the closed thread with nothing in it
 * (`purgedCoordinatorThread`). Only the opening keeps the thread's id and owner, so a purged id is
 * never opened again. Every other event keeps its id, sequence number, time and the type it was, and
 * its writer becomes the daemon that purged it: no person's principal or agent session is left. The
 * shape and timing of the conversation (how many events of each type, and when) do remain. The store rewrites the journal with this (packages/store/src/coordinator-store.ts).
 *
 * A thread whose actions are not all settled is never purged (`coordinatorPurgeBlocker`): an action
 * that may still run, or that ran with no record of what it came to, keeps the journal that will
 * reconcile it. Settled is an allowlist, so a status this code does not know (the action gate's
 * `started`, #2129) blocks until it is added here on purpose.
 */
import { OrreryError } from "../errors.js";
import type { CoordinatorAction, CoordinatorEvent, CoordinatorThread } from "../model/coordinator.js";
import { reduceCoordinatorThread } from "./reduce.js";

/**
 * The action statuses after which nothing more is written for an action: refused (`denied`), timed
 * out before running (`expired`, including an approval that lapsed), withdrawn by a close, or
 * `executed` with its outcome recorded (`ok`, `failed`, or `unknown` for one recovery reconciles by
 * its receipt). Every other status, known or not, blocks a purge.
 *
 * TODO(#2129): the action gate adds `started` (the call was made, no outcome yet). It must stay off
 * this list: a started action is settled only by its `executed` record (outcome `unknown` included).
 */
export const COORDINATOR_SETTLED_ACTION_STATUSES: ReadonlySet<string> = new Set<CoordinatorAction["status"]>([
  "denied",
  "expired",
  "withdrawn",
  "executed",
]);

/**
 * Why `thread` may not be purged now, or `undefined` when it may: it is open, a turn still runs, or
 * an action is not settled (an executed action needs its outcome).
 */
export function coordinatorPurgeBlocker(
  thread: CoordinatorThread,
): { reason: "open" | "turn-running" | "action-unsettled"; actionId?: string } | undefined {
  if (thread.status !== "closed") return { reason: "open" };
  if (thread.runningTurn !== undefined) return { reason: "turn-running" };
  for (const action of Object.values(thread.actions)) {
    const settled =
      COORDINATOR_SETTLED_ACTION_STATUSES.has(action.status) &&
      (action.status !== "executed" || action.outcome !== undefined);
    if (!settled) return { reason: "action-unsettled", actionId: action.id };
  }
  return undefined;
}

/**
 * `events` with every event redacted, or `undefined` when the journal was already purged. Refuses
 * with `COORDINATOR_INVALID` a journal whose thread is not closed, or that still holds an action
 * that is not settled (`coordinatorPurgeBlocker`).
 */
export function purgeCoordinatorEvents(
  events: readonly CoordinatorEvent[],
  purgedAt: string,
): CoordinatorEvent[] | undefined {
  const thread = reduceCoordinatorThread(events).thread;
  if (!thread) throw new OrreryError("COORDINATOR_INVALID", "no thread to purge");
  if (thread.purgedAt !== undefined) return undefined;
  if (thread.status !== "closed")
    throw new OrreryError("COORDINATOR_INVALID", `thread ${thread.id} is open; close it before purging it`, {
      threadId: thread.id,
    });
  const blocked = coordinatorPurgeBlocker(thread);
  if (blocked)
    throw new OrreryError(
      "COORDINATOR_INVALID",
      blocked.actionId !== undefined
        ? `thread ${thread.id} holds action ${blocked.actionId}, which is not settled; it is kept until it is`
        : `thread ${thread.id} cannot be purged yet (${blocked.reason})`,
      { threadId: thread.id, ...blocked },
    );
  return events.map((event): CoordinatorEvent => {
    const { id, seq, at, origin } = event;
    if (event.type === "thread.opened")
      return {
        id,
        seq,
        at,
        origin,
        type: "thread.redacted",
        payload: { was: "thread.opened", threadId: event.payload.threadId, owner: event.payload.owner, purgedAt },
      };
    if (event.type === "thread.redacted") return event;
    // Who wrote it is not needed to replay it, and may name someone other than the owner.
    return {
      id,
      seq,
      at,
      origin: { kind: "daemon" },
      type: "thread.redacted",
      payload: { was: event.type, purgedAt },
    };
  });
}
