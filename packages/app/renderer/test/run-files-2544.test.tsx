// @vitest-environment happy-dom
/**
 * The Files section of a run and of a step (#2544), over the fake bridge: when it is there and when it
 * reads, what it says about what it does not have, the filter, opening a file, and Save all. When the
 * daemon is asked for which page is `file-lister-2544.test.ts`; what needs a layout, such as where a
 * scroll ends, is `run-files-browser.spec.ts`; what Save all does is `test/files/save-all.test.ts`.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { FILES_LIST_METHOD, type FileEntry, type FilesListResult } from "@orrery/protocol";
import type { SaveAllResult } from "../../src/files-bridge.js";
import { ArtifactPanelProvider } from "../src/artifacts/panel-context.js";
import { TILE_MAX_BYTES } from "../src/files/list/picture-grid.js";
import { FOLLOW_EVERY_MS } from "../src/files/list/file-lister.js";
import { lateFailures } from "../src/files/late-failures.js";
import { openFile } from "../src/files/open-file.js";
import { StepDetail } from "../src/step/step-detail.js";
import { artifactRecorded } from "./artifact-events.js";
import type { FakeBridge } from "./fake-bridge.js";
import {
  fakeActions,
  fakeFiles,
  fileArtifact,
  ready,
  SERVES_FILES,
  type FakeActions,
  type FakeFiles,
} from "./fake-files.js";
import { RUN_DETAILS } from "./fixtures.js";
import { harness, installBridge, stubMatchMedia, type Harness } from "./harness.js";

vi.mock("../src/files/open-file.js", () => ({ openFile: vi.fn() }));

const RUN = RUN_DETAILS["run-parent"]!;
const STEP = RUN.steps[0]!.id;
const LISTS_FILES = { ...SERVES_FILES, methods: [...(SERVES_FILES.methods ?? []), FILES_LIST_METHOD] };
const WHY = "No commit was recorded for where the run began.";

/** What is on screen, by whether an element is in it. A test tells when that changes. */
let visible: (element: Element) => boolean;
const watching = new Map<Observer, Element>();
class Observer {
  constructor(private readonly tell: (seen: { target: Element; isIntersecting: boolean }[]) => void) {}
  observe(element: Element): void {
    watching.set(this, element);
    this.look();
  }
  disconnect(): void {
    watching.delete(this);
  }
  look(): void {
    const target = watching.get(this);
    if (target) this.tell([{ target, isIntersecting: visible(target) }]);
  }
}
const scrolled = (now: (element: Element) => boolean) =>
  act(async () => {
    visible = now;
    for (const observer of [...watching.keys()]) observer.look();
  });

let files: FakeFiles;
let actions: FakeActions;
let fake: FakeBridge;
let h: Harness;

beforeEach(() => {
  vi.stubGlobal("IntersectionObserver", Observer);
  stubMatchMedia(1200);
  visible = () => true;
  files = fakeFiles();
  actions = fakeActions();
  fake = installBridge({ connection: LISTS_FILES });
  fake.bridge.files = { ...files.bridge, actions: actions.bridge };
});
afterEach(() => {
  cleanup();
  h.dispose();
  watching.clear();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  vi.mocked(openFile).mockClear();
  while (lateFailures.read().length > 0) lateFailures.dismiss();
});

const entry = (path: string, mediaType = "text/plain", more: Partial<FileEntry> = {}): FileEntry => ({
  ref: { kind: "workspace", runId: RUN.run.id, path },
  name: path.split("/").at(-1)!,
  ...(path.includes("/") ? { dir: path.slice(0, path.lastIndexOf("/")) } : {}),
  mediaType,
  size: 4096,
  source: "written",
  at: "2026-12-24T14:02:31.000Z",
  ...more,
});
const has = (entries: FileEntry[], more: Omit<FilesListResult, "entries"> = {}) =>
  files.lists(() => ({ entries, ...more }));

const settle = () => act(async () => {});
const pane = (stepRunId?: string) => (
  <h.Providers>
    <ArtifactPanelProvider>
      <StepDetail detail={RUN} stepRunId={stepRunId} connection="live" />
    </ArtifactPanelProvider>
  </h.Providers>
);
async function show(stepRunId?: string) {
  h = harness();
  const view = render(pane(stepRunId));
  await settle();
  return view;
}
const section = () => screen.getByRole("region", { name: "Files" });
const options = (list: string) =>
  within(section())
    .queryAllByRole("option")
    .filter((option) => option.closest(`[role="listbox"][aria-label="${list}"]`));
