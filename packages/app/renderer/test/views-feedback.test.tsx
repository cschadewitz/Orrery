// @vitest-environment happy-dom
/**
 * Comment and Compare on the Views surface (#1972), through the chrome that mounts it and
 * against a store of views and comments scripted over the fake bridge (`fixtures-views.ts`,
 * which holds the protocol's own canned comments).
 *
 * What is held here is the issue's list for the app: Comment exists only for a daemon that
 * lists `ui.feedback.list`, and writing only where it lists `ui.feedback.add`; every node of
 * the open view is a target reachable by keyboard, named by its component and its label; a
 * comment shows as a marker on its component and in the docked panel's list; an anchor whose
 * node the revision on screen does not have falls back to the view and says so; what is sent
 * is what the person typed, NFC and trimmed, on the revision on screen; a comment a revision
 * says it addresses says which, and stays open until the person resolves it; nothing reopens
 * one; and Compare names exactly the nodes that differ between two revisions, beside the two
 * drawn side by side.
 *
 * And what a comment is bound to (#1972 review): its draft, the revision it is written on and
 * the write itself belong to the daemon and the grant they were begun under. A synthetic switch
 * hides the comments at once and lets go of the draft; a comment or a resolve from a screen read
 * before it is refused with nothing written; and a late answer, a read's or a write's, is
 * dropped rather than folded into the comments now on screen.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, renderHook, screen, waitFor, within } from "@testing-library/react";
import {
  UI_FEEDBACK_ADD_METHOD,
  UI_FEEDBACK_LIST_METHOD,
  UI_FEEDBACK_RESOLVE_METHOD,
  UI_METHODS,
  validateUiSpec,
} from "@orrery/protocol";
import { outlineOf } from "../src/agent-ui/outline.js";
import { connectionScopeOf } from "../src/chrome/use-connection-scope.js";
import { useViewFeedback } from "../src/views/use-view-feedback.js";
import { coordinatorUrl } from "../src/route-table.js";
import type { UiFeedbackListResult, UiFeedbackResult } from "@orrery/protocol";
import type { BridgeResult } from "../../src/bridge.js";
import { FAKE_UI_BINDING, type FakeBridge } from "./fake-bridge.js";
import {
  ACTIVE_ID,
  PLAN_ID,
  VIEWS_AS_OF,
  commentedSpecs,
  connectionWithViews,
  feedbackFixture,
  installViews,
  seedCommented,
  type StoredView,
  type ViewStore,
} from "./fixtures-views.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";

const NBSP = "\u00a0";
const FEEDBACK = [UI_FEEDBACK_LIST_METHOD, UI_FEEDBACK_ADD_METHOD, UI_FEEDBACK_RESOLVE_METHOD] as const;
const without = (...gone: readonly string[]): string[] => UI_METHODS.filter((method) => !gone.includes(method));

/**
 * The two sides of a comparison, by their own names. A side also holds groups of its own once its
 * data arrives (a chart is one), so every group in the comparison is not the same list.
 */
const sidesOf = (compared: HTMLElement): HTMLElement[] =>
  within(compared).getAllByRole("group", { name: /^Revision \d+$/ });

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let store: ViewStore;
let h: Harness;
/** What the app's one announcer was told, in order. */
let heard: string[];

function mount({ methods, seed = seedCommented() }: { methods?: readonly string[]; seed?: StoredView[] } = {}): void {
  fake = installBridge({});
  teardown.push(fake.install());
  store = installViews(fake, seed);
  if (methods !== undefined) fake.connect({ ...connectionWithViews(fake, []), methods: [...methods] });
  h = harness();
  teardown.push(h.dispose);
  heard = [];
  teardown.push(h.announcements.subscribe((sentence) => heard.push(sentence)));
  renderChrome(h);
}

beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const calls = (method: string): unknown[] => fake.calls.filter((call) => call.method === method).map((c) => c.params);
const feedbackWrites = (): string[] =>
  fake.calls.map((call) => call.method).filter((method) => /^ui\.feedback\.(add|resolve)$/.test(method));
const viewWrites = (): string[] =>
  fake.calls
    .map((call) => call.method)
    .filter((method) => /^ui\.views\.(save|activate|pin|unpin|rename|delete)$/.test(method));

async function openActive(): Promise<HTMLElement> {
  fireEvent.click(await screen.findByRole("button", { name: "Views" }));
  const article = await screen.findByRole("article", { name: "Active work" });
  await waitFor(() => expect(document.querySelector(".orrery-objhead")?.textContent).toContain("Active work"));
  /* The header's controls are handed up in an effect, a commit after the heading: wait for
     Revisions, which every open view has, so a control's absence is read only once they are in. */
  await screen.findByRole("button", { name: REVISIONS });
  return article;
}
/** The Revisions menu, named by the revision on screen, as its button reads. */
const REVISIONS = /^Revision \d+, choose a revision$/;
const action = (name: string | RegExp): HTMLElement => screen.getByRole("button", { name });
const queryAction = (name: string | RegExp): HTMLElement | null => screen.queryByRole("button", { name });
async function choose(menu: string | RegExp, item: RegExp): Promise<void> {
  fireEvent.click(await screen.findByRole("button", { name: menu }));
  fireEvent.click(await screen.findByRole("menuitem", { name: item }));
}
/** Turn Comment on and wait for the docked panel's list. */
async function comment(): Promise<HTMLElement> {
  /* The header's controls are handed up in an effect: they follow the open view by a commit. */
  fireEvent.click(await screen.findByRole("button", { name: "Comment" }));
  const comments = await screen.findByRole("region", { name: "Comments on this view" });
  await waitFor(() => expect(comments.querySelector('[role="status"]')).toBeNull());
  return comments;
}
const dock = (): HTMLElement | null => document.querySelector(".orrery-panel");
const commentList = (): HTMLElement => screen.getByRole("region", { name: "Comments on this view" });
const targets = (): HTMLElement[] => [...document.querySelectorAll<HTMLElement>("button[data-comment-target]")];
const target = (name: string | RegExp): HTMLElement =>
  within(screen.getByRole("article", { name: "Active work" })).getByRole("button", { name });
