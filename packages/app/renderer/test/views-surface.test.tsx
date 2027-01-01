// @vitest-environment happy-dom
/**
 * The Views surface (#1971), through the chrome that mounts it and against a store of views
 * scripted over the fake bridge (`fixtures-views.ts`).
 *
 * What is held here is the issue's list: the surface exists only for a daemon that lists the
 * methods; a person's views are listed Pinned, then Drafts, then the rest, with an agent's work
 * labelled as an agent's; looking at a revision is never choosing it; Keep, Use this revision,
 * Pin, Rename and Delete are each the person's own call and nothing else writes; Delete asks on
 * the view's own row; focus is handed to a neighbour when the control holding it leaves; and a
 * link to a view lands on it, or on a sentence saying why it cannot.
 *
 * And what the surface is bound to (#1971 review): everything on it was read under one daemon
 * and one grant, and each choice carries the binding it was shown under. A synthetic switch
 * (another daemon, a new grant on the same one) hides what was read at once, withdraws an open
 * question, has a choice from before refused without a write, and drops a late reply.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { SURFACE_PRESENTATION } from "@orrery/design";
import { UI_READ_METHODS } from "@orrery/protocol";
import { viewUrl } from "../src/route-table.js";
import { FAKE_UI_BINDING, type FakeBridge } from "./fake-bridge.js";
import {
  ACTIVE_ID,
  DRAFT_ID,
  PLAN_ID,
  connectionWithViews,
  installViews,
  seedViews,
  specFixture,
  type StoredView,
  type ViewStore,
} from "./fixtures-views.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let store: ViewStore;
let h: Harness;

interface MountOptions {
  deepLink?: string;
  /** No `ui.*` method listed: a daemon with the flag off. */
  flagOff?: boolean;
  seed?: StoredView[];
  /** The methods the daemon lists; every `ui.*` method by default. */
  methods?: readonly string[];
}

function mount({ deepLink, flagOff = false, seed, methods }: MountOptions = {}): void {
  fake = installBridge(deepLink === undefined ? {} : { deepLink });
  teardown.push(fake.install());
  if (!flagOff) {
    store = installViews(fake, seed);
    if (methods !== undefined) fake.connect({ ...connectionWithViews(fake, []), methods: [...methods] });
  }
  h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
});

const nav = (): HTMLElement => screen.getByRole("navigation", { name: "Surfaces" });
const railItems = (): string[] => [...nav().querySelectorAll("button")].map((button) => button.title);
const activeSurface = (): string | null => nav().querySelector('[aria-current="page"]')?.textContent ?? null;
const landing = (): HTMLElement | undefined =>
  screen.queryAllByRole("status").find((element) => element.textContent?.includes("Dismiss"));
const calls = (method: string): unknown[] => fake.calls.filter((call) => call.method === method).map((c) => c.params);
const writes = (): string[] =>
  fake.calls
    .map((call) => call.method)
    .filter((method) => /^ui\.views\.(activate|pin|unpin|rename|delete)$/.test(method));

async function openViews(): Promise<HTMLElement> {
  fireEvent.click(await screen.findByRole("button", { name: "Views" }));
  return screen.findByRole("region", { name: "Your views" });
}
const list = (): HTMLElement => screen.getByRole("region", { name: "Your views" });
const row = (title: string): HTMLElement => within(list()).getByRole("button", { name: new RegExp(`^${title}`) });
const rowsUnder = (group: string): string[] => {
  const heading = within(list()).getByRole("heading", { name: group });
  return [...heading.parentElement!.querySelectorAll("[data-view-row]")].map(
    (button) => button.querySelector(".orrery-objid-named__name")?.textContent ?? button.textContent ?? "",
  );
};
/** The open view's frame, once the chrome's header has its controls too (they arrive an effect later). */
async function frame(title: string): Promise<HTMLElement> {
  const article = await screen.findByRole("article", { name: title });
  /* The title can be in the header from an earlier report, before the controls are: wait for both. */
  await waitFor(() => {
    const header = document.querySelector(".orrery-objhead");
    expect(header?.textContent).toContain(title);
    expect(header?.querySelector(".orrery-views__actions")).not.toBeNull();
  });
  return article;
}
const notice = (): string | null => document.querySelector(".orrery-viewframe__notice")?.textContent ?? null;
/** What a refused change said, on the view it was about. */
const refusal = (): string | null => document.querySelector(".orrery-views__refusal")?.textContent ?? null;
const meta = (): string => document.querySelector(".orrery-viewframe__meta")?.textContent ?? "";
/** The Revisions menu, named by the revision on screen, as its button reads. */
const REVISIONS = /^Revision \d+, choose a revision$/;
const action = (name: string | RegExp): HTMLElement => screen.getByRole("button", { name });
const queryAction = (name: string | RegExp): HTMLElement | null => screen.queryByRole("button", { name });
async function choose(menu: string | RegExp, item: RegExp): Promise<void> {
  fireEvent.click(await screen.findByRole("button", { name: menu }));
  fireEvent.click(await screen.findByRole("menuitem", { name: item }));
}

