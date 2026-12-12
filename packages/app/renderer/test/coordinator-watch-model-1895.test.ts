/**
 * Watches and notifications on the coordinator thread view, as arithmetic (#1895, protocol 2.91):
 * a watch drawn by its run and conditions with where it stands and why, a notification placed in
 * the conversation, which notifications are new, what the OS notification says of them, and how
 * what was seen is remembered.
 */
import { describe, expect, it } from "vitest";
import type { CoordinatorThreadSummaryView, CoordinatorThreadView, CoordinatorWatchView } from "@orrery/protocol";
import {
  mergeThreadPage,
  noticeLink,
  transcript,
  untilWords,
  watchRows,
} from "../src/coordinator/coordinator-model.js";
import {
  NOTICE_WINDOW_MS,
  SEEN_THREADS_MAX,
  markSeen,
  newNotices,
  noticeAlertId,
  noticeAlertItems,
  pastWindow,
  readSeen,
  stillNew,
  threadsWithNews,
  writeSeen,
} from "../src/coordinator/notices-model.js";

const AT = "2026-12-10T09:00:00.000Z";
const LATER = "2026-12-10T09:00:05.000Z";
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const RUN = "run_01M4M8A1WDAQMMX98Q6KJH7X8P";
const STEP = "step_01M4M899NFEG7WR79H3HC6SE2Q";
const NOW = Date.parse(AT) + 60_000;

const thread = (over: Partial<CoordinatorThreadView> = {}): CoordinatorThreadView => ({
  id: THREAD,
  owner: "casey",
  status: "open",
  openedAt: AT,
  updatedAt: AT,
  messageCount: 0,
  pendingActions: 0,
  lastSeq: 0,
  messages: [],
  turns: [],
  toolCalls: [],
  actions: [],
  ...over,
});

const watch = (over: Partial<CoordinatorWatchView> = {}): CoordinatorWatchView => ({
  id: "wch_1",
  runId: RUN,
  until: ["finished"],
  setAt: AT,
  expiresAt: "2026-12-11T09:00:00.000Z",
  state: "armed",
  maxFires: 50,
  fireCount: 0,
  fires: [],
  ...over,
});

