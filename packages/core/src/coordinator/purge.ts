/**
 * Purging a closed coordinator thread (incubating flag `coordinator`; ADR 0013): every event of
 * its journal becomes a content-free `thread.redacted` event at the same `seq`, `id` and `at`, so
 * the journal stays gap-free and still replays, to the closed thread with nothing in it
 * (`purgedCoordinatorThread`). Only the opening keeps the thread's id and owner, so a purged id is
 * never opened again. The store rewrites the journal with this (packages/store/src/coordinator-store.ts).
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
    // An agent's own id is not content, but nothing replays it: keep only the kind of writer.
    return {
      id,
      seq,
      at,
      origin: origin.kind === "agent" ? { kind: "agent" } : origin,
      type: "thread.redacted",
      payload: { was: event.type, purgedAt },
    };
  });
}