describe("a daemon that does not list the methods", () => {
  it("leaves the rail, the shortcuts and the palette exactly as they were", async () => {
    mount({ flagOff: true });
    await screen.findByRole("button", { name: "Attention" });
    expect(railItems()).toEqual(["Attention", "Runs", "Plan", "Workflows", "Agents", "Settings", "Machines"]);

    fireEvent.keyDown(window, { key: "8", code: "Digit8", metaKey: true });
    expect(activeSurface()).toContain("Attention");

    fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true });
    const palette = await screen.findByRole("dialog", { name: "Command palette" });
    await within(palette).findByRole("option", { name: /Go to Machines/ });
    expect(within(palette).queryByRole("option", { name: /Go to Views/ })).toBeNull();
    expect(fake.calls.some((call) => call.method.startsWith("ui."))).toBe(false);
  });

  it("answers a link to a view with a sentence that says why, and stays where it was", async () => {
    mount({ flagOff: true, deepLink: viewUrl(ACTIVE_ID) });
    await waitFor(() => expect(landing()?.textContent).toContain("This daemon does not offer views"));
    expect(landing()?.textContent).toContain(ACTIVE_ID);
    expect(activeSurface()).toContain("Attention");
    expect(railItems()).not.toContain("Views");
  });

  it("holds a link that arrives before any daemon has answered, and follows it when one does", async () => {
    fake = installBridge({ deepLink: viewUrl(ACTIVE_ID, 2) });
    teardown.push(fake.install());
    fake.connect({ state: "reconnecting", since: "2026-12-10T14:00:00.000Z" });
    h = harness();
    teardown.push(h.dispose);
    renderChrome(h);
    await waitFor(() =>
      expect(landing()?.textContent).toContain("No daemon is answering, so this view cannot be read"),
    );
    expect(railItems()).not.toContain("Views");

    act(() => {
      fake.connect({ state: "live", since: "2026-12-10T14:01:00.000Z", capabilities: [], methods: ["hello"] });
      store = installViews(fake);
    });
    await frame("Active work");
    expect(activeSurface()).toContain("Views");
    expect(notice()).toContain("Proposed revision 2 from the coordinator");
    expect(landing()).toBeUndefined();
  });
});