const titles = (list: string) => options(list).map((option) => option.title);
const button = (name: string | RegExp) => within(section()).getByRole("button", { name });
const press = async (name: string | RegExp) => {
  fireEvent.click(button(name));
  await settle();
};
const find = async (value: string) => {
  fireEvent.change(within(section()).getByRole("searchbox"), { target: { value } });
  await settle();
};

const FIVE = [
  entry("charts/plot.png", "image/png"),
  entry("report.pdf", "application/pdf", { source: "artifact", size: 2_411_724 }),
  entry("demo.webm", "video/webm", { source: "media" }),
  entry("src/main.ts"),
  entry("src/other.ts", "text/plain", { source: "changed" }),
];

describe("the section", () => {
  it("is not there with a daemon that lists no files, or an app without the bridge, and asks nothing", async () => {
    fake.connect(SERVES_FILES);
    const { unmount } = await show();
    expect(screen.queryByRole("region", { name: "Files" })).toBeNull();
    expect(files.listed).toEqual([]);
    unmount();
    fake.connect(LISTS_FILES);
    delete fake.bridge.files;
    await show();
    expect(screen.queryByRole("region", { name: "Files" })).toBeNull();
  });

  it("is open on a run, with pictures as tiles over the other files as rows", async () => {
    has(FIVE);
    await show();
    expect(files.listed).toEqual([{ runId: RUN.run.id, limit: 100 }]);
    expect(titles("Pictures")).toEqual(["charts/plot.png"]);
    expect(titles("Files")).toEqual(["report.pdf", "demo.webm", "src/main.ts", "src/other.ts"]);
    expect(options("Files").map(({ textContent }) => textContent)).toEqual([
      "report.pdfdelivered2.4 MB",
      "demo.webmreturned4.1 KB",
      "main.tssrcwritten4.1 KB",
      "other.tssrcchanged4.1 KB",
    ]);
    expect(section().textContent).toContain("5\u00a0files");
  });

  it("is closed on a step until it is asked for, and stays as it was left on the next one", async () => {
    has([entry("src/main.ts")]);
    const { rerender } = await show(STEP);
    expect(button("Files").getAttribute("aria-expanded")).toBe("false");
    expect(files.listed).toEqual([]);
    await press("Files");
    expect(files.listed).toEqual([{ runId: RUN.run.id, stepRunId: STEP, limit: 100 }]);
    expect(titles("Files")).toEqual(["src/main.ts"]);
    const next = RUN.steps[1]!.id;
    rerender(pane(next));
    await settle();
    expect(button("Files").getAttribute("aria-expanded")).toBe("true");
    expect(files.listed.at(-1)).toEqual({ runId: RUN.run.id, stepRunId: next, limit: 100 });
  });

  it("follows the run while it is on screen, and stops while it or the window is not", async () => {
    vi.useFakeTimers();
    has([entry("a.ts")]);
    await show();
    const happens = (seq: number) =>
      act(async () => {
        fake.notify(artifactRecorded(RUN.run.id, fileArtifact("plan", seq, "text/markdown"), seq));
        await vi.advanceTimersByTimeAsync(FOLLOW_EVERY_MS);
      });
    has([entry("a.ts"), entry("b.ts")]);
    await happens(1);
    expect(titles("Files")).toEqual(["a.ts", "b.ts"]);
    expect(files.listed).toHaveLength(2);

    await scrolled(() => false);
    await happens(2);
    expect(files.listed).toHaveLength(2);
    const hidden = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    await scrolled(() => true);
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    await happens(3);
    expect(files.listed).toHaveLength(2);
    hidden.mockRestore();
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(FOLLOW_EVERY_MS);
    });
    expect(files.listed).toHaveLength(3);
  });

  it("looks again after a tool of the run finished, and not for every line an agent says", async () => {
    vi.useFakeTimers();
    has([entry("a.ts")]);
    await show();
    const says = (seq: number, update: Record<string, unknown>) =>
      act(async () => {
        fake.notify({
          kind: "notification",
          method: "agent.update",
          params: {
            subscriptionId: "sub-1",
            runId: RUN.run.id,
            seq,
            fromSeq: seq,
            at: "2026-03-01T09:01:00.000Z",
            stepRunId: STEP,
            sessionId: "s",
            updates: [update as never],
          },
        });
        await vi.advanceTimersByTimeAsync(FOLLOW_EVERY_MS);
      });
    await says(1, { kind: "agent_message_chunk", text: "Working on it" });
    expect(files.listed).toHaveLength(1);
    await says(2, { kind: "tool_call_update", toolCallId: "t", status: "completed" });
    expect(files.listed).toHaveLength(2);
  });

  it("reads the next page, and says of how many files it is the first part", async () => {
    files.lists(({ cursor }) =>
      cursor === undefined
        ? { entries: Array.from({ length: 100 }, (_, n) => entry(`a-${n}.ts`)), nextCursor: "2" }
        : { entries: [entry("z.ts")] },
    );
    await show();
    // Without a layout the list shows its first rows only, and its end is not near.
    expect(section().textContent).toContain("First 100\u00a0files");
    expect(files.listed).toHaveLength(1);
    // A filter that finds nothing so far is a reason to look further.
    await find("z.ts");
    expect(files.listed.at(-1)).toEqual({ runId: RUN.run.id, limit: 200, cursor: "2" });
    expect(section().textContent).toContain("1\u00a0of\u00a0101\u00a0files");
    expect(titles("Files")).toEqual(["z.ts"]);
  });
});

