// @vitest-environment happy-dom
/**
 * The Views surface across a switch of daemon or grant (#1971 review), through the chrome that
 * mounts it and against the fake bridge, which runs the main process's half of the fence, the
 * real module (`main/ui-binding.ts`): a read names the connection its screen is drawn for and is
 * refused before any handler runs unless the main process is on that one, it answers with the
 * connection binding it ran under, and a choice is refused before any handler runs unless it
 * carries the current one.
 *
 * What is held: everything on the surface was read under one daemon and one grant, and is
 * hidden in the render either moves; a late answer, a read's or a write's, is dropped rather
 * than folded into what is now on screen, even when the main process let it through; a choice
 * carries the binding of what it was shown from, so one made on a screen from before is refused
 * with nothing written; and an open question (rename, confirm delete) is withdrawn, not carried
 * across.
 *
 * And the gap between the main process moving and this window hearing of it: a read started in
 * between names the last connection, reaches no daemon and shows nothing of the next one; an
 * answer the main process read on another connection than the one named is not shown either.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { UiViewsDeleteResult, UiViewsListResult } from "@orrery/protocol";
import type { BridgeResult } from "../../src/bridge.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { connectionScopeOf } from "../src/chrome/use-connection-scope.js";
import { authoritativeDaemonTarget, type FakeBridge } from "./fake-bridge.js";
import {
  ACTIVE_ID,
  DRAFT_ID,
  PLAN_ID,
  VIEWS_AS_OF,
  installViews,
  seedViews,
  type ViewStore,
} from "./fixtures-views.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let store: ViewStore;
let h: Harness;
/** The daemon target the window is on, moved by the test the way a switch moves it. */
let target: { move: (epoch: number) => void };
/** The grant the main process is on: it moves first, and the window hears of it after. */
let mainGrant = 1;
/** The daemon the mounted target says it is (`authoritativeDaemonTarget`). */
const DAEMON = { workspaceId: "workspace", instanceId: "daemon" };
/** The connection a screen was read under, as the binding its reads name and its choices carry. */
const under = (authority: number, epoch = 1): string => connectionScopeOf(epoch, authority, DAEMON);