describe("the rail and the list", () => {
  it("puts Views last in the rail with its designed glyph and ⌘8, and keeps every other key", async () => {
    mount();
    await screen.findByRole("button", { name: "Views" });
    expect(railItems()).toEqual(["Attention", "Runs", "Plan", "Workflows", "Agents", "Settings", "Machines", "Views"]);
    const item = screen.getByRole("button", { name: "Views" });
    expect(item.querySelector(".orrery-nav__glyph")?.textContent).toBe(SURFACE_PRESENTATION.views.glyph);

    fireEvent.keyDown(window, { key: "8", code: "Digit8", metaKey: true });
    await waitFor(() => expect(activeSurface()).toContain("Views"));
    fireEvent.keyDown(window, { key: "7", code: "Digit7", metaKey: true });
    await waitFor(() => expect(activeSurface()).toContain("Machines"));
  });

  it("lists Pinned, then Drafts, then the rest, and labels an agent's draft as an agent's", async () => {
    mount();
    await openViews();
    await waitFor(() => expect(rowsUnder("Pinned")).toEqual(["Active work"]));
    expect(rowsUnder("Drafts")).toEqual(["A note"]);
    expect(rowsUnder("Views")).toEqual(["Plan board"]);
    expect(within(list()).getByText(/^3\sviews$/)).toBeTruthy();

    /* The badge is on the row, not in the name: what waits there and whose it is. */
    const badges = [...list().querySelectorAll(".orrery-views__badge")].map((badge) => [
      badge.textContent,
      badge.getAttribute("title"),
    ]);
    expect(badges).toEqual([
      ["agent proposal", "Revision 2 from the coordinator waits; you see revision 1"],
      ["agent draft", "Draft from an agent, not kept"],
    ]);
    /* Every row names its view by `ObjectId`: the name, then the view's glyph and its tail. */
    expect(row("Active work").textContent).toContain(ACTIVE_ID.slice(-6));
    /* A row with something waiting is the declared two-line variant, the label under the
       name; a row with nothing waiting is one line. */
    const twoLine = (title: string): boolean =>
      row(title).closest("li")!.className.includes("orrery-views__row--two-line");
    expect(["Active work", "A note", "Plan board"].map(twoLine)).toEqual([true, true, false]);
  });

  it("opens the first view with Orrery's frame: who designed it, which revision, how old the data", async () => {
    mount();
    await openViews();
    const article = await frame("Active work");
    await waitFor(() => expect(meta()).toContain("data as of"));
    expect(meta()).toContain("Designed by the coordinator");
    expect(meta()).toContain("revision 1");
    /* A newer revision waits, and the bar says so without showing it. */
    expect(notice()).toBe("The coordinator proposed revision 2. Choose it under Revisions to look at it.");
    /* The view itself is drawn by the spec renderer, from the daemon's answer for this person. */
    expect(within(article).getByText("Waiting on you")).toBeTruthy();
    expect(calls("ui.data.query")[0]).toEqual({ viewId: ACTIVE_ID, revision: 1 });
    expect(row("Active work").getAttribute("aria-current")).toBe("true");
    expect(writes()).toEqual([]);
  });

  it("names the open view in the chrome's header, with Copy link and Copy id on its crumb", async () => {
    mount();
    await openViews();
    await frame("Active work");
    const header = document.querySelector<HTMLElement>(".orrery-objhead")!;
    expect(header.textContent).toContain("Active work");
    const copied: string[] = [];
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: (text: string) => Promise.resolve(void copied.push(text)) },
    });
    teardown.push(() => Reflect.deleteProperty(navigator, "clipboard"));
    fireEvent.click(within(header).getByRole("button", { name: "Links for Active work" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /Copy link/ }));
    fireEvent.click(within(header).getByRole("button", { name: "Links for Active work" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /Copy id/ }));
    expect(copied).toEqual([viewUrl(ACTIVE_ID), ACTIVE_ID]);
  });

  it("says there are no views yet, and still has a place that scrolls", async () => {
    mount({ seed: [] });
    await openViews();
    expect(await screen.findByText("No views yet")).toBeTruthy();
    expect(within(list()).getByText(/^0\sviews$/)).toBeTruthy();
    expect(document.querySelector(".orrery-objhead")).toBeNull();
  });

  it("says a failed first read, and reads again when asked", async () => {
    mount();
    fake.fail("ui.views.list", { code: "INTERNAL", message: "The view store could not be read." });
    await openViews();
    expect(await screen.findByText("Could not read your views")).toBeTruthy();
    expect(screen.getByText("The view store could not be read.")).toBeTruthy();
    store = installViews(fake);
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await frame("Active work");
  });
});