describe("what it does not have", () => {
  it("is said over the list: what is withheld, and why some may be missing", async () => {
    has([entry("report.pdf", "application/pdf", { source: "artifact" })], { withheld: true, incomplete: WHY });
    await show();
    expect(section().textContent).toContain(
      `Files in the folder the run worked in are left out, because this app may not read them. ${WHY}`,
    );
    expect(titles("Files")).toEqual(["report.pdf"]);
  });

  it("is said in place of an empty list, which never claims that there are no files then", async () => {
    has([], { withheld: true });
    const { unmount } = await show();
    expect(within(section()).getByRole("status").textContent).toContain("No files listedFiles in the folder");
    expect(within(section()).queryByRole("button", { name: "Save all…" })).toBeNull();
    unmount();
    has([]);
    await show();
    expect(within(section()).getByRole("status").textContent).toContain("No filesA file is here once");
  });

  it("is a list that could not be read, which can be tried again", async () => {
    files.lists(() => "unreachable");
    await show();
    expect(within(section()).getByRole("status").textContent).toContain("The files could not be listed");
    expect(files.listed).toHaveLength(1);
    has([entry("a.ts")]);
    button("Try again").focus();
    await press("Try again");
    expect(titles("Files")).toEqual(["a.ts"]);
    expect(document.activeElement).not.toBe(document.body);
  });

  it("is not asked for while the app is not connected", async () => {
    const connection = { ...LISTS_FILES, state: "reconnecting" as const };
    fake.connect(connection);
    await show();
    expect(files.listed).toEqual([]);
    expect(within(section()).getByText("The files are listed once Orrery is connected again.")).toBeTruthy();
    await act(async () => fake.connect(LISTS_FILES));
    expect(files.listed).toHaveLength(1);
  });

  it("does not outlive the grant it was read under", async () => {
    has([entry("a.ts")]);
    await show();
    has([], { withheld: true });
    await act(async () => fake.connect({ ...LISTS_FILES, authority: 7 }));
    expect(titles("Files")).toEqual([]);
  });
});

describe("the filter", () => {
  it("is by a part of the name or the folder, and by kind", async () => {
    has(FIVE);
    await show();
    await find("SRC/");
    expect([titles("Pictures"), titles("Files")]).toEqual([[], ["src/main.ts", "src/other.ts"]]);
    expect(section().textContent).toContain("2\u00a0of\u00a05\u00a0files");
    await find("");
    for (const [kind, pictures, others] of [
      ["Pictures", ["charts/plot.png"], []],
      ["Audio and video", [], ["demo.webm"]],
      ["Other files", [], ["report.pdf", "src/main.ts", "src/other.ts"]],
    ] as const) {
      await press(/^Filter by kind/);
      fireEvent.click(screen.getByRole("menuitem", { name: kind }));
      await settle();
      expect([titles("Pictures"), titles("Files")], kind).toEqual([pictures, others]);
    }
    await find("plot");
    expect(within(section()).getByText("No file matches")).toBeTruthy();
    await press("Clear the filter");
    expect(titles("Pictures")).toEqual(["charts/plot.png"]);
    expect(titles("Files")).toHaveLength(4);
  });
});

