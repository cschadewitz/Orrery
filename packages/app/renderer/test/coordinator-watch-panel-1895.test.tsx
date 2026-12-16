// @vitest-environment happy-dom
/**
 * Watches and notifications on the coordinator thread view in the app (#1895, protocol 2.91): the
 * panel draws a thread's watches by run and condition (never by id) and its `notify_user`
 * notifications in the conversation, inert; an armed watch is cancelled only after the row asks,
 * and only where the daemon lists the method; a new notification alerts once, in the app's words,
 * shows in Attention until it is dismissed or its thread is seen, and is remembered per store.
 * Mounted through the chrome, like `coordinator-panel-1883.test.tsx`.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import {
  COORDINATOR_SEND_METHOD,
  COORDINATOR_THREAD_NOT_FOUND,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_OPEN_METHOD,
  COORDINATOR_WATCHES_CANCEL_METHOD,
  type CoordinatorThreadSummaryView,
  type CoordinatorThreadsListResult,
  type CoordinatorThreadView,
  type CoordinatorWatchView,
} from "@orrery/protocol";
import type { BridgeResult, ConnectionSnapshot } from "../../src/bridge.js";
import { coordinatorUrl } from "../src/route-table.js";
import { NOTICE_WINDOW_MS } from "../src/coordinator/notices-model.js";
import { NOTICE_SCAN_PAGE, NOTICE_SCAN_PAGES } from "../src/coordinator/use-coordinator-notices.js";
import { HELLO } from "./fixtures.js";
import { authoritativeDaemonTarget, type FakeBridge } from "./fake-bridge.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";

const NOW = new Date().toISOString();
const EARLIER = new Date(Date.now() - 60_000).toISOString();
const TOMORROW = new Date(Date.now() + 86_000_000).toISOString();
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const RUN = "run_01M4M8A1WDAQMMX98Q6KJH7X8P";
const OLD_RUN = "run_01M4M8A1WDAQMMX98Q6KJH7Y9Q";
const SEEN_KEY = "orrery.coordinator.noticesSeen.workspace";
const READS = [COORDINATOR_THREADS_LIST_METHOD, COORDINATOR_THREADS_GET_METHOD, COORDINATOR_THREADS_OPEN_METHOD];
const METHODS = [...READS, COORDINATOR_SEND_METHOD, COORDINATOR_WATCHES_CANCEL_METHOD];

const ARMED: CoordinatorWatchView = {
  id: "wch_01M4MA2C7QZ8Y5D3N0K6WXR4AA",
  runId: RUN,
  until: ["finished", "needs-attention"],
  setAt: EARLIER,
  expiresAt: TOMORROW,
  state: "armed",
  maxFires: 50,
  fireCount: 0,
  fires: [],
};
const CANCELLED: CoordinatorWatchView = {
  ...ARMED,
  id: "wch_01M4MA2C7QZ8Y5D3N0K6WXR4BB",
  runId: OLD_RUN,
  until: ["step-change"],
  state: "cancelled",
  endedAt: EARLIER,
  endReason: "off",
};

const summary = (extra: Partial<CoordinatorThreadSummaryView> = {}): CoordinatorThreadSummaryView => ({
  id: THREAD,
  owner: "casey",
  title: "Nightly builds",
  status: "open",
  openedAt: EARLIER,
  updatedAt: NOW,
  messageCount: 1,
  pendingActions: 0,
  lastSeq: 9,
  watching: 1,
  lastNotification: { seq: 9, at: NOW },
  ...extra,
});

const VIEW: CoordinatorThreadView = {
  ...summary(),
  messages: [{ seq: 1, at: EARLIER, role: "user", text: "Tell me when the nightly ends" }],
  turns: [],
  toolCalls: [],
  actions: [],
  watches: [ARMED, CANCELLED],
  notifications: [
    {
      seq: 9,
      at: NOW,
      turnId: "turn_2",
      title: "The nightly <i>finished</i>",
      body: "All green.",
      link: { kind: "run", id: RUN },
    },
  ],
};

const connection = (methods: readonly string[]): ConnectionSnapshot => ({
  state: "live",
  since: NOW,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), ...methods],
});

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let h: Harness;

function mount(methods: readonly string[] = METHODS, view: CoordinatorThreadView = VIEW): void {
  stubMatchMedia(1440);
  fake = installBridge({ connection: connection(methods) });
  teardown.push(fake.install());
  fake.bridge.daemonConnection = authoritativeDaemonTarget();
  fake.script({
    "coordinator.threads.list": () => ({ ok: true, result: { threads: [summary()], total: 1, asOf: NOW } }),
    "coordinator.threads.get": () => ({
      ok: true,
      result: { thread: view, nextCursor: "9", complete: true, asOf: NOW },
    }),
  });
  h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

const panel = (): Promise<HTMLElement> => screen.findByRole("region", { name: "Coordinator" });
const notices = () => fake.alerts.at(-1)?.items.filter((i) => i.tier === "notice") ?? [];

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  window.localStorage.clear();
  vi.restoreAllMocks();
});

describe("the thread view's watches (2.91)", () => {
  it("lists each watch by its run and conditions, with where it stands and why it ended", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount();
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const watches = await within(region).findByRole("region", { name: "Watches" });
    expect(within(watches).getByText(/Watching 1\srun; 1 ended/)).toBeTruthy();
    const [armed, ended] = within(watches).getAllByRole("listitem");
    expect(within(armed!).getByText("until it finishes or needs attention")).toBeTruthy();
    expect(within(armed!).getByText("Armed")).toBeTruthy();
    expect(within(armed!).getByRole("button", { name: /run JH7X8P/ })).toBeTruthy();
    expect(within(ended!).getByText("Cancelled")).toBeTruthy();
    expect(within(ended!).getByText("The coordinator turned it off.")).toBeTruthy();
    expect(within(ended!).queryByRole("button", { name: "Cancel" })).toBeNull();
    // A watch's id is never drawn.
    expect(region.textContent).not.toContain("WXR4AA");
    expect(region.textContent).not.toContain("wch_");
  });

  it("cancels an armed watch only after the row asks, Keep first and focused", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount();
    const cancel = vi.fn(() => ({
      ok: true as const,
      result: {
        watch: { ...ARMED, state: "cancelled" as const, endReason: "cancelled" as const },
        cancelled: true,
        asOf: NOW,
      },
    }));
    fake.script({ "coordinator.watches.cancel": cancel });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const watches = await within(region).findByRole("region", { name: "Watches" });
    fireEvent.click(within(watches).getByRole("button", { name: "Cancel" }));
    const keep = within(watches).getByRole("button", { name: "Keep" });
    await waitFor(() => expect(document.activeElement).toBe(keep));
    expect(within(watches).getByText(/will not be woken when this run moves/)).toBeTruthy();
    // Keep withdraws the question and hands focus back; nothing was sent.
    fireEvent.click(keep);
    await waitFor(() => expect(document.activeElement).toBe(within(watches).getByRole("button", { name: "Cancel" })));
    expect(cancel).not.toHaveBeenCalled();

    fireEvent.click(within(watches).getByRole("button", { name: "Cancel" }));
    fireEvent.click(within(watches).getByRole("button", { name: /Cancel watch/ }));
    await waitFor(() => expect(cancel).toHaveBeenCalledWith({ threadId: THREAD, watchId: ARMED.id }));
    expect(await within(region).findByText(/Watch cancelled/)).toBeTruthy();
    expect(document.activeElement).toBe(watches);
  });

  it("says a refused cancel, and one that found the watch already ended", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount();
    fake.script({
      "coordinator.watches.cancel": () => ({ ok: false, error: { code: "COORDINATOR_INVALID", message: "no watch" } }),
    });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const watches = await within(region).findByRole("region", { name: "Watches" });
    fireEvent.click(within(watches).getByRole("button", { name: "Cancel" }));
    fireEvent.click(within(watches).getByRole("button", { name: /Cancel watch/ }));
    expect(await within(region).findByText("Not cancelled: no watch.")).toBeTruthy();
    fake.script({
      "coordinator.watches.cancel": () => ({
        ok: true,
        result: { watch: { ...ARMED, state: "expired" }, cancelled: false, asOf: NOW },
      }),
    });
    fireEvent.click(within(watches).getByRole("button", { name: "Cancel" }));
    fireEvent.click(within(watches).getByRole("button", { name: /Cancel watch/ }));
    expect(await within(region).findByText(/already ended; nothing was cancelled/)).toBeTruthy();
  });

  it("offers no cancel where the daemon does not list it, and draws nothing from a daemon before 2.91", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount(READS);
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const watches = await within(region).findByRole("region", { name: "Watches" });
    expect(within(watches).queryByRole("button", { name: "Cancel" })).toBeNull();
    cleanup();
    while (teardown.length) teardown.pop()?.();
    const { watches: _w, notifications: _n, watching: _c, lastNotification: _l, ...older } = VIEW;
    mount(METHODS, older);
    act(() => fake.link(coordinatorUrl(THREAD)));
    const again = await panel();
    await within(again).findByText("Tell me when the nightly ends");
    expect(within(again).queryByRole("region", { name: "Watches" })).toBeNull();
  });
});

describe("the thread view's watches on a linked daemon (#1900 with 2.91)", () => {
  const LINKED: CoordinatorWatchView = {
    ...ARMED,
    daemon: "box",
    link: { state: "unreachable", since: NOW, lastHeardAt: EARLIER },
  };

  it("labels the row with its daemon, says it cannot be reached, and cancels it like a local one", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount(METHODS, {
      ...VIEW,
      watches: [LINKED, { ...CANCELLED, daemon: "box", endReason: "unreachable", state: "ended" }],
    });
    const cancel = vi.fn(() => ({
      ok: true as const,
      result: {
        watch: { ...LINKED, state: "cancelled" as const, endReason: "cancelled" as const },
        cancelled: true,
        asOf: NOW,
      },
    }));
    fake.script({ "coordinator.watches.cancel": cancel });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const watches = await within(region).findByRole("region", { name: "Watches" });
    const [armed, ended] = within(watches).getAllByRole("listitem");
    expect(within(armed!).getByText("on box")).toBeTruthy();
    expect(within(armed!).getByText(/box cannot be reached; last heard/)).toBeTruthy();
    // A run on box is named, never opened on this daemon.
    expect(within(armed!).queryByRole("button", { name: /run JH7X8P/ })).toBeNull();
    expect(armed!.textContent).toContain("JH7X8P");
    expect(within(ended!).getByText("on box")).toBeTruthy();
    expect(within(ended!).getByText(/box could not be reached; nothing is known of the run since/)).toBeTruthy();
    // Only an armed watch says it cannot be reached now.
    expect(within(ended!).queryByText(/cannot be reached; last heard/)).toBeNull();

    fireEvent.click(within(armed!).getByRole("button", { name: "Cancel" }));
    fireEvent.click(within(watches).getByRole("button", { name: /Cancel watch/ }));
    await waitFor(() => expect(cancel).toHaveBeenCalledWith({ threadId: THREAD, watchId: LINKED.id }));
    expect(await within(region).findByText(/Watch cancelled/)).toBeTruthy();
  });

  it("says a linked daemon never heard since this one started", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount(METHODS, { ...VIEW, watches: [{ ...LINKED, link: { state: "unreachable", since: NOW } }] });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const watches = await within(await panel()).findByRole("region", { name: "Watches" });
    expect(within(watches).getByText(/box cannot be reached; not heard since this daemon started/)).toBeTruthy();
  });
});

describe("the thread view's watches, more (2.91)", () => {
  const FIRED: CoordinatorWatchView = {
    ...ARMED,
    id: "wch_01M4MA2C7QZ8Y5D3N0K6WXR4CC",
    state: "fired",
    endedAt: NOW,
    endReason: "run-finished",
    fireCount: 1,
    fires: [{ id: "fire_1", at: NOW, condition: "finished", event: "run.completed", detail: "success", state: "told" }],
  };

  it("says how many runs a thread watches in the list, and a thread with only ended watches", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount(METHODS, { ...VIEW, watching: undefined as never, watches: [FIRED] });
    act(() => fake.link(coordinatorUrl()));
    const list = await within(await panel()).findByRole("list", { name: "Threads" });
    expect(within(list).getByText(/watching 1\srun/)).toBeTruthy();
    fireEvent.click(within(list).getByText("Nightly builds"));
    const watches = await within(await panel()).findByRole("region", { name: "Watches" });
    expect(within(watches).getByText(/1\swatch, none armed/)).toBeTruthy();
    expect(within(watches).getByText("Fired")).toBeTruthy();
    expect(within(watches).getByText(/last: run\.completed \(success\), the coordinator was told/)).toBeTruthy();
  });

  it("withdraws the question on Esc and when focus leaves the row", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount();
    const cancel = vi.fn();
    fake.script({ "coordinator.watches.cancel": cancel });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const watches = await within(region).findByRole("region", { name: "Watches" });
    fireEvent.click(within(watches).getByRole("button", { name: "Cancel" }));
    const keep = within(watches).getByRole("button", { name: "Keep" });
    await waitFor(() => expect(document.activeElement).toBe(keep));
    fireEvent.keyDown(document.activeElement ?? window, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(within(watches).queryByRole("button", { name: "Keep" })).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(within(watches).getByRole("button", { name: "Cancel" })));

    fireEvent.click(within(watches).getByRole("button", { name: "Cancel" }));
    const again = within(watches).getByRole("button", { name: "Keep" });
    await waitFor(() => expect(document.activeElement).toBe(again));
    // Inside the row: still asking.
    fireEvent.blur(again, { relatedTarget: within(watches).getByRole("button", { name: /Cancel watch/ }) });
    expect(within(watches).getByRole("button", { name: "Keep" })).toBeTruthy();
    // The window lost focus, not the row: the person comes back to the same question.
    const hasFocus = vi.spyOn(document, "hasFocus").mockReturnValue(false);
    fireEvent.blur(again, { relatedTarget: null });
    expect(within(watches).getByRole("button", { name: "Keep" })).toBeTruthy();
    hasFocus.mockRestore();
    const conversation = within(region).getByRole("region", { name: "Conversation" });
    fireEvent.blur(again, { relatedTarget: conversation });
    await waitFor(() => expect(within(watches).queryByRole("button", { name: "Keep" })).toBeNull());
    expect(cancel).not.toHaveBeenCalled();
  });

  it("lets go of the thread when a cancel is refused for want of access", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount();
    fake.script({
      "coordinator.watches.cancel": () => ({ ok: false, error: { code: "AUTH_FORBIDDEN", message: "not yours" } }),
    });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const watches = await within(region).findByRole("region", { name: "Watches" });
    fireEvent.click(within(watches).getByRole("button", { name: "Cancel" }));
    fireEvent.click(within(watches).getByRole("button", { name: /Cancel watch/ }));
    expect(await within(region).findByText("Could not read the thread")).toBeTruthy();
    expect(within(region).queryByRole("region", { name: "Watches" })).toBeNull();
  });
});

describe("the coordinator's notifications (2.91)", () => {
  it("keep what was found through a passing failure, and skip a thread that cannot be read", async () => {
    mount();
    await waitFor(() => expect(notices()).toHaveLength(1));
    const lists = () => fake.calls.filter((c) => c.method === "coordinator.threads.list").length;
    const before = lists();
    fake.script({
      "coordinator.threads.list": () => ({ ok: false, error: { code: "INTERNAL", message: "busy" } }),
    });
    act(() =>
      fake.notify({
        kind: "notification",
        method: "coordinator.changed",
        params: { subscriptionId: "s", threadId: THREAD, seq: 10, status: "open", at: NOW },
      }),
    );
    await waitFor(() => expect(lists()).toBeGreaterThan(before));
    await new Promise((r) => setTimeout(r, 20));
    expect(notices()).toHaveLength(1);
    fake.script({
      "coordinator.threads.list": () => ({ ok: true, result: { threads: [summary()], total: 1, asOf: NOW } }),
      "coordinator.threads.get": () => ({ ok: false, error: { code: "INTERNAL", message: "busy" } }),
    });
    act(() =>
      fake.notify({
        kind: "notification",
        method: "coordinator.changed",
        params: { subscriptionId: "s", threadId: THREAD, seq: 11, status: "open", at: NOW },
      }),
    );
    await waitFor(() =>
      expect(fake.calls.filter((c) => c.method === "coordinator.threads.get").length).toBeGreaterThan(1),
    );
    await new Promise((r) => setTimeout(r, 20));
    expect(notices()).toHaveLength(1);
  });

  it("are drawn inert in the conversation, and seeing the thread marks them seen", async () => {
    mount();
    await waitFor(() => expect(notices()).toHaveLength(1));
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    expect(within(conversation).getByText("The nightly <i>finished</i>")).toBeTruthy();
    expect(conversation.querySelector("i")).toBeNull();
    expect(within(conversation).getByText("All green.")).toBeTruthy();
    expect(within(conversation).getByText("Coordinator · notification")).toBeTruthy();
    await waitFor(() => expect(notices()).toHaveLength(0));
    expect(JSON.parse(window.localStorage.getItem(SEEN_KEY)!)).toEqual({ [THREAD]: 9 });
  });

  it("alert once in the app's words, show in Attention, and go when dismissed", async () => {
    mount();
    await waitFor(() => expect(notices()).toHaveLength(1));
    const [item] = notices();
    expect(item).toMatchObject({
      title: "The coordinator sent you a notification",
      body: "In Nightly builds",
      coordinator: { threadId: THREAD },
    });
    expect(JSON.stringify(item)).not.toContain("finished");
    // It asks nothing: the waiting number is the daemon's own, as before it came.
    expect(new Set(fake.alerts.map((a) => a.waiting)).size).toBe(1);
    const section = await screen.findByRole("region", { name: "Coordinator notifications" });
    expect(within(section).getByText("The nightly <i>finished</i>")).toBeTruthy();
    expect(within(section).getByText("All green.")).toBeTruthy();
    fireEvent.click(within(section).getByRole("button", { name: "Dismiss" }));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Coordinator notifications" })).toBeNull());
    await waitFor(() => expect(notices()).toHaveLength(0));
    expect(JSON.parse(window.localStorage.getItem(SEEN_KEY)!)).toEqual({ [THREAD]: 9 });
  });

  it("open their thread from Attention, and stay seen across a restart", async () => {
    mount();
    const section = await screen.findByRole("region", { name: "Coordinator notifications" });
    fireEvent.click(within(section).getByRole("button", { name: "Open thread" }));
    const region = await panel();
    await within(region).findByRole("region", { name: "Conversation" });
    await waitFor(() => expect(notices()).toHaveLength(0));
    cleanup();
    while (teardown.length) teardown.pop()?.();
    mount();
    await screen.findByTestId("attention");
    await waitFor(() => expect(fake.calls.some((c) => c.method === "coordinator.threads.list")).toBe(true));
    // Seen: the thread is not even read for it.
    await new Promise((r) => setTimeout(r, 20));
    expect(fake.calls.filter((c) => c.method === "coordinator.threads.get")).toEqual([]);
    expect(notices()).toHaveLength(0);
  });

  it("are read again on a push, and let go of when access is refused", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount();
    await waitFor(() => expect(fake.calls.some((c) => c.method === "coordinator.threads.list")).toBe(true));
    expect(notices()).toHaveLength(0);
    const later = new Date().toISOString();
    const next = {
      ...VIEW,
      lastSeq: 12,
      notifications: [...VIEW.notifications!, { seq: 12, at: later, turnId: "turn_3", title: "Another" }],
    };
    fake.script({
      "coordinator.threads.list": () => ({
        ok: true,
        result: {
          threads: [summary({ lastSeq: 12, lastNotification: { seq: 12, at: later } })],
          total: 1,
          asOf: later,
        },
      }),
      "coordinator.threads.get": () => ({
        ok: true,
        result: { thread: next, nextCursor: "12", complete: true, asOf: later },
      }),
    });
    act(() =>
      fake.notify({
        kind: "notification",
        method: "coordinator.changed",
        params: { subscriptionId: "s", threadId: THREAD, seq: 12, status: "open", at: later },
      }),
    );
    await waitFor(() => expect(notices().map((n) => n.id)).toEqual([`coordinator-notice:${THREAD}:12`]));
    fake.script({
      "coordinator.threads.list": () => ({ ok: false, error: { code: "AUTH_FORBIDDEN", message: "no" } }),
    });
    act(() =>
      fake.notify({
        kind: "notification",
        method: "coordinator.changed",
        params: { subscriptionId: "s", threadId: THREAD, seq: 13, status: "open", at: later },
      }),
    );
    await waitFor(() => expect(notices()).toHaveLength(0));
  });
});

describe("the coordinator's notifications, refused reads and later pages (2.91)", () => {
  let pushed = 20;
  const push = () =>
    act(() =>
      fake.notify({
        kind: "notification",
        method: "coordinator.changed",
        params: { subscriptionId: "s", threadId: THREAD, seq: ++pushed, status: "open", at: NOW },
      }),
    );
  const lists = () => fake.calls.filter((c) => c.method === "coordinator.threads.list");
  const gets = () => fake.calls.filter((c) => c.method === "coordinator.threads.get");
  const section = () => screen.queryByRole("region", { name: "Coordinator notifications" });
  const SHORT = "Not every coordinator thread could be checked for new notifications.";
  /** A thread with no notification, the `i`th of a page, updated at `at`. */
  const quiet = (i: number, at = NOW): CoordinatorThreadSummaryView =>
    summary({
      id: `thr_01M4MA2C7QZ8Y5D3N0K6${String(i).padStart(4, "0")}`,
      updatedAt: at,
      lastNotification: undefined,
      watching: 0,
    });
  const page = (from: number): CoordinatorThreadSummaryView[] =>
    Array.from({ length: NOTICE_SCAN_PAGE }, (_, i) => quiet(from + i));
  const CURSOR = `${NOW}~thr_01M4MA2C7QZ8Y5D3N0K6WXR4ZZ`;
  /** Two pages: a full one of quiet threads, then the thread with news. */
  type ListAnswer = BridgeResult<CoordinatorThreadsListResult>;
  const twoPages = (second: () => ListAnswer) => ({
    "coordinator.threads.list": (params: { cursor?: string | undefined }): ListAnswer =>
      params.cursor === undefined
        ? { ok: true, result: { threads: page(0), total: NOTICE_SCAN_PAGE + 1, nextCursor: CURSOR, asOf: NOW } }
        : second(),
  });
  const secondPage = (): ListAnswer => ({
    ok: true,
    result: { threads: [summary()], total: NOTICE_SCAN_PAGE + 1, asOf: NOW },
  });

  it.each([
    ["refuses access", { code: "AUTH_FORBIDDEN", message: "no" }],
    [
      "says the thread is no longer there",
      { code: "COORDINATOR_INVALID", message: "gone", details: { reason: COORDINATOR_THREAD_NOT_FOUND } },
    ],
  ])("let go of a thread's notice when its read %s, while the list still has it", async (_, error) => {
    mount();
    await waitFor(() => expect(notices()).toHaveLength(1));
    expect(section()).not.toBeNull();
    const before = gets().length;
    fake.script({ "coordinator.threads.get": () => ({ ok: false, error }) });
    push();
    await waitFor(() => expect(gets().length).toBeGreaterThan(before));
    // The list still names the thread and its news: only the refused read decides.
    await waitFor(() => expect(notices()).toHaveLength(0));
    expect(section()).toBeNull();
    expect(screen.queryByText(SHORT)).toBeNull();
  });

  it("keep a thread's notice through a passing read failure, and say the read fell short until one succeeds", async () => {
    mount();
    await waitFor(() => expect(notices()).toHaveLength(1));
    expect(screen.queryByText(SHORT)).toBeNull();
    fake.script({ "coordinator.threads.get": () => ({ ok: false, error: { code: "INTERNAL", message: "busy" } }) });
    push();
    expect(await screen.findByText(SHORT)).toBeTruthy();
    expect(notices()).toHaveLength(1);
    fake.script({
      "coordinator.threads.get": () => ({
        ok: true,
        result: { thread: VIEW, nextCursor: "9", complete: true, asOf: NOW },
      }),
    });
    fireEvent.click(within(section()!).getByRole("button", { name: "Check again" }));
    await waitFor(() => expect(screen.queryByText(SHORT)).toBeNull());
    expect(notices()).toHaveLength(1);
  });

  it("find a notice on a page after the first", async () => {
    mount();
    fake.script(twoPages(secondPage));
    await waitFor(() => expect(notices().map((n) => n.id)).toEqual([`coordinator-notice:${THREAD}:9`]));
    expect(lists().at(-1)?.params).toEqual({ limit: NOTICE_SCAN_PAGE, cursor: CURSOR });
    expect(lists().at(-2)?.params).toEqual({ limit: NOTICE_SCAN_PAGE });
    expect(gets().at(-1)?.params).toMatchObject({ threadId: THREAD });
    expect(screen.queryByText(SHORT)).toBeNull();
  });

  it("keep a notice from a later page that fails in passing, saying so, and let go when that page refuses access", async () => {
    mount();
    fake.script(twoPages(secondPage));
    await waitFor(() => expect(lists().some((c) => (c.params as { cursor?: string }).cursor === CURSOR)).toBe(true));
    await waitFor(() => expect(notices()).toHaveLength(1));
    fake.script(twoPages(() => ({ ok: false, error: { code: "INTERNAL", message: "busy" } })));
    push();
    expect(await screen.findByText(SHORT)).toBeTruthy();
    expect(notices()).toHaveLength(1);
    fake.script(twoPages(() => ({ ok: false, error: { code: "AUTH_FORBIDDEN", message: "no" } })));
    push();
    await waitFor(() => expect(notices()).toHaveLength(0));
    expect(section()).toBeNull();
  });

  it("read at most NOTICE_SCAN_PAGES pages, and say the rest was not read rather than quiet", async () => {
    mount();
    await waitFor(() => expect(notices()).toHaveLength(1));
    let served = 0;
    fake.script({
      "coordinator.threads.list": () => {
        const threads = page(++served * NOTICE_SCAN_PAGE);
        return { ok: true, result: { threads, total: 10_000, nextCursor: CURSOR, asOf: NOW } };
      },
    });
    const before = lists().length;
    push();
    expect(await screen.findByText(SHORT)).toBeTruthy();
    expect(lists().length - before).toBe(NOTICE_SCAN_PAGES);
    // The thread found before is past the pages read this time: what was found for it stays.
    expect(notices()).toHaveLength(1);
  });

  it("stop at a page whose last thread is older than the window, as complete", async () => {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ [THREAD]: 9 }));
    mount();
    await waitFor(() => expect(lists().length).toBeGreaterThan(0));
    const old = new Date(Date.now() - NOTICE_WINDOW_MS - 60_000).toISOString();
    fake.script({
      "coordinator.threads.list": () => ({
        ok: true,
        result: { threads: [quiet(1), quiet(2, old)], total: 400, nextCursor: CURSOR, asOf: NOW },
      }),
    });
    const before = lists().length;
    push();
    await waitFor(() => expect(lists().length).toBe(before + 1));
    await new Promise((r) => setTimeout(r, 20));
    expect(lists().length).toBe(before + 1);
    expect(screen.queryByText(SHORT)).toBeNull();
    expect(section()).toBeNull();
  });
});
