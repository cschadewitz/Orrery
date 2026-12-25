// @vitest-environment happy-dom
/** A text file in the panel (#2541): as written, at the line it was opened at, and in words where it cannot be. */
import type { JSX } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { FilePreview } from "../src/files/file-preview.js";
import { FileText } from "../src/files/file-text.js";
import type { FakeBridge } from "./fake-bridge.js";
import { SERVES_FILES, fakeFiles, ready, type FakeFiles } from "./fake-files.js";
import { harness, installBridge, type Harness } from "./harness.js";

const SCRIPT = `const page = "<img src=x onerror=alert(1)>";\n\nexport default page;\n`;
const REF = { kind: "workspace", runId: "run-1", path: "src/page.ts" } as const;

let fake: FakeBridge;
let files: FakeFiles;
let h: Harness;
/** Answers as Chromium's does: a promise, which an effect that returned it would be ended by calling. */
const scrolled = vi.fn(() => Promise.resolve());

beforeEach(() => {
  fake = installBridge({ connection: SERVES_FILES });
  files = fakeFiles();
  files.answer("src/page.ts", ready("page.ts", "text/plain"));
  files.texts.set("src/page.ts", SCRIPT);
  fake.bridge.files = files.bridge;
  h = harness();
  Element.prototype.scrollIntoView = scrolled;
});
afterEach(() => {
  cleanup();
  h.dispose();
  scrolled.mockClear();
});

const shown = (line?: number, asked = 1): JSX.Element => (
  <h.Providers>
    <FilePreview file={REF} name="page.ts" mediaType="" text={{ line, asked }} onUnsupported={() => {}} />
  </h.Providers>
);
const region = (name: RegExp): HTMLElement => screen.getByRole("group", { name });
const settle = (): Promise<void> => act(async () => {});

describe("a text file", () => {
  it("is one piece of text, whatever it looks like, with its line numbers beside it", async () => {
    render(shown());
    await settle();
    const text = region(/^Text of/);
    expect(text.querySelector(".orrery-filetext__text")!.textContent).toBe(SCRIPT);
    expect(text.querySelector("img")).toBeNull();
    // A newline at the end starts no fourth line.
    expect(text.querySelector(".orrery-filetext__numbers")!.textContent).toBe("1\n2\n3");
    expect(text.tabIndex).toBe(0);
    expect(scrolled).not.toHaveBeenCalled();
  });

  it("is brought to its line, and again when the same line is opened again", async () => {
    const view = render(shown(3));
    await settle();
    const mark = region(/^Text of page.ts, line 3$/).querySelector<HTMLElement>(".orrery-filetext__mark")!;
    expect(mark.style.getPropertyValue("--at-line")).toBe("3");
    expect(scrolled.mock.instances).toEqual([mark]);
    view.rerender(shown(3, 2));
    expect(scrolled).toHaveBeenCalledTimes(2);
    expect(() => view.unmount()).not.toThrow();
  });

  it("says that a line is not there, and shows the file", async () => {
    render(shown(40));
    await settle();
    expect(screen.getByText(/There is no line 40/).textContent).toMatch(/This file has 3\slines\./);
    expect(region(/^Text of page.ts$/)).toBeTruthy();
  });

  it("says that only the beginning is shown", () => {
    render(<FileText name="long.log" text={"a\nb"} cut line={9} />);
    expect(screen.getByText(/^Line 9 is past the part/).textContent).toBe(
      "Line 9 is past the part of this file that is shown. Only the beginning is shown. Save the file to read all of it.",
    );
  });

  it("can be asked for again when it could not be read", async () => {
    files.texts.clear();
    render(shown());
    await settle();
    expect(screen.getByRole("status").textContent).toContain("The file could not be reached.");
    files.texts.set("src/page.ts", "back");
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await settle();
    expect(region(/^Text of/).textContent).toContain("back");
    expect(files.out.size).toBe(1);
  });
});
