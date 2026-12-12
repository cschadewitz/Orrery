/**
 * The coordinator's new notifications (#1895, protocol 2.91; incubating flag `coordinator`): what
 * it sent with `notify_user` that this person has not seen yet, for the OS notification, Attention
 * and the panel. Read once for the chrome, in `App.tsx`, beside the pending actions.
 *
 * **Found from the summary, read only where there is news.** A thread summary says when its last
 * notification came (`lastNotification`); only a thread whose last one is new is read, one item
 * long from its end, for the notifications the thread view carries whole. A daemon before 2.91
 * sends neither, so nothing is found and nothing is shown. The list is read page by page, newest
 * first, until it ends or the rest is older than the window (`pastWindow`), at most
 * `NOTICE_SCAN_PAGES` pages: a read that stops short says so (`incomplete`), and never takes an
 * unread page for one with no news.
 *
 * **Fenced like the panel** (`use-coordinator.ts`): what one daemon, grant or subscription read is
 * never shown under another, an answer that lands after a move is dropped, and a refusal for want
 * of access lets go of what was found: the list's, all of it; one thread's (refused, or no longer
 * there), that thread's. Only a passing failure keeps what was found before. **Pushed, not polled:** `coordinator.changed` reads again.
 * What is seen is remembered per store (`notices-model.ts`).
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { COORDINATOR_THREADS_LIST_MAX, type CoordinatorThreadSummaryView } from "@orrery/protocol";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { coordinatorSupport } from "./coordinator-model.js";
import {
  markSeen,
  newNotices,
  pastWindow,
  readSeen,
  stillNew,
  threadsWithNews,
  writeSeen,
  type CoordinatorNotice,
  type SeenThrough,
} from "./notices-model.js";
import { accessLost, liveScope, notFound, scopeOf, useTarget } from "./use-coordinator.js";

export interface CoordinatorNotices {
  /** New notifications, oldest first: none while nothing is read here. */
  unseen: readonly CoordinatorNotice[];
  /** The person has seen `threadId` through `seq`: in the panel, or by dismissing it in Attention. */
  seen: (threadId: string, seq: number) => void;
  /**
   * The last read did not reach every thread that could hold news: a page or a thread failed in
   * passing, or the store has more threads than one read covers (`NOTICE_SCAN_PAGES`). What is
   * shown may then be short; it is never taken to mean there is nothing more.
   */
  incomplete: boolean;
  /** Read again now. */
  reload: () => void;
}

const NONE: readonly CoordinatorNotice[] = [];

/** Threads per list page the scan reads: the most one page may return. */
export const NOTICE_SCAN_PAGE = COORDINATOR_THREADS_LIST_MAX;
/** The most list pages one scan reads: past that, it says it fell short. */
export const NOTICE_SCAN_PAGES = 5;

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

  const [foundOf, setFoundOf] = useState<
    { scope: string; notices: readonly CoordinatorNotice[]; incomplete: boolean } | undefined
  >(undefined);
  const foundRef = useRef(foundOf);
  foundRef.current = foundOf;
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (access === undefined || !bridge) return;
    let live = true;
    const at = access;
    const admits = () => live && current.current === at && liveScope() === at;
    void (async () => {
      const now = Date.now();
      const before = foundRef.current?.scope === at ? foundRef.current.notices : NONE;
      // What was found before for a thread this read could not reach, while it is still new.
      const kept = (threadId: string) =>
        before.filter((n) => n.threadId === threadId && stillNew(n, seenRef.current, now));
      const listed: CoordinatorThreadSummaryView[] = [];
      const ids = new Set<string>();
      let incomplete = false;
      let cursor: string | undefined;
      /* Every page, newest first, until the list ends, the rest is too old to hold news, or the
         bound: a store with more threads than that says so rather than calling the rest quiet. */
      for (let page = 0; ; page++) {
        if (page === NOTICE_SCAN_PAGES) {
          incomplete = true;
          break;
        }
        const answer = await bridge.list({ limit: NOTICE_SCAN_PAGE, ...(cursor !== undefined ? { cursor } : {}) });
        if (!admits()) return;
        if (!answer.ok) {
          // Access gone: what was found goes with it. Any other failure keeps it, and says the read fell short.
          if (accessLost(answer.error)) {
            setFoundOf({ scope: at, notices: NONE, incomplete: false });
            return;
          }
          incomplete = true;
          break;
        }
        for (const thread of answer.result.threads)
          if (!ids.has(thread.id)) {
            // A thread updated while this reads moves to the front: it is read once, as first listed.
            ids.add(thread.id);
            listed.push(thread);
          }
        const last = answer.result.threads.at(-1);
        cursor = answer.result.nextCursor;
        if (cursor === undefined || last === undefined || pastWindow(last, now)) break;
      }
      const found: CoordinatorNotice[] = [];
      for (const thread of threadsWithNews(listed, seenRef.current, now)) {
        const read = await bridge.get({ threadId: thread.id, afterSeq: thread.lastSeq, limit: 1 });
        if (!admits()) return;
        if (read.ok) found.push(...newNotices(read.result.thread, seenRef.current, now));
        // Refused, or no longer there for this caller: what it had goes. Only a passing failure
        // keeps it, so it comes and goes with no second alert, and the read says it fell short.
        else if (!accessLost(read.error) && !notFound(read.error)) {
          incomplete = true;
          found.push(...kept(thread.id));
        }
      }
      // A thread on a page this read did not reach keeps what was found for it.
      if (incomplete)
        for (const id of new Set(before.map((n) => n.threadId))) if (!ids.has(id)) found.push(...kept(id));
      setFoundOf({ scope: at, notices: found, incomplete });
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

  const mine = foundOf !== undefined && foundOf.scope === access ? foundOf : undefined;
  const found = mine?.notices ?? NONE;
  const incomplete = mine?.incomplete ?? false;
  const reload = useCallback(() => setAttempt((n) => n + 1), []);
  const unseen = useMemo(() => {
    const left = found.filter((n) => n.notification.seq > (seen[n.threadId] ?? -1));
    return left.length === found.length ? found : left;
  }, [found, seen]);

  return useMemo(() => ({ unseen, seen: markRead, incomplete, reload }), [unseen, markRead, incomplete, reload]);
}
