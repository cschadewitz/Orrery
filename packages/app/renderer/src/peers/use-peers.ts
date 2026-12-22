/**
 * The Messages tab's data: `peers.participants.list` and `peers.messages.list` for a run, and
 * `peers.messages.get` for the one message open (#377, incubating flag `peer-collaboration`).
 *
 * Neither list polls. Both follow `peers.changed`, which carries the scope's root run rather
 * than the run on screen, so a change anywhere wakes the read and the daemon decides what this
 * run's answer is. At most one read is in flight with one dirty bit for a burst, the pattern
 * `use-artifacts.ts` uses, and what is held stays on screen while a re-read of the same selection
 * is out. A new subscription generation (a reconnect) starts over and reads again, because a
 * change during the outage was never heard.
 */
import { useEffect, useState } from "react";
import type { PeerMessageSummaryView, PeerMessageView, PeerParticipantView, ProtocolError } from "@orrery/protocol";
import { useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";

/**
 * One page: the daemon's own ceiling. The tab reads the first page, and one more each time the
 * person asks for it (`pages`), following the daemon's cursor; every re-read reads them all again
 * from the start, so the list stays one consistent answer in the daemon's order.
 */
export const PEER_MESSAGES_PAGE = 200;

export interface PeerParticipantsState {
  loading: boolean;
  participants: readonly PeerParticipantView[];
  /** When the daemon answered, for "as of" while the connection is not live. */
  observedAt?: string;
  error?: ProtocolError;
}

export interface PeerMessagesState {
  loading: boolean;
  messages: readonly PeerMessageSummaryView[];
  /** There are more than the pages read hold. */
  more: boolean;
  /** How many pages `messages` was read from: fewer than asked for while the next one is read. */
  pages: number;
  error?: ProtocolError;
}

const NO_PARTICIPANTS: readonly PeerParticipantView[] = [];
const NO_MESSAGES: readonly PeerMessageSummaryView[] = [];

/** What a rejected bridge call reads as: the read never completed, so nothing is known from it. */
export function unanswered(cause: unknown): ProtocolError {
  return {
    code: "AGENT_TRANSPORT",
    message: cause instanceof Error && cause.message ? cause.message : "the daemon did not answer",
  };
}

/**
 * Read once, then again on every `peers.changed` and every reconnect. `read` answers with the
 * next state from the current one; a `key` of `undefined` reads nothing.
 *
 * What is held is tagged with the identity it was read for (the key and the subscription
 * generation), and only a state with the current identity is returned: in the render that
 * changes the run, the filter, the message or the connection, the hook already answers
 * `initial`, never the previous selection's rows. A rejected bridge call ends the read like a
 * refusal does (an error, `loading` false), and the next change or reconnect reads again.
 */
function useFollowedRead<S extends { loading: boolean; error?: ProtocolError }>(
  key: string | undefined,
  initial: S,
  read: () => Promise<(current: S) => S>,
  refresh = 0,
): S {
  const stream = useNotifications();
  const generation = useSubscriptionGeneration();
  const identity = key === undefined ? undefined : `${generation}\u0000${key}`;
  const [held, setHeld] = useState<{ identity: string; value: S } | undefined>(undefined);

  useEffect(() => {
    if (identity === undefined) return;
    let live = true;
    let reading = false;
    let dirty = false;
    const settle = (next: (current: S) => S): void => {
      if (!live) return;
      reading = false;
      if (dirty) {
        run();
        return;
      }
      setHeld((prior) => ({ identity, value: next(prior?.identity === identity ? prior.value : initial) }));
    };
    const run = (): void => {
      reading = true;
      dirty = false;
      read().then(settle, (cause: unknown) =>
        settle((current) => ({ ...current, loading: false, error: unanswered(cause) })),
      );
    };
    const off = stream.on("peers.changed", () => {
      dirty = true;
      if (!reading) run();
    });
    run();
    return () => {
      live = false;
      off();
    };
    // `read` and `initial` are rebuilt each render from what `key` is made of; `identity` is the identity.
    // A `refresh` reads again and keeps what is held, since it is the same identity.
  }, [stream, identity, refresh]);

  return held !== undefined && identity !== undefined && held.identity === identity ? held.value : initial;
}

/** The run's participants: who is in its peer groups and how each can be reached. */
export function usePeerParticipants(runId: string | undefined, enabled: boolean): PeerParticipantsState {
  return useFollowedRead<PeerParticipantsState>(
    enabled && runId !== undefined ? runId : undefined,
    { loading: true, participants: NO_PARTICIPANTS },
    async () => {
      const answer = await window.orrery.peers!.participants({ runId: runId! });
      return (current) =>
        answer.ok
          ? { loading: false, participants: answer.result.participants, observedAt: answer.result.observedAt }
          : { ...current, loading: false, error: answer.error };
    },
  );
}

/**
 * The run's messages in the daemon's order, narrowed to one participant if given: the first
 * `pages` pages, read one after another along the daemon's cursor. Asking for more pages keeps
 * what is held on screen until they are read.
 */
export function usePeerMessages(
  runId: string | undefined,
  participantId: string | undefined,
  enabled: boolean,
  pages = 1,
): PeerMessagesState {
  return useFollowedRead<PeerMessagesState>(
    enabled && runId !== undefined ? `${runId}\u0000${participantId ?? ""}` : undefined,
    { loading: true, messages: NO_MESSAGES, more: false, pages: 0 },
    async () => {
      const messages: PeerMessageSummaryView[] = [];
      let cursor: string | undefined;
      let read = 0;
      do {
        const answer = await window.orrery.peers!.messages({
          runId: runId!,
          ...(participantId === undefined ? {} : { participantId }),
          ...(cursor === undefined ? {} : { cursor }),
          limit: PEER_MESSAGES_PAGE,
        });
        if (!answer.ok) {
          const error = answer.error;
          return (current) => ({ ...current, loading: false, error });
        }
        messages.push(...answer.result.messages);
        cursor = answer.result.nextCursor;
        read++;
      } while (cursor !== undefined && read < pages);
      return () => ({ loading: false, messages, more: cursor !== undefined, pages: read });
    },
    pages,
  );
}

export interface PeerMessageState {
  loading: boolean;
  message?: PeerMessageView;
  error?: ProtocolError;
}

/**
 * One message with its body. A message is immutable apart from its deliveries, which follow
 * changes; `refresh` reads again now, after a write of this app's own.
 */
export function usePeerMessage(runId: string, messageId: string | undefined, refresh = 0): PeerMessageState {
  return useFollowedRead<PeerMessageState>(
    messageId === undefined ? undefined : `${runId}\u0000${messageId}`,
    { loading: true },
    async () => {
      const answer = await window.orrery.peers!.message({ runId, messageId: messageId! });
      return (current) =>
        answer.ok
          ? { loading: false, message: answer.result.message }
          : { ...current, loading: false, error: answer.error };
    },
    refresh,
  );
}
