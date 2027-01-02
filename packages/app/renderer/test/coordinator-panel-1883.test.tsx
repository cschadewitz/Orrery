// @vitest-environment happy-dom
/**
 * The coordinator in the docked panel (#1883, incubating flag `coordinator`): opened by its link
 * beside whatever surface is on screen, the focused daemon's threads, one thread's conversation
 * with tool rows that open what they named, a composer, the running turn's stream, and the
 * unavailable state of a daemon that does not list the methods. Mounted through the chrome, like
 * `attention-memory-1403.test.tsx`, because the dock, the route table and the palette are the app's.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import {
  COORDINATOR_CANCEL_TURN_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_OPEN_METHOD,
  type CoordinatorThreadSummaryView,
  type CoordinatorThreadView,
} from "@orrery/protocol";
import type { ConnectionSnapshot, OrreryBridge } from "../../src/bridge.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { coordinatorUrl, resolveCoordinatorLink, resolveRoute } from "../src/route-table.js";
import { HELLO } from "./fixtures.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";
import type { FakeBridge } from "./fake-bridge.js";

const AT = "2026-12-10T09:00:00.000Z";
const LATER = "2026-12-10T09:00:05.000Z";
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const OTHER = "thr_01M4MA2C7QZ8Y5D3N0K6WXR9ZZ";
const RUN = "run_01M4M8A1WDAQMMX98Q6KJH7X8P";
const METHODS = [
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_OPEN_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_CANCEL_TURN_METHOD,
];

const summary = (id: string, title: string, extra: Partial<CoordinatorThreadSummaryView> = {}) => ({
  id,
  owner: "casey",
  title,
  status: "open" as const,
  openedAt: AT,
  updatedAt: AT,
  messageCount: 2,
  pendingActions: 0,
  lastSeq: 5,
  ...extra,
});

const THREAD_VIEW: CoordinatorThreadView = {
  ...summary(THREAD, "Why did the build fail?"),
  messages: [
    { seq: 1, at: AT, role: "user", text: "Why did the nightly build fail?" },
    // Markup in agent text is data: it must reach the screen as these characters.
    { seq: 4, at: LATER, role: "agent", text: "It failed in <b>tests</b>; see the run.", turnId: "turn_1" },
  ],
  turns: [{ id: "turn_1", changedSeq: 5, cause: "message", status: "completed", startedAt: AT, endedAt: LATER }],
  toolCalls: [
    {
      id: "call_1",
      changedSeq: 3,
      turnId: "turn_1",
      tool: "get_run",
      argsDigest: "sha256:aa",
      refs: [RUN],
      calledAt: "2026-12-10T09:00:02.000Z",
      result: { outcome: "ok", refs: [], at: "2026-12-10T09:00:03.000Z" },
    },
  ],
  actions: [],
};

const connection = (methods: readonly string[]): ConnectionSnapshot => ({
  state: "live",
  since: AT,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  methods: [...(HELLO.methods ?? []), ...methods],
});

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let h: Harness;

/** A daemon target whose epoch a test can move, the way focusing another machine does. */
function movableTarget(): { bridge: NonNullable<OrreryBridge["daemonConnection"]>; focus: (epoch: number) => void } {
  let snapshot: DaemonTargetSnapshot = {
    epoch: 1,
    url: "http://127.0.0.1:6722",
    source: "bundled",
    environmentOverride: false,
  };
  const listeners = new Set<(target: DaemonTargetSnapshot) => void>();
  return {
    bridge: {
      read: () => snapshot,
      subscribe: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      show: () => {},
      onShow: () => () => {},
      connect: async () => ({ ok: true }),
      cancel: () => {},
      activate: () => {},
    },
    focus: (epoch) => {
      snapshot = { ...snapshot, epoch, url: "http://127.0.0.1:7000" };
      for (const listener of [...listeners]) listener(snapshot);
    },
  };
}

function mount(methods: readonly string[] = METHODS, target?: ReturnType<typeof movableTarget>): void {
  stubMatchMedia(1440);
  fake = installBridge({ connection: connection(methods) });
  teardown.push(fake.install());
  if (target) fake.bridge.daemonConnection = target.bridge;
  fake.script({
    "coordinator.threads.list": () => ({
      ok: true,
      result: {
        threads: [summary(THREAD, "Why did the build fail?"), summary(OTHER, "Plan review")],
        total: 2,
        asOf: AT,
      },
    }),
    "coordinator.threads.get": ({ threadId }) =>
      threadId === THREAD
        ? { ok: true, result: { thread: THREAD_VIEW, nextCursor: "5", complete: true, asOf: AT } }
        : {
            ok: false,
            error: { code: "COORDINATOR_INVALID", message: "no thread", details: { threadId, reason: "not-found" } },
          },
  });
  h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

const panel = (): Promise<HTMLElement> => screen.findByRole("region", { name: "Coordinator" });
const calls = (method: string): number => fake.calls.filter((c) => c.method === method).length;

afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  vi.restoreAllMocks();
});

