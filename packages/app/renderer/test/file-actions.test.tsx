// @vitest-environment happy-dom
/**
 * What a person can do with a file besides look at it (#2542): the row under its name, the drag,
 * and the status bar's cell, over the fake bridge. What the main process does with each request is
 * `test/files/file-actions.test.ts`, and a real pointer's drag is in the smoke spec.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, createEvent, fireEvent, render, screen, within } from "@testing-library/react";
import { createAnnouncements } from "../src/a11y/announce.js";
import { AnnouncementsProvider } from "../src/a11y/announce-context.js";
import { FileActions } from "../src/files/file-action-row.js";
import { FilePreview } from "../src/files/file-preview.js";
import { FileProgress } from "../src/files/file-progress.js";
import { lateFailures } from "../src/files/late-failures.js";
import { HOVER_FETCH_MAX_BYTES } from "../src/files/use-file-actions.js";
import { fakeActions, fakeFiles, ready, type FakeActions, type FakeFiles, type FileAnswer } from "./fake-files.js";
import { installBridge, stubMatchMedia } from "./harness.js";

let files: FakeFiles;
let actions: FakeActions;
let said: string[];
const settle = (): Promise<void> => act(async () => {});
const announcements = createAnnouncements();
announcements.subscribe((sentence) => said.push(sentence));

beforeEach(() => {
  stubMatchMedia(1200);
  said = [];
  files = fakeFiles();
  actions = fakeActions();
  installBridge().bridge.files = { ...files.bridge, actions: actions.bridge };
});
afterEach(() => {
  cleanup();
  while (lateFailures.read().length > 0) lateFailures.dismiss();
});

const preview = (id: string, mediaType: string) => (
  <AnnouncementsProvider value={announcements}>
    <FilePreview file={{ kind: "artifact", artifactId: id }} name={id} mediaType={mediaType} onUnsupported={vi.fn()} />
    <FileProgress />
  </AnnouncementsProvider>
);
async function show(name: string, mediaType: string, size?: number, answer?: FileAnswer) {
  files.answer(name, answer ?? ready(name, mediaType, size));
  const view = render(preview(name, mediaType));
  await settle();
  return view;
}
const row = (): HTMLElement => screen.getByRole("group", { name: /^Actions for / });
const button = (name: string): HTMLElement => within(row()).getByRole("button", { name });
const buttons = (): (string | null)[] =>
  within(row())
    .getAllByRole("button")
    .map(({ textContent }) => textContent);
const note = (): string | null | undefined => document.querySelector(".orrery-file__note p")?.textContent;
const press = async (name: string): Promise<void> => {
  fireEvent.click(button(name));
  await settle();
};

describe("the row", () => {
  it("is not there without the bridge's actions, and the picture is as it was", async () => {
    window.orrery.files = files.bridge;
    await show("plot.png", "image/png");
    expect(screen.queryByRole("group", { name: /^Actions for / })).toBeNull();
    expect(document.querySelector("img")!.hasAttribute("draggable")).toBe(false);
    expect(document.querySelector(".orrery-statusbar__file")).toBeNull();
  });

  it("is not there for a file the daemon keeps, or a daemon without files", async () => {
    await show("keys.png", "image/png", 1, { state: "omitted", reason: "protected", detail: "Kept." });
    expect(screen.queryByRole("group", { name: /^Actions for / })).toBeNull();
    cleanup();
    await show("theirs.png", "image/png", 1, { state: "not-permitted", detail: "Not with this sign-in." });
    expect(screen.queryByRole("group", { name: /^Actions for / })).toBeNull();
    cleanup();
    await show("old.png", "image/png", 1, { state: "unsupported" });
    expect(screen.queryByRole("group", { name: /^Actions for / })).toBeNull();
  });

  it("offers a copy of a picture only", async () => {
    await show("plot.png", "image/png");
    expect(buttons()).toEqual(["Open", "Save", "Save as…", "Copy", "Drag out"]);
    cleanup();
    await show("report.pdf", "application/pdf");
    expect(buttons()).toEqual(["Open", "Save", "Save as…", "Drag out"]);
    expect(note()).toBeUndefined();
  });

  it("keeps Open for a file that is only saved, off, and says why in the row", async () => {
    await show("setup.exe", "application/octet-stream");
    expect(button("Open").getAttribute("aria-disabled")).toBe("true");
    expect(button("Open").title).toBe("This kind of file can be saved but not opened from here.");
    expect(note()).toBe("This kind of file can be saved but not opened from here.");
    await press("Open");
    expect(actions.ran).toEqual([]);
    // A picture's type does not open a program's name.
    cleanup();
    await show("photo.png.exe", "image/png");
    expect(button("Open").getAttribute("aria-disabled")).toBe("true");
  });

  it("waits until the file is described, and then names the version on screen", async () => {
    const answer = files.hold();
    await show("plot.png", "image/png");
    for (const name of ["Open", "Save to Downloads", "Save as…", "Copy the picture", "Drag out"])
      expect(button(name).getAttribute("aria-disabled"), name).toBe("true");
    await press("Save to Downloads");
    expect(actions.ran).toEqual([]);
    await act(async () => answer());
    await press("Save to Downloads");
    expect(actions.ran).toEqual([{ action: "save", file: { url: "orrery-file:plot.png-1" } }]);
  });

  it("names the file itself when its picture did not load", async () => {
    await show("plot.png", "image/png", 1, "unreachable");
    await press("Save to Downloads");
    expect(actions.ran).toEqual([{ action: "save", file: { ref: { kind: "artifact", artifactId: "plot.png" } } }]);
  });
});

describe("what came of it", () => {
  it.each([
    ["Open", "open", { state: "opened" }, "Opened a read-only copy. Changes to it do not go back to the run."],
    ["Copy the picture", "copyImage", { state: "copied" }, "Copied the picture."],
    [
      "Save to Downloads",
      "save",
      { state: "failed", detail: "There is not enough room on the disk." },
      "There is not enough room on the disk.",
    ],
    ["Save as…", "saveAs", "unreachable", "Orrery could not start that. Try again."],
  ] as const)("says what %s did, on screen and in the live region", async (name, action, result, sentence) => {
    actions.answer(action, result);
    await show("plot.png", "image/png");
    await press(name);
    expect(note()).toBe(sentence);
    expect(said).toEqual([sentence]);
  });

  it("says where a file was saved, and shows it there", async () => {
    actions.answer("save", { state: "saved", saved: "a1", name: "plot (1).png", place: "downloads" });
    await show("plot.png", "image/png");
    await press("Save to Downloads");
    expect(note()).toBe("Saved to Downloads as plot (1).png.");
    await press("Show in folder");
    expect(actions.shown).toEqual(["a1"]);
    expect(note()).toBe("Saved to Downloads as plot (1).png.");
    actions.there = false;
    button("Show in folder").focus();
    await press("Show in folder");
    expect(note()).toBe("The saved file is not there any more.");
    // The button went with the file, and the focus it had stays in the row.
    expect(document.activeElement).toBe(row());

    const chosen = { state: "saved", saved: "a2", name: "mine.png", place: "chosen", unmarked: true } as const;
    actions.answer("saveAs", chosen);
    await press("Save as…");
    expect(note()).toBe("Saved as mine.png. The system's mark for files from the internet could not be set.");
  });

  it("says nothing about one that was cancelled", async () => {
    await show("plot.png", "image/png");
    await press("Save as…");
    expect(actions.ran).toHaveLength(1);
    expect(note()).toBeUndefined();
    expect(said).toEqual([]);
  });

  it("does not start one twice, and leaves the others free", async () => {
    const answer = actions.hold();
    await show("plot.png", "image/png");
    await press("Save to Downloads");
    await press("Save to Downloads");
    expect(button("Save to Downloads").getAttribute("aria-disabled")).toBe("true");
    await press("Copy the picture");
    expect(actions.ran.map(({ action }) => action)).toEqual(["save", "copyImage"]);
    await act(async () => answer());
    expect(button("Save to Downloads").getAttribute("aria-disabled")).toBeNull();
  });

  it("tells a failure in the status bar when its file is not on screen any more", async () => {
    actions.answer("save", { state: "failed", detail: "The daemon could not be reached for this file." });
    const answer = actions.hold();
    const view = await show("demo.webm", "video/webm");
    await press("Save to Downloads");
    files.answer("other.png", ready("other.png", "image/png"));
    view.rerender(preview("other.png", "image/png"));
    await act(async () => answer());
    expect(note()).toBeUndefined();
    const cell = screen.getByRole("group", { name: "Files" });
    expect(cell.textContent).toContain("demo.webm: The daemon could not be reached for this file.");
    fireEvent.click(within(cell).getByRole("button", { name: "Dismiss" }));
    expect(cell.textContent).toBe("");
  });
});

describe("dragging it out", () => {
  const handle = (): HTMLElement => button("Drag out");
  const drag = (from: HTMLElement): Event => {
    const event = createEvent.dragStart(from);
    fireEvent(from, event);
    return event;
  };

  it("fetches when the pointer comes over it, says nothing, and then hands it to the system", async () => {
    actions.answer("prepareDrag", { state: "ready", drag: "d1" });
    await show("plot.png", "image/png");
    expect(handle().getAttribute("draggable")).toBe("false");
    fireEvent.pointerEnter(handle());
    await settle();
    expect(actions.ran).toEqual([{ action: "prepareDrag", file: { url: "orrery-file:plot.png-1" } }]);
    expect([note(), said]).toEqual([undefined, []]);
    for (const from of [handle(), document.querySelector("img")!]) {
      expect(from.getAttribute("draggable")).toBe("true");
      // The browser's own drag, of the address, never starts.
      expect(drag(from).defaultPrevented).toBe(true);
    }
    expect(actions.dragged).toEqual(["d1", "d1"]);
    fireEvent.pointerEnter(handle());
    expect(actions.ran).toHaveLength(1);
  });

  it("tells a person who pressed too early, and again when it is ready", async () => {
    actions.answer("prepareDrag", { state: "ready", drag: "d1" });
    const answer = actions.hold();
    await show("plot.png", "image/png");
    fireEvent.pointerEnter(document.querySelector("img")!);
    fireEvent.pointerDown(document.querySelector("img")!);
    await settle();
    expect(note()).toBe("Getting the file. It can be dragged once it is here.");
    expect(drag(document.querySelector("img")!).defaultPrevented).toBe(true);
    expect(actions.dragged).toEqual([]);
    await act(async () => answer());
    expect(note()).toBe("Ready. Drag it to a folder or another app.");
    expect(said).toEqual(["Ready. Drag it to a folder or another app."]);
    expect(actions.ran).toHaveLength(1);
  });

  it("fetches a large file only when it is pressed, with a pointer or a key", async () => {
    await show("demo.webm", "video/webm", HOVER_FETCH_MAX_BYTES + 1);
    fireEvent.pointerEnter(handle());
    expect(actions.ran).toEqual([]);
    actions.answer("prepareDrag", { state: "failed", detail: "The daemon refused to send this file." });
    fireEvent.pointerDown(handle());
    await settle();
    expect(actions.ran).toHaveLength(1);
    expect(note()).toBe("The daemon refused to send this file.");
    // The click of that same press asks for nothing; one from the keyboard does.
    fireEvent.click(handle(), { detail: 1 });
    expect(actions.ran).toHaveLength(1);
    fireEvent.click(handle(), { detail: 0 });
    expect(actions.ran).toHaveLength(2);
  });

  it("fetches a file that is shown some other way only when it is pressed", async () => {
    render(
      <FileActions file={{ kind: "artifact", artifactId: "a" }} name="notes.md" mediaType="text/markdown" size={9} />,
    );
    fireEvent.pointerEnter(handle());
    expect(actions.ran).toEqual([]);
    fireEvent.pointerDown(handle());
    await settle();
    const file = { ref: { kind: "artifact", artifactId: "a" } };
    expect(actions.ran).toEqual([{ action: "prepareDrag", file }]);
  });

  it("does not replace what another action said when a pointer passes by", async () => {
    actions.answer("copyImage", { state: "copied" });
    actions.answer("prepareDrag", { state: "ready", drag: "d1" });
    await show("plot.png", "image/png");
    await press("Copy the picture");
    fireEvent.pointerEnter(handle());
    await settle();
    expect(handle().getAttribute("draggable")).toBe("true");
    expect(note()).toBe("Copied the picture.");
  });
});

describe("the status bar's cell", () => {
  const cell = (): HTMLElement => screen.getByRole("group", { name: "Files" });
  const file = { name: "demo.webm", size: 48_000_000, received: 12_000_000 };

  it("says what is under way, with the bytes that are here, and cancels it", () => {
    render(<FileProgress />);
    expect(cell().textContent).toBe("");
    act(() => actions.tell([{ id: "a", action: "save" }]));
    expect(cell().textContent).toBe("Asking the daemon about a fileCancel");
    act(() => actions.tell([{ id: "a", action: "save", file }]));
    expect(cell().textContent).toBe("Saving demo.webm12.0 MB of 48.0 MBCancel");
    // No percentage and no bar: only what was counted.
    expect(cell().textContent).not.toContain("%");
    const cancel = within(cell()).getByRole("button", { name: "Cancel: Saving demo.webm" });
    cancel.focus();
    fireEvent.click(cancel);
    expect(actions.cancelled).toEqual(["a"]);
    act(() => actions.tell([]));
    expect(cell().textContent).toBe("");
    expect(document.activeElement).toBe(cell());
  });

  it("counts the files when every file of a run is saved, and cancels all of it (#2544)", () => {
    render(<FileProgress />);
    act(() => actions.tell([{ id: "a", action: "saveAll", files: { done: 0 } }]));
    expect(cell().textContent).toBe("Listing the files to saveCancel");
    act(() => actions.tell([{ id: "a", action: "saveAll", files: { done: 12, total: 340 }, file }]));
    expect(cell().textContent).toBe("Saving 12\u00a0of\u00a0340\u00a0filesCancel");
    fireEvent.click(within(cell()).getByRole("button", { name: /^Cancel: Saving 12/ }));
    expect(actions.cancelled).toEqual(["a"]);
  });

  it("shows the oldest of several and how many more there are", () => {
    render(<FileProgress />);
    act(() =>
      actions.tell([
        { id: "a", action: "open", file },
        { id: "b", action: "prepareDrag", file },
        { id: "c", action: "save", file },
      ]),
    );
    expect(cell().textContent).toBe("Opening demo.webm12.0 MB of 48.0 MBand 2\u00a0moreCancel");
  });
});
