// @vitest-environment happy-dom
/**
 * Files in a step's output and tool rows (#2541): which paths are links and what one opens, that
 * nothing is asked until a person points at one, the strip of pictures and its fixed height, the
 * row's menu and its keys. And the other half: an app or a credential that cannot show files draws
 * the pane it always drew.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { RunsEventsResult } from "@orrery/protocol";
import { onOpenFile, type OpenFileTarget } from "../src/files/open-file.js";
import { SETTLED_MS } from "../src/files/media-strip.js";
import { POINTED_AFTER_MS } from "../src/files/use-pointed-file.js";
import { MEDIA_ROWS, type AgentUpdate, type LogEvent } from "../src/step/line-buffer.js";
import { StepDetail } from "../src/step/step-detail.js";
import type { FakeBridge } from "./fake-bridge.js";
import { SERVES_FILES, fakeFiles, ready, type FakeFiles } from "./fake-files.js";
import { RUN_DETAILS } from "./fixtures.js";
import { harness, installBridge, stubMatchMedia, type Harness } from "./harness.js";

const DETAIL = RUN_DETAILS["run-parent"]!;
const STEP = DETAIL.steps.find((step) => step.finishedAt !== undefined)!;
const ROOT = DETAIL.workspace.cwd;
const at = { kind: "workspace", runId: "run-parent", stepRunId: STEP.id } as const;

let fake: FakeBridge;
let files: FakeFiles;
let h: Harness;
let opened: OpenFileTarget[];
let off: () => void;
let seq: number;

/** What is on screen is said by the test: happy-dom lays nothing out. */
const observed = new Map<Element, (on: boolean) => void>();
class FakeIntersectionObserver {
  private readonly watched: Element[] = [];
  constructor(private readonly tell: (entries: { isIntersecting: boolean }[]) => void) {}
  observe(element: Element): void {
    this.watched.push(element);
    observed.set(element, (isIntersecting) => this.tell([{ isIntersecting }]));
  }
  disconnect(): void {
    for (const element of this.watched) observed.delete(element);
  }
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  vi.stubGlobal("IntersectionObserver", FakeIntersectionObserver);
  stubMatchMedia(1600);
  fake = installBridge({ connection: SERVES_FILES });
  files = fakeFiles();
  files.answer("src/app/main.ts", ready("main.ts", "text/plain", 2048));
  fake.bridge.files = files.bridge;
  h = harness();
  opened = [];
  off = onOpenFile(({ seq: _seq, from: _from, ...target }) => opened.push(target));
  seq = 0;
});
afterEach(() => {
  cleanup();
  off();
  h.dispose();
  observed.clear();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const update = (value: AgentUpdate): LogEvent => ({
  id: `e${seq}`,
  seq: seq++,
  runId: "run-parent",
  at: "2026-03-01T09:00:00.000Z",
  type: "agent.update",
  payload: { stepRunId: STEP.id, sessionId: "sess", update: value },
});
const says = (text: string): LogEvent => update({ kind: "agent_message_chunk", text });
const picture = (id: string, over: object = {}) => ({
  id,
  mediaType: "image/png",
  size: 4096,
  contentHash: id.padEnd(64, "0"),
  name: `${id}.png`,
  ...over,
});

async function show(...events: LogEvent[]): Promise<void> {
  const result: RunsEventsResult = { events, hasMore: false, lastSeq: seq, asOf: "2026-03-01T09:00:00.000Z" };
  fake.script({ "runs.events": () => ({ ok: true, result }) });
  const { Providers } = h;
  render(
    <Providers>
      <StepDetail detail={DETAIL} stepRunId={STEP.id} connection="live" />
    </Providers>,
  );
  await act(async () => {});
  await act(async () => {});
}
const wait = (ms: number): Promise<void> => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const pane = (): HTMLElement => screen.getByRole("grid", { name: /^Output of/ });
const link = (name: string): HTMLElement => within(pane()).getByRole("button", { name });
const links = (): string[] => [...document.querySelectorAll(".orrery-path")].map((node) => node.textContent ?? "");
const press = (key: string): void => void fireEvent.keyDown(document.activeElement!, { key });
const selected = (): HTMLElement => pane().querySelector<HTMLElement>('[aria-selected="true"]')!;

describe("a path in the output", () => {
  it("is a link to the file in the run's workspace, at its line, and other text is not", async () => {
    await show(says(`wrote src/app/main.ts:12 and ${ROOT}/README, not /etc/passwd or main.ts\n`));
    expect(links()).toEqual(["src/app/main.ts:12", `${ROOT}/README`]);
    fireEvent.click(link("src/app/main.ts:12"));
    fireEvent.click(link(`${ROOT}/README`));
    expect(opened).toEqual([
      { ref: { ...at, path: "src/app/main.ts" }, line: 12 },
      { ref: { kind: "workspace", runId: "run-parent", path: `${ROOT}/README` } },
    ]);
  });

  it("keeps the line's text as it was written, and is never read as HTML", async () => {
    const line = `<a href="x">see</a> "src/app/main.ts"; <img src=y>`;
    await show(says(`${line}\n`));
    expect(pane().querySelector(".orrery-log__t")!.textContent).toBe(line);
    expect(pane().querySelector("a, img")).toBeNull();
    expect(links()).toEqual(["src/app/main.ts"]);
  });

  it("asks nothing for a thousand of them, and one thing once somebody points at one", async () => {
    await show(...Array.from({ length: 1000 }, (_, n) => says(`src/app/main.ts src/file-${n}.ts\n`)));
    await wait(10_000);
    expect(files.opened).toEqual([]);

    const first = pane().querySelector<HTMLElement>(".orrery-path")!;
    fireEvent.pointerEnter(first);
    await wait(POINTED_AFTER_MS - 1);
    fireEvent.pointerLeave(first);
    await wait(10_000);
    expect(files.opened).toEqual([]);

    fireEvent.pointerEnter(first);
    await wait(POINTED_AFTER_MS);
    expect(files.opened).toEqual(["src/app/main.ts"]);
    expect(first.title).toMatch(/^main\.ts · 2\.0\skB|^main\.ts · 2(\.0)?\sKB/);
    // It learnt what the file is, and let go of its address.
    expect(files.out.size).toBe(0);
  });

  it("says that the daemon does not have it once it was pointed at", async () => {
    files.answer("src/gone.ts", "FILE_NOT_FOUND");
    await show(says("src/gone.ts\n"));
    fireEvent.pointerEnter(link("src/gone.ts"));
    await wait(POINTED_AFTER_MS);
    expect(link("src/gone.ts").title).toBe("There is no such file in this run's workspace");
    expect(link("src/gone.ts").hasAttribute("data-missing")).toBe(true);
  });

  it("is plain text without files.read, and becomes it when the daemon refuses one", async () => {
    files.workspaces.allowed = false;
    await show(says("src/app/main.ts\n"));
    expect(links()).toEqual([]);
    expect(files.workspaces.asked).toBe(1);
    cleanup();

    files = fakeFiles();
    fake.bridge.files = files.bridge;
    files.answer("src/app/main.ts", "AUTH_FORBIDDEN");
    await show(says("src/app/main.ts\n"));
    expect(links()).toEqual(["src/app/main.ts"]);
    fireEvent.pointerEnter(link("src/app/main.ts"));
    await wait(POINTED_AFTER_MS);
    expect(links()).toEqual([]);
    expect(files.workspaces.asked).toBe(1);
  });

  it("is plain text while nobody could say whether it may be read", async () => {
    files.workspaces.allowed = "unreachable";
    await show(says("src/app/main.ts\n"));
    expect(links()).toEqual([]);
  });

  it("leaves the pane as it was when the daemon or the app has no files", async () => {
    delete fake.bridge.files;
    await show(says("src/app/main.ts\n"), update({ kind: "tool_call", toolCallId: "t", media: [picture("a")] }));
    expect(screen.getByRole("listbox", { name: /^Output of/ })).toBeTruthy();
    expect(links()).toEqual([]);
    expect(document.querySelector(".orrery-strip, .orrery-filemenu, .orrery-log__line--media")).toBeNull();
    // The line and the mark in front of it.
    expect(screen.getAllByRole("option")).toHaveLength(2);
  });
});

describe("by keyboard", () => {
  it("opens the file on the selected line with Enter, and only that line's links are tab stops", async () => {
    await show(says("nothing here\nsrc/one.ts\nsrc/two.ts\n"));
    act(() => pane().focus());
    press("ArrowDown");
    press("ArrowDown");
    press("Enter");
    expect(opened).toEqual([]);
    press("ArrowDown");
    expect(selected().textContent).toContain("src/one.ts");
    expect([link("src/one.ts").tabIndex, link("src/two.ts").tabIndex]).toEqual([0, -1]);
    press("Enter");
    expect(opened).toEqual([{ ref: { ...at, path: "src/one.ts" } }]);
  });

  it("opens the row's menu with Enter where the line names several, and copies a path or a link", async () => {
    const copied = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
    await show(says("src/one.ts:3 src/two.ts\n"));
    act(() => pane().focus());
    press("End");
    press("Enter");
    const menu = screen.getByRole("menu", { name: "Files on this row" });
    expect(
      within(menu)
        .getAllByRole("menuitem")
        .map((item) => item.textContent),
    ).toEqual([
      "Opensrc/one.ts:3",
      "Copy pathsrc/one.ts:3",
      "Copy linksrc/one.ts:3",
      "Opensrc/two.ts",
      "Copy pathsrc/two.ts",
      "Copy linksrc/two.ts",
    ]);
    press("ArrowDown");
    press("Enter");
    expect(copied).toHaveBeenLastCalledWith("src/one.ts");
    fireEvent.click(document.activeElement!);
    fireEvent.click(screen.getAllByRole("menuitem")[2]!);
    expect(copied).toHaveBeenLastCalledWith(`orrery://file/workspace/run-parent/src%2Fone.ts?step=${STEP.id}&line=3`);
    fireEvent.click(document.activeElement!);
    fireEvent.click(screen.getAllByRole("menuitem")[3]!);
    expect(opened).toEqual([{ ref: { ...at, path: "src/two.ts" } }]);
  });
});

describe("the pictures of an update", () => {
  const strip = (): HTMLElement => pane().querySelector<HTMLElement>(".orrery-strip")!;
  const items = (): HTMLElement[] => [...strip().querySelectorAll<HTMLElement>(".orrery-strip__item")];

  it("are a strip of a height known before any arrives, at most three and the rest in a menu", async () => {
    await show(
      says("before\n"),
      update({ kind: "tool_call_update", toolCallId: "t", media: ["a", "b", "c", "d", "e"].map((id) => picture(id)) }),
      says("after\n"),
    );
    // Before, the strip's rows, after, and the mark in front of them all.
    expect(pane().querySelectorAll('[role="row"]')).toHaveLength(1 + 1 + MEDIA_ROWS + 1);
    expect(strip().style.getPropertyValue("--strip-rows")).toBe(String(MEDIA_ROWS));
    expect(items()).toHaveLength(3);
    fireEvent.click(within(strip()).getByRole("button", { name: "Files on this row" }));
    fireEvent.click(screen.getAllByRole("menuitem", { name: /^Open/ })[1]!);
    fireEvent.click(items()[0]!);
    expect(opened).toEqual([
      { ref: { kind: "media", runId: "run-parent", mediaId: "e" }, name: "e.png" },
      { ref: { kind: "media", runId: "run-parent", mediaId: "a" }, name: "a.png" },
    ]);
  });

  it("are fetched only once they stay on screen, and let go when their row leaves", async () => {
    files.answer("a", ready("a.png", "image/png"));
    await show(update({ kind: "agent_message_chunk", media: [picture("a")] }));
    const on = observed.get(items()[0]!)!;
    act(() => on(true));
    await wait(SETTLED_MS - 1);
    act(() => on(false));
    await wait(10_000);
    expect(files.opened).toEqual([]);
    act(() => on(true));
    await wait(SETTLED_MS);
    expect(items()[0]!.querySelector("img")!.getAttribute("src")).toBe("orrery-file:a-1");
    cleanup();
    expect(files.out.size).toBe(0);
  });

  it("are a card with a name for a recording, a very large one, or one that could not be had", async () => {
    files.answer("lost", "FILE_NOT_FOUND");
    await show(
      update({
        kind: "agent_message_chunk",
        media: [
          picture("song", { mediaType: "audio/wav", name: undefined }),
          picture("huge", { size: 50 * 1024 * 1024 }),
          picture("lost"),
        ],
      }),
    );
    expect(observed.size).toBe(1);
    act(() => observed.get(items()[2]!)!(true));
    await wait(SETTLED_MS);
    expect(items().map((item) => item.querySelector(".orrery-strip__name")?.textContent)).toEqual([
      "Recording",
      "huge.png",
      "lost.png",
    ]);
    expect(files.opened).toEqual(["lost"]);
  });

  it("are said in a sentence when they were left out", async () => {
    const detail = "A picture was left out: it is larger than 10 MiB.";
    await show(update({ kind: "tool_call_update", toolCallId: "t", mediaOmitted: [{ reason: "tooLarge", detail }] }));
    expect(within(pane()).getByText(detail)).toBeTruthy();
    expect(pane().querySelector(".orrery-strip")).toBeNull();
  });

  it("are shown once for a call that sends them again", async () => {
    const again = { ...picture("a"), id: "a2" };
    await show(
      update({ kind: "tool_call", toolCallId: "t", title: "shoot", media: [picture("a")] }),
      update({ kind: "tool_call_update", toolCallId: "t", media: [again] }),
      update({ kind: "tool_call_update", toolCallId: "u", media: [again] }),
    );
    expect(pane().querySelectorAll(".orrery-strip")).toHaveLength(2);
  });

  it("are one row to the keys, whichever way they are met", async () => {
    await show(says("before\n"), update({ kind: "agent_message_chunk", media: [picture("a")] }), says("after\n"));
    act(() => pane().focus());
    press("ArrowDown");
    press("ArrowDown");
    press("ArrowDown");
    expect(selected().querySelector(".orrery-strip")).not.toBeNull();
    press("Enter");
    expect(opened).toEqual([{ ref: { kind: "media", runId: "run-parent", mediaId: "a" }, name: "a.png" }]);
    press("ArrowDown");
    expect(selected().textContent).toContain("after");
    press("ArrowUp");
    expect(selected().querySelector(".orrery-strip")).not.toBeNull();
    press("ArrowUp");
    expect(selected().textContent).toContain("before");
  });
});

describe("a tool call's row", () => {
  const row = (): HTMLElement => document.querySelector<HTMLElement>(".orrery-tool")!;

  it("links the paths it reported, was called with and came back with, and copies any of them", async () => {
    await show(
      update({
        kind: "tool_call",
        toolCallId: "t",
        title: "Read",
        status: "completed",
        locations: ["README.md", "/etc/passwd"],
        args: { text: `{"file_path":"README.md","note":"see docs/a.md"}`, length: 47 },
        result: { text: "ok src/app/main.ts:4 then src/cut.t", length: 9000 },
      }),
    );
    expect([...row().querySelectorAll(".orrery-path")].map((node) => node.textContent)).toEqual([
      "README.md",
      "README.md",
      "docs/a.md",
      "src/app/main.ts:4",
    ]);
    // Nothing to press inside the summary, which is a control itself.
    expect(row().querySelector("summary button")).toBeNull();
    fireEvent.click(within(row()).getByRole("button", { name: "Files on this row", hidden: true }));
    expect(
      screen.getAllByRole("menuitem", { hidden: true }).filter((item) => /^Open/.test(item.textContent)),
    ).toHaveLength(3);
  });

  it("has a strip of its pictures, each once, and a sentence for what was left out", async () => {
    await show(
      update({ kind: "tool_call", toolCallId: "t", title: "shoot", media: [picture("a")] }),
      update({
        kind: "tool_call_update",
        toolCallId: "t",
        media: [{ ...picture("a"), id: "a2" }, picture("b")],
        mediaOmitted: [{ reason: "malformed", detail: "A picture was left out: it was not valid base64." }],
      }),
    );
    expect([...row().querySelectorAll(".orrery-strip__item")].map((item) => item.getAttribute("title"))).toEqual([
      expect.stringContaining("a.png"),
      expect.stringContaining("b.png"),
    ]);
    expect(row().textContent).toContain("A picture was left out: it was not valid base64.");
  });
});
