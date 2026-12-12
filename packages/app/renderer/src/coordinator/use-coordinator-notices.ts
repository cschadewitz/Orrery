/**
 * The coordinator's new notifications (#1895, protocol 2.91; incubating flag `coordinator`): what
 * it sent with `notify_user` that this person has not seen yet, for the OS notification, Attention
 * and the panel. Read once for the chrome, in `App.tsx`, beside the pending actions.
 *
 * **Found from the summary, read only where there is news.** A thread summary says when its last
 * notification came (`lastNotification`); only a thread whose last one is new is read, one item
 * long from its end, for the notifications the thread view carries whole. A daemon before 2.91
 * sends neither, so nothing is found and nothing is shown.
 *
 * **Fenced like the panel** (`use-coordinator.ts`): what one daemon, grant or subscription read is
 * never shown under another, an answer that lands after a move is dropped, and a refusal for want
 * of access lets go of what was found. **Pushed, not polled:** `coordinator.changed` reads again.
 * What is seen is remembered per store (`notices-model.ts`).
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { coordinatorSupport } from "./coordinator-model.js";
import {
  markSeen,
  newNotices,
  readSeen,
  threadsWithNews,
  writeSeen,
  type CoordinatorNotice,
  type SeenThrough,
} from "./notices-model.js";
import { accessLost, liveScope, scopeOf, THREADS_SHOWN, useTarget } from "./use-coordinator.js";

export interface CoordinatorNotices {
  /** New notifications, oldest first: none while nothing is read here. */
  unseen: readonly CoordinatorNotice[];
  /** The person has seen `threadId` through `seq`: in the panel, or by dismissing it in Attention. */
  seen: (threadId: string, seq: number) => void;
}

const NONE: readonly CoordinatorNotice[] = [];

/** The renderer's own storage, when it has one it may use. */
function storage(): Storage | undefined {
  try {
    return window.localStorage;
  } catch {
    return undefined;
  }
}

export function useCoordinatorNotices(): CoordinatorNotices {
  const connection = useConnection();
  const generation = useSubscriptionGeneration();
  const authority = useAuthority();
  const stream = useNotifications();
  const { epoch, identity } = useTarget();
  const workspaceId = identity?.workspaceId;
  const bridge = window.orrery.coordinator;
  const support = useMemo(() => coordinatorSupport(connection.methods), [connection.methods]);
  const access = support.read && bridge !== undefined ? scopeOf(epoch, authority, generation) : undefined;
  const current = useRef(access);
  current.current = access;

  /* What this store's person has seen: read when the store is known, kept in step as they see more. */
  const [seenOf, setSeenOf] = useState<{ store: string | undefined; seen: SeenThrough }>(() => ({
    store: workspaceId,
    seen: readSeen(storage(), workspaceId),
  }));
  const seen = seenOf.store === workspaceId ? seenOf.seen : readSeen(storage(), workspaceId);
  const seenRef = useRef(seen);
  seenRef.current = seen;
  useEffect(() => {
    setSeenOf((was) =>
      was.store === workspaceId ? was : { store: workspaceId, seen: readSeen(storage(), workspaceId) },
    );
  }, [workspaceId]);

  const [foundOf, setFoundOf] = useState<{ scope: string; notices: readonly CoordinatorNotice[] } | undefined>(
    undefined,
  );
  const foundRef = useRef(foundOf);
  foundRef.current = foundOf;
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (access === undefined || !bridge) return;
    let live = true;
    const at = access;
    const admits = () => live && current.current === at && liveScope() === at;
    void (async () => {
      const listed = await bridge.list({ limit: THREADS_SHOWN });
      if (!admits()) return;
      if (!listed.ok) {
        // Access gone: what was found goes with it. Any other failure keeps it until the next read.
        if (accessLost(listed.error)) setFoundOf({ scope: at, notices: NONE });
        return;
      }
      const now = Date.now();
      const found: CoordinatorNotice[] = [];
      for (const thread of threadsWithNews(listed.result.threads, seenRef.current, now)) {
        const read = await bridge.get({ threadId: thread.id, afterSeq: thread.lastSeq, limit: 1 });
        if (!admits()) return;
        if (read.ok) found.push(...newNotices(read.result.thread, seenRef.current, now));
        // A passing failure keeps what this thread had: it comes and goes with no second alert.
        else
          found.push(
            ...(foundRef.current?.scope === at ? foundRef.current.notices : NONE).filter(
              (n) => n.threadId === thread.id,
            ),
          );
      }
      setFoundOf({ scope: at, notices: found });
    })();
    return () => {
      live = false;
    };
  }, [access, bridge, attempt]);

  useEffect(() => {
    if (access === undefined) return;
    const bound = access;
    return stream.on("coordinator.changed", () => {
      if (current.current === bound && liveScope() === bound) setAttempt((n) => n + 1);
    });
  }, [access, stream]);

  const markRead = useCallback(
    (threadId: string, seq: number) => {
      setSeenOf((was) => {
        const base = was.store === workspaceId ? was.seen : readSeen(storage(), workspaceId);
        const next = markSeen(base, threadId, seq);
        if (next !== base) writeSeen(storage(), workspaceId, next);
        return next === was.seen && was.store === workspaceId ? was : { store: workspaceId, seen: next };
      });
    },
    [workspaceId],
  );

  const found = foundOf !== undefined && foundOf.scope === access ? foundOf.notices : NONE;
  const unseen = useMemo(() => {
    const left = found.filter((n) => n.notification.seq > (seen[n.threadId] ?? -1));
    return left.length === found.length ? found : left;
  }, [found, seen]);

  return useMemo(() => ({ unseen, seen: markRead }), [unseen, markRead]);
}
