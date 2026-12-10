/**
 * Purging a closed coordinator thread (incubating flag `coordinator`; ADR 0014): every event of
 * its journal becomes a content-free `thread.redacted` event at the same `seq`, `id` and `at`, so
 * the journal stays gap-free and still replays, to the closed thread with nothing in it
 * (`purgedCoordinatorThread`). Only the opening keeps the thread's id and owner, so a purged id is
 * never opened again. Every other event keeps its id, sequence number, time and the type it was, and
 * its writer becomes the daemon that purged it: no person's principal or agent session is left. The
 * shape and timing of the conversation (how many events of each type, and when) do remain. The store rewrites the journal with this (packages/store/src/coordinator-store.ts).
 */
import { OrreryError } from "../errors.js";
import type { CoordinatorEvent } from "../model/coordinator.js";
import { reduceCoordinatorThread } from "./reduce.js";

/**
 * `events` with every event redacted, or `undefined` when the journal was already purged. Refuses
 * with `COORDINATOR_INVALID` a journal whose thread is not closed.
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
