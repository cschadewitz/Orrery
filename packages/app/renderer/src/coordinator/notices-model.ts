/**
 * The coordinator's notifications as things that want a person (#1895, protocol 2.91; incubating
 * flag `coordinator`), kept plain so it has a plain test: which of a thread's `notify_user`
 * notifications are new to this person, what the OS notification says of them, and where the app
 * remembers which it has shown.
 *
 * - **New is unseen and recent.** A notification is new until the person has seen its thread in the
 *   panel, or dismissed it in Attention, and for `NOTICE_WINDOW_MS` after it was sent: one sent while
 *   the app was closed is new when it opens, one from last week is not.
 * - **Seen is remembered per daemon.** By the store's verified id, in the renderer's own storage, as
 *   the highest sequence number seen in each thread. With no verified id nothing is written down: the
 *   app remembers for as long as it runs, and never applies one store's memory to another.
 * - **The app's words, never the agent's, in an OS notification** (`main/alerts.ts`): the agent's
 *   title and body are drawn inert in the app; the notification says only that one came, and where.
 */
import type {
  CoordinatorNotificationView,
  CoordinatorThreadSummaryView,
  CoordinatorThreadView,
} from "@orrery/protocol";
import type { AlertItem } from "../../../src/bridge.js";
import { threadName } from "./coordinator-model.js";

/** How long a notification is new for when its thread is not seen: the longest a watch lasts. */
export const NOTICE_WINDOW_MS = 24 * 60 * 60 * 1000;

/** One new notification and the thread it came in. */
export interface CoordinatorNotice {
  threadId: string;
  threadName: string;
  notification: CoordinatorNotificationView;
}

/** The highest sequence number seen, per thread. */
export type SeenThrough = Readonly<Record<string, number>>;

const recent = (at: string, now: number): boolean => {
  const when = Date.parse(at);
  return Number.isFinite(when) && now - when < NOTICE_WINDOW_MS;
};

/** The threads whose latest notification is new: the only ones worth reading. */
export function threadsWithNews(
  threads: readonly CoordinatorThreadSummaryView[],
  seen: SeenThrough,
  now: number,
): CoordinatorThreadSummaryView[] {
  return threads.filter(
    (t) =>
      t.lastNotification !== undefined &&
      t.lastNotification.seq > (seen[t.id] ?? -1) &&
      recent(t.lastNotification.at, now),
  );
}

/**
 * Whether every thread listed after `thread` is too old to hold a new notification: the list is
 * newest `updatedAt` first, and every journalled event, a notification included, moves a thread's
 * `updatedAt` to its own time, so a thread last updated before the window has no recent
 * notification, and neither has any thread after it. An `updatedAt` that does not parse says
 * nothing: the scan reads on.
 */
export function pastWindow(thread: Pick<CoordinatorThreadSummaryView, "updatedAt">, now: number): boolean {
  const when = Date.parse(thread.updatedAt);
  return Number.isFinite(when) && now - when >= NOTICE_WINDOW_MS;
}

/** Whether a notice found earlier is still new: unseen, and inside the window. */
export const stillNew = (notice: CoordinatorNotice, seen: SeenThrough, now: number): boolean =>
  notice.notification.seq > (seen[notice.threadId] ?? -1) && recent(notice.notification.at, now);

/** A thread's new notifications, oldest first. */
export function newNotices(
  thread: Pick<CoordinatorThreadView, "id" | "title" | "notifications">,
  seen: SeenThrough,
  now: number,
): CoordinatorNotice[] {
  return (thread.notifications ?? [])
    .filter((n) => n.seq > (seen[thread.id] ?? -1) && recent(n.at, now))
    .map((notification) => ({ threadId: thread.id, threadName: threadName(thread), notification }));
}

/** The alert key of a notification: its own namespace, by its thread and sequence number. */
export const noticeAlertId = (notice: CoordinatorNotice): string =>
  `coordinator-notice:${notice.threadId}:${notice.notification.seq}`;

/** What the main process notifies from: one item per new notification, in the app's words. */
export function noticeAlertItems(notices: readonly CoordinatorNotice[]): AlertItem[] {
  return notices.map((notice) => ({
    id: noticeAlertId(notice),
    tier: "notice",
    title: "The coordinator sent you a notification",
    body: `In ${notice.threadName}`,
    coordinator: { threadId: notice.threadId },
    since: notice.notification.at,
  }));
}

/** Mark `threadId` seen through `seq`: never backwards. */
export function markSeen(seen: SeenThrough, threadId: string, seq: number): SeenThrough {
  if ((seen[threadId] ?? -1) >= seq) return seen;
  // Moved to the end: the most recently marked are the ones `writeSeen` keeps.
  const { [threadId]: _was, ...rest } = seen;
  return { ...rest, [threadId]: seq };
}

/** The most threads remembered per store: the most recently marked are kept. */
export const SEEN_THREADS_MAX = 500;

const storageKey = (workspaceId: string) => `orrery.coordinator.noticesSeen.${workspaceId}`;

/** What was written down for `workspaceId`, or nothing when there is none or it is not ours. */
export function readSeen(storage: Pick<Storage, "getItem"> | undefined, workspaceId: string | undefined): SeenThrough {
  if (storage === undefined || workspaceId === undefined) return {};
  try {
    const parsed: unknown = JSON.parse(storage.getItem(storageKey(workspaceId)) ?? "{}");
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const out: Record<string, number> = {};
    for (const [id, seq] of Object.entries(parsed))
      if (typeof seq === "number" && Number.isInteger(seq) && seq >= 0) out[id] = seq;
    return out;
  } catch {
    return {};
  }
}

/** Write `seen` down for `workspaceId`, keeping the latest `SEEN_THREADS_MAX` threads. Never throws. */
export function writeSeen(
  storage: Pick<Storage, "setItem"> | undefined,
  workspaceId: string | undefined,
  seen: SeenThrough,
): void {
  if (storage === undefined || workspaceId === undefined) return;
  const kept = Object.entries(seen).slice(-SEEN_THREADS_MAX);
  try {
    storage.setItem(storageKey(workspaceId), JSON.stringify(Object.fromEntries(kept)));
  } catch {
    // Storage full or unavailable: the app remembers for as long as it runs.
  }
}