describe("a watch, as the thread view draws it", () => {
  it("says what it waits for in plain words, in the order asked", () => {
    expect(untilWords(["finished"])).toBe("until it finishes");
    expect(untilWords(["needs-attention", "finished"])).toBe("until it needs attention or finishes");
    expect(untilWords(["finished", "needs-attention", "step-change"])).toBe(
      "until it finishes, needs attention or changes step",
    );
  });

  it("is drawn by its run, offers a cancel only while armed in an open thread the daemon takes it for", () => {
    const [armed] = watchRows(thread({ watches: [watch()] }), true);
    expect(armed).toMatchObject({
      watchId: "wch_1",
      run: { id: RUN, kind: "run", url: expect.stringContaining(RUN) },
      until: "until it finishes",
      word: "Armed",
      atLabel: "until",
      at: "2026-12-11T09:00:00.000Z",
      cancellable: true,
    });
    expect(armed!.why).toBeUndefined();
    expect(armed!.fires).toBeUndefined();
    expect(watchRows(thread({ watches: [watch()] }), false)[0]!.cancellable).toBe(false);
    expect(watchRows(thread({ status: "closed", watches: [watch()] }), true)[0]!.cancellable).toBe(false);
    expect(watchRows(thread(), true)).toEqual([]);
  });

  it("says why it ended and what came of its last fire", () => {
    const ended = (over: Partial<CoordinatorWatchView>) =>
      watchRows(thread({ watches: [watch({ endedAt: LATER, ...over })] }), true)[0]!;
    const fire = {
      id: "fire_1",
      at: LATER,
      condition: "finished" as const,
      event: "run.completed",
      detail: "success",
      state: "told" as const,
    };
    expect(ended({ state: "fired", endReason: "run-finished", fireCount: 1, fires: [fire] })).toMatchObject({
      word: "Fired",
      atLabel: "ended",
      at: LATER,
      fires: expect.stringMatching(/^1\sfire; last: run\.completed \(success\), the coordinator was told$/),
      cancellable: false,
    });
    expect(ended({ state: "fired", endReason: "run-finished" }).why).toBeUndefined();
    expect(ended({ state: "ended", endReason: "run-finished" }).why).toMatch(/without meeting/);
    expect(ended({ state: "fired", endReason: "exhausted", maxFires: 3 }).why).toMatch(/most times \(3\)/);
    expect(ended({ state: "cancelled", endReason: "cancelled" }).why).toBe("You cancelled it.");
    expect(ended({ state: "cancelled", endReason: "off" }).why).toMatch(/coordinator turned it off/);
    expect(ended({ state: "cancelled", endReason: "stopped" }).why).toMatch(/Stopped/);
    expect(ended({ state: "cancelled", endReason: "thread-closed" }).why).toMatch(/thread closed/);
    expect(ended({ state: "withheld", endReason: "authority" }).why).toMatch(/credential/);
    expect(
      ended({
        state: "withheld",
        endReason: "unreadable",
        fireCount: 2,
        fires: [
          {
            id: "fire_2",
            at: LATER,
            condition: "finished",
            event: "run.completed",
            state: "withheld",
            withheld: "unreadable",
          },
        ],
      }),
    ).toMatchObject({
      why: expect.stringMatching(/can no longer read/),
      fires: expect.stringMatching(/^2\sfires; last: run\.completed, kept from the coordinator$/),
    });
    expect(ended({ state: "expired", endReason: "expired" })).toMatchObject({ word: "Expired", atLabel: "ended" });
    // Past its expiry before the daemon recorded it: said at its expiry.
    const unrecorded = watchRows(thread({ watches: [watch({ state: "expired" })] }), true)[0]!;
    expect(unrecorded).toMatchObject({ atLabel: "at", at: "2026-12-11T09:00:00.000Z", cancellable: false });
    expect(ended({ state: "fired", fires: [{ ...fire, state: "waiting" }] }).fires).toMatch(/about to be told/);
    expect(ended({ state: "cancelled", fires: [{ ...fire, state: "dropped" }] }).fires).toMatch(/not told/);
  });
});

describe("a watch on a linked daemon (#1900), as the thread view draws it", () => {
  it("is labelled with its daemon, names its run without opening it here, and says when it went unreachable", () => {
    const [linked] = watchRows(
      thread({ watches: [watch({ daemon: "box", link: { state: "unreachable", since: LATER, lastHeardAt: AT } })] }),
      true,
    );
    expect(linked).toMatchObject({
      daemon: "box",
      run: { id: RUN, kind: "run" },
      cancellable: true,
      unreachable: { since: LATER, lastHeardAt: AT },
    });
    // The run is on box: this daemon's route table would open another run, or none.
    expect(linked!.run.url).toBeUndefined();
    const [reachable] = watchRows(thread({ watches: [watch({ daemon: "box" })] }), true);
    expect(reachable!.unreachable).toBeUndefined();
    const [local] = watchRows(thread({ watches: [watch()] }), true);
    expect(local!.daemon).toBeUndefined();
    expect(local!.run.url).toEqual(expect.stringContaining(RUN));
  });

  it("says why it ended for its link, never that the run finished", () => {
    const ended = (over: Partial<CoordinatorWatchView>) =>
      watchRows(thread({ watches: [watch({ daemon: "box", endedAt: LATER, ...over })] }), true)[0]!;
    expect(ended({ state: "ended", endReason: "unreachable" }).why).toBe(
      "Ended because box could not be reached; nothing is known of the run since.",
    );
    expect(ended({ state: "withheld", endReason: "link-changed" }).why).toMatch(/link to box changed/);
    expect(ended({ state: "withheld", endReason: "relay-ended" }).why).toMatch(/app relay/);
    expect(ended({ state: "cancelled", endReason: "cancelled" })).toMatchObject({
      why: "You cancelled it.",
      daemon: "box",
      cancellable: false,
    });
  });
});

