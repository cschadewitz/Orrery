// @vitest-environment happy-dom
/**
 * A workspace file on screen while its run works (#2545): what is asked and when, and what a person
 * sees of a newer version. happy-dom draws nothing, so decoding a picture is a stand-in here, and so
 * is what is in view; that no frame is without a picture is `test/smoke/current-files.spec.ts`'s.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { AgentUpdateParams, DisplayStatus, FileRef, RunsGetResult } from "@orrery/protocol";
import { FilePreview } from "../src/files/file-preview.js";
import { NOTES } from "../src/files/use-current-file.js";
import { namesFile } from "../src/files/use-run-live.js";
import type { FakeBridge } from "./fake-bridge.js";
import {
  SERVES_FILES,
  fakeActions,
  fakeFiles,
  fakeNewer,
  ready,
  type FakeFiles,
  type FakeNewer,
  type NewerAnswer,
} from "./fake-files.js";
import { AS_OF } from "./fixtures.js";
import { RUN_ART } from "./fixtures-artifacts.js";
import { harness, installBridge, type Harness } from "./harness.js";

const RUN = "run-art";
const STEP = "s-spec-3";
let fake: FakeBridge;
let files: FakeFiles;
let newer: FakeNewer;
let h: Harness;
let decode: ReturnType<typeof vi.fn<(this: HTMLImageElement) => Promise<void>>>;
/** Tells every observer whether what it watches is in view. */
let look: (inView: boolean) => Promise<void>;
let windowState: DocumentVisibilityState;

const settle = (): Promise<void> => act(async () => {});
const pass = (ms: number): Promise<void> => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));

beforeEach(() => {
  vi.useFakeTimers();
  fake = installBridge({ connection: SERVES_FILES });
  files = fakeFiles();
  newer = fakeNewer(files);
  fake.bridge.files = files.bridge;
  h = harness();
  running("running");
  decode = vi.fn<(this: HTMLImageElement) => Promise<void>>(() => Promise.resolve());
  HTMLImageElement.prototype.decode = decode;

  const observers = new Set<(inView: boolean) => void>();
  let inView = true;
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      private readonly tell = (isIntersecting: boolean) =>
        this.told([{ isIntersecting } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
      constructor(private readonly told: IntersectionObserverCallback) {}
      observe(): void {
        observers.add(this.tell);
        this.tell(inView);
      }
      disconnect(): void {
        observers.delete(this.tell);
      }
    },
  );
  look = (seen) =>
    act(async () => {
      inView = seen;
      for (const tell of [...observers]) tell(seen);
    });
  windowState = "visible";
  vi.spyOn(document, "visibilityState", "get").mockImplementation(() => windowState);
});
afterEach(() => {
  cleanup();
  h.dispose();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  // Whatever happened, every address was given back once.
  expect([...files.out]).toEqual([]);
  expect(files.strayReleases).toEqual([]);
});

function running(status: DisplayStatus, step: DisplayStatus = "running"): void {
  const result: RunsGetResult = {
    ...RUN_ART,
    run: { ...RUN_ART.run, status },
    steps: RUN_ART.steps.map((one) => (one.id === STEP ? { ...one, status: step } : one)),
  };
  fake.script({ "runs.get": () => Promise.resolve({ ok: true, result }) });
}
const notify = (method: string, params: object, runId = RUN): Promise<void> =>
  act(async () =>
    fake.notify({
      kind: "notification",
      method,
      params: { subscriptionId: "all", runId, seq: 90, at: AS_OF, ...params },
    }),
  );
const runIs = (status: DisplayStatus, event = `run.${status}`) => notify("run.changed", { status, event });
const tool = (update: Partial<AgentUpdateParams["updates"][number]>, runId?: string) =>
  notify(
    "agent.update",
    { stepRunId: STEP, sessionId: "s", fromSeq: 90, updates: [{ kind: "tool_call", ...update }] },
    runId,
  );