describe("a tile", () => {
  const shownIn = (name: string) => options("Pictures").find(({ title }) => title === name)!;

  it("fetches its picture while it is on screen, and gives the address back when it is not", async () => {
    for (const name of ["a.png", "b.png"]) files.answer(name, ready(name, "image/png"));
    has([entry("a.png", "image/png"), entry("b.png", "image/png")]);
    visible = (element) => (element as HTMLElement).title !== "b.png";
    await show();
    expect(files.opened).toEqual(["a.png"]);
    expect(shownIn("a.png").querySelector("img")!.getAttribute("src")).toBe("orrery-file:a.png-1");
    await scrolled((element) => (element as HTMLElement).title !== "a.png");
    expect(files.opened).toEqual(["a.png", "b.png"]);
    expect([...files.out]).toEqual(["orrery-file:b.png-2"]);
    expect(shownIn("a.png").querySelector("img")).toBeNull();
  });

  it("says why it has no picture: too large, refused, or no picture after all", async () => {
    files.answer("kept.png", { state: "omitted", reason: "protected", detail: "Kept." });
    files.answer("program.png", ready("program.png", "application/octet-stream"));
    has([
      entry("large.png", "image/png", { size: TILE_MAX_BYTES + 1 }),
      entry("kept.png", "image/png"),
      entry("program.png", "image/png"),
    ]);
    await show();
    expect(options("Pictures").map(({ textContent }) => textContent)).toEqual([
      "10.5 MBlarge.png",
      "Not shownkept.png",
      "Not shownprogram.png",
    ]);
    expect(files.opened).toEqual(["kept.png", "program.png"]);
  });

  it("draws nothing that may move under reduced motion", async () => {
    const matchMedia = window.matchMedia.bind(window);
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      value: (query: string) => ({ ...matchMedia(query), matches: query.includes("reduced-motion") }),
    });
    files.answer("still.png", ready("still.png", "image/png"));
    has([entry("moves.gif", "image/gif"), entry("still.png", "image/png")]);
    await show();
    expect(files.opened).toEqual(["still.png"]);
    expect(shownIn("moves.gif").textContent).toBe("May movemoves.gif");
  });

  it("draws no SVG, whether the list or the file itself says that it is one", async () => {
    files.answer("turned.png", ready("turned.png", "image/svg+xml"));
    has([entry("diagram.svg", "image/svg+xml"), entry("turned.png", "image/png")]);
    await show();
    expect(files.opened).toEqual(["turned.png"]);
    expect(options("Pictures").map(({ textContent }) => textContent)).toEqual([
      "SVGdiagram.svg",
      "Not shownturned.png",
    ]);
    expect(section().querySelector("img")).toBeNull();
  });

  it("shows the picture again when the run wrote it again", async () => {
    vi.useFakeTimers();
    files.answer("a.png", ready("a.png", "image/png"));
    has([entry("a.png", "image/png")]);
    await show();
    has([entry("a.png", "image/png", { at: "2026-12-24T14:03:00.000Z" })]);
    await act(async () => {
      fake.notify(artifactRecorded(RUN.run.id, fileArtifact("plan", 1, "text/markdown"), 1));
      await vi.advanceTimersByTimeAsync(FOLLOW_EVERY_MS);
    });
    expect(files.opened).toEqual(["a.png", "a.png"]);
    expect([...files.out]).toEqual(["orrery-file:a.png-2"]);
  });
});