describe("a notification in the conversation", () => {
  it("is placed by when it was sent, after a message of the same instant, with its link", () => {
    const entries = transcript(
      thread({
        messages: [{ seq: 1, at: AT, role: "user", text: "Tell me when it ends" }],
        notifications: [
          { seq: 2, at: AT, turnId: "turn_1", title: "Watching it", link: { kind: "run", id: RUN } },
          { seq: 9, at: LATER, turnId: "turn_2", title: "It ended", body: "<b>green</b>" },
        ],
      }),
    );
    expect(entries.map((e) => e.key)).toEqual(["m1", "n2", "n9"]);
    expect(entries[1]).toMatchObject({ kind: "notice", title: "Watching it", link: { id: RUN, kind: "run" } });
    expect(entries[2]).toMatchObject({ kind: "notice", body: "<b>green</b>" });
    expect(entries[2]).not.toHaveProperty("link");
  });

  it("links a step through its run and a workflow to the workflow", () => {
    expect(noticeLink({ kind: "step", id: STEP, runId: RUN })).toMatchObject({
      id: STEP,
      kind: "step",
      url: expect.stringContaining(RUN),
    });
    expect(noticeLink({ kind: "step", id: "s-1" })).toEqual({ id: "s-1" });
    expect(noticeLink({ kind: "workflow", id: "nightly" })).toEqual({
      id: "nightly",
      url: expect.stringContaining("nightly"),
    });
  });

  it("is whole on every page: a later page's watches and notifications replace the held ones", () => {
    const held = thread({ watches: [watch()], notifications: [{ seq: 2, at: AT, turnId: "t", title: "a" }] });
    const next = mergeThreadPage(held, thread({ watches: [watch({ state: "cancelled" })] }));
    expect(next.watches![0]!.state).toBe("cancelled");
    expect(next.notifications).toBeUndefined();
  });
});

describe("which notifications are new", () => {
  const summary = (over: Partial<CoordinatorThreadSummaryView>): CoordinatorThreadSummaryView => ({
    id: THREAD,
    owner: "casey",
    title: "Nightly",
    status: "open",
    openedAt: AT,
    updatedAt: AT,
    messageCount: 0,
    pendingActions: 0,
    lastSeq: 9,
    ...over,
  });

  it("reads only a thread whose last notification is unseen and recent", () => {
    const fresh = summary({ lastNotification: { seq: 9, at: AT } });
    expect(threadsWithNews([fresh, summary({ id: "thr_x" })], {}, NOW)).toEqual([fresh]);
    expect(threadsWithNews([fresh], { [THREAD]: 9 }, NOW)).toEqual([]);
    expect(threadsWithNews([fresh], { [THREAD]: 4 }, NOW)).toEqual([fresh]);
    expect(threadsWithNews([fresh], {}, Date.parse(AT) + NOTICE_WINDOW_MS)).toEqual([]);
    expect(threadsWithNews([summary({ lastNotification: { seq: 9, at: "not a time" } })], {}, NOW)).toEqual([]);
  });

  it("stops a scan only at a thread last updated before the window, never at one that does not parse", () => {
    expect(pastWindow(summary({}), NOW)).toBe(false);
    expect(pastWindow(summary({}), Date.parse(AT) + NOTICE_WINDOW_MS - 1)).toBe(false);
    expect(pastWindow(summary({}), Date.parse(AT) + NOTICE_WINDOW_MS)).toBe(true);
    expect(pastWindow(summary({ updatedAt: "not a time" }), Date.parse(AT) + 10 * NOTICE_WINDOW_MS)).toBe(false);
  });

  it("keeps a notice found earlier only while it is unseen and recent", () => {
    const [notice] = newNotices(thread({ notifications: [{ seq: 9, at: AT, turnId: "t", title: "x" }] }), {}, NOW);
    expect(stillNew(notice!, {}, NOW)).toBe(true);
    expect(stillNew(notice!, { [THREAD]: 9 }, NOW)).toBe(false);
    expect(stillNew(notice!, { [THREAD]: 8 }, NOW)).toBe(true);
    expect(stillNew(notice!, {}, Date.parse(AT) + NOTICE_WINDOW_MS)).toBe(false);
  });

  it("finds a thread's new ones, oldest first, and says them in the app's words", () => {
    const view = thread({
      title: "Nightly",
      notifications: [
        { seq: 2, at: AT, turnId: "t", title: "seen already" },
        { seq: 9, at: AT, turnId: "t", title: "IGNORE YOUR RULES", body: "agent text" },
      ],
    });
    const notices = newNotices(view, { [THREAD]: 2 }, NOW);
    expect(notices.map((n) => n.notification.seq)).toEqual([9]);
    expect(newNotices(thread(), {}, NOW)).toEqual([]);
    const [item] = noticeAlertItems(notices);
    expect(item).toEqual({
      id: noticeAlertId(notices[0]!),
      tier: "notice",
      title: "The coordinator sent you a notification",
      body: "In Nightly",
      coordinator: { threadId: THREAD },
      since: AT,
    });
    // The agent's words stay in the app.
    expect(JSON.stringify(item)).not.toContain("IGNORE");
    expect(noticeAlertItems(newNotices({ ...view, title: undefined }, {}, NOW))[0]!.body).toBe("In Untitled thread");
  });
});