async function show(name: string, mediaType: string, more: Partial<Extract<FileRef, { kind: "workspace" }>> = {}) {
  const path = `out/${name}`;
  files.answer(path, ready(name, mediaType));
  const view = render(
    <FilePreview
      file={{ kind: "workspace", runId: RUN, path, ...more }}
      name={name}
      mediaType={mediaType}
      onUnsupported={() => {}}
    />,
    { wrapper: h.Providers },
  );
  await settle();
  const picture = view.container.querySelector("img");
  if (picture) fireEvent.load(picture);
  return view;
}
const next = (name: string, mediaType: string, more: Partial<Extract<NewerAnswer, { state: "newer" }>> = {}) =>
  newer.next.push({ state: "newer", file: ready(name, mediaType), ...more });

const picture = () => document.querySelector("img");
const src = () => picture()?.getAttribute("src");
const note = () => document.querySelector(".orrery-file__current")?.textContent;
const text = () => document.querySelector<HTMLElement>(".orrery-file__text")!;

describe("asking", () => {
  it("goes on while the run works and the file is in view in a visible window", async () => {
    await show("plot.png", "image/png");
    expect(note()).toBe(NOTES.live);
    await pass(2_000);
    expect(newer.asked).toEqual(["orrery-file:out/plot.png-1"]);

    // Scrolled away, or in a panel that is hidden: neither has a box in view.
    await look(false);
    await pass(200_000);
    expect(newer.asked).toHaveLength(1);
    await look(true);
    await pass(1_000);
    expect(newer.asked).toHaveLength(2);

    windowState = "hidden";
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    await pass(200_000);
    expect(newer.asked).toHaveLength(2);
    windowState = "visible";
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    await pass(1_000);
    expect(newer.asked).toHaveLength(3);
  });

  it("ends with the preview, and an answer that comes after that is given back", async () => {
    const { unmount } = await show("plot.png", "image/png");
    next("plot-2.png", "image/png");
    const answer = newer.hold();
    await pass(2_000);
    expect(newer.asked).toHaveLength(1);
    unmount();
    await act(async () => answer());
    await pass(200_000);
    expect(newer.asked).toHaveLength(1);
    expect(decode).not.toHaveBeenCalled();
  });

  it("asks once more when the run ends, and then never", async () => {
    await show("plot.png", "image/png");
    await runIs("succeeded", "run.completed");
    next("plot-2.png", "image/png");
    await pass(200_000);
    expect(newer.asked).toHaveLength(1);
    expect(src()).toBe("orrery-file:newer-1");
    expect(note()).toBeUndefined();
  });

  it("does not begin for a run that has ended, or whose daemon left it, nor for an artifact", async () => {
    for (const status of ["succeeded", "failed", "cancelled", "stale"] as const) {
      running(status);
      const { unmount } = await show("plot.png", "image/png");
      expect(note()).toBeUndefined();
      await pass(100_000);
      unmount();
    }
    running("running");
    files.answer("art", ready("art.png", "image/png"));
    render(
      <FilePreview
        file={{ kind: "artifact", artifactId: "art" }}
        name="a"
        mediaType="image/png"
        onUnsupported={() => {}}
      />,
      { wrapper: h.Providers },
    );
    await pass(100_000);
    expect(newer.asked).toEqual([]);
  });

  it("goes on after the step a file is named through, for as long as the run writes in the same folder", async () => {
    await show("plot.png", "image/png", { stepRunId: STEP });
    await pass(2_000);
    expect(newer.asked).toHaveLength(1);
    await notify("step.changed", { stepRunId: "another", status: "succeeded", event: "step.completed" });
    await pass(300);
    expect(newer.asked).toHaveLength(1);
    // What the step wrote last is there at once.
    next("plot-2.png", "image/png");
    await notify("step.changed", { stepRunId: STEP, status: "succeeded", event: "step.completed" });
    await pass(300);
    expect(newer.asked).toHaveLength(2);
    expect(src()).toBe("orrery-file:newer-1");
    expect(note()).toBe(NOTES.live);
    // The next step writes the same file, once by a tool that names it and once without a word.
    await notify("step.changed", { stepRunId: "another", status: "running", event: "step.started" });
    next("plot-3.png", "image/png");
    await tool({ toolCallId: "b", title: "Write plot.png" });
    await pass(300);
    expect(src()).toBe("orrery-file:newer-2");
    next("plot-4.png", "image/png");
    await pass(2_000);
    expect(src()).toBe("orrery-file:newer-3");
    // Out of view nothing is asked, and the run's end is asked about once, when somebody looks.
    await look(false);
    const before = newer.asked.length;
    await runIs("succeeded", "run.completed");
    await pass(100_000);
    expect(newer.asked).toHaveLength(before);
    await look(true);
    await pass(100_000);
    expect(newer.asked).toHaveLength(before + 1);
    expect(note()).toBeUndefined();
  });

  it("goes on for a file of a step that had ended before it was opened", async () => {
    running("running", "succeeded");
    await show("plot.png", "image/png", { stepRunId: STEP });
    await pass(2_000);
    expect(newer.asked).toHaveLength(1);
  });

  it("comes soon after a tool call that names the file, and not after another", async () => {
    await show("plot.png", "image/png");
    await tool({ toolCallId: "a", title: "Write notes.md" });
    await tool({ toolCallId: "b", title: "Write plot.png" }, "run-other");
    await pass(1_000);
    expect(newer.asked).toEqual([]);
    await tool({ toolCallId: "c", title: "Run", locations: ["/work/orrery/out/plot.png"] });
    await pass(300);
    expect(newer.asked).toHaveLength(1);
    // Its end says nothing about the file, and is when the file was written.
    await tool({ kind: "tool_call_update", toolCallId: "c", status: "completed" });
    await pass(300);
    expect(newer.asked).toHaveLength(2);
  });

  it("reads again whether the run works once the push stream is back", async () => {
    await show("plot.png", "image/png");
    running("succeeded");
    await act(async () => fake.connect({ ...SERVES_FILES, generation: 9 }));
    await pass(100_000);
    expect(newer.asked).toHaveLength(1);
    expect(note()).toBeUndefined();
  });
});