describe("opening a file", () => {
  it("is a click on its row or its tile, or Enter on the selected one", async () => {
    has(FIVE);
    await show();
    fireEvent.click(options("Files")[2]!);
    expect(openFile).toHaveBeenLastCalledWith({ ref: FIVE[3]!.ref, name: "main.ts" });
    fireEvent.click(options("Pictures")[0]!);
    expect(openFile).toHaveBeenLastCalledWith({ ref: FIVE[0]!.ref, name: "plot.png" });
    // One file is selected, wherever it is.
    expect(within(section()).getAllByRole("option", { selected: true })).toHaveLength(1);

    const list = within(section()).getByRole("listbox", { name: "Files" });
    list.focus();
    fireEvent.keyDown(list, { key: "ArrowDown" });
    fireEvent.keyDown(list, { key: "ArrowDown" });
    expect(openFile).toHaveBeenCalledTimes(2);
    fireEvent.keyDown(list, { key: "Enter" });
    expect(openFile).toHaveBeenLastCalledWith({ ref: FIVE[2]!.ref, name: "demo.webm" });
    const grid = within(section()).getByRole("listbox", { name: "Pictures" });
    grid.focus();
    fireEvent.keyDown(grid, { key: "ArrowRight" });
    fireEvent.keyDown(grid, { key: "Enter" });
    expect(openFile).toHaveBeenLastCalledWith({ ref: FIVE[0]!.ref, name: "plot.png" });
  });
});

describe("Save all", () => {
  const saved = (more: Partial<Extract<SaveAllResult, { state: "savedAll" }>> = {}): SaveAllResult => ({
    state: "savedAll",
    saved: "a1",
    folder: "Charts",
    count: 5,
    failed: [],
    missing: 0,
    ...more,
  });
  const told = () => within(section()).getByRole("group", { name: "Save all" });

  it("asks for all files of the run, whatever the filter shows, once at a time", async () => {
    has(FIVE);
    actions.answerAll(saved());
    const answer = actions.hold();
    await show();
    await find("plot");
    await press("Save all…");
    await press("Save all…");
    expect(actions.savedAll).toEqual([{ runId: RUN.run.id }]);
    expect(button("Save all…").title).toBe("Orrery is saving the files.");
    await act(async () => answer());
    expect(told().textContent).toContain("Saved 5\u00a0files to Charts.");
    await press("Show in folder");
    expect(actions.shown).toEqual(["a1"]);
    actions.there = false;
    await press("Show in folder");
    expect(told().textContent).toContain("The folder is not there any more.");
    await press("Dismiss");
    expect(told().textContent).toBe("");
  });

  it("names what was not saved, and says why the rest was not tried", async () => {
    has([entry("a.ts")]);
    actions.answerAll(
      saved({
        count: 1,
        failed: [{ name: "keys/key.txt", detail: "This file holds a value the run protects." }],
        missing: 3,
        stopped: "The rest was cancelled.",
        unmarked: 1,
        incomplete: WHY,
      }),
    );
    await show(STEP);
    await press("Files");
    await press("Save all…");
    expect(actions.savedAll).toEqual([{ runId: RUN.run.id, stepRunId: STEP }]);
    expect(told().querySelector("p")!.textContent).toBe(
      "Saved 1\u00a0file to Charts. 3\u00a0files were not saved. The rest was cancelled. " +
        `The system's mark for files from the internet could not be set on 1\u00a0file. ${WHY}`,
    );
    expect(within(told()).getByText(/^What failed: 1\sfile$/)).toBeTruthy();
    expect(told().querySelector("li")!.textContent).toBe("keys/key.txt This file holds a value the run protects.");
  });

  it("says nothing after it was cancelled, and a sentence when it could not start", async () => {
    has([entry("a.ts")]);
    await show();
    await press("Save all…");
    expect(told().textContent).toBe("");
    actions.answerAll("unreachable");
    await press("Save all…");
    expect(told().textContent).toContain("Orrery could not start that. Try again.");
  });

  it("tells a failure in the status bar when nobody looks at the section any more, and no success", async () => {
    has([entry("a.ts")]);
    for (const [result, sentences] of [
      [saved(), []],
      [saved({ missing: 1 }), ["Save all: Saved 5\u00a0files to Charts. 1\u00a0file was not saved."]],
    ] as const) {
      actions.answerAll(result);
      const answer = actions.hold();
      const { unmount } = await show();
      await press("Save all…");
      unmount();
      await act(async () => answer());
      expect(lateFailures.read()).toEqual(sentences);
    }
  });

  it("is not offered by an app without the actions", async () => {
    fake.bridge.files = files.bridge;
    has([entry("a.ts")]);
    await show();
    expect(titles("Files")).toEqual(["a.ts"]);
    expect(within(section()).queryByRole("button", { name: "Save all…" })).toBeNull();
  });
});