describe("revisions", () => {
  it("previews a revision without choosing it, and uses it only when the person says so", async () => {
    mount();
    await openViews();
    await frame("Active work");
    fireEvent.click(action(REVISIONS));
    const items = (await screen.findAllByRole("menuitem")).map((item) => item.textContent);
    expect(items[0]).toMatch(/^Revision 2 from the coordinator, /);
    expect(items[1]).toMatch(/^Revision 1 from the coordinator, .*current$/i);
    fireEvent.click(screen.getByRole("menuitem", { name: /Revision 2/ }));

    await waitFor(() =>
      expect(notice()).toBe("Proposed revision 2 from the coordinator. You see revision 1 until you use this one."),
    );
    expect(meta()).toContain("revision 2");
    /* The author's change note, under a lead-in that says whose words it is. */
    expect(screen.getByText("Change note from the coordinator")).toBeTruthy();
    expect(screen.getByText("Adds the steps of the newest run.")).toBeTruthy();
    expect(calls("ui.views.get").at(-1)).toEqual({ viewId: ACTIVE_ID, revision: 2 });
    /* Looking wrote nothing, and what the person sees elsewhere has not moved. */
    expect(writes()).toEqual([]);
    expect(store.find(ACTIVE_ID)!.summary.currentRevision).toBe(1);

    /* Switching away and back changes nothing either. */
    fireEvent.click(row("Plan board"));
    await frame("Plan board");
    fireEvent.click(row("Active work"));
    await waitFor(() => expect(meta()).toContain("revision 1"));
    expect(writes()).toEqual([]);

    await choose(REVISIONS, /Revision 2/);
    const use = await screen.findByRole("button", { name: "Use this revision" });
    use.focus();
    fireEvent.click(use);
    await waitFor(() => expect(queryAction("Use this revision")).toBeNull());
    expect(calls("ui.views.activate")).toEqual([{ viewId: ACTIVE_ID, revision: 2, binding: FAKE_UI_BINDING }]);
    expect(store.find(ACTIVE_ID)!.summary.currentRevision).toBe(2);
    await waitFor(() => expect(notice()).toBeNull());
    expect(meta()).toContain("revision 2");
    /* The control that held focus left: the one beside it has it, not the page. */
    expect(document.activeElement).toBe(action("Unpin"));
    expect(within(list()).queryByText("agent proposal")).toBeNull();
  });

  it("goes back to an earlier revision the same way, and says it is earlier", async () => {
    const seed = seedViews();
    seed[0]!.summary = { ...seed[0]!.summary, currentRevision: 2 };
    mount({ seed });
    await openViews();
    await frame("Active work");
    await choose(REVISIONS, /Revision 1/);
    await waitFor(() =>
      expect(notice()).toBe("Earlier revision 1 from the coordinator. You see revision 2 until you use this one."),
    );
    /* Choosing the current one again ends the preview. */
    await choose(REVISIONS, /Revision 2/);
    await waitFor(() => expect(notice()).toBeNull());
    await waitFor(() => expect(queryAction("Use this revision")).toBeNull());
    expect(writes()).toEqual([]);
  });

  it("re-reads when the daemon says a view changed, and shows a proposal that arrived", async () => {
    mount();
    await openViews();
    await frame("Plan board").catch(() => undefined);
    fireEvent.click(row("Plan board"));
    await frame("Plan board");
    expect(notice()).toBeNull();
    const before = calls("ui.views.list").length;

    act(() => store.propose(PLAN_ID, specFixture("valid/minimal.json"), "Simpler."));
    await waitFor(() =>
      expect(notice()).toBe("The coordinator proposed revision 2. Choose it under Revisions to look at it."),
    );
    expect(calls("ui.views.list").length).toBe(before + 1);
    expect(within(list()).getAllByText("agent proposal")).toHaveLength(2);
    expect(meta()).toContain("revision 1");
  });

  it("draws nothing from a revision this daemon no longer accepts", async () => {
    const seed = seedViews();
    seed[2]!.revisions[0]!.issues = [{ path: "/root", code: "unknown-kind", message: "no such kind" }];
    mount({ seed });
    await openViews();
    fireEvent.click(row("Plan board"));
    await frame("Plan board");
    expect(screen.getByText("This daemon no longer accepts this view")).toBeTruthy();
    expect(calls("ui.data.query").some((params) => (params as { viewId: string }).viewId === PLAN_ID)).toBe(false);
    expect(meta()).toContain("no data read yet");
  });
});