const rowsUnder = (group: string): HTMLElement[] => {
  const heading = within(commentList()).getByRole("heading", { name: group });
  return [...heading.parentElement!.querySelectorAll<HTMLElement>(".orrery-views__comment")];
};
const texts = (rows: readonly HTMLElement[]): (string | null)[] =>
  rows.map((row) => row.querySelector(".orrery-views__comment-text")?.textContent ?? null);
const composer = (): HTMLElement => screen.getByRole("form", { name: "Add a comment" });
const field = (): HTMLTextAreaElement => composer().querySelector("textarea")!;
const said = (): string => document.querySelector(".orrery-views__comment-refusal")?.textContent ?? "";

function outlineIds(spec: unknown): string[] {
  const read = validateUiSpec(spec, { newerMinor: "placeholder" });
  if (!read.ok) throw new Error("the fixture does not read");
  return outlineOf(read.spec.root).map((node) => node.id);
}

describe("a daemon that does not list ui.feedback.list", () => {
  it("has no Comment control and is never asked for a comment", async () => {
    mount({ methods: without(...FEEDBACK) });
    await openActive();
    expect(queryAction("Comment")).toBeNull();
    expect(queryAction(REVISIONS)).not.toBeNull();
    expect(fake.calls.some((call) => call.method.startsWith("ui.feedback."))).toBe(false);
  });

  it("does not offer Comment for the write methods alone", async () => {
    mount({ methods: without(UI_FEEDBACK_LIST_METHOD) });
    await openActive();
    expect(queryAction("Comment")).toBeNull();
  });
});

