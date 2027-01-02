/**
 * Opening, saving, copying and dragging a file of a run (#2542), as the main process does it: over
 * the real cache and addresses and a small real daemon, with only the system's own dialogs and
 * programs replaced.
 */
import { getEventListeners } from "node:events";
import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { FILE_PIECE_MAX_BYTES as PIECE, type FileRef } from "@orrery/protocol";
import type { NativeImage } from "electron";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DaemonClient } from "../../src/client/daemon-client.js";
import type { FileAction, FileActionResult, FileProgress } from "../../src/files-bridge.js";
import { FileCache } from "../../src/main/files/cache.js";
import { FileActions, TOLD_AFTER_MS, type ActionSystem } from "../../src/main/files/file-actions.js";
import type { MarkTools } from "../../src/main/files/marks.js";
import { OpenedCopies } from "../../src/main/files/opened-copies.js";
import { RemoteFiles, type FilesConnection } from "../../src/main/files/remote-files.js";
import { FakeDaemon, wholePieces } from "./fake-daemon.js";
import { refusedMarks } from "./fake-marks.js";
import { noisePng } from "./media.js";
import { zip } from "./zip.js";

const WINDOW = 7;
const ICON = {} as NativeImage;
const DOCX = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

let root: string;
let downloads: string;
let opened: string;
let daemon: FakeDaemon;
let connection: FilesConnection | undefined;
let files: RemoteFiles;
let actions: FileActions;
let told: { window: number; running: readonly FileProgress[] }[];
let system: { [K in keyof ActionSystem]: ReturnType<typeof vi.fn<ActionSystem[K]>> };

function start(marks?: MarkTools): void {
  const mark = marks ? { marks } : {};
  actions = new FileActions({ files, copies: new OpenedCopies({ dir: opened, ...mark }), system, ...mark });
}

beforeEach(async () => {
  root = mkdtempSync(join(tmpdir(), "orrery-actions-"));
  downloads = join(root, "downloads");
  opened = join(root, "opened-files");
  mkdirSync(downloads);
  daemon = await FakeDaemon.start();
  connection = { generation: "1:1", holder: "one", client: new DaemonClient(daemon.url), methods: daemon.methods };
  files = new RemoteFiles({
    connection: () => connection,
    cache: new FileCache({ dir: join(root, "cache") }),
    timing: { retryDelaysMs: [10, 20] },
    pace: wholePieces,
  });
  told = [];
  system = {
    downloads: vi.fn(() => downloads),
    askWhere: vi.fn(() => Promise.resolve(undefined)),
    askFolder: vi.fn(() => Promise.resolve(undefined)),
    askMany: vi.fn(() => Promise.resolve(false)),
    open: vi.fn(() => Promise.resolve(true)),
    showInFolder: vi.fn(),
    copyImage: vi.fn(() => Promise.resolve(true)),
    icon: vi.fn(() => Promise.resolve(ICON)),
    drag: vi.fn(),
    tell: vi.fn((window, running) => void told.push({ window, running })),
  };
  start();
});
afterEach(async () => {
  await actions.close();
  await files.close();
  await daemon.stop();
  rmSync(root, { recursive: true, force: true });
});

const run = (action: FileAction, ref: FileRef, window = WINDOW) => actions.run(window, { action, file: { ref } });
const saved = () => readdirSync(downloads).sort();
const copies = () => (existsSync(opened) ? readdirSync(opened) : []);
const failed = (detail: RegExp) => ({ state: "failed", detail: expect.stringMatching(detail) as string });
/** Answers the first piece and holds the others until the test ends or lets them go. */
function slow(): { arrived: Promise<void>; go: () => void } {
  let go!: () => void;
  let arrive!: () => void;
  const held = new Promise<void>((resolve) => (go = resolve));
  const arrived = new Promise<void>((resolve) => (arrive = resolve));
  daemon.beforePiece = (offset) => {
    if (offset === 0) return;
    arrive();
    return held;
  };
  return { arrived, go };
}