describe("keep, pin and rename", () => {
  it("keeps an agent's draft only when the person presses Keep", async () => {
    mount();
    await openViews();
    fireEvent.click(row("A note"));
    await frame("A note");
    expect(notice()).toMatch(/^Draft from an agent, not kept\. It is removed on .+ unless you keep it\.$/);
    expect(meta()).toContain("Designed by an agent");
    /* A note inside the view is the same author's, from the daemon's record. */
    expect(screen.getByText("Note from an agent")).toBeTruthy();
    expect(screen.getByText("Change note from an agent")).toBeTruthy();

    const keep = action("Keep");
    keep.focus();
    fireEvent.click(keep);
    await waitFor(() => expect(queryAction("Keep")).toBeNull());
    expect(calls("ui.views.activate")).toEqual([{ viewId: DRAFT_ID, revision: 1, binding: FAKE_UI_BINDING }]);
    expect(rowsUnder("Views")).toEqual(["A note", "Plan board"]);
    expect(within(list()).queryByRole("heading", { name: "Drafts" })).toBeNull();
    expect(notice()).toBeNull();
    expect(document.activeElement).toBe(action("Pin"));
  });

  it("pins and unpins, and a pin keeps a draft", async () => {
    mount();
    await openViews();
    await frame("Active work");
    fireEvent.click(action("Unpin"));
    await waitFor(() => expect(queryAction("Pin")).not.toBeNull());
    expect(calls("ui.views.unpin")).toEqual([{ viewId: ACTIVE_ID, binding: FAKE_UI_BINDING }]);
    expect(within(list()).queryByRole("heading", { name: "Pinned" })).toBeNull();

    fireEvent.click(row("A note"));
    await frame("A note");
    fireEvent.click(action("Pin"));
    await waitFor(() => expect(rowsUnder("Pinned")).toEqual(["A note"]));
    expect(calls("ui.views.pin")).toEqual([{ viewId: DRAFT_ID, binding: FAKE_UI_BINDING }]);
    await waitFor(() => expect(queryAction("Keep")).toBeNull());
    expect(store.find(DRAFT_ID)!.summary.status).toBe("kept");
  });

  it("renames in place, checks the name first, and hands focus back to More", async () => {
    mount();
    await openViews();
    await frame("Active work");
    await choose("More actions for this view", /Rename/);
    const form = await screen.findByRole("form", { name: "Rename this view" });
    const input = within(form).getByLabelText<HTMLInputElement>("Name");
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(input.value).toBe("Active work");

    fireEvent.change(input, { target: { value: "   " } });
    fireEvent.submit(form);
    expect(within(form).getByRole("alert").textContent).toBe("A view needs a name.");
    fireEvent.change(input, { target: { value: "x".repeat(81) } });
    fireEvent.submit(form);
    expect(within(form).getByRole("alert").textContent).not.toBe("");
    expect(calls("ui.views.rename")).toEqual([]);

    fireEvent.change(input, { target: { value: "  What is running " } });
    expect(within(form).queryByRole("alert")).toBeNull();
    fireEvent.submit(form);
    await frame("What is running");
    expect(calls("ui.views.rename")).toEqual([
      { viewId: ACTIVE_ID, title: "What is running", binding: FAKE_UI_BINDING },
    ]);
    expect(rowsUnder("Pinned")).toEqual(["What is running"]);
    expect(screen.queryByRole("form", { name: "Rename this view" })).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(action("More actions for this view")));
  });

  it("closes the rename bar on Cancel, on Esc and on an unchanged name without writing", async () => {
    mount();
    await openViews();
    await frame("Active work");
    await choose("More actions for this view", /Rename/);
    fireEvent.click(within(await screen.findByRole("form")).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("form")).toBeNull();

    await choose("More actions for this view", /Rename/);
    await screen.findByRole("form");
    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(screen.queryByRole("form")).toBeNull());

    await choose("More actions for this view", /Rename/);
    fireEvent.submit(await screen.findByRole("form"));
    expect(screen.queryByRole("form")).toBeNull();
    expect(writes()).toEqual([]);
  });

  it("says what the daemon refused, on the view, and keeps what was typed", async () => {
    mount();
    await openViews();
    await frame("Active work");
    fake.fail("ui.views.rename", {
      code: "UI_VIEW_INVALID",
      message: "expectedRevision 1 is not the latest",
      details: { reason: "revision-stale" },
    });
    await choose("More actions for this view", /Rename/);
    const form = await screen.findByRole("form");
    fireEvent.change(within(form).getByLabelText("Name"), { target: { value: "Renamed" } });
    fireEvent.submit(form);
    await waitFor(() =>
      expect(refusal()).toBe(
        "Could not rename the view: the view changed while you were looking; it has been read again.",
      ),
    );
    expect(within(screen.getByRole("form")).getByLabelText<HTMLInputElement>("Name").value).toBe("Renamed");

    fake.fail("ui.views.pin", { code: "AUTH_FORBIDDEN", message: "missing-permission:ui.manage" });
    fake.fail("ui.views.unpin", { code: "AUTH_FORBIDDEN", message: "missing-permission:ui.manage" });
    /* The header is the chrome's, an effect behind the surface: wait for it to say the rename is over. */
    await waitFor(() => expect(action("Unpin").getAttribute("aria-disabled")).toBeNull());
    fireEvent.click(action("Unpin"));
    await waitFor(() =>
      expect(refusal()).toBe("Could not unpin the view: your access to this daemon does not include changing views."),
    );
    expect(rowsUnder("Pinned")).toEqual(["Active work"]);
  });
});

