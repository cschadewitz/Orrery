// @vitest-environment happy-dom
/**
 * One file as a person sees it (#2538): every kind and every state, over the fake `files` bridge.
 *
 * happy-dom loads nothing, so a picture arrives here when a test fires its `load` event. What a
 * real Chromium does with an SVG's script and with a frame's height is `files-browser.spec.ts`.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { FilePreview } from "../src/files/file-preview.js";
import { LOADING_AFTER_MS, PictureSizeControl } from "../src/files/file-view.js";
import { fakeFiles, ready, type FakeFiles, type FileAnswer } from "./fake-files.js";
import { installBridge } from "./harness.js";
import { installDesignSystem, resolved } from "./themes.js";

let files: FakeFiles;
const settle = (): Promise<void> => act(async () => {});
const unsupported = vi.fn();

function reducedMotion(on: boolean): void {
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string) => ({
      matches: on && query.includes("prefers-reduced-motion"),
      addEventListener: () => {},
      removeEventListener: () => {},
    }),
  });
}

beforeEach(() => {
  vi.useFakeTimers();
  reducedMotion(false);
  unsupported.mockReset();
  files = fakeFiles();
  installBridge().bridge.files = files.bridge;
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const preview = (id: string, mediaType: string) => (
  <FilePreview
    file={{ kind: "artifact", artifactId: id }}
    name={id}
    mediaType={mediaType}
    size={4096}
    onUnsupported={unsupported}
  />
);

async function show(mediaType: string, answer: FileAnswer, id = "shot") {
  files.answer(id, answer);
  const view = render(preview(id, mediaType));
  await settle();
  return view;
}

const root = (): HTMLElement => document.querySelector<HTMLElement>(".orrery-file")!;
const frame = (): HTMLElement => document.querySelector<HTMLElement>(".orrery-file__frame")!;
const picture = (): HTMLImageElement => document.querySelector("img")!;
const says = (): string | null | undefined => document.querySelector(".orrery-file__says p")?.textContent;
const button = (name: string): HTMLElement => screen.getByRole("button", { name });

describe("a picture", () => {
  it("is an img named by its file name, fitted, with a control for actual size", async () => {
    await show("image/png", ready("sign-in.png", "image/png"));
    fireEvent.load(picture());
    expect(screen.getByRole("img", { name: "sign-in.png" })).toBe(picture());
    expect(picture().getAttribute("src")).toBe("orrery-file:shot-1");
    expect(frame().dataset["size"]).toBe("fit");
    expect(frame().hasAttribute("tabindex")).toBe(false);

    fireEvent.click(button("Actual size"));
    expect(button("Actual size").getAttribute("aria-pressed")).toBe("true");
    expect(frame().dataset["size"]).toBe("actual");
    // A picture larger than its frame has to be reachable without a pointer.
    expect(frame().tabIndex).toBe(0);
    expect(frame().getAttribute("aria-label")).toBe("sign-in.png, actual size");
  });

  it("says nothing at first, then that it is loading, and is drawn only when it is whole", async () => {
    const answer = files.hold();
    await show("image/png", ready("sign-in.png", "image/png"));
    expect(says()).toBeUndefined();
    act(() => void vi.advanceTimersByTime(LOADING_AFTER_MS - 1));
    expect(says()).toBeUndefined();
    act(() => void vi.advanceTimersByTime(1));
    expect(says()).toBe("Loading the file");

    // Described is not loaded: the sentence stays until the picture's own bytes are here.
    await act(async () => answer());
    expect(says()).toBe("Loading the file");
    expect(picture().hasAttribute("data-loading")).toBe(true);
    fireEvent.load(picture());
    expect(says()).toBeUndefined();
    expect(picture().hasAttribute("data-loading")).toBe(false);
  });

  it("never says it was loading when it was quick", async () => {
    await show("image/png", ready("sign-in.png", "image/png"));
    fireEvent.load(picture());
    act(() => void vi.advanceTimersByTime(LOADING_AFTER_MS * 2));
    expect(says()).toBeUndefined();
  });

  it("stands in a frame of one height before, while and after it loads, and when it cannot", async () => {
    installDesignSystem();
    const answer = files.hold();
    await show("image/png", ready("sign-in.png", "image/png"));
    const heights = [resolved(frame(), "height")];
    await act(async () => answer());
    heights.push(resolved(frame(), "height"));
    fireEvent.load(picture());
    heights.push(resolved(frame(), "height"));
    fireEvent.error(picture());
    heights.push(resolved(frame(), "height"));
    expect(heights).toEqual(Array(4).fill("320px"));
  });

  it("leaves the size control to a caller that draws one for several", async () => {
    files.answer("shot", ready("sign-in.png", "image/png"));
    render(
      <FilePreview
        file={{ kind: "artifact", artifactId: "shot" }}
        name="shot"
        mediaType="image/png"
        pictureSize="actual"
        onUnsupported={unsupported}
      />,
    );
    await settle();
    expect(screen.queryByRole("group", { name: "Picture size" })).toBeNull();
    expect(frame().dataset["size"]).toBe("actual");
    render(<PictureSizeControl size="fit" onChange={() => {}} />);
    expect(screen.getByRole("group", { name: "Picture size" })).toBeTruthy();
  });

  it("is an SVG in an img and nowhere else", async () => {
    await show("image/svg+xml", ready("diagram.svg", "image/svg+xml"));
    expect(picture().getAttribute("src")).toBe("orrery-file:shot-1");
    expect(document.querySelector("svg, iframe, object, embed")).toBeNull();
  });
});

describe("audio and video", () => {
  it.each([
    ["audio/wav", "audio"],
    ["video/webm", "video"],
  ])("gives %s the platform's controls, a name, its metadata only, and never starts it", async (type, tag) => {
    await show(type, ready("take.bin", type));
    const player = document.querySelector<HTMLMediaElement>(tag)!;
    expect(player.getAttribute("aria-label")).toBe("take.bin");
    expect(player.hasAttribute("controls")).toBe(true);
    expect(player.getAttribute("preload")).toBe("metadata");
    expect(player.hasAttribute("autoplay")).toBe(false);
    expect(screen.queryByRole("group", { name: "Picture size" })).toBeNull();
    fireEvent.error(player);
    expect(says()).toBe("The file could not be reached, or this app cannot play it.");
    expect(button("Try again")).toBeTruthy();
  });
});

describe("any other file", () => {
  it.each(["application/pdf", "text/html", "application/octet-stream"])(
    "is a card with its name, type and size: %s",
    async (type) => {
      await show(type, ready("report.bin", type, 2_411_724));
      expect(root().dataset["kind"]).toBe("other");
      expect(root().textContent).toContain("report.bin");
      expect(root().textContent).toContain(type);
      expect(root().textContent).toContain("2.4 MB");
      expect(root().querySelector("img, audio, video, iframe, a, button")).toBeNull();
    },
  );

  it("is what a picture becomes when its bytes are not what its type said", async () => {
    await show("image/png", ready("sign-in.png", "application/octet-stream"));
    expect(root().dataset["kind"]).toBe("other");
    expect(document.querySelector("img")).toBeNull();
  });

  it("is on screen from the first render, with what the caller knew", () => {
    files.hold();
    render(preview("report", "application/pdf"));
    expect(root().textContent).toContain("report");
    expect(root().textContent).toContain("4.1 KB");
  });
});

describe("a file that is not shown", () => {
  it.each(["tooLarge", "protected", "gone"] as const)("says the daemon's own sentence: %s", async (reason) => {
    await show("image/png", { state: "omitted", reason, detail: `A sentence about ${reason}.` });
    expect(says()).toBe(`A sentence about ${reason}.`);
    // Nothing failed, so there is nothing to try again.
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("says in its place what the sign-in lacks for it (#2540)", async () => {
    const detail = "This sign-in may not read workspace files: it lacks the files.read permission.";
    await show("image/png", { state: "not-permitted", detail });
    expect(says()).toBe(detail);
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("says a failed call could not reach it, and opens it afresh on Try again", async () => {
    await show("image/png", "unreachable");
    expect(says()).toBe("The file could not be reached.");
    files.answer("shot", ready("sign-in.png", "image/png"));
    fireEvent.click(button("Try again"));
    expect(says()).toBeUndefined();
    await settle();
    expect(picture().getAttribute("src")).toBe("orrery-file:shot-2");
  });

  it("says a picture that did not load may be either, and gives its address back on Try again", async () => {
    await show("image/png", ready("sign-in.png", "image/png"));
    fireEvent.error(picture());
    expect(says()).toBe("The file could not be reached, or it is not a picture this app can show.");
    fireEvent.click(button("Try again"));
    await settle();
    expect([...files.out]).toEqual(["orrery-file:shot-2"]);
    expect(picture().getAttribute("src")).toBe("orrery-file:shot-2");
  });

  it("draws nothing and tells its caller when there are no files methods", async () => {
    const { container } = await show("image/png", { state: "unsupported" });
    expect(container.innerHTML).toBe("");
    expect(unsupported).toHaveBeenCalledTimes(1);
  });
});

describe("reduced motion", () => {
  it.each(["image/gif", "image/webp", "image/svg+xml"])("keeps %s still until it is asked for", async (type) => {
    reducedMotion(true);
    await show(type, ready("spinner.bin", type));
    expect(document.querySelector("img")).toBeNull();
    expect(says()).toBe("Reduced motion is on, and this picture may move.");
    fireEvent.click(button("Show moving picture"));
    expect(picture().getAttribute("src")).toBe("orrery-file:shot-1");

    // The same bytes again are not a new question.
    fireEvent.error(picture());
    fireEvent.click(button("Try again"));
    await settle();
    expect(picture().getAttribute("src")).toBe("orrery-file:shot-2");
  });

  it("asks again for another picture, and never for one that cannot move", async () => {
    reducedMotion(true);
    const view = await show("image/gif", ready("one.gif", "image/gif"));
    fireEvent.click(button("Show moving picture"));
    files.answer("two", ready("two.gif", "image/gif"));
    view.rerender(preview("two", "image/gif"));
    await settle();
    expect(button("Show moving picture")).toBeTruthy();
    files.answer("three", ready("three.jpg", "image/jpeg"));
    view.rerender(preview("three", "image/jpeg"));
    await settle();
    expect(picture().alt).toBe("three.jpg");
  });
});

describe("focus", () => {
  it("stays in the preview when Try again and Show moving picture give way", async () => {
    await show("image/png", "unreachable");
    button("Try again").focus();
    fireEvent.click(button("Try again"));
    expect(document.activeElement).toBe(root());
    expect(root().getAttribute("aria-label")).toBe("shot");
    cleanup();

    reducedMotion(true);
    await show("image/gif", ready("spinner.gif", "image/gif"));
    button("Show moving picture").focus();
    fireEvent.click(button("Show moving picture"));
    expect(document.activeElement).toBe(root());
  });

  it("stays in the preview when the control holding it goes with a picture that failed", async () => {
    await show("image/png", ready("sign-in.png", "image/png"));
    button("Fit").focus();
    fireEvent.error(picture());
    expect(document.activeElement).toBe(root());
  });

  it("stays when the window itself was in the background, and is never taken back from elsewhere", async () => {
    await show("image/png", ready("sign-in.png", "image/png"));
    button("Fit").focus();
    // The window's blur: the element still has the document's focus.
    fireEvent.blur(button("Fit"));
    fireEvent.error(picture());
    expect(document.activeElement).toBe(root());
    cleanup();

    const elsewhere = document.body.appendChild(document.createElement("button"));
    await show("image/png", ready("sign-in.png", "image/png"), "other");
    button("Fit").focus();
    elsewhere.focus();
    fireEvent.error(picture());
    expect(document.activeElement).toBe(elsewhere);
    // And a person who left for nowhere in particular is left there.
    elsewhere.blur();
    fireEvent.click(button("Try again"));
    expect(document.activeElement).toBe(document.body);
    elsewhere.remove();
  });
});

describe("names from elsewhere", () => {
  it("are text, on one line, whole in the title", async () => {
    const name = `<img src=x onerror=alert(1)>${"long-".repeat(80)}.png`;
    await show("image/png", { ...ready("x", "image/png"), name });
    const shown = document.querySelector<HTMLElement>(".orrery-file__name")!;
    expect(shown.textContent).toBe(name);
    expect(shown.title).toBe(name);
    expect(shown.classList.contains("orrery-truncate")).toBe(true);
    expect(document.querySelectorAll("img")).toHaveLength(1);
  });

  it("cannot push the size out: a long type gives way before it", async () => {
    const type = `application/${"x".repeat(300)}`;
    await show(type, ready("report", type));
    expect(screen.getByTitle(type).classList.contains("orrery-truncate")).toBe(true);
    expect(root().textContent).toContain("4.1 KB");
  });

  it("says when protected values were taken out of what is shown", async () => {
    await show("image/svg+xml", { ...ready("diagram.svg", "image/svg+xml"), redacted: true });
    expect(root().textContent).toContain("protected values replaced");
  });
});