describe("save", () => {
  it("puts the whole file in Downloads under a free name and says which", async () => {
    const bytes = randomBytes(PIECE + 10);
    const ref = daemon.add("a", "image/png", bytes, "plot.png");
    const first = await run("save", ref);
    expect(first).toEqual({
      state: "saved",
      saved: expect.any(String) as string,
      name: "plot.png",
      place: "downloads",
    });
    expect(await run("save", ref)).toMatchObject({ name: "plot (1).png" });
    expect(saved()).toEqual(["plot (1).png", "plot.png"]);
    expect(readFileSync(join(downloads, "plot (1).png"))).toEqual(bytes);
    // Nothing the page got says where that is.
    expect(JSON.stringify(first)).not.toContain(root);
  });

  it.each([
    ["../../.profile", "image/png", "_profile.png"],
    ["CON.png", "image/png", "_CON.png"],
    ["ann\u202egnp.exe", "image/png", "anngnp.exe.png"],
    ["page.html", "text/html", "page.html"],
    ["setup.exe", "application/octet-stream", "setup.exe"],
  ])("saves %j of type %s inside the folder", async (name, type, safe) => {
    await expect(run("save", daemon.add("a", type, Buffer.from("x"), name))).resolves.toMatchObject({ name: safe });
    expect(saved()).toEqual([safe]);
    expect(readdirSync(root).sort()).toEqual(["cache", "downloads"]);
  });

  it("cuts a name of 300 characters", async () => {
    const name = `${"a".repeat(300)}.png`;
    await expect(run("save", daemon.add("a", "image/png", Buffer.from("x"), name))).resolves.toMatchObject({
      state: "saved",
    });
    expect(saved()).toEqual([expect.stringMatching(/^a{190,200}\.png$/)]);
  });

  it("leaves nothing when it is cancelled, when the daemon goes, or when the bytes are wrong", async () => {
    const ref = daemon.add("a", "video/mp4", randomBytes(3 * PIECE), "demo.mp4");
    const { arrived } = slow();
    const cancelled = run("save", ref);
    await arrived;
    await vi.waitFor(() => expect(told.at(-1)?.running).toHaveLength(1), 5_000);
    actions.cancel(WINDOW, { id: told.at(-1)!.running[0]!.id });
    await expect(cancelled).resolves.toEqual({ state: "cancelled" });
    expect(saved()).toEqual([]);
    expect(told.at(-1)).toEqual({ window: WINDOW, running: [] });

    daemon.beforePiece = () => undefined;
    daemon.tamper = (offset, piece) => (offset === PIECE ? randomBytes(piece.length) : undefined);
    await expect(run("save", ref)).resolves.toEqual(failed(/not the file the daemon described/));
    expect(saved()).toEqual([]);

    await daemon.stop();
    await expect(run("save", ref)).resolves.toEqual(failed(/could not be reached/));
    expect(saved()).toEqual([]);
  });

  it("says why a folder did not take it, without naming the folder", async () => {
    rmSync(downloads, { recursive: true });
    const answer = await run("save", daemon.add("a", "image/png", Buffer.from("x"), "plot.png"));
    expect(answer).toEqual(failed(/^The system could not do that with this file\.$/));
    mkdirSync(downloads);
  });

  it("says when the system's mark could not be set, and saves", async () => {
    start(refusedMarks("win32"));
    const answer = await run("save", daemon.add("a", "image/png", Buffer.from("x"), "plot.png"));
    expect(answer).toMatchObject({ state: "saved", unmarked: true });
    expect(saved()).toEqual(["plot.png"]);
  });
});