describe("delete", () => {
  async function arm(): Promise<HTMLElement> {
    await choose("More actions for this view", /Delete/);
    return within(list()).findByRole("group", { name: "Confirm deleting Active work" });
  }

  it("asks on the view's own row: Keep first and focused, the consequence under it, Esc keeps", async () => {
    mount();
    await openViews();
    await frame("Active work");
    /* Delete is the menu's danger item and never the one focus lands on. */
    fireEvent.click(action("More actions for this view"));
    const items = await screen.findAllByRole("menuitem");
    expect(items.map((item) => item.textContent)).toEqual(["Rename", `${"\u2715"}Delete`]);
    expect(document.activeElement).toBe(items[0]);
    fireEvent.click(items[1]!);

    const ask = await within(list()).findByRole("group", { name: "Confirm deleting Active work" });
    const [keep, confirm] = within(ask).getAllByRole("button");
    expect(keep!.textContent).toBe("Keep");
    expect(confirm!.textContent).toBe("\u2715 Confirm delete");
    await waitFor(() => expect(document.activeElement).toBe(keep));
    const armed = ask.closest("li")!;
    expect(armed.className).toContain("orrery-views__row--two-line");
    const consequence = document.getElementById(confirm!.getAttribute("aria-describedby")!)!;
    expect(consequence.textContent).toBe(
      "Deletes Active work and its 2\u00a0revisions from this daemon. It cannot be brought back.",
    );
    expect(consequence.getAttribute("title")).toBe(consequence.textContent);

    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(within(list()).queryByRole("group")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(action("More actions for this view")));

    fireEvent.click(within(await arm()).getByRole("button", { name: "Keep" }));
    await waitFor(() => expect(within(list()).queryByRole("group")).toBeNull());
    expect(writes()).toEqual([]);
    expect(store.views).toHaveLength(3);
  });

  it("keeps the view when focus leaves the armed row", async () => {
    mount();
    await openViews();
    await frame("Active work");
    const ask = await arm();
    const keep = within(ask).getByRole("button", { name: "Keep" });
    await waitFor(() => expect(document.activeElement).toBe(keep));
    fireEvent.blur(keep, { relatedTarget: row("Plan board") });
    await waitFor(() => expect(within(list()).queryByRole("group")).toBeNull());
    expect(writes()).toEqual([]);
  });

  it("deletes on Confirm, moves focus to the row that takes its place, and says what may remain", async () => {
    mount();
    await openViews();
    await frame("Active work");
    const ask = await arm();
    const confirm = within(ask).getByRole("button", { name: /Confirm delete/ });
    confirm.focus();
    fireEvent.click(confirm);

    await waitFor(() => expect(within(list()).queryByText("Active work")).toBeNull());
    expect(calls("ui.views.delete")).toEqual([{ viewId: ACTIVE_ID, binding: FAKE_UI_BINDING }]);
    expect(
      within(list()).getByText(
        "Deleted Active work. Copies may remain in backups and exported copies, which this daemon cannot reach.",
      ),
    ).toBeTruthy();
    /* The next view is open, and its row has the focus the deleted row was holding. */
    await frame("A note");
    expect(document.activeElement).toBe(row("A note"));
    expect(within(list()).getByText(/^2\sviews$/)).toBeTruthy();
  });

  it("moves focus to the list when the last view is deleted", async () => {
    mount({ seed: [seedViews()[0]!] });
    await openViews();
    await frame("Active work");
    const confirm = within(await arm()).getByRole("button", { name: /Confirm delete/ });
    confirm.focus();
    fireEvent.click(confirm);
    expect(await screen.findByText("No views yet")).toBeTruthy();
    expect(document.activeElement).toBe(list());
  });

  it("leaves the view where it is when the daemon refuses, and says so", async () => {
    mount();
    await openViews();
    await frame("Active work");
    fake.fail("ui.views.delete", { code: "UI_RATE_LIMITED", message: "slow down", details: { retryAfterMs: 500 } });
    fireEvent.click(within(await arm()).getByRole("button", { name: /Confirm delete/ }));
    await waitFor(() =>
      expect(refusal()).toBe("Could not delete the view: this daemon is being asked too often. Try again in a moment."),
    );
    /* Said once more into the app's one live region, and nowhere else. */
    expect(screen.getAllByText(refusal()!)).toHaveLength(2);
    expect(rowsUnder("Pinned")).toEqual(["Active work"]);
  });

  it("says a view deleted from somewhere else is not there, with the id it was holding", async () => {
    mount();
    await openViews();
    await frame("Active work");
    fireEvent.click(row("Plan board"));
    await frame("Plan board");
    act(() => store.drop(PLAN_ID));
    expect(await screen.findByText("No view here matches")).toBeTruthy();
    expect(document.querySelector(".orrery-views__missing")?.textContent).toContain(PLAN_ID);
    expect(within(list()).queryByText("Plan board")).toBeNull();
  });
});