describe("comment mode", () => {
  it("is off until asked for: no target, no read of the comments, nothing in the dock", async () => {
    mount();
    const article = await openActive();
    expect(action("Comment").getAttribute("aria-pressed")).toBe("false");
    expect(targets()).toEqual([]);
    expect(article.querySelector(".orrery-views__commented")).toBeNull();
    expect(calls(UI_FEEDBACK_LIST_METHOD)).toEqual([]);
    expect(dock()).toBeNull();
  });

  it("opens the comments in the docked panel: open first, then resolved, each where it sits", async () => {
    mount();
    await openActive();
    await comment();
    expect(action("Comment").getAttribute("aria-pressed")).toBe("true");
    expect(dock()?.querySelector(".orrery-pane__head")?.textContent).toContain("Comments");
    expect(calls(UI_FEEDBACK_LIST_METHOD)).toEqual([{ viewId: ACTIVE_ID }]);
    expect(commentList().querySelector(".orrery-views__comments-summary")?.textContent).toBe(
      `3${NBSP}open comments · 1 addressed · 1 resolved`,
    );

    const open = rowsUnder("Open");
    expect(texts(open)).toEqual([
      "This chart is hard to read.",
      "Too wide.\nDrop the workflow column.",
      "Say how far back this looks.",
    ]);
    /* Its node is not in the revision on screen: it sits on the view, and says so. */
    expect(within(open[0]!).getByRole("button", { name: "Whole view" })).toBeTruthy();
    expect(open[0]!.textContent).toContain("Its block is not in revision 2, so it sits on the whole view.");
    expect(open[0]!.textContent).toContain("You, on revision 1");
    expect(within(open[1]!).getByRole("button", { name: "table active-table" })).toBeTruthy();
    expect(open[1]!.textContent).not.toContain("Its block is not");
    expect(within(open[2]!).getByRole("button", { name: "note failed-note" })).toBeTruthy();

    const resolved = rowsUnder("Resolved");
    expect(texts(resolved)).toEqual(["The title should say whose work this is."]);
    expect(resolved[0]!.textContent).toContain("resolved");
    expect(within(resolved[0]!).queryByRole("button", { name: "Resolve" })).toBeNull();
    /* Nothing reopens a comment, so nothing offers to. */
    expect(queryAction(/reopen/i)).toBeNull();
  });

  it("says which revision addressed a comment, and leaves it open", async () => {
    mount();
    await openActive();
    await comment();
    const addressed = rowsUnder("Open")[1]!;
    const chip = addressed.querySelector(".orrery-views__comment-state")!;
    expect(chip.textContent).toBe("addressed in revision 3");
    expect(chip.getAttribute("title")).toBe("Named as addressed by revision 3. It stays open until you resolve it.");
    expect(within(addressed).getByRole("button", { name: "Resolve" })).toBeTruthy();
    expect(rowsUnder("Open")[0]!.querySelector(".orrery-views__comment-state")).toBeNull();

    /* Looking at that revision: the comment is addressed in the revision on screen. */
    await choose(REVISIONS, /^Revision 3 /);
    await waitFor(() =>
      expect(rowsUnder("Open")[1]!.querySelector(".orrery-views__comment-state")?.textContent).toBe(
        "addressed in this revision",
      ),
    );
    expect(feedbackWrites()).toEqual([]);
  });

  it("makes every node of the view a target, in reading order, named by its component and label", async () => {
    mount();
    await openActive();
    await comment();
    const ids = outlineIds(commentedSpecs().second);
    expect(targets().map((button) => button.dataset["commentTarget"])).toEqual(["", ...ids]);
    for (const button of targets()) {
      expect(button.tagName).toBe("BUTTON");
      expect(button.tabIndex).toBe(0);
      expect(button.getAttribute("aria-label")).toMatch(/^Comment on \S/);
    }
    expect(target("Comment on section In flight")).toBeTruthy();
    expect(target("Comment on figure Waiting on you")).toBeTruthy();
    expect(target("Comment on status counts Runs started in the last 7 days")).toBeTruthy();
    expect(target("Comment on stack root")).toBeTruthy();
    /* A marker is words on the component: how many open comments sit there. */
    expect(target(`Comment on table active-table, 1${NBSP}open comment`).textContent).toContain(`1${NBSP}open comment`);
    expect(target(`Comment on note failed-note, 1${NBSP}open comment`)).toBeTruthy();
    expect(target(`Comment on the whole view, 1${NBSP}open comment`)).toBeTruthy();
    /* A target sits in its node's own box, so a nested node's is inside its parent's. */
    const table = target(/^Comment on table active-table/);
    expect(table.closest("[data-view-node]")?.getAttribute("data-view-node")).toBe("active-table");
    expect(table.closest('[data-view-node="in-flight"]')).not.toBeNull();
  });

  it("chooses where the next comment goes, and hands focus to the field", async () => {
    mount();
    await openActive();
    await comment();
    expect(within(composer()).getByLabelText("Comment on the whole view")).toBe(field());
    expect(target(/^Comment on the whole view/).getAttribute("aria-pressed")).toBe("true");

    const table = target(/^Comment on table active-table/);
    table.focus();
    fireEvent.click(table);
    await waitFor(() => expect(document.activeElement).toBe(field()));
    expect(within(composer()).getByLabelText("Comment on table active-table")).toBe(field());
    expect(target(/^Comment on table active-table/).getAttribute("aria-pressed")).toBe("true");
    expect(target(/^Comment on the whole view/).getAttribute("aria-pressed")).toBe("false");
    expect(composer().textContent).toContain("Written on revision 2.");
    expect(feedbackWrites()).toEqual([]);
  });

  it("sends what the person typed, NFC and trimmed, on the revision and the node on screen", async () => {
    mount();
    await openActive();
    await comment();
    fireEvent.click(target(/^Comment on section In flight/));
    fireEvent.change(field(), { target: { value: "  Cafe\u0301 runs first.\r\nThen the rest.  \n" } });
    expect(composer().textContent).toContain(`31 of 1000${NBSP}characters`);
    fireEvent.submit(composer());

    await waitFor(() => expect(rowsUnder("Open")).toHaveLength(4));
    expect(calls(UI_FEEDBACK_ADD_METHOD)).toEqual([
      {
        viewId: ACTIVE_ID,
        revision: 2,
        nodeId: "in-flight",
        text: "Caf\u00e9 runs first.\nThen the rest.",
        binding: FAKE_UI_BINDING,
      },
    ]);
    const added = rowsUnder("Open")[3]!;
    expect(texts([added])).toEqual(["Caf\u00e9 runs first.\nThen the rest."]);
    expect(within(added).getByRole("button", { name: "section In flight" })).toBeTruthy();
    expect(field().value).toBe("");
    expect(heard.at(-1)).toBe("Comment added.");
    expect(target(`Comment on section In flight, 1${NBSP}open comment`)).toBeTruthy();
    /* The daemon said the view changed, and the comments were read again. */
    await waitFor(() => expect(calls(UI_FEEDBACK_LIST_METHOD).length).toBeGreaterThan(1));
    expect(store.find(ACTIVE_ID)!.summary.openFeedback).toBe(4);
    expect(viewWrites()).toEqual([]);
  });

  it("writes a comment on the whole view with no node, on the revision being looked at", async () => {
    mount();
    await openActive();
    await comment();
    await choose(REVISIONS, /^Revision 3 /);
    await waitFor(() => expect(composer().textContent).toContain("Written on revision 3."));
    fireEvent.change(field(), { target: { value: "Better." } });
    fireEvent.submit(composer());
    await waitFor(() =>
      expect(calls(UI_FEEDBACK_ADD_METHOD)).toEqual([
        { viewId: ACTIVE_ID, revision: 3, text: "Better.", binding: FAKE_UI_BINDING },
      ]),
    );
  });

  it("checks the text before it is sent, and says what is wrong on the field", async () => {
    mount();
    await openActive();
    await comment();
    fireEvent.submit(composer());
    expect(within(composer()).getByRole("alert").textContent).toBe("Write the comment first.");
    expect(field().getAttribute("aria-invalid")).toBe("true");

    fireEvent.change(field(), { target: { value: "x".repeat(1001) } });
    expect(within(composer()).queryByRole("alert")).toBeNull();
    fireEvent.submit(composer());
    expect(within(composer()).getByRole("alert").textContent).toContain("at most. This one is 1001.");

    fireEvent.change(field(), { target: { value: "1\n2\n3\n4\n5\n6\n7\n8\n9" } });
    fireEvent.submit(composer());
    expect(within(composer()).getByRole("alert").textContent).toContain("lines at most");

    fireEvent.change(field(), { target: { value: "a\tb" } });
    fireEvent.submit(composer());
    expect(within(composer()).getByRole("alert").textContent).toContain("plain visible text");
    expect(calls(UI_FEEDBACK_ADD_METHOD)).toEqual([]);
  });

  it("says a refusal in the app's words and keeps what was typed", async () => {
    mount();
    await openActive();
    await comment();
    store.refuse(UI_FEEDBACK_ADD_METHOD, {
      code: "UI_VIEW_INVALID",
      message: "ui.feedback.add: refused",
      details: { reason: "node-missing" },
    });
    fireEvent.click(target(/^Comment on table active-table/));
    fireEvent.change(field(), { target: { value: "Still too wide." } });
    fireEvent.submit(composer());
    const sentence = "Could not add the comment: that block is not in the revision the daemon holds.";
    await waitFor(() => expect(said()).toBe(sentence));
    expect(heard.at(-1)).toBe(sentence);
    expect(field().value).toBe("Still too wide.");
    expect(rowsUnder("Open")).toHaveLength(3);
  });

  it("resolves a comment only when the person says so, and hands focus to the next one", async () => {
    mount();
    await openActive();
    await comment();
    const first = within(rowsUnder("Open")[0]!).getByRole("button", { name: "Resolve" });
    first.focus();
    fireEvent.click(first);
    await waitFor(() => expect(rowsUnder("Open")).toHaveLength(2));
    expect(calls(UI_FEEDBACK_RESOLVE_METHOD)).toEqual([
      { viewId: ACTIVE_ID, feedbackId: "vev_01JZ0000000000000000000002", binding: FAKE_UI_BINDING },
    ]);
    expect(texts(rowsUnder("Resolved"))).toContain("This chart is hard to read.");
    expect(heard.at(-1)).toBe("Comment resolved.");
    const next = within(rowsUnder("Open")[0]!).getByRole("button", { name: "Resolve" });
    expect(document.activeElement).toBe(next);
    expect(queryAction(`Comment on the whole view, 1${NBSP}open comment`)).toBeNull();

    /* The last two, one after the other: when none is left open, the list takes focus. */
    fireEvent.click(next);
    await waitFor(() => expect(rowsUnder("Open")).toHaveLength(1));
    const last = within(rowsUnder("Open")[0]!).getByRole("button", { name: "Resolve" });
    expect(document.activeElement).toBe(last);
    fireEvent.click(last);
    await waitFor(() => expect(within(commentList()).queryByRole("heading", { name: "Open" })).toBeNull());
    expect(document.activeElement).toBe(commentList());
    expect(rowsUnder("Resolved")).toHaveLength(4);
    expect(store.find(ACTIVE_ID)!.summary.openFeedback).toBe(0);
    expect(queryAction("Resolve")).toBeNull();
  });

  it("says a refused resolve and leaves the comment open", async () => {
    mount();
    await openActive();
    await comment();
    store.refuse(UI_FEEDBACK_RESOLVE_METHOD, {
      code: "UI_VIEW_INVALID",
      message: "refused",
      details: { reason: "feedback-missing" },
    });
    fireEvent.click(within(rowsUnder("Open")[1]!).getByRole("button", { name: "Resolve" }));
    await waitFor(() => expect(said()).toBe("Could not resolve the comment: the comment is no longer there."));
    expect(rowsUnder("Open")).toHaveLength(3);
  });

  it("shows where a comment sits when its anchor is pressed", async () => {
    mount();
    await openActive();
    await comment();
    fireEvent.click(within(rowsUnder("Open")[2]!).getByRole("button", { name: "note failed-note" }));
    expect(document.activeElement).toBe(target(/^Comment on note failed-note/));
    fireEvent.click(within(rowsUnder("Open")[0]!).getByRole("button", { name: "Whole view" }));
    expect(document.activeElement).toBe(target(/^Comment on the whole view/));
  });

  it("reads the comments again when the daemon says the view changed", async () => {
    mount();
    await openActive();
    await comment();
    act(() => {
      store.comment(ACTIVE_ID, { revision: 2, nodeId: "agent-list", text: "From another window." });
    });
    await waitFor(() => expect(texts(rowsUnder("Open"))).toContain("From another window."));
    expect(target(`Comment on list agent-list, 1${NBSP}open comment`)).toBeTruthy();
    expect(feedbackWrites()).toEqual([]);
  });

  it("shows markers and the list, and no way to write, on a daemon that only reads comments", async () => {
    mount({ methods: without(UI_FEEDBACK_ADD_METHOD, UI_FEEDBACK_RESOLVE_METHOD) });
    const article = await openActive();
    await comment();
    expect(screen.queryByRole("form", { name: "Add a comment" })).toBeNull();
    expect(dock()?.textContent).toContain("Comments can be read here. This daemon does not take new ones.");
    expect(queryAction("Resolve")).toBeNull();
    expect(targets()).toEqual([]);
    /* A marker only where a comment sits, and not a control. */
    const markers = [...article.querySelectorAll<HTMLElement>(".orrery-views__target--marker")];
    expect(markers.map((marker) => marker.dataset["commentTarget"])).toEqual(["", "active-table", "failed-note"]);
    expect(markers[1]!.textContent).toContain(`1${NBSP}open comment`);
    expect(rowsUnder("Open")).toHaveLength(3);
    /* The list still shows where a comment sits. */
    fireEvent.click(within(rowsUnder("Open")[1]!).getByRole("button", { name: "table active-table" }));
    expect(document.activeElement).toBe(markers[1]);
  });

  it("offers Resolve and the composer each by its own method", async () => {
    mount({ methods: without(UI_FEEDBACK_RESOLVE_METHOD) });
    await openActive();
    await comment();
    expect(composer()).toBeTruthy();
    expect(queryAction("Resolve")).toBeNull();
  });

  it("keeps the comments while the daemon is away, and says why nothing can be sent", async () => {
    mount();
    await openActive();
    await comment();
    fireEvent.change(field(), { target: { value: "Later." } });
    act(() => fake.connect({ ...fake.connection, state: "disconnected" }));
    await waitFor(() => expect(action("Add comment").getAttribute("aria-disabled")).toBe("true"));
    expect(action("Add comment").getAttribute("title")).not.toBe("");
    expect(rowsUnder("Open")).toHaveLength(3);
    fireEvent.submit(composer());
    fireEvent.click(within(rowsUnder("Open")[0]!).getByRole("button", { name: "Resolve" }));
    expect(feedbackWrites()).toEqual([]);
    expect(field().value).toBe("Later.");
  });

  it("says a failed read of the comments, and reads again when asked", async () => {
    mount();
    await openActive();
    store.refuse(UI_FEEDBACK_LIST_METHOD, { code: "INTERNAL", message: "The daemon could not read the journal." });
    fireEvent.click(action("Comment"));
    expect(await screen.findByText("Could not read the comments")).toBeTruthy();
    expect(screen.getByText("The daemon could not read the journal.")).toBeTruthy();
    store.refuse(UI_FEEDBACK_LIST_METHOD, undefined);
    fireEvent.click(action("Try again"));
    await waitFor(() => expect(rowsUnder("Open")).toHaveLength(3));
  });

  it("says a view has no comments, and takes the first", async () => {
    mount();
    await openActive();
    fireEvent.click(screen.getByRole("button", { name: /^Plan board/ }));
    await screen.findByRole("article", { name: "Plan board" });
    await waitFor(() => expect(document.querySelector(".orrery-objhead")?.textContent).toContain("Plan board"));
    fireEvent.click(await screen.findByRole("button", { name: "Comment" }));
    expect(await screen.findByText("No comments on this view")).toBeTruthy();
    fireEvent.change(field(), { target: { value: "A start." } });
    fireEvent.submit(composer());
    await waitFor(() => expect(texts(rowsUnder("Open"))).toEqual(["A start."]));
    expect(calls(UI_FEEDBACK_ADD_METHOD)).toEqual([
      { viewId: PLAN_ID, revision: 1, text: "A start.", binding: FAKE_UI_BINDING },
    ]);
  });

  it("takes the dock back from the coordinator when a person asks for the comments, and only then", async () => {
    mount();
    await openActive();
    const head = (): string => dock()?.querySelector(".orrery-pane__head")?.textContent ?? "";
    act(() => fake.link(coordinatorUrl()));
    await waitFor(() => expect(head()).toContain("Coordinator"));
    /* Turning Comment on is asking to see the comments: they are not left behind the coordinator. */
    await comment();
    expect(head()).toContain("Comments");
    expect(head()).not.toContain("Coordinator");

    /* So is choosing a target in the view. */
    act(() => fake.link(coordinatorUrl()));
    await waitFor(() => expect(head()).toContain("Coordinator"));
    fireEvent.click(target(/^Comment on section In flight/));
    await waitFor(() => expect(head()).toContain("Comments"));

    /* A re-read of the comments is not: the coordinator stays where the person put it. */
    act(() => fake.link(coordinatorUrl()));
    await waitFor(() => expect(head()).toContain("Coordinator"));
    const reads = calls(UI_FEEDBACK_LIST_METHOD).length;
    act(() => {
      store.comment(ACTIVE_ID, { revision: 2, text: "From another window." });
    });
    await waitFor(() => expect(calls(UI_FEEDBACK_LIST_METHOD).length).toBeGreaterThan(reads));
    expect(head()).toContain("Coordinator");
    expect(viewWrites()).toEqual([]);
  });

  it("leaves the dock closed when the person closed it, until they choose a target", async () => {
    mount();
    await openActive();
    await comment();
    fireEvent.click(within(dock()!).getByRole("button", { name: /^Close panel/ }));
    expect(dock()).toBeNull();
    /* New content is not a person asking to see it. */
    act(() => {
      store.comment(ACTIVE_ID, { revision: 2, text: "From another window." });
    });
    await waitFor(() => expect(calls(UI_FEEDBACK_LIST_METHOD).length).toBeGreaterThan(1));
    expect(dock()).toBeNull();
    fireEvent.click(target(/^Comment on table active-table/));
    await waitFor(() => expect(dock()).not.toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(field()));
  });

  it("turns off: the targets go, the view is drawn as it was, and the dock shows what it showed", async () => {
    mount();
    const article = await openActive();
    await comment();
    fireEvent.click(action("Comment"));
    await waitFor(() => expect(targets()).toEqual([]));
    expect(article.querySelector(".orrery-views__commented")).toBeNull();
    expect(screen.queryByRole("region", { name: "Comments on this view" })).toBeNull();
    expect(dock()?.querySelector(".orrery-pane__head")?.textContent).toContain("Panel");
  });
});