describe("save as", () => {
  it("asks the system where, and suggests a safe name", async () => {
    const chosen = join(root, "mine.png");
    system.askWhere.mockResolvedValue(chosen);
    const bytes = randomBytes(50);
    const answer = await run("saveAs", daemon.add("a", "image/png", bytes, "../plot.png"));
    expect(system.askWhere).toHaveBeenCalledWith(WINDOW, join(downloads, "plot.png"));
    expect(answer).toEqual({ state: "saved", saved: expect.any(String) as string, name: "mine.png", place: "chosen" });
    expect(readFileSync(chosen)).toEqual(bytes);
    expect(saved()).toEqual([]);
  });

  it("fetches and writes nothing when the dialog is cancelled", async () => {
    await expect(run("saveAs", daemon.add("a", "image/png", randomBytes(50)))).resolves.toEqual({ state: "cancelled" });
    expect(daemon.asked).toEqual([]);
    expect(saved()).toEqual([]);
  });

  it.each([
    // The dialog asked about it and the person said yes. No system call replaces that file and no other.
    ["was there when the dialog was answered", "before"],
    ["appeared between the dialog's answer and the first look at it", "answered"],
    ["appeared while the file was fetched", "fetching"],
  ])("leaves a file that %s, and saves beside it", async (_, when) => {
    const chosen = join(root, "mine.png");
    const appears = () => writeFileSync(chosen, "somebody else's");
    if (when === "before") appears();
    system.askWhere.mockImplementation(() => {
      if (when === "answered") queueMicrotask(appears);
      return Promise.resolve(chosen);
    });
    if (when === "fetching") daemon.beforePiece = appears;
    const bytes = randomBytes(50);
    const answer = await run("saveAs", daemon.add("a", "image/png", bytes));
    expect(answer).toMatchObject({ state: "saved", name: "mine (1).png", place: "chosen", taken: true });
    expect(readFileSync(chosen, "utf8")).toBe("somebody else's");
    expect(readFileSync(join(root, "mine (1).png"))).toEqual(bytes);
  });
});

describe("open", () => {
  it("hands the system a read-only copy named by the file's type", async () => {
    const png = noisePng(4, 4);
    await expect(run("open", daemon.add("a", "image/png", png, "CON"))).resolves.toEqual({ state: "opened" });
    const [path] = system.open.mock.calls[0]!;
    expect(basename(path)).toBe("_CON.png");
    expect(dirname(dirname(path))).toBe(opened);
    expect(readFileSync(path)).toEqual(png);
    expect(saved()).toEqual([]);
  });

  it.each([
    ["photo.exe", "image/png"],
    ["photo.png", "application/x-msdownload"],
    ["photo.png.bat", "image/png"],
    ["photo.png", "application/octet-stream"],
    ["run.sh", "text/plain"],
    ["drawing.svg", "image/svg+xml"],
    ["page.html", "text/html"],
    ["report.docm", DOCX],
  ])("does not open %s of type %s, nor fetch it", async (name, type) => {
    const answer = await run("open", daemon.add("a", type, Buffer.from("MZ"), name));
    expect(answer).toEqual(failed(/can be saved but not opened/));
    expect(system.open).not.toHaveBeenCalled();
    expect(daemon.asked).toEqual([]);
    expect(copies()).toEqual([]);
  });

  it("gives a program that says it is a picture a picture's ending, which starts nothing", async () => {
    await run("open", daemon.add("a", "image/png", Buffer.from("MZ a program"), "photo.png"));
    expect(basename(system.open.mock.calls[0]![0])).toBe("photo.png");
  });

  it("does not open macros or formulas, and makes no copy of them", async () => {
    const macros = daemon.add("a", DOCX, zip(["word/document.xml", "word/vbaProject.bin"]), "report.docx");
    await expect(run("open", macros)).resolves.toEqual(failed(/macros/));
    const formulas = daemon.add("b", "text/csv", Buffer.from("a,=1"), "orders.csv");
    await expect(run("open", formulas)).resolves.toEqual(failed(/formulas/));
    expect(system.open).not.toHaveBeenCalled();
    expect(copies()).toEqual([]);
    await expect(run("save", formulas)).resolves.toMatchObject({ state: "saved", name: "orders.csv" });
  });

  it.each(["win32", "darwin"] as const)("is refused on %s when the mark cannot be set", async (platform) => {
    start(refusedMarks(platform));
    const answer = await run("open", daemon.add("a", "image/png", noisePng(2, 2), "plot.png"));
    expect(answer).toEqual(failed(/mark for files from the internet could not be set/));
    expect(system.open).not.toHaveBeenCalled();
    expect(copies()).toEqual([]);
  });

  it("says when no program took it", async () => {
    system.open.mockResolvedValue(false);
    const answer = await run("open", daemon.add("a", "image/png", noisePng(2, 2), "plot.png"));
    expect(answer).toEqual(failed(/^No program on this computer opened this file/));
  });
});