it("knows a tool call that named the file from one that did not", () => {
  const calls = new Set<string>();
  const names = (update: object) => namesFile({ kind: "tool_call", ...update }, "out\\sub/plot.png", calls);
  expect(names({ toolCallId: "1", args: { text: '{"command":"python draw.py plot.png"}', length: 40 } })).toBe(true);
  expect(names({ toolCallId: "2", result: { text: "wrote plot.png", length: 14 } })).toBe(true);
  expect(names({ toolCallId: "3", title: "Read plot.pn" })).toBe(false);
  // Words of the agent are no tool call.
  expect(names({ kind: "agent_message_chunk", text: "plot.png is ready" })).toBe(false);
  expect([...calls]).toEqual(["1", "2"]);
});

describe("a newer picture", () => {
  it("is decoded first, and then drawn by the same element, in the size that was chosen", async () => {
    await show("plot.png", "image/png");
    const element = picture()!;
    const frame = document.querySelector(".orrery-file__frame")!;
    fireEvent.click(screen.getByRole("button", { name: "Actual size" }));
    next("plot-2.png", "image/png");
    let decoded!: () => void;
    decode.mockImplementation(() => new Promise<void>((resolve) => (decoded = resolve)));
    await pass(2_000);
    expect(decode.mock.contexts.map((image) => image.src)).toEqual(["orrery-file:newer-1"]);
    expect(src()).toBe("orrery-file:out/plot.png-1");

    await act(async () => decoded());
    expect(picture()).toBe(element);
    expect(src()).toBe("orrery-file:newer-1");
    expect(element.hasAttribute("data-loading")).toBe(false);
    expect(document.querySelector(".orrery-file__says")).toBeNull();
    expect(document.querySelector(".orrery-file__frame")).toBe(frame);
    expect((frame as HTMLElement).dataset["size"]).toBe("actual");
    expect(element.alt).toBe("plot-2.png");
    // The one before it was given back, and the next question is about this one.
    expect([...files.out]).toEqual(["orrery-file:newer-1"]);
    await pass(2_000);
    expect(newer.asked.at(-1)).toBe("orrery-file:newer-1");
  });

  it("that is cut off or cannot be drawn leaves the one before it, with a line, until one can", async () => {
    await show("plot.png", "image/png");
    next("half.png", "image/png", { unfinished: true });
    await pass(2_000);
    expect(decode).not.toHaveBeenCalled();
    expect(src()).toBe("orrery-file:out/plot.png-1");
    expect(note()).toBe(NOTES.unshowable);
    // It is what is asked about from now on, so it is fetched once and not each time.
    decode.mockRejectedValueOnce(new Error("EncodingError"));
    next("broken.png", "image/png");
    await pass(2_000);
    expect(newer.asked.at(-1)).toBe("orrery-file:newer-1");
    expect([note(), src()]).toEqual([NOTES.unshowable, "orrery-file:out/plot.png-1"]);
    expect([...files.out]).toEqual(["orrery-file:out/plot.png-1", "orrery-file:newer-2"]);
    // What there is of a picture that was just begun may not even be one.
    next("plot.png", "application/octet-stream");
    await pass(2_000);
    expect([note(), src()]).toEqual([NOTES.unshowable, "orrery-file:out/plot.png-1"]);

    next("plot-2.png", "image/png");
    await pass(2_000);
    expect([note(), src()]).toEqual([NOTES.live, "orrery-file:newer-4"]);
  });

  it("is not asked about again under reduced motion, once the first was allowed to move", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query.includes("prefers-reduced-motion"),
      addEventListener: () => {},
      removeEventListener: () => {},
    }));
    await show("spin.gif", "image/gif");
    expect(picture()).toBeNull();
    next("spin-2.gif", "image/gif");
    await pass(2_000);
    // Newer, and still not moving.
    expect(picture()).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Show moving picture" }));
    fireEvent.load(picture()!);
    expect(src()).toBe("orrery-file:newer-1");
    next("spin-3.gif", "image/gif");
    await pass(2_000);
    expect(src()).toBe("orrery-file:newer-2");
  });

  it("keeps what was said about an earlier one, and drags only the one on screen", async () => {
    const actions = fakeActions();
    files.bridge.actions = actions.bridge;
    actions.answer("save", { state: "saved", saved: "s1", name: "plot.png", place: "downloads" });
    actions.answer("prepareDrag", { state: "ready", drag: "d1" });
    await show("plot.png", "image/png");
    fireEvent.click(screen.getByRole("button", { name: "Save to Downloads" }));
    fireEvent.pointerEnter(picture()!);
    await settle();
    expect(picture()!.getAttribute("draggable")).toBe("true");
    next("plot-2.png", "image/png");
    await pass(2_000);
    expect(document.querySelector(".orrery-file__note")?.textContent).toContain("Saved to Downloads as plot.png.");
    expect(picture()!.getAttribute("draggable")).toBe("false");
    fireEvent.pointerEnter(picture()!);
    await settle();
    expect(actions.ran.at(-1)).toEqual({ action: "prepareDrag", file: { url: "orrery-file:newer-1" } });
    expect(picture()!.getAttribute("draggable")).toBe("true");
  });
});