describe("compare", () => {
  it("is not offered for a view with one revision", async () => {
    mount();
    await openActive();
    expect(queryAction("Compare")).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /^Plan board/ }));
    await screen.findByRole("article", { name: "Plan board" });
    await waitFor(() => expect(queryAction("Compare")).toBeNull());
  });

  it("names exactly the nodes that differ, and draws the two revisions side by side", async () => {
    mount();
    await openActive();
    await choose("Compare", /^With revision 3 from the coordinator/);
    const compared = await screen.findByRole("region", { name: "Revision 2 compared with revision 3" });
    const changes = within(compared).getByRole("region", { name: "What changed from revision 2 to revision 3" });
    expect(changes.querySelector(".orrery-views__diff-summary")?.textContent).toBe(
      `1${NBSP}block added · 0 removed · 1 changed`,
    );
    const group = (title: string): string[] =>
      [...within(changes).getByRole("heading", { name: title }).parentElement!.querySelectorAll("li")].map(
        (item) => item.textContent ?? "",
      );
    expect(group("Added")).toEqual(["figure Failed today failed-stat"]);
    expect(group("Changed")).toEqual(["table  active-table: columns"]);
    expect(within(changes).queryByRole("heading", { name: "Removed" })).toBeNull();
    expect(within(changes).queryByRole("heading", { name: "Data" })).toBeNull();

    /* The earlier revision first, then the later, each framed as Orrery frames a view. */
    const sides = sidesOf(compared);
    expect(sides.map((side) => side.getAttribute("aria-label"))).toEqual(["Revision 2", "Revision 3"]);
    expect(sides[0]!.querySelector(".orrery-viewframe__notice")?.textContent).toBe("Revision 2, the one you see.");
    expect(sides[1]!.querySelector(".orrery-viewframe__notice")?.textContent).toBe("Revision 3, not the one you see.");
    expect(sides[1]!.querySelector(".orrery-viewframe__meta")?.textContent).toContain("revision 3");
    /* A node the list names is boxed and labelled with the same word, on the side that has it. */
    const marks = (side: HTMLElement): [string | null, string | null][] =>
      [...side.querySelectorAll(".orrery-views__diffmark")].map((mark) => [
        mark.closest("[data-view-node]")?.getAttribute("data-view-node") ?? null,
        mark.querySelector(".orrery-views__diffmark-word")?.textContent ?? null,
      ]);
    expect(marks(sides[0]!)).toEqual([["active-table", "changed"]]);
    expect(marks(sides[1]!)).toEqual([
      ["active-table", "changed"],
      ["failed-stat", "added"],
    ]);
    /* Each side reads its own revision's data, as the person looking. The read starts in an
       effect, which can run after the side is on screen. */
    const asked = () => calls("ui.data.query").map((params) => (params as { revision: number }).revision);
    await waitFor(() => expect(asked()).toEqual(expect.arrayContaining([2, 3])));
    expect(viewWrites()).toEqual([]);
    expect(feedbackWrites()).toEqual([]);
  });

  it("puts the earlier revision first whichever one is on screen, and names what was removed", async () => {
    mount();
    await openActive();
    await choose("Compare", /^With revision 1 /);
    const compared = await screen.findByRole("region", { name: "Revision 1 compared with revision 2" });
    const removed = within(compared).getByRole("heading", { name: "Removed" }).parentElement!;
    expect([...removed.querySelectorAll("li")].map((item) => item.textContent)).toEqual(["bar list  queue-chart"]);
    const sides = sidesOf(compared);
    expect(sides[0]!.querySelector(".orrery-views__diffmark--removed .orrery-views__diffmark-word")?.textContent).toBe(
      "removed",
    );
    expect(sides[1]!.querySelector(".orrery-views__diffmark")).toBeNull();
  });

  it("says what it is comparing on its control, and stops when asked, with focus kept", async () => {
    mount();
    await openActive();
    await choose("Compare", /^With revision 3 /);
    await screen.findByRole("region", { name: "Revision 2 compared with revision 3" });
    const trigger = action("Comparing with revision 3");
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    await choose("Comparing with revision 3", /^Stop comparing$/);
    await screen.findByRole("article", { name: "Active work" });
    expect(screen.queryByRole("region", { name: /compared with/ })).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(action("Compare")));
  });

  it("is one way of looking at a time: comparing turns Comment off, and Comment stops comparing", async () => {
    mount();
    await openActive();
    await comment();
    await choose("Compare", /^With revision 3 /);
    await screen.findByRole("region", { name: "Revision 2 compared with revision 3" });
    expect(action("Comment").getAttribute("aria-pressed")).toBe("false");
    expect(targets()).toEqual([]);
    expect(screen.queryByRole("region", { name: "Comments on this view" })).toBeNull();

    fireEvent.click(action("Comment"));
    await screen.findByRole("region", { name: "Comments on this view" });
    expect(screen.queryByRole("region", { name: /compared with/ })).toBeNull();
    expect(queryAction("Compare")).not.toBeNull();
  });

  it("stops comparing a revision with itself when that revision is chosen to look at", async () => {
    mount();
    await openActive();
    await choose("Compare", /^With revision 3 /);
    await screen.findByRole("region", { name: "Revision 2 compared with revision 3" });
    await choose(REVISIONS, /^Revision 3 /);
    await waitFor(() => expect(screen.queryByRole("region", { name: /compared with/ })).toBeNull());
    await waitFor(() => expect(queryAction("Compare")).not.toBeNull());
    /* Ended, not suspended: going back does not bring the comparison back. */
    await choose(REVISIONS, /^Revision 2 /);
    await screen.findByRole("article", { name: "Active work" });
    await waitFor(() => expect(queryAction(REVISIONS)).not.toBeNull());
    expect(screen.queryByRole("region", { name: /compared with/ })).toBeNull();
    expect(queryAction("Compare")).not.toBeNull();
  });

  it("says a revision the daemon no longer holds, and one it cannot read", async () => {
    mount();
    await openActive();
    store.refuse(
      "ui.views.get",
      { code: "UI_VIEW_INVALID", message: "gone", details: { reason: "revision-missing" } },
      (params) => params["revision"] === 1,
    );
    await choose("Compare", /^With revision 1 /);
    expect(await screen.findByText("This daemon no longer holds revision 1")).toBeTruthy();
    store.refuse(
      "ui.views.get",
      { code: "INTERNAL", message: "The daemon could not read the journal." },
      (params) => params["revision"] === 3,
    );
    await choose("Comparing with revision 1", /^With revision 3 /);
    expect(await screen.findByText("Could not read revision 3")).toBeTruthy();
    expect(screen.getByText("The daemon could not read the journal.")).toBeTruthy();
  });

  it("says two revisions cannot be compared when this app cannot read one of them", async () => {
    const seed = seedCommented();
    seed[0]!.revisions[2]!.issues = [{ code: "unknown-kind", path: "root", message: "not in this catalog" }];
    mount({ seed });
    await openActive();
    await choose("Compare", /^With revision 3 /);
    const compared = await screen.findByRole("region", { name: "Revision 2 compared with revision 3" });
    expect(compared.textContent).toContain("These two revisions cannot be compared");
    expect(within(compared).getByText("This daemon no longer accepts this revision")).toBeTruthy();
    expect(compared.querySelector(".orrery-views__diffmark")).toBeNull();
  });

  it("says when two revisions describe the same view", async () => {
    const seed = seedCommented();
    seed[0]!.revisions[2]!.spec = seed[0]!.revisions[1]!.spec;
    mount({ seed });
    await openActive();
    await choose("Compare", /^With revision 3 /);
    const compared = await screen.findByRole("region", { name: "Revision 2 compared with revision 3" });
    expect(compared.textContent).toContain("The two revisions describe the same view");
  });
});