describe("copy and drag", () => {
  it("copies a picture, and nothing that is not one or is too large", async () => {
    const png = noisePng(4, 4);
    await expect(run("copyImage", daemon.add("a", "image/png", png))).resolves.toEqual({ state: "copied" });
    expect(system.copyImage).toHaveBeenCalledExactlyOnceWith(png);
    const huge = noisePng(1, 1);
    huge.writeUInt32BE(60_000, 16);
    huge.writeUInt32BE(60_000, 20);
    await expect(run("copyImage", daemon.add("b", "image/png", huge))).resolves.toEqual(failed(/too large/));
    await expect(run("copyImage", daemon.add("c", "image/png", Buffer.from("MZ")))).resolves.toEqual(
      failed(/not a picture/),
    );
    await expect(run("copyImage", daemon.add("d", "image/webp", png))).resolves.toEqual(failed(/cannot be copied/));
    expect(system.copyImage).toHaveBeenCalledTimes(1);
  });

  it("drags only a copy that is ready, and only for the window that asked", async () => {
    const bytes = Buffer.from("MZ a program");
    // Dragging starts nothing, so any file can be dragged, under its own name.
    const answer = await run("prepareDrag", daemon.add("a", "application/octet-stream", bytes, "setup.exe"));
    expect(answer).toEqual({ state: "ready", drag: expect.stringMatching(/^[0-9a-f]{32}$/) as string });
    const { drag } = answer as Extract<FileActionResult, { state: "ready" }>;
    actions.drag(WINDOW + 1, { drag });
    actions.drag(WINDOW, { drag: "0".repeat(32) });
    expect(system.drag).not.toHaveBeenCalled();
    actions.drag(WINDOW, { drag });
    const [window, path, icon] = system.drag.mock.calls[0]!;
    expect([window, basename(path), icon]).toEqual([WINDOW, "setup.exe", ICON]);
    expect(readFileSync(path)).toEqual(bytes);
    rmSync(dirname(path), { recursive: true, force: true });
    actions.drag(WINDOW, { drag });
    expect(system.drag).toHaveBeenCalledTimes(1);
  });

  it("deletes a copy nobody dragged with the view it was for, and keeps one that was dragged", async () => {
    const png = noisePng(2, 2);
    const ready = async (id: string) => {
      const handle = await files.open(WINDOW, { ref: daemon.add(id, "image/png", png, `${id}.png`) });
      if (handle.state !== "ready") throw new Error("not ready");
      const answer = await actions.run(WINDOW, { action: "prepareDrag", file: { url: handle.url } });
      return { url: handle.url, drag: (answer as Extract<FileActionResult, { state: "ready" }>).drag };
    };
    const [passed, dragged] = [await ready("passed"), await ready("dragged")];
    actions.drag(WINDOW, { drag: dragged.drag });
    expect(copies()).toHaveLength(2);
    files.release(WINDOW, passed.url);
    files.release(WINDOW, dragged.url);
    await vi.waitFor(() => expect(copies()).toHaveLength(1));
    expect(existsSync(system.drag.mock.calls[0]![1])).toBe(true);
    actions.drag(WINDOW, { drag: passed.drag });
    expect(system.drag).toHaveBeenCalledTimes(1);

    // Another connection ends every view, and quitting ends what was asked for without one.
    await ready("left");
    connection = { ...connection!, generation: "2:1" };
    files.connectionChanged();
    await vi.waitFor(() => expect(copies()).toHaveLength(1));
    await run("prepareDrag", daemon.add("text", "text/plain", Buffer.from("x"), "notes.txt"));
    expect(copies()).toHaveLength(2);
    await actions.close();
    expect(copies()).toHaveLength(1);
  });

  it("leaves nothing behind on an address for the copies that made room for others", async () => {
    const handle = await files.open(WINDOW, { ref: daemon.add("a", "text/plain", Buffer.from("x"), "notes.txt") });
    if (handle.state !== "ready") throw new Error("not ready");
    const { ended } = files.grant(WINDOW, handle.url)!;
    const own = () => getEventListeners(ended, "abort").length;
    const before = own();
    for (let i = 0; i < 103; i += 1) await actions.run(WINDOW, { action: "prepareDrag", file: { url: handle.url } });
    await vi.waitFor(() => expect(copies()).toHaveLength(100));
    expect(own() - before).toBe(100);
  });

  describe("a copy asked for without an address", () => {
    const ready = async () => {
      const answer = await run("prepareDrag", daemon.add("a", "text/plain", Buffer.from("x"), "notes.txt"));
      return { drag: (answer as Extract<FileActionResult, { state: "ready" }>).drag };
    };
    const changes: [string, () => void][] = [
      ["another connection or credential", () => void (connection = { ...connection!, generation: "2:1" })],
      ["a refused credential", () => void (connection = undefined)],
      ["another workspace behind the address", () => void (connection = { ...connection!, workspaceId: "other" })],
    ];

    it.each(changes)("cannot be dragged after %s, even if nobody said so", async (_, change) => {
      connection = { ...connection!, workspaceId: "w" };
      const old = await ready();
      change();
      actions.drag(WINDOW, old);
      expect(system.drag).not.toHaveBeenCalled();
      await vi.waitFor(() => expect(copies()).toEqual([]));
    });

    it.each(changes)("is deleted at once on %s", async (_, change) => {
      connection = { ...connection!, workspaceId: "w" };
      await ready();
      change();
      files.connectionChanged();
      await vi.waitFor(() => expect(copies()).toEqual([]));
    });

    it("keeps its address for as long as it can be dragged, and no longer", async () => {
      const release = vi.spyOn(files, "release");
      const first = await ready();
      expect(release).not.toHaveBeenCalled();
      // The oldest of too many goes, with its copy and its address.
      for (let i = 0; i < 100; i += 1) await ready();
      await vi.waitFor(() => expect(copies()).toHaveLength(100));
      expect(release).toHaveBeenCalledTimes(1);
      actions.drag(WINDOW, first);
      expect(system.drag).not.toHaveBeenCalled();
    });

    it("cannot be dragged once its page is gone, nor a second time after it was", async () => {
      const [first, second] = [await ready(), await ready()];
      actions.drag(WINDOW, first);
      files.windowGone(WINDOW);
      actions.drag(WINDOW, first);
      actions.drag(WINDOW, second);
      expect(system.drag).toHaveBeenCalledTimes(1);
      // What another program was given stays with it.
      await vi.waitFor(() => expect(copies()).toHaveLength(1));
    });

    it.each(changes)("is never ready when %s comes while its icon is fetched", async (_, change) => {
      connection = { ...connection!, workspaceId: "w" };
      system.icon.mockImplementationOnce(() => {
        change();
        return Promise.resolve(ICON);
      });
      const answer = await run("prepareDrag", daemon.add("a", "text/plain", Buffer.from("x"), "notes.txt"));
      expect(answer).toEqual(failed(/connection changed/));
      expect(copies()).toEqual([]);
    });
  });

  it("stops making one ready, without a word, when the view goes", async () => {
    const ref = daemon.add("a", "video/mp4", randomBytes(3 * PIECE), "demo.mp4");
    const handle = await files.open(WINDOW, { ref });
    if (handle.state !== "ready") throw new Error("not ready");
    const { go } = slow();
    const work = actions.run(WINDOW, { action: "prepareDrag", file: { url: handle.url } });
    await vi.waitFor(() => expect(daemon.served).toEqual([0]));
    files.release(WINDOW, handle.url);
    await expect(work).resolves.toEqual({ state: "cancelled" });
    expect(copies()).toEqual([]);
    go();
  });

  it("shows a saved file in its folder, for the window that saved it, while it is there", async () => {
    const answer = await run("save", daemon.add("a", "image/png", Buffer.from("x"), "plot.png"));
    const { saved: id } = answer as Extract<FileActionResult, { state: "saved" }>;
    expect(actions.show(WINDOW + 1, { saved: id })).toBe(false);
    expect(actions.show(WINDOW, { saved: id })).toBe(true);
    expect(system.showInFolder).toHaveBeenCalledExactlyOnceWith(join(downloads, "plot.png"));
    rmSync(join(downloads, "plot.png"));
    expect(actions.show(WINDOW, { saved: id })).toBe(false);
  });
});