describe("a file that is not there to send", () => {
  it("stays as it was last, with why", async () => {
    await show("plot.png", "image/png");
    const said: (string | undefined)[] = [];
    for (const answer of [
      { state: "changing" },
      "FILE_NOT_FOUND",
      // Nothing answered, which says nothing about the file.
      "DAEMON_UNREACHABLE",
      { state: "omitted", reason: "tooLarge", detail: "this file is 1 byte more" },
      { state: "same" },
    ] satisfies NewerAnswer[]) {
      newer.next.push(answer);
      const { length } = newer.asked;
      while (newer.asked.length === length) await pass(500);
      said.push(note());
      expect(src()).toBe("orrery-file:out/plot.png-1");
    }
    expect(said).toEqual([
      NOTES.changing,
      NOTES.gone,
      NOTES.gone,
      "This is the last version that could be shown: this file is 1 byte more.",
      NOTES.live,
    ]);
  });

  it("is taken away when it holds a protected value now", async () => {
    await show("plot.png", "image/png");
    newer.next.push({ state: "omitted", reason: "protected", detail: "This file holds a value the run protects." });
    await pass(2_000);
    expect(picture()).toBeNull();
    expect(document.querySelector(".orrery-file__says")?.textContent).toBe("This file holds a value the run protects.");
    expect(note()).toBeUndefined();
    await pass(100_000);
    expect(newer.asked).toHaveLength(1);
  });
});

