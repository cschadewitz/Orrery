// @vitest-environment happy-dom
/**
 * Recent files in the command palette (#2541): the last twenty opened in this window, found and
 * opened by keyboard, with focus going back where it was before the palette; and kept nowhere.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { openFile, type OpenFileTarget } from "../src/files/open-file.js";
import { RECENT_FILES } from "../src/files/palette-files.js";
import type { FakeBridge } from "./fake-bridge.js";
import { SERVES_FILES, fakeFiles, ready, type FakeFiles } from "./fake-files.js";
import { harness, installBridge, renderChrome, stubMatchMedia, type Harness } from "./harness.js";

let fake: FakeBridge;
let files: FakeFiles;
let h: Harness;

const settle = (): Promise<void> => act(async () => {});
const start = async (): Promise<void> => {
  h = harness();
  renderChrome(h);
  await settle();
};
beforeEach(async () => {
  stubMatchMedia(1600);
  fake = installBridge({ connection: SERVES_FILES });
  files = fakeFiles();
  fake.bridge.files = files.bridge;
  await start();
});
afterEach(() => {
  cleanup();
  h.dispose();
});

const inWorkspace = (path: string, line?: number): OpenFileTarget => ({
  ref: { kind: "workspace", runId: "run-1", path },
  ...(line === undefined ? {} : { line }),
});
const open = async (target: OpenFileTarget): Promise<void> => {
  act(() => openFile(target));
  await settle();
};
const palette = async (): Promise<HTMLElement> => {
  fireEvent.keyDown(document.activeElement ?? window, { key: "k", code: "KeyK", metaKey: true });
  const dialog = await screen.findByRole("dialog", { name: "Command palette" });
  await settle();
  return dialog;
};
const listed = (dialog: HTMLElement): string[] =>
  within(dialog)
    .getAllByRole("option")
    .map((option) => option.textContent)
    .filter((text) => text.startsWith("Open file "));

describe("recent files in the palette", () => {
  it("are the last twenty, the latest first, each once and at its last line", async () => {
    for (let n = 0; n < RECENT_FILES + 2; n += 1) await open(inWorkspace(`src/f${n}.ts`));
    await open(inWorkspace("src/f9.ts", 40));
    const names = listed(await palette());
    expect(names).toHaveLength(RECENT_FILES);
    expect(names.slice(0, 2)).toEqual(["Open file f9.tssrc/f9.ts:40", "Open file f21.tssrc/f21.ts"]);
    expect(names.filter((name) => name.includes("f9.ts"))).toHaveLength(1);
    expect(names.some((name) => name.includes("f0.ts") || name.includes("f1.ts"))).toBe(false);
  });

  it("open from the keyboard alone, and closing the file puts focus back where it was before", async () => {
    files.answer("src/notes.bin", ready("notes.bin", "application/octet-stream"));
    await open(inWorkspace("src/notes.bin"));
    fireEvent.click(screen.getByRole("button", { name: "Close file" }));
    const before = within(screen.getByRole("navigation")).getByRole("button", { name: /^Attention/ });
    before.focus();

    const dialog = await palette();
    const query = within(dialog).getByRole("combobox");
    fireEvent.change(query, { target: { value: "src/notes" } });
    await waitFor(() =>
      expect(within(dialog).getByRole("option", { selected: true }).textContent).toContain("Open file notes.bin"),
    );
    fireEvent.keyDown(query, { key: "Enter" });
    await settle();
    expect(document.activeElement).toBe(screen.getByRole("region", { name: "File notes.bin" }));

    fireEvent.click(screen.getByRole("button", { name: "Close file" }));
    expect(document.activeElement).toBe(before);
  });

  it("draw a name without what would change how it reads", async () => {
    await open({ ref: { kind: "media", runId: "run-1", mediaId: "m-1" }, name: "a\u202egpj.exe" });
    expect(listed(await palette())).toEqual(["Open file agpj.exeReturned by a tool"]);
  });

  it("are gone with the window, and are not offered when the daemon does not send files", async () => {
    await open(inWorkspace("src/a.ts"));
    act(() => fake.connect({ ...SERVES_FILES, methods: [] }));
    expect(listed(await palette())).toEqual([]);
    cleanup();
    h.dispose();
    fake.connect(SERVES_FILES);
    await start();
    expect(listed(await palette())).toEqual([]);
  });
});
