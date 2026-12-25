// @vitest-environment happy-dom
/**
 * The Memory surface (#1407), through the chrome that mounts it and over a scripted daemon
 * (`fixtures-memory.ts`): it exists only for a daemon that lists `memory.list`; every note is
 * listed and shown with its scope, trust, level, status and sources; each change is a person's own
 * call; Forget asks first; focus is never dropped; and what one daemon or grant read is not shown
 * under another.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { MEMORY_METHODS, MEMORY_READ_METHODS, type MemoryEntryView } from "@orrery/protocol";
import { memoryUrl } from "../src/route-table.js";
import { hasUpdateDrafts } from "../src/update-drafts.js";
import type { FakeBridge } from "./fake-bridge.js";
import { editableConfig } from "./fixtures-config-form.js";
import {
  ACTIVE,
  MEMORY_AS_OF,
  OLDER,
  PINNED,
  REPLACED,
  RUN,
  STALE,
  WAITING,
  installMemory,
  note,
  seedNotes,
  type MemoryStore,
} from "./fixtures-memory.js";
import { harness, installBridge, renderChrome, stubMatchMedia } from "./harness.js";

const teardown: (() => void)[] = [];
let fake: FakeBridge;
let store: MemoryStore;

function mount(
  options: {
    deepLink?: string;
    seed?: MemoryEntryView[];
    methods?: readonly string[];
    flagOff?: boolean;
    settings?: boolean;
  } = {},
): void {
  fake = installBridge(options.deepLink === undefined ? {} : { deepLink: options.deepLink });
  teardown.push(fake.install());
  if (!options.flagOff) store = installMemory(fake, options.seed ?? seedNotes(), options.methods ?? MEMORY_METHODS);
  if (options.settings) editableConfig(fake);
  const h = harness();
  teardown.push(h.dispose);
  renderChrome(h);
}

beforeEach(() => stubMatchMedia(1440));
afterEach(() => {
  cleanup();
  while (teardown.length) teardown.pop()?.();
  vi.restoreAllMocks();
});

const openMemory = async (): Promise<HTMLElement> => {
  fireEvent.click(await screen.findByRole("button", { name: "Memory" }));
  return screen.findByRole("listbox", { name: "Notes" });
};
const list = (): HTMLElement => screen.getByRole("listbox", { name: "Notes" });
const rows = (): string[] =>
  within(list())
    .getAllByRole("option")
    .map((row) => row.querySelector(".orrery-objid-named__name")?.textContent ?? "");
const choose = (text: string): void => {
  fireEvent.click(within(list()).getByText(text));
};
const detail = (text: string): Promise<HTMLElement> => screen.findByRole("article", { name: `Note: ${text}` });
const button = (name: string | RegExp): HTMLElement => screen.getByRole("button", { name });
const press = (name: string | RegExp): void => {
  fireEvent.click(button(name));
};
const params = (method: string): unknown[] => fake.calls.filter((c) => c.method === method).map((c) => c.params);
const fact = (article: HTMLElement, name: string): string =>
  within(article).getByText(name, { selector: "dt" }).nextElementSibling?.textContent ?? "";
const pick = async (menu: RegExp, item: string): Promise<void> => {
  press(menu);
  fireEvent.click(await screen.findByRole("menuitem", { name: item }));
};

describe("where it is", () => {
  it("is absent, and a link to a note says so, on a daemon that keeps no memory", async () => {
    mount({ flagOff: true, deepLink: memoryUrl(ACTIVE) });
    expect(await screen.findByText(/This daemon does not offer notes/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Memory" })).toBeNull();
    expect(params("memory.list")).toEqual([]);
  });

  it("lands on the note a link names, or says no note matches with the id whole", async () => {
    mount({ deepLink: memoryUrl(OLDER) });
    expect(await detail("Ask before a schema change.")).toBeTruthy();
    cleanup();
    while (teardown.length) teardown.pop()?.();
    mount({ deepLink: memoryUrl("mem_01GONE00000000000000000000") });
    expect(await screen.findByText("No note here matches")).toBeTruthy();
  });
});

describe("the notes", () => {
  it("lists every note with what waits first, and opens the first", async () => {
    mount();
    await openMemory();
    expect(rows()).toEqual([
      "Run lint before pushing.",
      "Prefer small pull requests.",
      "Use pnpm, not npm.",
      "Ask before a schema change.",
      "The staging host is slow.",
      "Use npm.",
    ]);
    expect(within(list()).getByText("pinned · convention · yours · everywhere")).toBeTruthy();
    expect(await detail("Run lint before pushing.")).toBeTruthy();
    expect(screen.getByText("6 notes")).toBeTruthy();
  });

  it("shows a note's scope, trust, level, status, sources and the notes it is tied to", async () => {
    mount();
    await openMemory();
    choose("Use pnpm, not npm.");
    const article = await detail("Use pnpm, not npm.");
    expect(within(article).getByText("The lockfile is pnpm's.")).toBeTruthy();
    expect(fact(article, "Level")).toBe("L1, a note");
    expect(fact(article, "Trust")).toBe("stated: a person said it");
    expect(fact(article, "Belongs to")).toBe("everyone on this project");
    expect(fact(article, "Applies")).toBe("to this project");
    expect(fact(article, "Topic")).toBe("package-manager");
    expect(fact(article, "Learned from")).toContain("“Use pnpm, not npm.”");
    // The one it replaced opens beside it, and says what replaced it.
    fireEvent.click(within(article).getByRole("button", { name: /^note / }));
    const old = await detail("Use npm.");
    expect(fact(old, "Status")).toContain("another note replaced it");
    expect(within(old).queryByRole("button", { name: "Edit" })).toBeNull();
  });

  it("opens the run a note came from", async () => {
    mount();
    await openMemory();
    choose("Use pnpm, not npm.");
    fireEvent.click(within(await detail("Use pnpm, not npm.")).getByRole("button", { name: /^run / }));
    await waitFor(() => expect(params("runs.get")).toContainEqual(expect.objectContaining({ runId: RUN })));
  });

  it("filters by text and by status, says how many are left, and clears", async () => {
    mount();
    await openMemory();
    fireEvent.change(screen.getByRole("searchbox", { name: "Filter notes" }), { target: { value: "pnpm" } });
    expect(rows()).toEqual(["Use pnpm, not npm."]);
    expect(screen.getByText("1 of 6 notes")).toBeTruthy();
    await pick(/^Filter by status/, "Stale");
    expect(await screen.findByText("No notes match the filter")).toBeTruthy();
    press("Clear the filter");
    expect(rows()).toHaveLength(6);
  });

  it("reads again when memory changes, and hands on the place of a chosen note that left", async () => {
    const seed = seedNotes();
    mount({ seed });
    await openMemory();
    choose("Ask before a schema change.");
    fake.script({
      "memory.list": () => ({
        ok: true,
        result: { entries: seed.filter((entry) => entry.id !== OLDER), asOf: MEMORY_AS_OF },
      }),
    });
    act(() =>
      fake.notify({
        kind: "notification",
        method: "memory.changed",
        params: { subscriptionId: "sub_1", at: MEMORY_AS_OF },
      }),
    );
    expect(await detail("The staging host is slow.")).toBeTruthy();
  });

  it("says why memory could not be read, and tries again", async () => {
    mount();
    fake.script({ "memory.list": () => ({ ok: false, error: { code: "INTERNAL", message: "disk" } }) });
    fireEvent.click(await screen.findByRole("button", { name: "Memory" }));
    expect(await screen.findByText("Could not read memory")).toBeTruthy();
    fake.script({ "memory.list": () => ({ ok: true, result: { entries: [], asOf: MEMORY_AS_OF } }) });
    press("Try again");
    expect(await screen.findByText("Nothing remembered yet")).toBeTruthy();
  });
});

describe("changing a note", () => {
  it("pins and unpins with plain buttons", async () => {
    mount();
    await openMemory();
    choose("Use pnpm, not npm.");
    await detail("Use pnpm, not npm.");
    press("Pin");
    expect(await screen.findByText("Pinned. It is in the pinned core now.", { selector: "p" })).toBeTruthy();
    expect(params("memory.pin")).toEqual([{ id: ACTIVE }]);
    fireEvent.click(await screen.findByRole("button", { name: "Unpin" }));
    expect(await screen.findByText("Unpinned. It is still in memory.", { selector: "p" })).toBeTruthy();
    expect(params("memory.unpin")).toEqual([{ id: ACTIVE }]);
  });

  it("asks before forgetting, keeps on Esc, and says where copies may remain", async () => {
    mount();
    store.remains = ["Backups made before now may hold it."];
    await openMemory();
    choose("Ask before a schema change.");
    await detail("Ask before a schema change.");
    press("Forget");
    await waitFor(() => expect(document.activeElement?.textContent).toBe("Keep"));
    fireEvent.keyDown(document.activeElement!, { key: "Escape" });
    await waitFor(() => expect(document.activeElement?.textContent).toBe("Forget"));
    expect(params("memory.forget")).toEqual([]);

    press("Forget");
    const confirm = button("✕ Confirm forget");
    confirm.focus();
    fireEvent.click(confirm);
    expect(await screen.findByText("Backups made before now may hold it.")).toBeTruthy();
    expect(params("memory.forget")).toEqual([{ id: OLDER }]);
    // The row that took its place is open, and focus went to the list, not to the page.
    expect(await detail("The staging host is slow.")).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(list()));
  });

  it("edits by writing a new note in the old one's place, and opens the new one", async () => {
    mount();
    await openMemory();
    choose("Prefer small pull requests.");
    await detail("Prefer small pull requests.");
    press("Edit");
    const form = await screen.findByRole("form", { name: "Edit note" });
    expect(form.textContent).toContain("The new note is not pinned until you pin it.");
    expect(form.textContent).toContain("belongs to you and applies everywhere");
    expect(button("Save as a new note").getAttribute("aria-disabled")).toBe("true");
    const text = within(form).getByRole("textbox", { name: "Note" });
    expect(document.activeElement).toBe(text);
    fireEvent.change(text, { target: { value: "Prefer pull requests under 400 lines." } });
    expect(hasUpdateDrafts()).toBe(true);
    press("Save as a new note");
    expect(await detail("Prefer pull requests under 400 lines.")).toBeTruthy();
    expect(params("memory.supersede")).toEqual([
      { id: PINNED, kind: "convention", text: "Prefer pull requests under 400 lines.", visibility: "private" },
    ]);
    expect(screen.queryByRole("form", { name: "Edit note" })).toBeNull();
    expect(hasUpdateDrafts()).toBe(false);
    expect(store.entries().find((entry) => entry.id === PINNED)?.status).toBe("superseded");
  });

  it("remembers something new, once every field is one the daemon takes", async () => {
    mount();
    await openMemory();
    press("Remember something");
    const form = await screen.findByRole("form", { name: "New note" });
    fireEvent.change(within(form).getByRole("textbox", { name: "Topic" }), { target: { value: "Not Kebab" } });
    fireEvent.submit(form);
    expect(within(form).getByText(/Write the note/)).toBeTruthy();
    expect(within(form).getByText(/joined by hyphens/)).toBeTruthy();
    expect(params("memory.add")).toEqual([]);

    fireEvent.change(within(form).getByRole("textbox", { name: "Note" }), { target: { value: "Tag releases." } });
    fireEvent.change(within(form).getByRole("textbox", { name: "Topic" }), { target: { value: "releases" } });
    await pick(/^Belongs to/, "Only you");
    await pick(/^Applies/, "Everywhere");
    await pick(/^Visibility/, "Shareable");
    fireEvent.submit(form);
    expect(await detail("Tag releases.")).toBeTruthy();
    expect(params("memory.add")).toEqual([
      {
        kind: "convention",
        text: "Tag releases.",
        topic: "releases",
        owner: "user",
        place: "everywhere",
        visibility: "shareable",
      },
    ]);
  });

  it("keeps a half-written note while looking around, and gives focus back on Cancel", async () => {
    mount();
    await openMemory();
    const remember = button("Remember something");
    remember.focus();
    fireEvent.click(remember);
    const field = await screen.findByRole("textbox", { name: "Note" });
    fireEvent.change(field, { target: { value: "Half a thought" } });
    choose("The staging host is slow.");
    await detail("The staging host is slow.");
    press("Digest");
    press("Notes");
    expect(screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note" }).value).toBe("Half a thought");
    press("Cancel");
    await waitFor(() => expect(document.activeElement).toBe(button("Remember something")));
  });

  it("answers a waiting note with Attention's own card, and says so once the card has gone", async () => {
    mount();
    await openMemory();
    fireEvent.click(within(await detail("Run lint before pushing.")).getByRole("button", { name: "Accept" }));
    expect(await screen.findByText("Accepted. It is in memory now.", { selector: "p" })).toBeTruthy();
    expect(params("memory.accept")).toEqual([{ id: WAITING }]);
    expect(await screen.findByRole("button", { name: "Pin" })).toBeTruthy();
  });

  it("says a refusal without claiming nothing happened, and keeps the note", async () => {
    mount();
    await openMemory();
    choose("Use pnpm, not npm.");
    await detail("Use pnpm, not npm.");
    fake.script({
      "memory.pin": () => ({ ok: false, error: { code: "PERMISSION_DENIED", message: "not yours to pin" } }),
    });
    press("Pin");
    expect(
      await screen.findByText("The daemon did not confirm this: not yours to pin", { selector: "p" }),
    ).toBeTruthy();
    expect(button("Pin").getAttribute("aria-disabled")).toBeNull();
  });

  it("offers no change a daemon does not list", async () => {
    mount({ methods: MEMORY_READ_METHODS });
    await openMemory();
    choose("Use pnpm, not npm.");
    await detail("Use pnpm, not npm.");
    for (const name of ["Remember something", "Edit", "Pin", "Forget"]) {
      expect(screen.queryByRole("button", { name }), name).toBeNull();
    }
  });
});

describe("the connection it was shown under", () => {
  it("keeps the list while the daemon is away, dated, with every change off and saying why", async () => {
    mount();
    await openMemory();
    choose("Use pnpm, not npm.");
    await detail("Use pnpm, not npm.");
    act(() => fake.connect({ ...fake.connection, state: "disconnected" }));
    expect(rows()).toHaveLength(6);
    expect(document.querySelector(".orrery-memory__count")?.textContent).toContain("last known");
    for (const name of ["Remember something", "Edit", "Pin", "Forget"]) {
      expect(button(name).getAttribute("aria-disabled"), name).toBe("true");
      expect(button(name).title, name).not.toBe("");
    }
  });

  it("lets go of the list, the draft and a late answer when the grant moves", async () => {
    mount();
    await openMemory();
    press("Remember something");
    fireEvent.change(await screen.findByRole("textbox", { name: "Note" }), { target: { value: "For daemon one" } });
    let answer: (() => void) | undefined;
    fake.script({
      "memory.add": () =>
        new Promise((resolve) => {
          answer = () =>
            resolve({
              ok: true,
              result: { entry: note("mem_late", { text: "For daemon one" }), asOf: MEMORY_AS_OF },
            });
        }) as never,
      "memory.list": () => ({
        ok: true,
        result: { entries: [note("mem_two", { text: "Daemon two's note." })], asOf: MEMORY_AS_OF },
      }),
    });
    press("Remember");
    act(() => fake.connect({ ...fake.connection, authority: 2 }));
    expect(screen.queryByRole("textbox", { name: "Note" })).toBeNull();
    expect(await detail("Daemon two's note.")).toBeTruthy();
    await act(async () => answer?.());
    expect(rows()).toEqual(["Daemon two's note."]);
    expect(screen.queryByText("Remembered. It is active now.")).toBeNull();
  });
});

describe("the digest", () => {
  it("covers the period chosen, in its own words, and says when it is made", async () => {
    mount();
    await openMemory();
    press("Digest");
    const section = await screen.findByRole("region", { name: "Memory" });
    expect(await within(section).findByText("Nothing was made active on its own in the last 7 days")).toBeTruthy();
    expect(within(section).getByText(/when you open Memory and when memory changes/)).toBeTruthy();
    await pick(/^Period/, "Last 30 days");
    expect(await within(section).findByText("Nothing was made active on its own in the last 30 days")).toBeTruthy();
    const { since } = params("memory.digest").at(-1) as { since: string };
    expect(Math.round((Date.now() - Date.parse(since)) / 86_400_000)).toBe(30);
  });

  it("says it cannot tell whether learning is paused when it has not read the configuration", async () => {
    mount();
    await openMemory();
    press("Digest");
    expect(await screen.findByText(/has not read the configuration here/)).toBeTruthy();
  });

  it("puts a pause in the Settings draft and opens Settings, saving nothing", async () => {
    mount({ settings: true });
    await openMemory();
    press("Digest");
    fireEvent.click(await screen.findByRole("button", { name: "Pause learning in Settings" }));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Settings" }).getAttribute("aria-current")).toBe("page"),
    );
    expect(fake.calls.filter((c) => c.method === "config.set")).toEqual([]);
    press("Memory");
    fireEvent.click(await screen.findByRole("button", { name: "Digest" }));
    expect(await screen.findByText("A change to pause learning is waiting in Settings to be saved.")).toBeTruthy();
    expect(button("Review in Settings")).toBeTruthy();
  });
});

it("keeps a superseded and a stale note reachable for forgetting", async () => {
  mount();
  await openMemory();
  for (const [id, text] of [
    [REPLACED, "Use npm."],
    [STALE, "The staging host is slow."],
  ] as const) {
    choose(text);
    await detail(text);
    press("Forget");
    press("✕ Confirm forget");
    await waitFor(() => expect(params("memory.forget")).toContainEqual({ id }));
  }
});