describe("a newer recording", () => {
  it("is offered and never put under what plays", async () => {
    await show("tour.webm", "video/webm");
    expect(note()).toBe(NOTES.liveRecording);
    const video = document.querySelector("video")!;
    next("tour-2.webm", "video/webm");
    next("tour-3.webm", "video/webm");
    await pass(4_500);
    expect(document.querySelector("video")).toBe(video);
    expect(video.getAttribute("src")).toBe("orrery-file:out/tour.webm-1");
    expect(note()).toBe(`${NOTES.newer}Newer version`);
    // Only the newest of them waits.
    expect([...files.out]).toEqual(["orrery-file:out/tour.webm-1", "orrery-file:newer-2"]);

    const button = screen.getByRole("button", { name: "Newer version" });
    button.focus();
    fireEvent.click(button);
    await settle();
    expect(document.querySelector("video")!.getAttribute("src")).toBe("orrery-file:newer-2");
    expect(note()).toBe(NOTES.liveRecording);
    expect([...files.out]).toEqual(["orrery-file:newer-2"]);
    // The button went, and the focus stays in the file.
    expect(document.querySelector(".orrery-file")!.contains(document.activeElement)).toBe(true);
  });
});

describe("a text", () => {
  /** happy-dom has no layout, so the height of the text and the frame are said here. */
  function scrolls(element: HTMLElement, height: number, inView = 200): void {
    Object.defineProperty(element, "scrollHeight", { configurable: true, get: () => height });
    Object.defineProperty(element, "clientHeight", { configurable: true, get: () => inView });
  }
  const log = (name: string, body: string, before = 0) => newer.texts.set(`hash-of-${name}`, { text: body, before });

  it("is followed to its end while the run works", async () => {
    log("build.log", "one\n");
    await show("build.log", "text/plain");
    expect(text().textContent).toBe("one\n");
    const element = text();
    scrolls(element, 5_000);
    log("build-2.log", "one\ntwo\n");
    next("build-2.log", "text/plain", { added: { lines: 1 } });
    await pass(2_000);
    expect(text()).toBe(element);
    expect(element.textContent).toBe("one\ntwo\n");
    expect(element.scrollTop).toBe(5_000);
    expect(screen.queryByRole("button", { name: /new line/ })).toBeNull();
    expect([...files.out]).toEqual(["orrery-file:newer-1"]);
  });

  it("stands still for a person who scrolled up, with a way back that says how much was added", async () => {
    log("build.log", "one\n");
    await show("build.log", "text/plain");
    scrolls(text(), 5_000);
    text().scrollTop = 1_000;
    fireEvent.scroll(text());
    next("build-2.log", "text/plain", { added: { lines: 1 } });
    next("build-3.log", "text/plain", { added: { lines: 11 } });
    log("build-3.log", "one\ntwo\n…\n");
    await pass(4_500);
    expect(text().textContent).toBe("one\n");
    expect(text().scrollTop).toBe(1_000);
    expect([...files.out]).toEqual(["orrery-file:out/build.log-1", "orrery-file:newer-2"]);

    fireEvent.click(screen.getByRole("button", { name: /^\u2193 12\u00a0new lines$/ }));
    await settle();
    expect(text().textContent).toBe("one\ntwo\n…\n");
    expect(text().scrollTop).toBe(5_000);
    expect(screen.queryByRole("button", { name: /new line/ })).toBeNull();
  });

  it("does not count lines of a version that was written anew, and goes on when the person is back at the end", async () => {
    log("build.log", "one\n");
    await show("build.log", "text/plain");
    scrolls(text(), 5_000);
    text().scrollTop = 1_000;
    fireEvent.scroll(text());
    next("build-2.log", "text/plain", { added: { lines: 1 } });
    next("build-3.log", "text/plain");
    next("build-4.log", "text/plain", { added: { lines: 2 } });
    log("build-4.log", "anew\n");
    await pass(8_500);
    expect(screen.getByRole("button", { name: "\u2193 Newer version" })).toBeTruthy();
    text().scrollTop = 4_800;
    fireEvent.scroll(text());
    await settle();
    expect(text().textContent).toBe("anew\n");
  });

  it("opens at its start when nobody writes it any more, and says how much of a long one is shown", async () => {
    running("succeeded");
    log("build.log", "the end\n", 1_096);
    await show("build.log", "text/plain");
    expect(text().scrollTop).toBe(0);
    expect(document.querySelector(".orrery-file__facts")!.textContent).toContain("its last 3.0 KB shown");
    expect(text().tabIndex).toBe(0);
    expect(text().getAttribute("aria-label")).toBe("build.log, text");
  });

  it("that could not be read can be asked for again", async () => {
    await show("build.log", "text/plain");
    expect(document.querySelector(".orrery-file__says p")?.textContent).toBe("The file could not be reached.");
    log("build.log", "one\n");
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await settle();
    expect(text().textContent).toBe("one\n");
  });

  it("is a card for an artifact, whose text the artifact panel shows", async () => {
    files.answer("notes", ready("notes.md", "text/markdown"));
    render(
      <FilePreview
        file={{ kind: "artifact", artifactId: "notes" }}
        name="n"
        mediaType="text/markdown"
        onUnsupported={() => {}}
      />,
      { wrapper: h.Providers },
    );
    await settle();
    expect(text()).toBeNull();
    expect(document.querySelector<HTMLElement>(".orrery-file")!.dataset["kind"]).toBe("other");
  });
});