describe("right before the file leaves the app", () => {
  /** Lets the copy be made, and changes the connection without a word before it is handed on. */
  function changesAfterTheCopy(): void {
    const real = new OpenedCopies({ dir: opened });
    const add = async (...file: Parameters<OpenedCopies["add"]>) => {
      const path = await real.add(...file);
      connection = { ...connection!, generation: "2:1" };
      return path;
    };
    const copies = { add, drop: (path: string) => real.drop(path), clean: () => real.clean() };
    actions = new FileActions({ files, copies, system });
  }

  it("opens nothing if the connection changed after the copy was made", async () => {
    changesAfterTheCopy();
    const answer = await run("open", daemon.add("a", "image/png", noisePng(2, 2), "plot.png"));
    expect(answer).toEqual(failed(/connection changed/));
    expect(system.open).not.toHaveBeenCalled();
    expect(copies()).toEqual([]);
  });

  it("copies and saves nothing if it changed after the last byte was read", async () => {
    const png = noisePng(2, 2);
    for (const action of ["copyImage", "save"] as const) {
      const ref = daemon.add(action, "image/png", png, "plot.png");
      const open = files.grant.bind(files);
      const grant = vi.spyOn(files, "grant").mockImplementationOnce((...args) => {
        const found = open(...args)!;
        const read = found.transfer.read.bind(found.transfer);
        vi.spyOn(found.transfer, "read").mockImplementation(async (...at) => {
          const bytes = await read(...at);
          connection = { ...connection!, generation: `${action}:1` };
          return bytes;
        });
        return found;
      });
      await expect(run(action, ref)).resolves.toEqual(failed(/connection changed/));
      grant.mockRestore();
    }
    expect(system.copyImage).not.toHaveBeenCalled();
    expect(saved()).toEqual([]);
  });
});

