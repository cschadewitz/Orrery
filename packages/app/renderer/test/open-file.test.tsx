// @vitest-environment happy-dom
/**
 * A file opened from its name (#2541): `openFile` puts it in the docked panel over whatever the
 * dock had, and closing it puts everything back, focus first of all. Against the whole chrome,
 * because opening, covering and giving back are the chrome's half of it.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, screen, within } from "@testing-library/react";
import { openFile } from "../src/files/open-file.js";
import type { FakeBridge } from "./fake-bridge.js";
import { SERVES_FILES, fakeFiles, ready, type FakeFiles } from "./fake-files.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";

const NOTES = { kind: "workspace", runId: "run-1", path: "src/notes.bin" } as const;
const SHOT = { kind: "media", runId: "run-1", mediaId: "media-1" } as const;

let fake: FakeBridge;
let files: FakeFiles;
let h: Harness;

beforeEach(() => {
  stubMatchMedia(1600);
  fake = installBridge({ connection: SERVES_FILES });
  files = fakeFiles();
  files.answer("src/notes.bin", ready("notes.bin", "application/octet-stream"));
  files.answer("media-1", ready("shot.png", "image/png"));
  fake.bridge.files = files.bridge;
  h = harness();
});
afterEach(() => {
  cleanup();
  h.dispose();
});

const settle = (): Promise<void> => act(async () => {});
const open = async (target: Parameters<typeof openFile>[0]): Promise<void> => {
  act(() => openFile(target));
  await settle();
};
const panel = (name: string): HTMLElement => screen.getByRole("region", { name: `File ${name}` });
const attention = (): HTMLElement => within(screen.getByRole("navigation")).getByRole("button", { name: /^Attention/ });

describe("a file opened from its name", () => {
  it("opens the dock on it and takes focus there", async () => {
    renderChrome(h);
    await settle();
    await open({ ref: NOTES, line: 12 });

    expect(files.refs).toEqual([NOTES]);
    expect(document.activeElement).toBe(panel("notes.bin"));
    expect(screen.getByTitle("src/notes.bin:12")).toBeTruthy();
  });

  it("shows any kind of file, one after another, and lets each address go", async () => {
    renderChrome(h);
    await settle();
    await open({ ref: NOTES });
    await open({ ref: SHOT, name: "shot.png" });

    expect(panel("shot.png").querySelector("img")?.getAttribute("src")).toBe("orrery-file:media-1-2");
    expect([...files.out]).toEqual(["orrery-file:media-1-2"]);
    fireEvent.click(screen.getByRole("button", { name: "Close file" }));
    expect(files.out.size).toBe(0);
  });

  it("has the open file's own path and link to copy", async () => {
    const copied = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue();
    renderChrome(h);
    await settle();
    await open({ ref: NOTES, line: 12 });
    const choose = (label: string): void => {
      fireEvent.click(screen.getByRole("button", { name: "Actions for notes.bin" }));
      fireEvent.click(screen.getByRole("menuitem", { name: new RegExp(`^${label}`) }));
    };
    choose("Copy path");
    choose("Copy link");
    expect(copied.mock.calls).toEqual([["src/notes.bin"], ["orrery://file/workspace/run-1/src%2Fnotes.bin?line=12"]]);
    fireEvent.click(screen.getByRole("button", { name: "Actions for notes.bin" }));
    expect(screen.queryByRole("menuitem", { name: /^Open/ })).toBeNull();
    copied.mockRestore();
  });

  it("gives focus back when it is closed, and closes the dock it opened", async () => {
    renderChrome(h);
    await settle();
    attention().focus();
    await open({ ref: NOTES });
    fireEvent.click(screen.getByRole("button", { name: "Close file" }));

    expect(document.activeElement).toBe(attention());
    expect(screen.queryByRole("region", { name: /^File/ })).toBeNull();
    expect(document.querySelector(".orrery-panel")).toBeNull();
  });

  it("gives focus back when the dock is hidden, and still has the file when it is shown again", async () => {
    renderChrome(h);
    await settle();
    attention().focus();
    await open({ ref: NOTES });
    fireEvent.keyDown(document.activeElement!, { key: "\\", metaKey: true });

    expect(document.activeElement).toBe(attention());
    fireEvent.keyDown(document.activeElement!, { key: "\\", metaKey: true });
    await settle();
    expect(panel("notes.bin")).toBeTruthy();
  });

  it("keeps what the dock had, and goes back to it", async () => {
    renderChrome(h);
    await settle();
    fireEvent.keyDown(attention(), { key: "\\", metaKey: true });
    const before = screen.getByText("Nothing pinned");
    await open({ ref: NOTES });

    expect(before.closest("[hidden]")).not.toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(screen.getByText("Nothing pinned")).toBe(before);
    expect(before.closest("[hidden]")).toBeNull();
  });

  it("returns focus to what is around a link that has gone", async () => {
    renderChrome(h);
    await settle();
    const list = document.createElement("div");
    list.tabIndex = 0;
    const link = document.createElement("button");
    list.append(link);
    document.querySelector("main")!.append(list);
    link.focus();
    await open({ ref: NOTES });
    link.remove();
    fireEvent.click(screen.getByRole("button", { name: "Close file" }));
    expect(document.activeElement).toBe(list);

    link.focus();
    list.append(link);
    link.focus();
    await open({ ref: NOTES });
    list.remove();
    fireEvent.click(screen.getByRole("button", { name: "Close file" }));
    expect(document.activeElement).toBe(document.querySelector("main"));
  });

  it("goes back to the first place when a second file is opened from the panel", async () => {
    renderChrome(h);
    await settle();
    attention().focus();
    await open({ ref: NOTES });
    await open({ ref: SHOT, name: "shot.png" });
    fireEvent.click(screen.getByRole("button", { name: "Close file" }));
    expect(document.activeElement).toBe(attention());
  });

  it("says in one sentence that the daemon does not have it, or may not send it", async () => {
    files.answer("src/notes.bin", "FILE_NOT_FOUND");
    files.answer("media-1", "AUTH_FORBIDDEN");
    renderChrome(h);
    await settle();
    await open({ ref: NOTES });
    expect(within(panel("notes.bin")).getByRole("status").textContent).toContain(
      "There is no such file in this run's workspace.",
    );
    await open({ ref: SHOT });
    expect(within(panel("media-1")).getByRole("status").textContent).toContain(
      "This app's credential may not read this file.",
    );
  });

  it("says so when the daemon has no files to send", async () => {
    files.answer("src/notes.bin", { state: "unsupported" });
    renderChrome(h);
    await settle();
    await open({ ref: NOTES });
    expect(within(panel("notes.bin")).getByText("This daemon does not send the files of a run.")).toBeTruthy();
  });
});
