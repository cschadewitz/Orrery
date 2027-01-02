// @vitest-environment happy-dom
/**
 * #2547: the files of a run on its page, from the fixtures of `dashboard.files`. Each kind of file
 * is shown as the daemon said it may be, by an address under /dashboard/api/files/; nothing plays or
 * loads early; text, HTML and SVG are one text node; a file that is not sent says why and has no
 * address; and a daemon that does not say it lists files is never asked for them. What a browser does
 * with the address itself is in `test/browser/files.spec.ts`.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/preact";
import type { DashboardFile, DashboardInvalidatedParams } from "@orrery/protocol";
import { App } from "../src/App.js";
import type { DashboardClient } from "../src/client.js";
import { invalidates, mergeParts, REFRESH_MS, type ReadState } from "../src/controller.js";
import { readFileText, TEXT_BYTES } from "../src/file-bytes.js";
import { readPacket, type FilesData } from "../src/read-packet.js";
import { Files } from "../src/screens/files.js";
import { dashboardSource } from "../src/source.js";
import { OnDaemon } from "../src/ui.js";
import { CASES, casePacket, PACKETS } from "./fixtures.js";

const ADDRESS = "/dashboard/api/files/";
const fetched = vi.fn<(input: string, init: RequestInit) => Promise<Response>>();
const part = (text: string | Uint8Array<ArrayBuffer>, status = 206) =>
  Promise.resolve(new Response(text, { status, headers: { "content-type": "application/octet-stream" } }));

beforeEach(() => vi.stubGlobal("fetch", fetched));
afterEach(() => {
  cleanup();
  fetched.mockReset();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function stateOf(packet: unknown): ReadState<FilesData> {
  const read = readPacket(packet, "files");
  if (!read.ok || !read.value.data) throw new Error(`not a full files packet: ${JSON.stringify(read)}`);
  return { shown: mergeParts(undefined, read.value.asOf, read.value.revision, read.value.data) };
}
/** The canonical list with only `rows` in it, each over the canonical row of its preview. */
function files(...rows: Partial<DashboardFile>[]): unknown {
  const packet = structuredClone(PACKETS.files) as { data: { files: { value: { items: DashboardFile[] } } } };
  const known = packet.data.files.value.items;
  packet.data.files.value.items = rows.map((row, i) => ({
    ...(known.find((file) => file.preview === row.preview) ?? known[5]!),
    file: `synthetic-${i}`,
    ...row,
  }));
  return packet;
}
const show = (packet: unknown) => render(<Files read={stateOf(packet)} />);
const card = (name: string) => screen.getByRole("group", { name });
const settle = () => act(async () => void (await new Promise((done) => setTimeout(done, 0))));