describe("which file", () => {
  it("acts on the version an address shows, and on no other", async () => {
    const ref = daemon.add("a", "text/plain", Buffer.from("one"), "notes.txt");
    const handle = await files.open(WINDOW, { ref });
    if (handle.state !== "ready") throw new Error("not ready");
    const file = { url: handle.url };
    await expect(actions.run(WINDOW, { action: "save", file })).resolves.toMatchObject({ state: "saved" });
    // Another window's address is not one this window holds.
    await expect(actions.run(WINDOW + 1, { action: "save", file })).resolves.toEqual(failed(/connection changed/));
    daemon.files.get("a")!.bytes = Buffer.from("two");
    await expect(actions.run(WINDOW, { action: "save", file })).resolves.toEqual(failed(/changed since it was shown/));
    expect(saved()).toEqual(["notes.txt"]);
    // The page's own address still stands: an action has one of its own.
    expect(files.grant(WINDOW, handle.url)).toBeDefined();
    files.release(WINDOW, handle.url);
    await expect(actions.run(WINDOW, { action: "save", file })).resolves.toEqual(failed(/connection changed/));
  });

  it("repeats the daemon's reason for a file it keeps", async () => {
    const ref = daemon.add("a", "image/png", Buffer.from("x"));
    daemon.files.get("a")!.omitted = { reason: "protected", detail: "This file holds a value the run protects." };
    for (const action of ["open", "save", "copyImage", "prepareDrag"] as const)
      await expect(run(action, ref)).resolves.toEqual(failed(/^This file holds a value the run protects\.$/));
    expect(copies()).toEqual([]);
    expect(saved()).toEqual([]);
  });

  it("repeats what the sign-in lacks for a workspace file (#2540)", async () => {
    vi.spyOn(files, "open").mockResolvedValue({ state: "not-permitted", detail: "This sign-in may not read it." });
    const ref: FileRef = { kind: "workspace", runId: "run", path: "plot.png" };
    await expect(run("save", ref)).resolves.toEqual(failed(/^This sign-in may not read it\.$/));
    expect(saved()).toEqual([]);
  });

  it("takes only a file and an action from the page", async () => {
    const ref = daemon.add("a", "image/png", Buffer.from("x"));
    for (const params of [
      undefined,
      {},
      { action: "save" },
      { action: "delete", file: { ref } },
      { action: "save", file: { ref }, path: "/tmp/here" },
      { action: "save", file: { ref, name: "other.exe" } },
      { action: "save", file: { path: "/etc/passwd" } },
      { action: "open", file: { url: "x".repeat(201) } },
    ])
      await expect(actions.run(WINDOW, params), JSON.stringify(params)).rejects.toThrow();
    // An address that is not one of this app's is an address nobody holds.
    const elsewhere = { action: "open", file: { url: "file:///etc/passwd" } };
    await expect(actions.run(WINDOW, elsewhere)).resolves.toEqual(failed(/connection changed/));
    expect(() => actions.show(WINDOW, { saved: "../plot.png" })).toThrow();
    expect(() => actions.drag(WINDOW, { drag: "/etc/passwd" })).toThrow();
    expect(() => actions.cancel(WINDOW, { id: 5 })).toThrow();
    expect(daemon.stats).toBe(0);
  });
});