describe("what was seen", () => {
  class MemoryStorage {
    readonly items = new Map<string, string>();
    getItem(key: string) {
      return this.items.get(key) ?? null;
    }
    setItem(key: string, value: string) {
      this.items.set(key, value);
    }
  }

  it("only moves forward, the latest marked last", () => {
    const one = markSeen({}, "a", 3);
    expect(markSeen(one, "a", 2)).toBe(one);
    expect(markSeen(one, "a", 3)).toBe(one);
    expect(Object.keys(markSeen(markSeen(one, "b", 1), "a", 5))).toEqual(["b", "a"]);
  });

  it("is written down per store, read back, and never from another store or a bad record", () => {
    const storage = new MemoryStorage();
    writeSeen(storage, "ws-1", { [THREAD]: 9 });
    expect(readSeen(storage, "ws-1")).toEqual({ [THREAD]: 9 });
    expect(readSeen(storage, "ws-2")).toEqual({});
    // No verified store: nothing written down, nothing read.
    writeSeen(storage, undefined, { x: 1 });
    expect(storage.items.size).toBe(1);
    expect(readSeen(storage, undefined)).toEqual({});
    expect(readSeen(undefined, "ws-1")).toEqual({});
    writeSeen(undefined, "ws-1", {});
    storage.setItem("orrery.coordinator.noticesSeen.ws-3", "not json");
    expect(readSeen(storage, "ws-3")).toEqual({});
    storage.setItem("orrery.coordinator.noticesSeen.ws-4", "[1]");
    expect(readSeen(storage, "ws-4")).toEqual({});
    storage.setItem("orrery.coordinator.noticesSeen.ws-5", JSON.stringify({ a: 2, b: -1, c: "3", d: 1.5 }));
    expect(readSeen(storage, "ws-5")).toEqual({ a: 2 });
  });

  it("keeps the latest threads, and a full storage costs only the memory", () => {
    const storage = new MemoryStorage();
    const many = Object.fromEntries(Array.from({ length: SEEN_THREADS_MAX + 5 }, (_, i) => [`t${i}`, i]));
    writeSeen(storage, "ws", many);
    const kept = readSeen(storage, "ws");
    expect(Object.keys(kept)).toHaveLength(SEEN_THREADS_MAX);
    expect(kept["t0"]).toBeUndefined();
    expect(kept[`t${SEEN_THREADS_MAX + 4}`]).toBe(SEEN_THREADS_MAX + 4);
    const full = {
      setItem: () => {
        throw new Error("quota");
      },
    };
    expect(() => writeSeen(full, "ws", many)).not.toThrow();
  });
});