describe("links and the palette", () => {
  it("lands a link on its view, on the revision it names", async () => {
    mount({ deepLink: viewUrl(ACTIVE_ID, 2) });
    await frame("Active work");
    expect(activeSurface()).toContain("Views");
    await waitFor(() => expect(notice()).toContain("Proposed revision 2 from the coordinator"));
    expect(landing()).toBeUndefined();

    /* The same link again, after looking elsewhere, asks again. */
    fireEvent.click(row("Plan board"));
    await frame("Plan board");
    act(() => fake.link(viewUrl(DRAFT_ID)));
    await frame("A note");
  });

  it("says a link's view is not there, and names the id", async () => {
    const gone = "view_01M4M9J2Q7T3ZC5H8XN4W6KD9Z";
    mount({ deepLink: viewUrl(gone) });
    expect(await screen.findByText("No view here matches")).toBeTruthy();
    expect(document.querySelector(".orrery-views__missing")?.textContent).toContain(gone);
    expect(document.querySelector(".orrery-objhead")).toBeNull();
  });

  it("says a revision the daemon no longer holds is not there", async () => {
    mount({ deepLink: viewUrl(PLAN_ID, 7) });
    expect(await screen.findByText("No view here matches")).toBeTruthy();
  });

  it("lists pinned views in the palette, and only pinned ones, and opens one through the route table", async () => {
    mount();
    await screen.findByRole("button", { name: "Views" });
    fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true });
    const palette = await screen.findByRole("dialog", { name: "Command palette" });
    const pinned = await within(palette).findByRole("option", { name: /Active work/ });
    expect(within(palette).getByRole("option", { name: /Go to Views/ })).toBeTruthy();
    expect(within(palette).queryByRole("option", { name: /Plan board/ })).toBeNull();
    expect(within(palette).queryByRole("option", { name: /A note/ })).toBeNull();
    expect(calls("ui.views.list")).toEqual([{ pinned: true }]);

    fireEvent.change(screen.getByRole("combobox", { name: "Command palette" }), {
      target: { value: ACTIVE_ID.slice(-6).toLowerCase() },
    });
    fireEvent.mouseDown(await within(palette).findByRole("option", { name: /Active work/ }));
    expect(pinned).toBeTruthy();
    await frame("Active work");
    expect(activeSurface()).toContain("Views");

    /* A change drops what the palette held: unpinned, the view is no longer offered. */
    fireEvent.click(action("Unpin"));
    await waitFor(() => expect(queryAction("Pin")).not.toBeNull());
    fireEvent.keyDown(window, { key: "k", code: "KeyK", metaKey: true });
    const again = await screen.findByRole("dialog", { name: "Command palette" });
    await within(again).findByRole("option", { name: /Go to Views/ });
    await waitFor(() =>
      expect(calls("ui.views.list").filter((p) => (p as { pinned?: boolean }).pinned)).toHaveLength(2),
    );
    expect(within(again).queryByRole("option", { name: /Active work/ })).toBeNull();
  });
});