describe("the coordinator link", () => {
  it("names the panel, not a surface, and carries a thread", () => {
    expect(resolveCoordinatorLink(coordinatorUrl())).toEqual({ kind: "coordinator" });
    expect(resolveCoordinatorLink(coordinatorUrl(THREAD))).toEqual({ kind: "coordinator", threadId: THREAD });
    expect(resolveCoordinatorLink(`${coordinatorUrl(THREAD)}/more`)).toBeUndefined();
    expect(resolveCoordinatorLink("orrery://run/run_1")).toBeUndefined();
    // The route table proper does not claim it: there is no surface to select.
    expect(resolveRoute(coordinatorUrl(THREAD))).toBeUndefined();
  });
});

describe("the coordinator panel", () => {
  it("says why on a daemon that does not list the methods, and reads nothing", async () => {
    mount([]);
    await screen.findByTestId("attention");
    // Not offered in the palette on such a daemon.
    expect(h.keyboard.list().some((s) => s.label === "Open the coordinator")).toBe(false);
    act(() => fake.link(coordinatorUrl()));
    const region = await panel();
    expect(within(region).getByText("The coordinator is not available here")).toBeTruthy();
    expect(within(region).getByText(/does not list the coordinator methods/)).toBeTruthy();
    expect(within(region).getByText(/experimental: \{ coordinator: true \}/)).toBeTruthy();
    expect(calls("coordinator.threads.list")).toBe(0);
  });

  it("opens beside the surface on screen and lists the focused daemon's threads", async () => {
    mount(METHODS, movableTarget());
    await screen.findByTestId("attention");
    await waitFor(() => expect(h.keyboard.list().some((s) => s.label === "Open the coordinator")).toBe(true));
    expect(h.keyboard.list().some((s) => s.label === "New coordinator thread")).toBe(true);
    act(() => fake.link(coordinatorUrl()));
    const region = await panel();
    const list = await within(region).findByRole("list", { name: "Threads" });
    expect(within(list).getByText("Why did the build fail?")).toBeTruthy();
    expect(within(list).getByText("Plan review")).toBeTruthy();
    expect(within(region).getByText("2 threads")).toBeTruthy();
    // The surface did not move: the panel stands beside it.
    expect(screen.getByTestId("attention")).toBeTruthy();
    expect(within(region).getByText("This computer")).toBeTruthy();
  });

  it("shows a thread: the person's text, inert agent text and a tool row that opens its run", async () => {
    mount();
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    expect(within(conversation).getByText("Why did the nightly build fail?")).toBeTruthy();
    expect(within(conversation).getByText("It failed in <b>tests</b>; see the run.")).toBeTruthy();
    expect(conversation.querySelector("b")).toBeNull();
    expect(within(conversation).getByText("get_run")).toBeTruthy();
    expect(within(conversation).getByText("done")).toBeTruthy();
    // Nothing in the panel is a live region: streaming text is never announced (rule 11).
    expect(region.querySelector("[aria-live]")).toBeNull();
    // The run is an ObjectId link, and following it goes through the route table.
    const link = within(conversation).getByRole("button", { name: /run JH7X8P/ });
    fireEvent.click(link);
    await waitFor(() => expect(document.querySelector('[data-surface="runs"]')).not.toBeNull());
    // The panel stays open on the thread.
    expect(within(await panel()).getByRole("region", { name: "Conversation" })).toBeTruthy();
  });

  it("names the agent and model that answer, or says what the daemon did not report (#2255)", async () => {
    let host: CoordinatorThreadView["host"] = { agentId: "claude", model: "model-a" };
    let listHost: CoordinatorThreadView["host"] = { agentId: "claude" };
    let thread: Partial<CoordinatorThreadView> = {};
    const open = async (url: string): Promise<HTMLElement> => {
      cleanup();
      while (teardown.length) teardown.pop()?.();
      mount();
      const list = { threads: [summary(THREAD, "Why did the build fail?")], total: 1, asOf: AT };
      fake.script({
        "coordinator.threads.list": () => ({ ok: true, result: { ...list, ...(listHost ? { host: listHost } : {}) } }),
        "coordinator.threads.get": () => ({
          ok: true,
          result: {
            thread: { ...THREAD_VIEW, ...thread, ...(host ? { host } : {}) },
            nextCursor: "5",
            complete: true,
            asOf: AT,
          },
        }),
      });
      act(() => fake.link(url));
      return panel();
    };
    let region = await open(coordinatorUrl(THREAD));
    expect((await within(region).findByText("claude · model-a")).getAttribute("title")).toBe("claude · model-a");
    host = { agentId: "claude" };
    region = await open(coordinatorUrl(THREAD));
    expect(await within(region).findByText("claude · model not reported yet")).toBeTruthy();
    // The list: the agent a new thread would have.
    region = await open(coordinatorUrl());
    expect(await within(region).findByText("claude")).toBeTruthy();
    listHost = {};
    region = await open(coordinatorUrl());
    expect(await within(region).findByText("No coordinator agent configured")).toBeTruthy();
    // A daemon before 2.189 says nothing, and nothing is guessed.
    host = undefined;
    listHost = undefined;
    region = await open(coordinatorUrl(THREAD));
    await within(region).findByRole("region", { name: "Conversation" });
    expect(within(region).getByText("Host agent and model not reported")).toBeTruthy();
    thread = { status: "closed", closedAt: LATER };
    region = await open(coordinatorUrl(THREAD));
    expect(await within(region).findByText("Closed thread, no agent answers")).toBeTruthy();
  });

  it("sends a message and says when no agent answered", async () => {
    mount();
    const send = vi.fn(() => ({ ok: true as const, result: { threadId: THREAD, seq: 6, asOf: AT } }));
    fake.script({ "coordinator.send": send });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const field = await within(region).findByLabelText("Message the coordinator");
    await waitFor(() => expect(document.activeElement).toBe(field));
    fireEvent.change(field, { target: { value: "  Retry it please  " } });
    const reads = calls("coordinator.threads.get");
    fireEvent.click(within(region).getByRole("button", { name: "Send" }));
    await waitFor(() => expect(send).toHaveBeenCalledWith({ threadId: THREAD, text: "Retry it please" }));
    expect(await within(region).findByText(/No coordinator agent answers on this daemon yet/)).toBeTruthy();
    await waitFor(() => expect(calls("coordinator.threads.get")).toBeGreaterThan(reads));
    expect((field as HTMLTextAreaElement).value).toBe("");
  });

  it("says when a turn failed and why, and sends the message again from there (#2674)", async () => {
    mount();
    const send = vi.fn(() => ({ ok: true as const, result: { threadId: THREAD, seq: 6, turnId: "turn_2", asOf: AT } }));
    fake.script({
      "coordinator.send": send,
      "coordinator.threads.get": () => ({
        ok: true,
        result: {
          thread: {
            ...THREAD_VIEW,
            messages: [THREAD_VIEW.messages[0]!],
            toolCalls: [],
            turns: [{ ...THREAD_VIEW.turns[0]!, status: "failed", code: "no-coordinator-slot" }],
          },
          nextCursor: "5",
          complete: true,
          asOf: AT,
        },
      }),
    });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    expect(within(conversation).getByText("failed")).toBeTruthy();
    expect(within(conversation).getByText(/busy in another thread/)).toBeTruthy();
    expect(region.querySelector("[aria-live]")).toBeNull();
    expect(
      within(conversation).getByText(/as a new one. Whatever the coordinator already did stays done/),
    ).toBeTruthy();
    fireEvent.click(within(conversation).getByRole("button", { name: "Send again" }));
    await waitFor(() =>
      expect(send).toHaveBeenCalledWith({ threadId: THREAD, text: "Why did the nightly build fail?" }),
    );
    expect(document.activeElement).toBe(conversation);
  });

  it("offers to send again only over a thread read to its end, with nothing newer on the way (#2674)", async () => {
    mount();
    const failed = { ...THREAD_VIEW.turns[0]!, status: "failed" as const, code: "no-coordinator-slot" };
    const page = (complete: boolean, over: Partial<CoordinatorThreadView> = {}) => ({
      ok: true as const,
      result: {
        thread: { ...THREAD_VIEW, messages: [THREAD_VIEW.messages[0]!], toolCalls: [], turns: [failed], ...over },
        nextCursor: "5",
        complete,
        asOf: AT,
      },
    });
    type Page = ReturnType<typeof page>;
    let answer: () => Page | Promise<Page> | { ok: false; error: { code: "STORE_READ"; message: string } };
    const get = vi.fn(() => answer());
    fake.script({ "coordinator.threads.get": get });
    const changed = () =>
      act(() =>
        fake.notify({
          kind: "notification",
          method: "coordinator.changed",
          params: { subscriptionId: "s", threadId: THREAD, seq: 7, status: "open", at: LATER },
        }),
      );
    const offer = (region: HTMLElement) => within(region).queryByRole("button", { name: "Send again" });

    // A read that stops before the end: the failed turn is on screen, what came after it is not.
    answer = () => page(false);
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    await within(region).findByText(/busy in another thread/);
    expect(offer(region)).toBeNull();
    expect(within(region).getByRole("textbox")).toBeTruthy();
    // The rest of it holds a newer message, so there is still nothing to offer.
    const newer = { seq: 6, at: LATER, role: "user" as const, text: "Never mind, try the other build." };
    answer = () => page(true, { messages: [newer], turns: [] });
    changed();
    await within(region).findByText(newer.text);
    expect(offer(region)).toBeNull();

    // That message's turn failed too, and the thread is read to its end: it is offered.
    const second = { ...failed, id: "turn_2", changedSeq: 8 };
    answer = () => page(true, { messages: [], turns: [second] });
    changed();
    await waitFor(() => expect(offer(region)).not.toBeNull());
    // Not while a newer read is on its way, and not when that read failed.
    let arrive = (_: Page): void => {};
    answer = () => new Promise<Page>((resolve) => (arrive = resolve));
    changed();
    await waitFor(() => expect(offer(region)).toBeNull());
    await act(async () => arrive(page(true, { messages: [], turns: [] })));
    await waitFor(() => expect(offer(region)).not.toBeNull());
    answer = () => ({ ok: false, error: { code: "STORE_READ", message: "no" } });
    const calls = get.mock.calls.length;
    changed();
    await waitFor(() => expect(get.mock.calls.length).toBeGreaterThan(calls));
    await act(async () => {});
    expect(offer(region)).toBeNull();
    expect(within(region).getAllByText(/busy in another thread/)).toHaveLength(2);
    // A later turn that completed: nothing to send again.
    const said = { seq: 10, at: LATER, role: "agent" as const, text: "The other build passed.", turnId: "turn_3" };
    const done = { ...failed, id: "turn_3", changedSeq: 11, status: "completed" as const };
    answer = () => page(true, { messages: [said], turns: [done] });
    changed();
    await within(region).findByText(said.text);
    expect(offer(region)).toBeNull();
  });

  it("does not bring the offer back with a thread chosen again, until it is read again (#2674)", async () => {
    mount();
    const OTHER = "thread_other";
    const failed = { ...THREAD_VIEW.turns[0]!, status: "failed" as const, code: "no-coordinator-slot" };
    const page = (complete: boolean, over: Partial<CoordinatorThreadView> = {}) => ({
      ok: true as const,
      result: {
        thread: { ...THREAD_VIEW, messages: [THREAD_VIEW.messages[0]!], toolCalls: [], turns: [failed], ...over },
        nextCursor: "5",
        complete,
        asOf: AT,
      },
    });
    type Answer = ReturnType<typeof page> | { ok: false; error: { code: "STORE_READ"; message: string } };
    /** The reads of the thread that are still on their way. */
    let waiting: ((answer: Answer) => void)[] = [];
    let hold = false;
    fake.script({
      "coordinator.threads.get": ({ threadId }: { threadId: string }) =>
        threadId === OTHER
          ? new Promise<Answer>(() => {})
          : hold
            ? new Promise<Answer>((resolve) => waiting.push(resolve))
            : page(true),
    });
    const offer = () => screen.queryByRole("button", { name: "Send again" });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    await waitFor(() => expect(offer()).not.toBeNull());

    /** To another thread whose read never ends, and back: the thread's own read is on its way again. */
    const awayAndBack = async () => {
      hold = true;
      waiting = [];
      act(() => fake.link(coordinatorUrl(OTHER)));
      expect(offer()).toBeNull();
      act(() => fake.link(coordinatorUrl(THREAD)));
      // What was read of it is shown at once, without the offer.
      expect(within(region).getByText(/busy in another thread/)).toBeTruthy();
      expect(offer()).toBeNull();
      await waitFor(() => expect(waiting).toHaveLength(1));
      expect(offer()).toBeNull();
    };

    // The read fails, or stops before the end: still no offer. Then one that ends: offered again.
    await awayAndBack();
    await act(async () => waiting[0]!({ ok: false, error: { code: "STORE_READ", message: "no" } }));
    expect(offer()).toBeNull();
    await awayAndBack();
    await act(async () => waiting[0]!(page(true, { messages: [], turns: [] })));
    await waitFor(() => expect(offer()).not.toBeNull());

    // It changed while the other was on screen: the fresh read brings the newer message.
    await awayAndBack();
    const newer = { seq: 9, at: LATER, role: "user" as const, text: "Never mind, try the other build." };
    await act(async () => waiting[0]!(page(true, { messages: [newer], turns: [] })));
    await within(region).findByText(newer.text);
    expect(offer()).toBeNull();
    expect(within(region).getByRole("textbox")).toBeTruthy();
  });

  it("streams a running turn's text into the thread until the journal has it", async () => {
    mount();
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    await within(conversation).findByText("get_run");
    act(() =>
      fake.notify({
        kind: "notification",
        method: "coordinator.update",
        params: {
          subscriptionId: "s",
          threadId: THREAD,
          turnId: "turn_2",
          updates: [
            { kind: "text", text: "Looking at " },
            { kind: "tool", callId: "call_2", tool: "list_runs" },
            { kind: "text", text: "the logs" },
          ],
          at: LATER,
        },
      }),
    );
    expect(await within(conversation).findByText("Looking at the logs")).toBeTruthy();
    expect(within(conversation).getByText("list_runs")).toBeTruthy();
    expect(within(conversation).getByText("writing…")).toBeTruthy();
    // Another thread's stream is not this one's.
    act(() =>
      fake.notify({
        kind: "notification",
        method: "coordinator.update",
        params: {
          subscriptionId: "s",
          threadId: OTHER,
          turnId: "t",
          updates: [{ kind: "text", text: "elsewhere" }],
          at: LATER,
        },
      }),
    );
    expect(within(conversation).queryByText(/elsewhere/)).toBeNull();
    // The journal catches up: the next page, read on from the last cursor, holds only what
    // changed, and is folded into what is on screen; the stream goes.
    const cursors: (string | undefined)[] = [];
    fake.script({
      "coordinator.threads.get": ({ cursor }) => {
        cursors.push(cursor);
        return {
          ok: true,
          result: {
            thread: {
              ...THREAD_VIEW,
              lastSeq: 7,
              messages: [{ seq: 7, at: LATER, role: "agent", text: "Looking at the logs, done.", turnId: "turn_2" }],
              turns: [
                {
                  id: "turn_2",
                  changedSeq: 7,
                  cause: "message",
                  status: "completed",
                  startedAt: LATER,
                  endedAt: LATER,
                },
              ],
              toolCalls: [],
            },
            nextCursor: "7",
            complete: true,
            asOf: LATER,
          },
        };
      },
    });
    act(() =>
      fake.notify({
        kind: "notification",
        method: "coordinator.changed",
        params: { subscriptionId: "s", threadId: THREAD, seq: 7, status: "open", at: LATER },
      }),
    );
    expect(await within(conversation).findByText("Looking at the logs, done.")).toBeTruthy();
    expect(within(conversation).queryByText("writing…")).toBeNull();
    expect(cursors).toEqual(["5"]);
    // What the first read held is still there.
    expect(within(conversation).getByText("Why did the nightly build fail?")).toBeTruthy();
    expect(within(conversation).getByText("get_run")).toBeTruthy();
  });

  it("reads a long thread page by page until the page is complete", async () => {
    mount();
    const asked: (string | undefined)[] = [];
    fake.script({
      "coordinator.threads.get": ({ cursor }) => {
        asked.push(cursor);
        const first = cursor === undefined;
        return {
          ok: true,
          result: {
            thread: {
              ...THREAD_VIEW,
              messages: first ? [THREAD_VIEW.messages[0]!] : [THREAD_VIEW.messages[1]!],
              turns: first ? [] : THREAD_VIEW.turns,
              toolCalls: first ? THREAD_VIEW.toolCalls : [],
            },
            nextCursor: first ? "3.1.call_1" : "5",
            complete: !first,
            asOf: AT,
          },
        };
      },
    });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const conversation = await within(await panel()).findByRole("region", { name: "Conversation" });
    expect(await within(conversation).findByText("It failed in <b>tests</b>; see the run.")).toBeTruthy();
    expect(within(conversation).getByText("Why did the nightly build fail?")).toBeTruthy();
    expect(asked).toEqual([undefined, "3.1.call_1"]);
  });

  it("stops the running turn by name", async () => {
    mount();
    fake.script({
      "coordinator.threads.get": () => ({
        ok: true,
        result: {
          thread: {
            ...THREAD_VIEW,
            runningTurn: "turn_9",
            turns: [{ id: "turn_9", changedSeq: 5, cause: "message", status: "running", startedAt: LATER }],
          },
          nextCursor: "5",
          complete: true,
          asOf: AT,
        },
      }),
    });
    const cancel = vi.fn(() => ({
      ok: true as const,
      result: { threadId: THREAD, turnId: "turn_9", cancelled: true, turnStatus: "cancelled" as const, asOf: AT },
    }));
    fake.script({ "coordinator.cancelTurn": cancel });
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    fireEvent.click(await within(region).findByRole("button", { name: "Stop" }));
    await waitFor(() => expect(cancel).toHaveBeenCalledWith({ threadId: THREAD, turnId: "turn_9" }));
    expect(await within(region).findByText("Stopped.")).toBeTruthy();
  });

  it("goes back to the list with focus on the thread it left", async () => {
    mount();
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    await within(region).findByRole("region", { name: "Conversation" });
    const back = within(region).getByRole("button", { name: "← Threads" });
    back.focus();
    fireEvent.click(back);
    const list = await within(region).findByRole("list", { name: "Threads" });
    const row = list.querySelector(`[data-thread-id="${THREAD}"]`);
    await waitFor(() => expect(document.activeElement).toBe(row));
  });

  it("lets go of the thread when focus moves to another daemon, and never shows its threads there", async () => {
    const target = movableTarget();
    mount(METHODS, target);
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    await within(region).findByRole("region", { name: "Conversation" });
    const hold = fake.hold("coordinator.threads.list");
    act(() => target.focus(2));
    // The new daemon's list has not answered: the old one's is not shown in the meantime.
    await waitFor(() => expect(within(region).queryByRole("region", { name: "Conversation" })).toBeNull());
    expect(within(region).queryByText("Why did the build fail?")).toBeNull();
    expect(within(region).getByText("Reading threads")).toBeTruthy();
    hold();
    expect(await within(region).findByText("Plan review")).toBeTruthy();
  });

  /** A running turn's text, pushed for the thread on screen. */
  const streamed = (text: string, subscriptionId = "s") =>
    fake.notify({
      kind: "notification",
      method: "coordinator.update",
      params: { subscriptionId, threadId: THREAD, turnId: "turn_2", updates: [{ kind: "text", text }], at: LATER },
    });
  const changed = () =>
    fake.notify({
      kind: "notification",
      method: "coordinator.changed",
      params: { subscriptionId: "s", threadId: THREAD, seq: 7, status: "open", at: LATER },
    });
  /** Open THREAD with a turn streaming into it, and return the conversation. */
  async function streaming(): Promise<{ region: HTMLElement; conversation: HTMLElement }> {
    act(() => fake.link(coordinatorUrl(THREAD)));
    const region = await panel();
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    await within(conversation).findByText("get_run");
    act(() => streamed("Looking at the logs"));
    expect(await within(conversation).findByText("Looking at the logs")).toBeTruthy();
    return { region, conversation };
  }

  it("lets go of a thread the daemon now hides from this caller, stream and all", async () => {
    mount();
    const { region } = await streaming();
    fake.script({
      "coordinator.threads.get": ({ threadId }) => ({
        ok: false,
        error: { code: "COORDINATOR_INVALID", message: "no thread", details: { threadId, reason: "not-found" } },
      }),
    });
    act(() => changed());
    expect(await within(region).findByText("No such thread on this daemon")).toBeTruthy();
    expect(within(region).queryByRole("region", { name: "Conversation" })).toBeNull();
    expect(within(region).queryByText("Looking at the logs")).toBeNull();
    expect(within(region).queryByText("Why did the nightly build fail?")).toBeNull();
    // Shown again, it is read from the beginning: nothing of the old page or cursor was kept.
    const cursors: (string | undefined)[] = [];
    fake.script({
      "coordinator.threads.get": ({ cursor }) => {
        cursors.push(cursor);
        return { ok: true, result: { thread: THREAD_VIEW, nextCursor: "5", complete: true, asOf: AT } };
      },
    });
    act(() => changed());
    expect(await within(region).findByRole("region", { name: "Conversation" })).toBeTruthy();
    expect(cursors).toEqual([undefined]);
    expect(within(region).queryByText("Looking at the logs")).toBeNull();
  });

  it("drops the thread, the list and the stream when the daemon refuses this caller", async () => {
    mount();
    const { region } = await streaming();
    const refusal = { ok: false as const, error: { code: "AUTH_FORBIDDEN", message: "grant withdrawn" } };
    fake.script({ "coordinator.threads.get": () => refusal, "coordinator.threads.list": () => refusal });
    act(() => changed());
    expect(await within(region).findByText("Could not read the thread")).toBeTruthy();
    expect(within(region).getByText(/AUTH_FORBIDDEN: grant withdrawn/)).toBeTruthy();
    expect(within(region).queryByRole("region", { name: "Conversation" })).toBeNull();
    expect(within(region).queryByText("Looking at the logs")).toBeNull();
    expect(within(region).queryByText("Why did the nightly build fail?")).toBeNull();
    fireEvent.click(within(region).getByRole("button", { name: "← Threads" }));
    expect(await within(region).findByText("Could not read the threads")).toBeTruthy();
    expect(within(region).queryByText("Plan review")).toBeNull();
  });

  it("drops a read admitted before a refusal on the same grant, and every frame after it", async () => {
    mount();
    act(() => fake.connect({ ...connection(METHODS), authority: 1, generation: 1 }));
    const { region } = await streaming();
    // A list read is admitted and held under this grant, then the thread read is refused under the
    // same grant, subscription and daemon: the held list must not land once it answers.
    const holdList = fake.hold("coordinator.threads.list");
    const refusal = { ok: false as const, error: { code: "AUTH_FORBIDDEN", message: "grant withdrawn" } };
    fake.script({ "coordinator.threads.get": () => refusal });
    act(() => changed());
    expect(await within(region).findByText("Could not read the thread")).toBeTruthy();
    // A frame from the listener attached before the refusal folds nothing.
    act(() => streamed("after the refusal"));
    await act(async () => {
      holdList();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    fireEvent.click(within(region).getByRole("button", { name: "← Threads" }));
    // The list was read before the refusal and answers after it: it is not shown.
    expect(await within(region).findByText("Could not read the threads")).toBeTruthy();
    expect(within(region).queryByText("Plan review")).toBeNull();
    expect(within(region).queryByText(/after the refusal/)).toBeNull();
  });

  it("drops a thread read admitted before a refusal that another request met", async () => {
    mount();
    act(() => fake.connect({ ...connection(METHODS), authority: 1, generation: 1 }));
    const running = {
      ...THREAD_VIEW,
      runningTurn: "turn_2",
      turns: [{ id: "turn_2", changedSeq: 5, cause: "message" as const, status: "running" as const, startedAt: LATER }],
    };
    fake.script({
      "coordinator.threads.get": () => ({
        ok: true,
        result: { thread: running, nextCursor: "5", complete: true, asOf: AT },
      }),
    });
    const { region } = await streaming();
    // The thread read is held; a stop on the same grant, subscription and daemon is refused meanwhile.
    const holdGet = fake.hold("coordinator.threads.get");
    act(() => changed());
    fake.script({
      "coordinator.cancelTurn": () => ({ ok: false, error: { code: "AUTH_FORBIDDEN", message: "grant withdrawn" } }),
    });
    fireEvent.click(within(region).getByRole("button", { name: "Stop" }));
    expect(await within(region).findByText("Could not read the thread")).toBeTruthy();
    act(() => streamed(" and after the refusal"));
    // The held read answers with the thread after the refusal: it is not shown again.
    await act(async () => {
      holdGet();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(within(region).queryByRole("region", { name: "Conversation" })).toBeNull();
    expect(within(region).getByText("Could not read the thread")).toBeTruthy();
    // Admitted again only by a read started after the refusal and answered: what was streamed
    // before it is gone, and a frame now is this read's.
    act(() => changed());
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    expect(within(conversation).queryByText(/Looking at the logs/)).toBeNull();
    expect(within(conversation).queryByText(/after the refusal/)).toBeNull();
    act(() => streamed("Fresh text"));
    expect(await within(conversation).findByText("Fresh text")).toBeTruthy();
  });

  it("shuts the stream of a thread that reads as not found until it is read again", async () => {
    mount();
    const { region } = await streaming();
    fake.script({
      "coordinator.threads.get": ({ threadId }) => ({
        ok: false,
        error: { code: "COORDINATOR_INVALID", message: "no thread", details: { threadId, reason: "not-found" } },
      }),
    });
    act(() => changed());
    expect(await within(region).findByText("No such thread on this daemon")).toBeTruthy();
    // A frame for it before it is read again is folded nowhere, so it never shows once it is back.
    act(() => streamed("hidden tail"));
    fake.script({
      "coordinator.threads.get": () => ({
        ok: true,
        result: { thread: THREAD_VIEW, nextCursor: "5", complete: true, asOf: AT },
      }),
    });
    act(() => changed());
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    expect(within(conversation).queryByText(/hidden tail/)).toBeNull();
  });

  it("keeps a thread on screen through a read that fails for another reason", async () => {
    mount();
    const { region, conversation } = await streaming();
    const reads = calls("coordinator.threads.get");
    fake.script({
      "coordinator.threads.get": () => ({ ok: false, error: { code: "INTERNAL", message: "busy" } }),
    });
    act(() => changed());
    await waitFor(() => expect(calls("coordinator.threads.get")).toBeGreaterThan(reads));
    expect(within(region).getByRole("region", { name: "Conversation" })).toBe(conversation);
    expect(within(conversation).getByText("Why did the nightly build fail?")).toBeTruthy();
    expect(within(conversation).getByText("Looking at the logs")).toBeTruthy();
  });

  it("forgets what it read when the coordinator methods leave and come back", async () => {
    mount();
    const { region } = await streaming();
    act(() => fake.connect(connection([])));
    expect(await within(region).findByText("The coordinator is not available here")).toBeTruthy();
    // Back on, under the same grant and subscription: nothing from before is shown again.
    const hold = fake.hold("coordinator.threads.get");
    act(() => fake.connect(connection(METHODS)));
    expect(await within(region).findByText("Reading the thread")).toBeTruthy();
    expect(within(region).queryByText("Looking at the logs")).toBeNull();
    expect(within(region).queryByText("Why did the nightly build fail?")).toBeNull();
    hold();
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    expect(within(conversation).queryByText("Looking at the logs")).toBeNull();
  });

  it("never folds a frame that arrives after the grant moved into the new view", async () => {
    mount();
    act(() => fake.connect({ ...connection(METHODS), authority: 1, generation: 1 }));
    const { region } = await streaming();
    const hold = fake.hold("coordinator.threads.get");
    // The grant moves and a frame lands before the panel has caught up: the frame is the old one's.
    act(() => {
      fake.connect({ ...connection(METHODS), authority: 2, generation: 1 });
      streamed(" and the stale tail");
    });
    expect(await within(region).findByText("Reading the thread")).toBeTruthy();
    expect(within(region).queryByText(/stale tail/)).toBeNull();
    hold();
    const conversation = await within(region).findByRole("region", { name: "Conversation" });
    expect(within(conversation).queryByText(/Looking at the logs/)).toBeNull();
    expect(within(conversation).queryByText(/stale tail/)).toBeNull();
    // A frame under the new grant is this view's.
    act(() => streamed("Fresh text"));
    expect(await within(conversation).findByText("Fresh text")).toBeTruthy();
  });

  it("never folds a frame that arrives after the subscription or the daemon moved", async () => {
    const target = movableTarget();
    mount(METHODS, target);
    act(() => fake.connect({ ...connection(METHODS), generation: 1 }));
    const { region } = await streaming();
    // A new subscription on the same daemon: the thread is read again; a frame from before is not kept.
    const hold = fake.hold("coordinator.threads.get");
    act(() => {
      fake.connect({ ...connection(METHODS), generation: 2 });
      streamed(" and the stale tail");
    });
    expect(await within(region).findByText("Reading the thread")).toBeTruthy();
    hold();
    expect(await within(region).findByRole("region", { name: "Conversation" })).toBeTruthy();
    expect(within(region).queryByText(/stale tail/)).toBeNull();
    expect(within(region).queryByText(/Looking at the logs/)).toBeNull();
    // Another daemon: a frame that lands as the focus moves reaches no thread there.
    act(() => {
      target.focus(2);
      streamed("from the old daemon");
    });
    await waitFor(() => expect(within(region).queryByRole("region", { name: "Conversation" })).toBeNull());
    act(() => fake.link(coordinatorUrl(THREAD)));
    expect(await within(region).findByRole("region", { name: "Conversation" })).toBeTruthy();
    expect(within(region).queryByText(/from the old daemon/)).toBeNull();
  });

  it("says a thread this daemon does not have is not here", async () => {
    mount();
    act(() => fake.link(coordinatorUrl(OTHER)));
    const region = await panel();
    expect(await within(region).findByText("No such thread on this daemon")).toBeTruthy();
  });
});