describe("the files of a run", () => {
  it("shows each as the daemon said it may be, and starts none", () => {
    show(PACKETS.files);
    const picture = within(card("screen.png")).getByRole("img", { name: "screen.png" });
    expect(picture.getAttribute("src")).toBe(`${ADDRESS}c3ludGhldGljLWZpbGUtMQ`);
    expect(picture.getAttribute("loading")).toBe("lazy");
    // A video waits to be asked for, and then loads no more than its first picture and its length.
    expect(card("walkthrough.webm").querySelector("video, .orrery-file__frame")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Show video" }));
    for (const [name, tag, file, preload] of [
      ["walkthrough.webm", "video", "c3ludGhldGljLWZpbGUtMg", "metadata"],
      ["note.wav", "audio", "c3ludGhldGljLWZpbGUtMw", "none"],
    ] as const) {
      const player = card(name).querySelector(tag)!;
      expect(player.getAttribute("src"), name).toBe(`${ADDRESS}${file}`);
      expect(player.getAttribute("aria-label"), name).toBe(name);
      expect(player.getAttribute("preload"), name).toBe(preload);
      expect(player.hasAttribute("controls"), name).toBe(true);
      expect(player.hasAttribute("autoplay"), name).toBe(false);
    }
    fireEvent.click(screen.getByRole("button", { name: "Hide video" }));
    expect(document.querySelector("video")).toBeNull();
    // An archive is its name, its facts and its link.
    expect(card("bundle.zip").querySelector("img, video, audio, button")).toBeNull();
    expect(card("bundle.zip").textContent).toContain("application/zip\u00a0· 1\u00a0MiB");
    // Text waits to be asked for, and nothing was fetched by script.
    expect(fetched).not.toHaveBeenCalled();
    expect(document.querySelector("iframe, object, embed, script, style, svg")).toBeNull();
    // What places a file: its step, its version, and that values were taken out of it.
    expect(card("plan.md").textContent).toMatch(/from plan.*version 2.*protected values replaced/);
  });

  it("links every file it can have by its address alone, to be saved under the daemon's name for it", () => {
    show(PACKETS.files);
    const links = screen.getAllByRole("link");
    expect(links.map((link) => link.textContent)).toEqual([
      "Download screen.png",
      "Download walkthrough.webm",
      "Download note.wav",
      "Download plan.md",
      "Download diagram.svg",
      "Download bundle.zip",
    ]);
    for (const link of links) {
      expect(link.getAttribute("href")).toMatch(/^\/dashboard\/api\/files\/[A-Za-z0-9_-]+$/);
      expect(link.getAttribute("download")).toBe("");
      expect(link.hasAttribute("target")).toBe(false);
    }
  });

  it("says why a file is not sent, with no address and no preview", () => {
    show(PACKETS.files);
    const held = card("core.bin");
    expect(held.textContent).toContain("Not sent: this file holds a value its run protects");
    expect(held.querySelector("a, img, video, audio, button")).toBeNull();
  });

  it("shows a name made of markup and controls as text without the controls", () => {
    show(files({ preview: "image", name: '<img src=x onerror="alert(1)">\u202Egnp.exe\u200B' }, { name: "\u202E" }));
    const name = '<img src=x onerror="alert(1)">gnp.exe';
    expect(screen.getByRole("img", { name }).getAttribute("src")).toBe(`${ADDRESS}synthetic-0`);
    expect(document.querySelectorAll("img")).toHaveLength(1);
    expect(card(name).querySelector(".orrery-file__name")!.textContent).toBe(name);
    // A name of controls alone is still a name to a screen reader.
    expect(card("file")).toBeTruthy();
  });

  it.each(CASES.filter((c) => c.base === "files" && c.decode === "accept" && c.id !== "files-unchanged"))(
    "renders $id",
    ({ id }) => {
      show(casePacket(id));
      const text = screen.getByRole("region", { name: "Files" }).textContent;
      if (id === "files-forbidden") expect(text).toContain("Needs the artifacts.read grant.");
      if (/no-source|unavailable|busy/.test(id)) expect(text).toContain("Unavailable");
      if (id === "files-not-measured") expect(text).toContain("Not measured");
      if (id === "files-none") expect(text).toContain("This run has no deliverables");
      if (id === "files-truncated") expect(text).toContain("only the newest are listed");
      expect(text).not.toContain("synthetic-ignored");
    },
  );

  it("lists a hub's member's files with no address, and says where to open them", () => {
    render(
      <OnDaemon.Provider value="synthetic-member-a">
        <Files read={stateOf(casePacket("files-relayed-current"))} />
      </OnDaemon.Provider>,
    );
    expect(screen.getByText(/Open this run on the machine itself/)).toBeTruthy();
    expect(card("screen.png")).toBeTruthy();
    expect(document.querySelector("a, img, video, audio, button")).toBeNull();
  });
});

describe("the text of a file", () => {
  const HOSTILE = '<svg onload="alert(1)"><script>alert(2)</script></svg>\n\u202Eend';

  it("is asked for when a person asks, the start of it only, and is one text node", async () => {
    fetched.mockReturnValue(part(HOSTILE));
    show(files({ preview: "text", name: "drawing.svg", mediaType: "image/svg+xml", size: TEXT_BYTES + 1 }));
    const button = screen.getByRole("button", { name: "Show text" });
    expect(button.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(button);
    // The frame is there, at its height, before the text is.
    expect(document.querySelector(".orrery-file__frame")!.textContent).toBe("Reading the file.");
    await settle();
    const shown = screen.getByRole("region", { name: "Text of drawing.svg" });
    const text = shown.querySelector("pre")!;
    expect(text.textContent).toBe(HOSTILE.replace("\u202E", ""));
    expect([...text.childNodes].map((node) => node.nodeType)).toEqual([Node.TEXT_NODE]);
    expect(shown.textContent).toContain("The first 64\u00a0KiB of 64\u00a0KiB. Download the file for the rest.");
    expect(document.querySelector("svg, script, img")).toBeNull();
    expect(fetched).toHaveBeenCalledTimes(1);
    const [address, init] = fetched.mock.calls[0]!;
    expect(address).toBe(`${ADDRESS}synthetic-0`);
    expect(init).toMatchObject({
      credentials: "same-origin",
      redirect: "error",
      headers: { "x-orrery-dashboard": "1", range: `bytes=0-${TEXT_BYTES - 1}` },
    });
    fireEvent.click(screen.getByRole("button", { name: "Hide text" }));
    expect(document.querySelector(".orrery-file__frame")).toBeNull();
  });

  it("is not asked for when the file is empty", async () => {
    show(files({ preview: "text", name: "empty.txt", size: 0 }));
    fireEvent.click(screen.getByRole("button", { name: "Show text" }));
    await settle();
    expect(card("empty.txt").textContent).toContain("This file is empty.");
    expect(fetched).not.toHaveBeenCalled();
  });

  it("says when it could not be had, and asks again with focus kept in the file", async () => {
    fetched.mockReturnValueOnce(part("no such file", 404)).mockReturnValueOnce(part("second"));
    show(files({ preview: "text", name: "notes.txt", size: 6 }));
    fireEvent.click(screen.getByRole("button", { name: "Show text" }));
    await settle();
    expect(card("notes.txt").textContent).toContain("The file could not be reached");
    // The daemon's own words for a refusal are not shown.
    expect(document.body.textContent).not.toContain("no such file");
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(document.activeElement).toBe(card("notes.txt"));
    await settle();
    expect(screen.getByRole("region", { name: "Text of notes.txt" }).textContent).toBe("second");
  });

  it("goes when the file has another revision, before the new one is here, and a late answer with it", async () => {
    const row = { preview: "text", name: "notes.txt", size: 10 } as const;
    const [old, next] = ["0".repeat(32), "1".repeat(32)];
    const answers: ((response: Response) => void)[] = [];
    fetched.mockImplementation(() => new Promise((resolve) => answers.push(resolve)));
    const list = (revision: string, redacted?: true) => (
      <Files read={stateOf(files({ ...row, revision, ...(redacted ? { redacted } : {}) }))} />
    );
    const { rerender } = render(list(old));
    fireEvent.click(screen.getByRole("button", { name: "Show text" }));
    answers[0]!(await part("ten-bytes!"));
    await settle();
    expect(screen.getByRole("region", { name: "Text of notes.txt" }).textContent).toBe("ten-bytes!");
    // Read again and the same: nothing is asked for again.
    rerender(list(old));
    expect(screen.getByRole("region", { name: "Text of notes.txt" }).textContent).toBe("ten-bytes!");
    expect(fetched).toHaveBeenCalledTimes(1);

    rerender(list(next, true));
    expect(document.body.textContent).toContain("protected values replaced");
    expect(document.body.textContent).not.toContain("ten-bytes!");
    answers[1]!(await part("[REDACTED]"));
    await settle();
    expect(screen.getByRole("region", { name: "Text of notes.txt" }).textContent).toBe("[REDACTED]");

    // Asked for under one revision, and answered when the row is at the next.
    rerender(list(old));
    rerender(list(next, true));
    answers[3]!(await part("[REDACTED]"));
    answers[2]!(await part("ten-bytes!"));
    await settle();
    expect(screen.getByRole("region", { name: "Text of notes.txt" }).textContent).toBe("[REDACTED]");
  });

  it("never reads a whole file, and leaves out a character the end cuts in two", async () => {
    expect(await readFileText("f", () => part("whole", 200))).toBeUndefined();
    expect(await readFileText("f", () => Promise.reject(new Error("synthetic")))).toBeUndefined();
    const cut = Uint8Array.from(new TextEncoder().encode("né").subarray(0, 2));
    expect(await readFileText("f", () => part(cut))).toBe("n");
  });
});

describe("a picture or a recording", () => {
  it("that does not load says so in its frame, and is asked for again", () => {
    show(files({ preview: "image", name: "plot.png" }, { preview: "video", name: "demo.webm" }));
    fireEvent.click(screen.getByRole("button", { name: "Show video" }));
    for (const [name, tag] of [
      ["plot.png", "img"],
      ["demo.webm", "video"],
    ] as const) {
      const before = card(name).querySelector(tag)!;
      fireEvent.error(before);
      expect(card(name).querySelector(tag), name).toBeNull();
      expect(card(name).querySelector(".orrery-file__frame")!.textContent, name).toContain("could not be reached");
      fireEvent.click(within(card(name)).getByRole("button", { name: "Try again" }));
      expect(document.activeElement, name).toBe(card(name));
      expect(card(name).querySelector(tag), name).not.toBeNull();
    }
  });

  it("that may move waits for a button under reduced motion; one that cannot does not", () => {
    vi.stubGlobal("matchMedia", (query: string) => ({ matches: query === "(prefers-reduced-motion: reduce)" }));
    show(
      files(
        { preview: "image", name: "spin.gif", mediaType: "image/gif" },
        { preview: "image", name: "photo.jpg", mediaType: "image/jpeg" },
      ),
    );
    expect(card("photo.jpg").querySelector("img")).not.toBeNull();
    expect(card("spin.gif").querySelector("img")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Show moving picture" }));
    expect(document.activeElement).toBe(card("spin.gif"));
    expect(card("spin.gif").querySelector("img")).not.toBeNull();
  });
});

describe("asking for them", () => {
  /** The page on the canonical run, against a daemon whose session packet is `session`. */
  async function onRun(session: unknown) {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    vi.setSystemTime(Date.UTC(2026, 9, 4, 12, 0, 6));
    history.replaceState(null, "", "/dashboard/runs/synthetic-run-2");
    const calls: { method: string; params: Record<string, unknown> }[] = [];
    const client: DashboardClient = {
      whoAmI: async () => ({ ok: true, value: { principal: "synthetic-viewer-a" } }),
      signIn: async () => ({ ok: false, kind: "offline" }),
      signOut: async () => ({ ok: true, value: undefined }),
      call: async (method, params) => {
        calls.push({ method, params });
        const kind = method.slice("dashboard.".length) as keyof typeof PACKETS;
        const value = structuredClone(kind === "session" ? session : PACKETS[kind]) as Record<string, unknown>;
        return { ok: true, value: params.since ? { ...value, data: { unchanged: true } } : value };
      },
    };
    render(<App client={client} source={dashboardSource(null)} host="h" />);
    const tick = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
    // The session, the overview, the run and its files, one after another.
    for (let i = 0; i < 4; i++) await tick(0);
    return { asked: () => calls.filter((call) => call.method === "dashboard.files"), tick };
  }

  it("a daemon that does not say it lists them is not asked, and the page has no such section", async () => {
    const { asked, tick } = await onRun(PACKETS.session);
    await tick(REFRESH_MS);
    expect(screen.getByRole("heading", { level: 2, name: "Steps" })).toBeTruthy();
    expect(screen.queryByRole("heading", { name: "Files" })).toBeNull();
    expect(asked()).toEqual([]);
  });

  it("one that does is asked for this run, then every ten seconds, and what plays is left alone", async () => {
    const { asked, tick } = await onRun(casePacket("session-files"));
    fireEvent.click(screen.getByRole("button", { name: "Show video" }));
    const video = card("walkthrough.webm").querySelector("video");
    expect(video).not.toBeNull();
    expect(asked().map((call) => call.params)).toEqual([{ runId: "synthetic-run-2" }]);
    await tick(REFRESH_MS - 1);
    expect(asked()).toHaveLength(1);
    await tick(1);
    expect(asked().map((call) => call.params)).toEqual([
      { runId: "synthetic-run-2" },
      { runId: "synthetic-run-2", since: "synthetic-files-revision-1" },
    ]);
    expect(card("walkthrough.webm").querySelector("video")).toBe(video);
  });

  it("no event names them, so a busy run does not have its files read at every step", () => {
    const run = { kind: "run", runId: "r" } as const;
    const its = { kind: "files", runId: "r" } as const;
    const changed = { collection: "runs", reason: "changed", runId: "r" } as unknown as DashboardInvalidatedParams;
    expect(invalidates(changed, run)).toBe(true);
    expect(invalidates(changed, its)).toBe(false);
    const fleet = { collection: "fleet", reason: "changed", daemon: "m" } as unknown as DashboardInvalidatedParams;
    expect(invalidates(fleet, { ...run, daemon: "m" })).toBe(true);
    expect(invalidates(fleet, { ...its, daemon: "m" })).toBe(false);
  });
});