describe("what the daemon offers, and when it is away", () => {
  it("has no write control against a daemon that lists only the reads", async () => {
    mount({ methods: [...UI_READ_METHODS] });
    await openViews();
    await frame("Active work");
    expect(action(REVISIONS)).toBeTruthy();
    for (const name of ["Unpin", "Pin", "Keep", "Use this revision", "More actions for this view"]) {
      expect(queryAction(name), name).toBeNull();
    }
    await choose(REVISIONS, /Revision 2/);
    await waitFor(() => expect(notice()).toContain("Proposed revision 2"));
    expect(queryAction("Use this revision")).toBeNull();
  });

  it("keeps the last known views while the daemon is away, dated, with the writes disabled and why", async () => {
    mount();
    await openViews();
    await frame("Active work");
    await waitFor(() => expect(meta()).toContain("data as of"));
    const reads = calls("ui.views.list").length;

    act(() => fake.connect({ ...fake.connection, state: "disconnected" }));
    await waitFor(() => expect(within(list()).getByText("Last known, read")).toBeTruthy());
    expect(rowsUnder("Pinned")).toEqual(["Active work"]);
    expect(await frame("Active work")).toBeTruthy();
    /* The header's controls follow an effect later than the list. */
    await waitFor(() => expect(action("Unpin").getAttribute("aria-disabled")).toBe("true"));
    const unpin = action("Unpin");
    expect(unpin.title).toBe("no daemon is answering");
    fireEvent.click(unpin);
    expect(writes()).toEqual([]);
    expect(calls("ui.views.list").length).toBe(reads);

    /* Back on live there is one recovery read, not a poll. */
    act(() => fake.connect({ ...fake.connection, state: "live" }));
    await waitFor(() => expect(within(list()).queryByText("Last known, read")).toBeNull());
    expect(calls("ui.views.list").length).toBe(reads + 1);
    /* The header's controls follow an effect later than the list. */
    await waitFor(() => expect(action("Unpin").getAttribute("aria-disabled")).toBeNull());
  });

  it("leaves the surface when the daemon stops offering views", async () => {
    mount();
    await openViews();
    await frame("Active work");
    act(() => fake.connect({ ...fake.connection, methods: ["hello", "runs.list"] }));
    await waitFor(() => expect(railItems()).not.toContain("Views"));
    expect(activeSurface()).toContain("Attention");
  });

  it("never puts a view's name in the window title", async () => {
    mount();
    const title = document.title;
    await openViews();
    await frame("Active work");
    expect(document.title).toBe(title);
    expect(document.querySelector(".orrery-titlebar")?.textContent ?? "").not.toContain("Active work");
  });

  it("adds no view, by name or by count, to Attention, the waiting count or what is sent for a notification", async () => {
    const seed = seedViews();
    const names = seed.map((_, index) => `Quarterly figures ${index + 1}`);
    seed.forEach((view, index) => (view.summary.title = names[index]!));
    expect(seed.some((view) => view.summary.status === "draft")).toBe(true);

    /** The chrome with Attention showing: its text, both counts, and all it told the main process to notify. */
    const attention = async (options: MountOptions) => {
      mount(options);
      const surface = await screen.findByTestId("attention");
      await waitFor(() => expect(fake.alerts.at(-1)?.waiting).toBeGreaterThan(0));
      if (!options.flagOff) {
        // The views are really read here, and really change, while Attention is on screen.
        await openViews();
        for (const name of names) row(name);
        const before = calls("ui.views.list").length;
        act(() => store.propose(PLAN_ID, specFixture("valid/minimal.json"), "Simpler."));
        await waitFor(() => expect(calls("ui.views.list").length).toBeGreaterThan(before));
        fireEvent.click(screen.getByRole("button", { name: /^Attention/ }));
        await screen.findByTestId("attention");
      }
      const chrome = `${document.querySelector(".orrery-titlebar")!.textContent} ${nav().textContent}`;
      const shown = (surface.isConnected ? surface : screen.getByTestId("attention")).textContent ?? "";
      return { shown, chrome, alerts: [...fake.alerts] };
    };

    const withViews = await attention({ seed });
    for (const name of names) {
      expect(withViews.shown).not.toContain(name);
      expect(withViews.chrome).not.toContain(name);
      expect(JSON.stringify(withViews.alerts)).not.toContain(name);
    }
    cleanup();
    while (teardown.length) teardown.pop()?.();
    const without = await attention({ flagOff: true });
    expect(withViews.alerts.at(-1)).toEqual(without.alerts.at(-1));
  });
});
