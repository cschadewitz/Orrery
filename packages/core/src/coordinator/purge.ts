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
 * reconcile it. Settled is an allowlist, so a status this code does not know blocks until it is
 * added here on purpose. The action gate (#1885, #2129) records a started call as `approved` with a
 * `startedAt` (`action.started`) until its `action.executed` lands, so a started call blocks. An action `executed` with outcome
 * `unknown` is terminal for retries (it is never made again) but is not reconciled: the journal holds
 * the only evidence of it (tool, effect, args digest, receipt, approver, times) that an operator
 * reconciles it from, so its thread is kept too (`action-unreconciled`). Nothing records a
 * reconciliation yet, so such a thread stays until an event that does is added and this check learns
 * it; keeping it is the fail-closed side.
 */
import { OrreryError } from "../errors.js";
import type { CoordinatorAction, CoordinatorEvent, CoordinatorThread } from "../model/coordinator.js";
import { reduceCoordinatorThread } from "./reduce.js";

/**
 * The action statuses after which nothing more is written for an action: refused (`denied`), timed
 * out before running (`expired`, including an approval that lapsed), withdrawn by a close, or
 * `executed` with its outcome recorded (a `failed` call refused before dispatch, `attempted: false`,
 * included). Every other status, known or not, blocks a purge, `approved` among them, so an approved
 * call that started (`action.started`) and has no `action.executed` yet blocks; so does an
 * `executed` action whose outcome is `unknown` (`COORDINATOR_UNRECONCILED_ACTION_OUTCOMES`), which
 * is settled for retries but not reconciled. An approval that lapsed at `executeBy` is `expired`
 * (with `lapsedAt`): settled.
 *
 * A started call must never be added here: it is settled only by its `executed` record (outcome
 * `unknown` included).
 */
export const COORDINATOR_SETTLED_ACTION_STATUSES: ReadonlySet<string> = new Set<CoordinatorAction["status"]>([
  "denied",
  "expired",
  "withdrawn",
  "executed",
]);

/**
 * Executed outcomes that keep a thread: the call was made and what it did is not known. The journal
 * is the evidence an operator reconciles it from, so a purge waits for a reconciliation (none is
 * recorded yet, so it waits indefinitely).
 */
export const COORDINATOR_UNRECONCILED_ACTION_OUTCOMES: ReadonlySet<string> = new Set<
  NonNullable<CoordinatorAction["outcome"]>
>(["unknown"]);

export type CoordinatorPurgeBlocker = {
  reason: "open" | "turn-running" | "action-unsettled" | "action-unreconciled";
  actionId?: string;
};

/**
 * Why `thread` may not be purged now, or `undefined` when it may: it is open, a turn still runs, an
 * action is not settled (an executed action needs its outcome), or an action executed with an
 * `unknown` outcome that has not been reconciled.
 */
export function coordinatorPurgeBlocker(thread: CoordinatorThread): CoordinatorPurgeBlocker | undefined {
  if (thread.status !== "closed") return { reason: "open" };
  if (thread.runningTurn !== undefined) return { reason: "turn-running" };
  for (const action of Object.values(thread.actions)) {
    const settled =
      COORDINATOR_SETTLED_ACTION_STATUSES.has(action.status) &&
      (action.status !== "executed" || action.outcome !== undefined);
    if (!settled) return { reason: "action-unsettled", actionId: action.id };
    if (action.status === "executed" && COORDINATOR_UNRECONCILED_ACTION_OUTCOMES.has(action.outcome!))
      return { reason: "action-unreconciled", actionId: action.id };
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
      blocked.reason === "action-unreconciled"
        ? `thread ${thread.id} holds action ${blocked.actionId}, which ran with an unknown outcome; it is kept until that is reconciled`
        : blocked.actionId !== undefined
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