describe("while it runs", () => {
  it("says nothing for a second, then the bytes that are here", async () => {
    const size = 3 * PIECE;
    const ref = daemon.add("a", "video/mp4", randomBytes(size), "demo.mp4");
    const { arrived, go } = slow();
    const began = Date.now();
    const work = run("save", ref);
    await arrived;
    await vi.waitFor(() => expect(told.length).toBeGreaterThan(0), 5_000);
    expect(Date.now() - began).toBeGreaterThanOrEqual(TOLD_AFTER_MS);
    const running = { id: expect.any(String) as string, action: "save" };
    expect(told.at(-1)).toEqual({
      window: WINDOW,
      running: [{ ...running, file: { name: "demo.mp4", size, received: PIECE } }],
    });
    // Another window's cancel is not this one's.
    actions.cancel(WINDOW + 1, { id: told.at(-1)!.running[0]!.id });
    go();
    await expect(work).resolves.toMatchObject({ state: "saved" });
    expect(told.at(-1)).toEqual({ window: WINDOW, running: [] });
  });

  it("never says anything about a quick one, or about time spent in a dialog", async () => {
    // Only the dialog takes time on this clock, however busy the machine is with the rest.
    const clock = vi.spyOn(Date, "now").mockReturnValue(Date.now());
    system.askWhere.mockImplementation(async () => {
      clock.mockReturnValue(Date.now() + TOLD_AFTER_MS + 600);
      await new Promise((resolve) => setTimeout(resolve, TOLD_AFTER_MS + 600));
      return join(downloads, "plot.png");
    });
    try {
      await run("saveAs", daemon.add("a", "image/png", Buffer.from("x")));
    } finally {
      clock.mockRestore();
    }
    expect(told).toEqual([]);
  });

  it("stops when its window goes and when the connection changes, and leaves nothing", async () => {
    const ends = [
      () => files.windowGone(WINDOW),
      () => {
        connection = { ...connection!, generation: "2:1" };
        files.connectionChanged();
      },
    ];
    for (const [index, end] of ends.entries()) {
      const { go } = slow();
      const work = run("save", daemon.add(`video-${index}`, "video/mp4", randomBytes(3 * PIECE), "demo.mp4"));
      await vi.waitFor(() => expect(daemon.served.filter((offset) => offset === 0)).toHaveLength(index + 1));
      end();
      await expect(work).resolves.toEqual(failed(/connection changed/));
      expect(saved()).toEqual([]);
      go();
    }
  });

  it("stops when the app quits, before it answers that it has", async () => {
    const { arrived, go } = slow();
    const work = run("open", daemon.add("a", "video/mp4", randomBytes(3 * PIECE), "demo.mp4"));
    await arrived;
    await actions.close();
    await expect(work).resolves.toEqual({ state: "cancelled" });
    expect(copies()).toEqual([]);
    await expect(run("save", daemon.add("b", "image/png", Buffer.from("x")))).resolves.toEqual({ state: "cancelled" });
    go();
  });
});