/**
 * A synthetic switch (#1972 review). The fake bridge runs the main process's half of the fence,
 * the real module (`main/ui-binding.ts`): `rebind` is the main process on another daemon or
 * grant, and a pushed connection snapshot with another `authority` is this window hearing of it.
 */
describe("comments across a switch of daemon or grant", () => {
  /** The grant the main process is on: it moves first, and the window hears of it after. */
  let mainGrant = 1;
  beforeEach(() => {
    mainGrant = 1;
  });
  /**
   * A new grant, on the same daemon. `main` is the main process moving, `heard` the window
   * hearing of it. The main process stays on the grant it was last moved to.
   */
  function regrant(authority: number, { main = true, heard = true }: { main?: boolean; heard?: boolean } = {}): void {
    if (main) mainGrant = authority;
    fake.rebind({ authority: mainGrant });
    if (heard) act(() => fake.connect({ ...fake.connection, authority }));
  }
  /** The second grant on the daemon these tests mount, as a binding. */
  const SECOND_GRANT = connectionScopeOf(0, 2);
  const flush = async (): Promise<void> => {
    for (let turn = 0; turn < 5; turn++) await Promise.resolve();
  };
  /** A call the test answers by hand, one at a time. */
  function byHand<T>() {
    const pending: ((answer: BridgeResult<T>) => void)[] = [];
    const handler = (): Promise<BridgeResult<T>> => new Promise((resolve) => pending.push(resolve));
    return { pending, handler };
  }
  const settle = async (run: () => void): Promise<void> => {
    await act(async () => {
      run();
      await Promise.resolve();
    });
  };
  /** One of the protocol's canned comments that is still open. */
  const first = feedbackFixture().find((item) => item.resolvedAt === undefined)!;

  it("hides the comments at once, lets go of the draft and reads again under the new grant", async () => {
    mount();
    await openActive();
    await comment();
    fireEvent.click(target(/^Comment on section In flight/));
    fireEvent.change(field(), { target: { value: "Half a thought" } });
    const reads = calls(UI_FEEDBACK_LIST_METHOD).length;

    const release = fake.hold(UI_FEEDBACK_LIST_METHOD);
    regrant(2);
    /* Before the new grant has answered: none of the old grant's comments, and no draft of its. */
    await waitFor(() => expect(screen.getByText("Loading the comments")).toBeTruthy());
    expect(document.querySelectorAll(".orrery-views__comment")).toHaveLength(0);
    expect(field().value).toBe("");
    expect(composer().textContent).toContain("the whole view");

    release();
    await waitFor(() => expect(rowsUnder("Open")).toHaveLength(3));
    expect(calls(UI_FEEDBACK_LIST_METHOD).length).toBeGreaterThan(reads);
    expect(feedbackWrites()).toEqual([]);
  });

  it("has a comment begun under the old grant refused, with nothing written, and keeps what was typed", async () => {
    mount();
    await openActive();
    await comment();
    fireEvent.change(field(), { target: { value: "Still too wide." } });
    /* The main process is on a new grant; the draft was begun under the old one. */
    regrant(2, { heard: false });
    fireEvent.submit(composer());
    const sentence =
      "Could not add the comment: the connection to the daemon changed since this was shown. Nothing was changed.";
    await waitFor(() => expect(said()).toBe(sentence));
    expect(heard.at(-1)).toBe(sentence);
    /* It left the window under the binding the draft was begun under, on the revision on screen. */
    expect(calls(UI_FEEDBACK_ADD_METHOD)).toEqual([
      { viewId: ACTIVE_ID, revision: 2, text: "Still too wide.", binding: FAKE_UI_BINDING },
    ]);
    expect(store.find(ACTIVE_ID)!.feedback).toHaveLength(4);
    expect(field().value).toBe("Still too wide.");

    /* When the window is on the new grant the draft is let go; one begun there is taken. */
    regrant(2, { main: false });
    await waitFor(() => expect(field().value).toBe(""));
    await waitFor(() => expect(rowsUnder("Open")).toHaveLength(3));
    fireEvent.change(field(), { target: { value: "Still too wide." } });
    fireEvent.submit(composer());
    await waitFor(() => expect(rowsUnder("Open")).toHaveLength(4));
    expect(calls(UI_FEEDBACK_ADD_METHOD).at(-1)).toEqual({
      viewId: ACTIVE_ID,
      revision: 2,
      text: "Still too wide.",
      binding: SECOND_GRANT,
    });
  });

  it("never takes up a grant this window has not heard of: emptied and begun again, a draft is still the old grant's", async () => {
    mount();
    await openActive();
    await comment();
    fireEvent.change(field(), { target: { value: "One" } });
    /* The main process moves to a new grant on the same daemon, and this window has not heard.
       The daemon says the view changed: whatever is read again in that interval names the old
       grant, so nothing on screen comes to carry the new one. */
    const reads = () => [UI_FEEDBACK_LIST_METHOD, "ui.views.list", "ui.views.get"].map((m) => calls(m).length);
    const before = reads();
    regrant(2, { heard: false });
    await act(async () => {
      store.propose(ACTIVE_ID, commentedSpecs().third);
      await flush();
    });
    expect(reads()).toEqual(before);

    fireEvent.change(field(), { target: { value: "One more" } });
    fireEvent.submit(composer());
    await waitFor(() => expect(said()).toContain("Could not add the comment: the connection to the daemon changed"));
    expect(calls(UI_FEEDBACK_ADD_METHOD).at(-1)).toMatchObject({ text: "One more", binding: FAKE_UI_BINDING });

    /* Emptied and begun again, with the window still on the old grant: it is bound to that same
       grant, not to the one the main process is on, and is refused again. */
    fireEvent.change(field(), { target: { value: "" } });
    fireEvent.change(field(), { target: { value: "Begun again" } });
    fireEvent.submit(composer());
    await waitFor(() => expect(calls(UI_FEEDBACK_ADD_METHOD)).toHaveLength(2));
    expect(calls(UI_FEEDBACK_ADD_METHOD).at(-1)).toMatchObject({ text: "Begun again", binding: FAKE_UI_BINDING });
    await waitFor(() => expect(said()).toContain("Could not add the comment: the connection to the daemon changed"));
    expect(store.find(ACTIVE_ID)!.feedback).toHaveLength(4);
    expect(field().value).toBe("Begun again");

    /* The window hears of the new grant: same daemon, and the draft is discarded all the same. */
    regrant(2, { main: false });
    await waitFor(() => expect(field().value).toBe(""));
    await waitFor(() => expect(rowsUnder("Open")).toHaveLength(3));
    expect(said()).toBe("");
    /* Nothing of it is left to send: a press now sends no comment under the new grant. */
    fireEvent.submit(composer());
    await act(flush);
    expect(calls(UI_FEEDBACK_ADD_METHOD)).toHaveLength(2);
    expect(store.find(ACTIVE_ID)!.feedback).toHaveLength(4);

    /* A comment typed under the new grant is the new grant's. */
    fireEvent.change(field(), { target: { value: "Typed under the new grant" } });
    fireEvent.submit(composer());
    await waitFor(() => expect(texts(rowsUnder("Open"))).toContain("Typed under the new grant"));
    expect(calls(UI_FEEDBACK_ADD_METHOD).at(-1)).toMatchObject({
      text: "Typed under the new grant",
      binding: SECOND_GRANT,
    });
  });

  it("sends no comment under a binding that is not this window's own connection", async () => {
    fake = installBridge({});
    teardown.push(fake.install());
    store = installViews(fake, seedCommented());
    const hook = renderHook(() => useViewFeedback(ACTIVE_ID, 1, true, true));
    await waitFor(() => expect(hook.result.current.state.phase).toBe("ready"));
    const params = { viewId: ACTIVE_ID, revision: 2, text: "Too wide." };
    /* A draft that somehow carried the grant the main process is on, which this window is not. */
    fake.rebind({ authority: 2 });
    let taken = true;
    await act(async () => {
      taken = await hook.result.current.add(params, SECOND_GRANT);
    });
    expect(taken).toBe(false);
    expect(feedbackWrites()).toEqual([]);
    expect(hook.result.current.refusal).toContain("the connection to the daemon changed");
    /* And none with no binding at all. */
    await act(async () => {
      taken = await hook.result.current.add(params, undefined);
    });
    expect(taken).toBe(false);
    expect(feedbackWrites()).toEqual([]);
    expect(store.find(ACTIVE_ID)!.feedback).toHaveLength(4);
    hook.unmount();
  });

  it("has a resolve from a screen read under the old grant refused, with nothing resolved", async () => {
    mount();
    await openActive();
    await comment();
    regrant(2, { heard: false });
    fireEvent.click(within(rowsUnder("Open")[0]!).getByRole("button", { name: "Resolve" }));
    await waitFor(() =>
      expect(said()).toBe(
        "Could not resolve the comment: the connection to the daemon changed since this was shown. Nothing was changed.",
      ),
    );
    expect(calls(UI_FEEDBACK_RESOLVE_METHOD)).toEqual([
      { viewId: ACTIVE_ID, feedbackId: "vev_01JZ0000000000000000000002", binding: FAKE_UI_BINDING },
    ]);
    expect(store.find(ACTIVE_ID)!.feedback!.filter((item) => item.resolvedAt === undefined)).toHaveLength(3);
    expect(rowsUnder("Open")).toHaveLength(3);
  });

  it("drops the old grant's late comments, even ones the main process let through", async () => {
    mount();
    await openActive();
    await comment();
    const { pending, handler } = byHand<UiFeedbackListResult>();
    fake.script({ [UI_FEEDBACK_LIST_METHOD]: handler });
    /* A re-read is out under the old grant when the grant moves. */
    act(() => store.propose(ACTIVE_ID, commentedSpecs().third));
    await waitFor(() => expect(pending).toHaveLength(1));
    regrant(2);
    await waitFor(() => expect(pending).toHaveLength(2));
    expect(document.querySelectorAll(".orrery-views__comment")).toHaveLength(0);

    const answer = (text: string): BridgeResult<UiFeedbackListResult> => ({
      ok: true,
      result: { view: store.find(ACTIVE_ID)!.summary, feedback: [{ ...first, text }], asOf: VIEWS_AS_OF },
    });
    /* As if the main process had handed the old grant's answer over: this window drops it itself. */
    fake.rebind({ authority: 1 });
    await settle(() => pending[0]!(answer("From the old grant.")));
    await act(flush);
    expect(screen.queryByText("From the old grant.")).toBeNull();
    expect(document.querySelectorAll(".orrery-views__comment")).toHaveLength(0);
    fake.rebind({ authority: 2 });
    await settle(() => pending[1]!(answer("From this grant.")));
    await waitFor(() => expect(texts(rowsUnder("Open"))).toEqual(["From this grant."]));
  });

  it("does not fold a comment's or a resolve's late answer into the comments now on screen", async () => {
    mount();
    await openActive();
    await comment();
    const adds = byHand<UiFeedbackResult>();
    const resolves = byHand<UiFeedbackResult>();
    fake.script({ [UI_FEEDBACK_ADD_METHOD]: adds.handler, [UI_FEEDBACK_RESOLVE_METHOD]: resolves.handler });
    fireEvent.change(field(), { target: { value: "Sent before the switch." } });
    fireEvent.submit(composer());
    fireEvent.click(within(rowsUnder("Open")[0]!).getByRole("button", { name: "Resolve" }));
    await waitFor(() => expect(adds.pending.length + resolves.pending.length).toBe(2));

    regrant(2);
    await waitFor(() => expect(rowsUnder("Open")).toHaveLength(3));
    const said0 = heard.length;
    const view = store.find(ACTIVE_ID)!.summary;
    await settle(() =>
      adds.pending[0]!({
        ok: true,
        result: {
          feedback: { ...first, id: "vev_01JZ0000000000000000000009", text: "Sent before the switch." },
          view,
          asOf: VIEWS_AS_OF,
        },
      }),
    );
    await settle(() =>
      resolves.pending[0]!({
        ok: true,
        result: { feedback: { ...first, resolvedAt: VIEWS_AS_OF }, view, asOf: VIEWS_AS_OF },
      }),
    );
    expect(texts(rowsUnder("Open"))).not.toContain("Sent before the switch.");
    expect(rowsUnder("Open")).toHaveLength(3);
    /* Nothing is announced about an answer that is not this connection's, and nothing is left waiting. */
    expect(heard.slice(said0)).toEqual([]);
    expect(said()).toBe("");
    expect(
      within(rowsUnder("Open")[0]!).getByRole("button", { name: "Resolve" }).getAttribute("aria-disabled"),
    ).toBeNull();
    expect(field().readOnly).toBe(false);
  });

  it("drops a late refusal too, and lets go of the comments when the daemon refuses access", async () => {
    mount();
    await openActive();
    await comment();
    const adds = byHand<UiFeedbackResult>();
    fake.script({ [UI_FEEDBACK_ADD_METHOD]: adds.handler });
    fireEvent.change(field(), { target: { value: "Sent before the switch." } });
    fireEvent.submit(composer());
    await waitFor(() => expect(adds.pending).toHaveLength(1));
    regrant(2);
    await waitFor(() => expect(rowsUnder("Open")).toHaveLength(3));
    const said0 = heard.length;
    await settle(() => adds.pending[0]!({ ok: false, error: { code: "UI_RATE_LIMITED", message: "slow down" } }));
    expect(said()).toBe("");
    expect(heard.slice(said0)).toEqual([]);

    /* The daemon refuses this caller: the comments read before are not kept as the last known. */
    fake.fail(UI_FEEDBACK_LIST_METHOD, { code: "AUTH_FORBIDDEN", message: "not allowed" });
    act(() => store.propose(ACTIVE_ID, commentedSpecs().third));
    expect(await screen.findByText("Could not read the comments")).toBeTruthy();
    expect(document.querySelectorAll(".orrery-views__comment")).toHaveLength(0);
  });
});