function mount(): void {
  mainGrant = 1;
  fake = installBridge();
  teardown.push(fake.install());
  store = installViews(fake);
  let epoch = 1;
  const listeners = new Set<(target: DaemonTargetSnapshot) => void>();
  const base = authoritativeDaemonTarget();
  const read = (): DaemonTargetSnapshot => ({ ...base.read(), epoch });
  fake.bridge.daemonConnection = {
    ...base,
    read,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  target = {
    move(next) {
      epoch = next;
      for (const listener of [...listeners]) listener(read());
    },
  };
  h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const calls = (method: string): unknown[] => fake.calls.filter((call) => call.method === method).map((c) => c.params);
const writes = (): string[] =>
  fake.calls
    .map((call) => call.method)
    .filter((method) => /^ui\.views\.(activate|pin|unpin|rename|delete)$/.test(method));
const list = (): HTMLElement => screen.getByRole("region", { name: "Your views" });
const rows = (): string[] =>
  [...list().querySelectorAll("[data-view-row]")].map(
    (button) => button.querySelector(".orrery-objid-named__name")?.textContent ?? button.textContent ?? "",
  );
const head = (): string => document.querySelector(".orrery-objhead")?.textContent ?? "";
const refusal = (): string | null => document.querySelector(".orrery-views__refusal")?.textContent ?? null;
const action = (name: string): HTMLElement => screen.getByRole("button", { name });
const queryAction = (name: string): HTMLElement | null => screen.queryByRole("button", { name });

async function openViews(): Promise<void> {
  fireEvent.click(await screen.findByRole("button", { name: "Views" }));
  await screen.findByRole("region", { name: "Your views" });
}
async function frame(title: string): Promise<HTMLElement> {
  const article = await screen.findByRole("article", { name: title });
  await waitFor(() => expect(head()).toContain(title));
  return article;
}
async function choose(menu: string, item: RegExp): Promise<void> {
  fireEvent.click(await screen.findByRole("button", { name: menu }));
  fireEvent.click(await screen.findByRole("menuitem", { name: item }));
}
async function armDelete(): Promise<HTMLElement> {
  await choose("More actions for this view", /Delete/);
  return within(list()).findByRole("group", { name: "Confirm deleting Active work" });
}

/**
 * A new grant on the same daemon. `main` is the main process moving, `heard` the window hearing
 * of it. The main process stays on the grant it was last moved to, whatever the window is told.
 */
function regrant(authority: number, { main = true, heard = true }: { main?: boolean; heard?: boolean } = {}): void {
  if (main) mainGrant = authority;
  fake.rebind({ authority: mainGrant });
  if (heard) act(() => fake.connect({ ...fake.connection, authority }));
}

/** A read the test answers by hand, one call at a time. */
function byHand<T>() {
  const pending: ((answer: BridgeResult<T>) => void)[] = [];
  const handler = (): Promise<BridgeResult<T>> => new Promise((resolve) => pending.push(resolve));
  return { pending, handler };
}

const listOf = (title: string): BridgeResult<UiViewsListResult> => ({
  ok: true,
  result: {
    views: [{ ...seedViews()[2]!.summary, title }],
    quotas: { views: 100, drafts: 20, revisions: 50, draftDays: 14 },
    asOf: VIEWS_AS_OF,
  },
});

describe("another daemon", () => {
  it("hides the list and the open view at once, and reads the next daemon's", async () => {
    mount();
    await openViews();
    await frame("Active work");

    const releaseList = fake.hold("ui.views.list");
    const releaseGet = fake.hold("ui.views.get");
    act(() => {
      /* The main process is on daemon B, which keeps one view; then the window hears. */
      fake.rebind({ epoch: 2, authority: 2 });
      store = installViews(fake, [seedViews()[2]!]);
      target.move(2);
      fake.connect({ ...fake.connection, authority: 2 });
    });
    /* Before daemon B has answered anything: nothing of daemon A is on screen. */
    expect(rows()).toEqual([]);
    expect(screen.queryByRole("article")).toBeNull();
    expect(head()).not.toContain("Active work");
    expect(screen.getByText("Loading your views")).toBeTruthy();

    releaseList();
    releaseGet();
    await frame("Plan board");
    expect(rows()).toEqual(["Plan board"]);
    expect(writes()).toEqual([]);
  });
});

describe("a new grant on the same daemon", () => {
  it("drops the old grant's late list, even one the main process let through", async () => {
    mount();
    await openViews();
    await frame("Active work");
    const { pending, handler } = byHand<UiViewsListResult>();
    fake.script({ "ui.views.list": handler });
    /* A re-read is out under the old grant when the grant moves. */
    act(() => store.propose(ACTIVE_ID, seedViews()[0]!.revisions[0]!.spec));
    await waitFor(() => expect(pending).toHaveLength(1));

    regrant(2);
    expect(rows()).toEqual([]);
    expect(screen.getByText("Loading your views")).toBeTruthy();
    await waitFor(() => expect(pending).toHaveLength(2));

    /* As if the main process had handed the old grant's answer over: this window drops it itself. */
    fake.rebind({ authority: 1 });
    await act(async () => {
      pending[0]!(listOf("From the old grant"));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(rows()).toEqual([]);
    expect(screen.queryByText("From the old grant")).toBeNull();

    fake.rebind({ authority: 2 });
    await act(async () => {
      pending[1]!(listOf("From this grant"));
      await Promise.resolve();
    });
    await waitFor(() => expect(rows()).toEqual(["From this grant"]));
  });

  it("reads the open view and its data again under the new grant", async () => {
    mount();
    await openViews();
    await frame("Active work");
    await waitFor(() => expect(calls("ui.data.query").length).toBeGreaterThan(0));
    const before = { get: calls("ui.views.get").length, data: calls("ui.data.query").length };
    regrant(2);
    await frame("Active work");
    await waitFor(() => expect(calls("ui.data.query").length).toBeGreaterThan(before.data));
    expect(calls("ui.views.get").length).toBeGreaterThan(before.get);
    /* The data was asked for exactly what is on screen: this view, this revision. */
    expect(calls("ui.data.query").at(-1)).toEqual({ viewId: ACTIVE_ID, revision: 1 });
  });

  it("has a choice from a screen read under the old grant refused, with nothing written", async () => {
    mount();
    await openViews();
    await frame("Active work");
    const ask = await armDelete();
    /* The main process is on a new grant; the question on screen was asked under the old one. */
    regrant(2, { heard: false });
    fireEvent.click(within(ask).getByRole("button", { name: /Confirm delete/ }));
    await waitFor(() =>
      expect(refusal()).toBe(
        "Could not delete the view: the connection to the daemon changed since this was shown. Nothing was changed.",
      ),
    );
    /* It left the window with the binding it was shown under, which is why it was refused. */
    expect(calls("ui.views.delete")).toEqual([{ viewId: ACTIVE_ID, binding: under(1) }]);
    expect(store.views).toHaveLength(3);
    expect(rows()).toContain("Active work");

    /* The same for the header's controls, drawn from a read under the old grant (once the
       header has the control back from the delete that was on its way). */
    await waitFor(() => expect(action("Unpin").getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(action("Unpin"));
    await waitFor(() => expect(calls("ui.views.unpin")).toHaveLength(1));
    expect(calls("ui.views.unpin")).toEqual([{ viewId: ACTIVE_ID, binding: under(1) }]);
    await waitFor(() => expect(refusal()).toContain("Could not unpin the view"));
    expect(store.find(ACTIVE_ID)!.summary.pinned).toBe(true);

    /* Once the window is on the new grant and has read again, the same choice is taken. */
    regrant(2, { main: false });
    await frame("Active work");
    await waitFor(() => expect(action("Unpin").getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(action("Unpin"));
    await waitFor(() => expect(queryAction("Pin")).not.toBeNull());
    expect(calls("ui.views.unpin").at(-1)).toEqual({ viewId: ACTIVE_ID, binding: under(2) });
    expect(store.find(ACTIVE_ID)!.summary.pinned).toBe(false);
  });

  it("sends a rename under the binding the name was asked under, and withdraws it when the window hears", async () => {
    mount();
    await openViews();
    await frame("Active work");
    await choose("More actions for this view", /Rename/);
    const form = await screen.findByRole("form", { name: "Rename this view" });
    regrant(2, { heard: false });
    fireEvent.change(within(form).getByLabelText("Name"), { target: { value: "What is running" } });
    fireEvent.submit(form);
    await waitFor(() => expect(refusal()).toContain("Could not rename the view: the connection to the daemon changed"));
    expect(calls("ui.views.rename")).toEqual([{ viewId: ACTIVE_ID, title: "What is running", binding: under(1) }]);
    expect(store.find(ACTIVE_ID)!.summary.title).toBe("Active work");
    /* What was typed stays while the refusal is read; the question goes when the grant is this window's. */
    expect(screen.queryByRole("form", { name: "Rename this view" })).not.toBeNull();
    regrant(2, { main: false });
    await waitFor(() => expect(screen.queryByRole("form", { name: "Rename this view" })).toBeNull());
    expect(refusal()).toBeNull();
  });

  it("withdraws an open delete question rather than carry it to the new grant", async () => {
    mount();
    await openViews();
    await frame("Active work");
    await armDelete();
    regrant(2);
    await waitFor(() => expect(within(list()).queryByRole("group")).toBeNull());
    await frame("Active work");
    expect(writes()).toEqual([]);
    expect(store.views).toHaveLength(3);
  });

  it("does not fold a choice's late answer into what is on screen now", async () => {
    mount();
    await openViews();
    await frame("Active work");
    const { pending, handler } = byHand<UiViewsDeleteResult>();
    fake.script({ "ui.views.delete": handler });
    fireEvent.click(within(await armDelete()).getByRole("button", { name: /Confirm delete/ }));
    await waitFor(() => expect(pending).toHaveLength(1));

    /* The grant moves while the daemon is deciding. The view is still in the new grant's list. */
    regrant(2);
    await frame("Active work");
    await act(async () => {
      pending[0]!({
        ok: true,
        result: { viewId: ACTIVE_ID, purged: 3, remains: ["backups"], asOf: VIEWS_AS_OF },
      });
      await Promise.resolve();
    });
    expect(rows()).toContain("Active work");
    expect(screen.queryByText(/^Deleted Active work/)).toBeNull();
    expect(refusal()).toBeNull();
    /* And the control is not left waiting on an answer that will never be this screen's. */
    expect(action("Unpin").getAttribute("aria-disabled")).toBeNull();
  });

  it("lets go of the list when the daemon refuses access, rather than keep it as the last known", async () => {
    mount();
    await openViews();
    await frame("Active work");
    /* The daemon refuses this caller: the list read before is not kept as the last known. */
    fake.fail("ui.views.list", { code: "AUTH_FORBIDDEN", message: "not allowed" });
    act(() => store.propose(ACTIVE_ID, seedViews()[0]!.revisions[0]!.spec));
    expect(await screen.findByText("Could not read your views")).toBeTruthy();
    expect(rows()).toEqual([]);
  });

  it("asks the palette's pinned views again, and offers none of the last grant's", async () => {
    mount();
    await screen.findByRole("button", { name: "Views" });
    fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true });
    const palette = await screen.findByRole("dialog", { name: "Command palette" });
    await within(palette).findByRole("option", { name: /Active work/ });
    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Command palette" })).toBeNull());

    /* Under the new grant nothing is pinned. No `ui.changed` says so: the scope moving is enough. */
    store = installViews(fake, [seedViews()[2]!]);
    regrant(2);
    fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true });
    const again = await screen.findByRole("dialog", { name: "Command palette" });
    await within(again).findByRole("option", { name: /Go to Views/ });
    await waitFor(() =>
      expect(calls("ui.views.list").filter((params) => (params as { pinned?: boolean }).pinned)).toHaveLength(2),
    );
    expect(within(again).queryByRole("option", { name: /Active work/ })).toBeNull();
  });
});

/**
 * This window hears of a switch, or of a new grant, by a pushed update. For a moment the main
 * process is on the next connection while everything here still says the last.
 */
describe("the main process has moved and this window has not heard", () => {
  const reads = (): number[] => ["ui.views.list", "ui.views.get", "ui.data.query"].map((m) => calls(m).length);
  const flush = async (): Promise<void> => {
    for (let turn = 0; turn < 5; turn++) await Promise.resolve();
  };
  const viewRow = (title: string): HTMLElement =>
    [...list().querySelectorAll<HTMLElement>("[data-view-row]")].find((row) => row.textContent?.includes(title))!;

  it.each([
    ["another daemon", { epoch: 2, authority: 2 }],
    ["a new grant on the same daemon", { authority: 2 }],
  ] as const)("on %s: a read started in between reaches no daemon and shows nothing of it", async (_name, moved) => {
    mount();
    await openViews();
    await frame("Active work");
    await waitFor(() => expect(calls("ui.data.query").length).toBeGreaterThan(0));
    const shown = rows();
    expect(shown).toEqual(["Active work", "A note", "Plan board"]);

    /* Main moves, to where one view is kept, under another name. Nothing reaches the window. */
    fake.rebind(moved);
    const next = seedViews()[2]!;
    next.summary = { ...next.summary, title: "Only the next connection's" };
    store = installViews(fake, [next]);
    const before = reads();
    const list = vi.spyOn(fake.bridge.ui!.views, "list");
    const get = vi.spyOn(fake.bridge.ui!.views, "get");

    /* A change is pushed: the list is read again, and another view is opened, in that interval. */
    await act(async () => {
      store.propose(PLAN_ID, seedViews()[2]!.revisions[0]!.spec);
      await flush();
    });
    fireEvent.click(viewRow("A note"));
    await waitFor(() => expect(get).toHaveBeenCalled());
    await act(flush);
    /* Each read named the connection this screen is drawn for, and was refused before any daemon. */
    expect(list).toHaveBeenCalledWith({ expected: under(1) });
    expect(get).toHaveBeenCalledWith(expect.objectContaining({ viewId: DRAFT_ID, expected: under(1) }));
    expect(reads()).toEqual(before);
    /* What is on screen is still the last connection's list; nothing of the next one's. */
    expect(rows()).toEqual(shown);
    expect(screen.queryByText("Only the next connection's")).toBeNull();
    expect(screen.queryByRole("article", { name: "A note" })).toBeNull();
    expect(writes()).toEqual([]);

    /* The update arrives: the last connection's screen goes at once, and the next is read. */
    act(() => {
      if ("epoch" in moved) target.move(moved.epoch);
      fake.connect({ ...fake.connection, authority: moved.authority });
    });
    expect(rows()).toEqual([]);
    await waitFor(() => expect(rows()).toEqual(["Only the next connection's"]));
    expect(list).toHaveBeenLastCalledWith({ expected: under(moved.authority, "epoch" in moved ? moved.epoch : 1) });
  });

  it("does not show an answer the main process read on another connection than the one named", async () => {
    mount();
    await openViews();
    await frame("Active work");
    const shown = rows();
    /* A main process that hands over what it read on the next daemon, whatever the read named. */
    const views = fake.bridge.ui!.views;
    const { list: readList, get: readGet } = views;
    const elsewhere = under(2, 2);
    views.list = async (params) => {
      const answer = await readList(params);
      return answer.ok ? { ok: true, result: { ...answer.result, binding: elsewhere } } : answer;
    };
    views.get = async (params) => {
      const answer = await readGet(params);
      return answer.ok ? { ok: true, result: { ...answer.result, binding: elsewhere } } : answer;
    };
    const next = seedViews()[2]!;
    next.summary = { ...next.summary, title: "Only the next connection's" };
    store = installViews(fake, [seedViews()[1]!, next]);
    const got = calls("ui.views.get").length;

    await act(async () => {
      store.propose(PLAN_ID, seedViews()[2]!.revisions[0]!.spec);
      await flush();
    });
    await waitFor(() => expect(calls("ui.views.list").length).toBeGreaterThan(1));
    fireEvent.click(viewRow("A note"));
    await waitFor(() => expect(calls("ui.views.get").length).toBeGreaterThan(got));
    await act(flush);
    /* Valid answers, from a daemon: and not this screen's. The list held stays; the view does not open. */
    expect(rows()).toEqual(shown);
    expect(screen.queryByText("Only the next connection's")).toBeNull();
    expect(screen.queryByRole("article", { name: "A note" })).toBeNull();

    /* Nor do they become rows of the palette. */
    fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true });
    const palette = await screen.findByRole("dialog", { name: "Command palette" });
    await within(palette).findByRole("option", { name: /Go to Views/ });
    await act(flush);
    expect(within(palette).queryByRole("option", { name: /Only the next connection's|A note/ })).toBeNull();
  });
});

describe("no grant", () => {
  it("shows nothing read under the grant that was refused, and sends no choice", async () => {
    mount();
    await openViews();
    await frame("Active work");
    regrant(1);
    await frame("Active work");
    /* The daemon refuses the app: the main process has no grant, and the window hears. */
    fake.rebind({ authority: undefined });
    act(() => {
      const { authority: _gone, ...rest } = { ...fake.connection, authority: 1 };
      fake.connect(rest);
    });
    expect(rows()).toEqual([]);
    expect(screen.queryByRole("article")).toBeNull();
    await screen.findByText("Could not read your views");
    expect(writes()).toEqual([]);
  });
});