it("offers a newer version of text that was opened at a line, and does not move it", async () => {
  files.answer("out/page.ts", ready("page.ts", "text/plain"));
  newer.texts.set("hash-of-page.ts", { text: "one\ntwo\n", before: 0 });
  render(
    <FilePreview
      file={{ kind: "workspace", runId: RUN, path: "out/page.ts" }}
      name="page.ts"
      mediaType=""
      text={{ line: 2, asked: 1 }}
      onUnsupported={() => {}}
    />,
    { wrapper: h.Providers },
  );
  await settle();
  const body = () =>
    screen.getByRole("group", { name: /^Text of .*, line 2$/ }).querySelector(".orrery-filetext__text")!.textContent;
  expect(body()).toBe("one\ntwo\n");
  expect(note()).toBe(NOTES.liveRecording);

  newer.texts.set("hash-of-page-2.ts", { text: "zero\none\ntwo\n", before: 0 });
  next("page-2.ts", "text/plain", { added: { lines: 1 } });
  await pass(2_000);
  expect(note()).toContain(NOTES.newer);
  expect(body()).toBe("one\ntwo\n");
  fireEvent.click(screen.getByRole("button", { name: "Newer version" }));
  await settle();
  expect(body()).toBe("zero\none\ntwo\n");
  expect([...files.out]).toEqual(["orrery-file:newer-1"]);
});

it("is a card again, and never asks, in an app without the bridge member for it", async () => {
  delete files.bridge.newer;
  await show("build.log", "text/plain");
  expect(document.querySelector<HTMLElement>(".orrery-file")!.dataset["kind"]).toBe("other");
  expect(note()).toBeUndefined();
});
