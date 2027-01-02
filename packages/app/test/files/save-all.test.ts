/**
 * Saving every file of a run or a step (#2544), as the main process does it: over the real cache and
 * addresses and a small real daemon that lists files, into real folders with links in them. Only the
 * system's dialogs are replaced.
 */
import {
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  FILE_PIECE_MAX_BYTES as PIECE,
  FILES_LIST_METHOD,
  type FileEntry,
  type FilesListParams,
  type FilesListResult,
} from "@orrery/protocol";
import type { NativeImage } from "electron";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DaemonClient } from "../../src/client/daemon-client.js";
import type { FileProgress, SaveAllResult } from "../../src/files-bridge.js";
import { FileCache } from "../../src/main/files/cache.js";
import { FileActions, TOLD_AFTER_MS, type ActionSystem } from "../../src/main/files/file-actions.js";
import { OpenedCopies } from "../../src/main/files/opened-copies.js";
import { RemoteFiles, type FilesConnection } from "../../src/main/files/remote-files.js";
import { ASKS_ABOVE_BYTES, ASKS_ABOVE_FILES } from "../../src/main/files/save-all.js";
import { FakeDaemon, wholePieces } from "./fake-daemon.js";
import { refusedMarks } from "./fake-marks.js";

const WINDOW = 7;
let root: string;
let chosen: string;
let daemon: FakeDaemon;
let connection: FilesConnection | undefined;
let files: RemoteFiles;
let actions: FileActions;
let listed: FileEntry[];
let asked: FilesListParams[];
let told: (readonly FileProgress[])[];
let system: { [K in keyof ActionSystem]: ReturnType<typeof vi.fn<ActionSystem[K]>> };

const start = (more: object = {}) =>
  (actions = new FileActions({
    files,
    copies: new OpenedCopies({ dir: join(root, "opened-files") }),
    system,
    ...more,
  }));

beforeEach(async () => {
  root = realpathSync(mkdtempSync(join(tmpdir(), "orrery-save-all-")));
  chosen = join(root, "chosen");
  mkdirSync(chosen);
  daemon = await FakeDaemon.start();
  daemon.methods.push(FILES_LIST_METHOD);
  listed = [];
  asked = [];
  daemon.answers.set(FILES_LIST_METHOD, (params) => page(params as FilesListParams));
  connection = { generation: "1:1", holder: "one", client: new DaemonClient(daemon.url), methods: daemon.methods };
  files = new RemoteFiles({
    connection: () => connection,
    cache: new FileCache({ dir: join(root, "cache") }),
    timing: { retryDelaysMs: [10, 20] },
    pace: wholePieces,
  });
  told = [];
  system = {
    downloads: vi.fn(() => join(root, "downloads")),
    askWhere: vi.fn(() => Promise.resolve(undefined)),
    askFolder: vi.fn(() => Promise.resolve(chosen as string | undefined)),
    askMany: vi.fn(() => Promise.resolve(true)),
    open: vi.fn(() => Promise.resolve(true)),
    showInFolder: vi.fn(),
    copyImage: vi.fn(() => Promise.resolve(true)),
    icon: vi.fn(() => Promise.resolve({} as NativeImage)),
    drag: vi.fn(),
    tell: vi.fn((_window, running) => void told.push(running)),
  };
  start();
});
afterEach(async () => {
  await actions.close();
  await files.close();
  await daemon.stop();
  rmSync(root, { recursive: true, force: true });
});

/** As the daemon pages: the cursor is the number of files before the page. */
function page(params: FilesListParams): FilesListResult {
  asked.push(params);
  const from = Number(params.cursor ?? 0);
  const to = from + Math.min(params.limit ?? 100, 3);
  return { entries: listed.slice(from, to), ...(to < listed.length ? { nextCursor: String(to) } : {}) };
}
/** A file of the run, in `dir`. */
function add(id: string, dir?: string, name = `${id}.txt`, body = id): void {
  const bytes = Buffer.from(body);
  const ref = daemon.add(id, "text/plain", bytes, name);
  listed.push({
    ref,
    name,
    ...(dir === undefined ? {} : { dir }),
    mediaType: "text/plain",
    size: bytes.length,
    source: "artifact",
  });
}
const saveAll = (params: object = { runId: "run" }, window = WINDOW) => actions.saveAll(window, params);
type Saved = Extract<SaveAllResult, { state: "savedAll" }>;
async function saved(): Promise<Saved> {
  const result = await saveAll();
  expect(result.state).toBe("savedAll");
  return result as Saved;
}
/** Every file below a folder, by path, with what is in it. */
function tree(folder: string, below = ""): Record<string, string> {
  return Object.assign(
    {},
    ...readdirSync(join(folder, below)).map((name) => {
      const path = below ? `${below}/${name}` : name;
      const at = lstatSync(join(folder, path));
      if (at.isDirectory()) return tree(folder, path);
      return { [path]: at.isSymbolicLink() ? "a link" : readFileSync(join(folder, path), "utf8") };
    }),
  ) as Record<string, string>;
}

describe("Save all", () => {
  it("saves every page of files into the chosen folder, in the folders they were in", async () => {
    add("a");
    add("b", "docs");
    add("c", "docs/deep/er");
    add("d", "docs");
    add("e", "", "e.txt");
    const result = await saveAll({ runId: "run", stepRunId: "step" });
    expect(result).toEqual({
      state: "savedAll",
      saved: expect.any(String) as string,
      folder: "chosen",
      count: 5,
      failed: [],
      missing: 0,
    });
    expect(tree(chosen)).toEqual({
      "a.txt": "a",
      "docs/b.txt": "b",
      "docs/d.txt": "d",
      "docs/deep/er/c.txt": "c",
      "e.txt": "e",
    });
    expect(asked).toEqual([
      { runId: "run", stepRunId: "step", limit: 200 },
      { runId: "run", stepRunId: "step", limit: 200, cursor: "3" },
    ]);
    // The page learns the folder's name and can have it shown, and not where it is.
    expect(JSON.stringify(result)).not.toContain(root);
    expect(actions.show(WINDOW, { saved: (result as Saved).saved })).toBe(true);
    expect(system.showInFolder).toHaveBeenCalledExactlyOnceWith(chosen);
    expect(system.askMany).not.toHaveBeenCalled();
  });

  it.each([
    ["../../out", "file/file/out/x.txt"],
    ["..", "file/x.txt"],
    ["/etc/cron.d", "etc/cron.d/x.txt"],
    ["a//./b", "a/b/x.txt"],
    ["C:\\Windows\\x", "x/x.txt"],
    ["CON/aux.txt", "_CON/_aux.txt/x.txt"],
    [".git/hooks", "_git/hooks/x.txt"],
    ["ends. /in dots...", "ends/in dots/x.txt"],
    ["gnp\u202e.x", "gnp.x/x.txt"],
  ])("makes the folder %j a safe one inside the chosen folder", async (dir, path) => {
    add("x", dir);
    expect(await saved()).toMatchObject({ count: 1, failed: [] });
    expect(tree(chosen)).toEqual({ [path]: "x" });
    expect(readdirSync(root).sort()).toEqual(["cache", "chosen"]);
  });

  it("does not write through a link that is in the chosen folder, and says which files that kept back", async () => {
    mkdirSync(join(root, "elsewhere", "inner"), { recursive: true });
    symlinkSync(join(root, "elsewhere"), join(chosen, "docs"));
    mkdirSync(join(chosen, "real"));
    symlinkSync(join(root, "elsewhere", "inner"), join(chosen, "real", "inner"));
    symlinkSync(join(root, "nowhere"), join(chosen, "dangling"));
    writeFileSync(join(chosen, "taken"), "a file");
    // A link in the place of a file is not written through either: the file gets another name.
    symlinkSync(join(root, "elsewhere", "a.txt"), join(chosen, "a.txt"));
    add("one", "docs");
    add("two", "real/inner/deeper");
    add("three", "dangling");
    add("four", "taken");
    add("a");
    add("five", "real");
    const result = await saved();
    expect(result).toMatchObject({ count: 2, missing: 4 });
    expect(result.stopped).toBeUndefined();
    expect(result.failed.map(({ name }) => name)).toEqual([
      "docs/one.txt",
      "real/inner/deeper/two.txt",
      "dangling/three.txt",
      "taken/four.txt",
    ]);
    for (const { detail } of result.failed) expect(detail).toMatch(/A link or a file has the name of its folder/);
    expect(tree(join(root, "elsewhere"))).toEqual({});
    expect(existsSync(join(root, "nowhere"))).toBe(false);
    expect(tree(chosen)).toEqual({
      "a (1).txt": "a",
      "a.txt": "a link",
      dangling: "a link",
      docs: "a link",
      "real/five.txt": "five",
      "real/inner": "a link",
      taken: "a file",
    });
  });

  it("writes into a folder the person chose through a link, and never replaces a file", async () => {
    symlinkSync(chosen, join(root, "link-to-chosen"));
    system.askFolder.mockResolvedValue(join(root, "link-to-chosen"));
    mkdirSync(join(chosen, "docs"));
    writeFileSync(join(chosen, "docs", "a.txt"), "mine");
    // Somebody's own, and another save's.
    const staging = `.orrery-${"0".repeat(32)}.part`;
    writeFileSync(join(chosen, "docs", staging), "not ours");
    add("a", "docs");
    // Two files of the run that come to have one name.
    add("b", "docs", "same.txt", "first");
    add("c", "docs", "same.txt", "second");
    expect(await saved()).toMatchObject({ count: 3, folder: "chosen" });
    expect(await saved()).toMatchObject({ count: 3 });
    expect(tree(chosen)).toEqual({
      [`docs/${staging}`]: "not ours",
      "docs/a.txt": "mine",
      "docs/a (1).txt": "a",
      "docs/a (2).txt": "a",
      "docs/same.txt": "first",
      "docs/same (1).txt": "second",
      "docs/same (2).txt": "first",
      "docs/same (3).txt": "second",
    });
  });

  it("names each file that failed and why, and saves the others", async () => {
    add("good");
    add("protected", "docs");
    daemon.files.get("protected")!.omitted = { reason: "protected", detail: "It holds a value the run protects." };
    add("gone");
    daemon.files.delete("gone");
    add("damaged");
    daemon.tamper = (_offset, piece) => (piece.toString() === "damaged" ? Buffer.from("changed") : undefined);
    add("also-good");
    const result = await saved();
    expect(result.count).toBe(2);
    expect(result.missing).toBe(3);
    expect(result.failed).toEqual([
      { name: "docs/protected.txt", detail: "It holds a value the run protects." },
      { name: "gone.txt", detail: "The daemon refused to send this file." },
      { name: "damaged.txt", detail: expect.stringMatching(/not the file the daemon described/) as string },
    ]);
    expect(tree(chosen)).toEqual({ "good.txt": "good", "also-good.txt": "also-good" });
  });

  it("names a hundred failures and counts them all", async () => {
    for (let n = 0; n < 120; n++) {
      add(`f${n}`);
      daemon.files.delete(`f${n}`);
    }
    const result = await saved();
    expect(result.failed).toHaveLength(100);
    expect(result).toMatchObject({ count: 0, missing: 120 });
  });

  it("asks before it saves many files or many bytes, and saves nothing after a no", async () => {
    add("a");
    listed[0]!.size = ASKS_ABOVE_BYTES + 1;
    system.askMany.mockResolvedValue(false);
    await expect(saveAll()).resolves.toEqual({ state: "cancelled" });
    expect(system.askMany).toHaveBeenLastCalledWith(WINDOW, { count: 1, bytes: ASKS_ABOVE_BYTES + 1 });
    listed[0]!.size = 1;
    for (let n = 0; n < ASKS_ABOVE_FILES; n++)
      listed.push({ ...listed[0]!, ref: { kind: "artifact", artifactId: `${n}` } });
    await expect(saveAll()).resolves.toEqual({ state: "cancelled" });
    expect(system.askMany).toHaveBeenLastCalledWith(WINDOW, {
      count: ASKS_ABOVE_FILES + 1,
      bytes: ASKS_ABOVE_FILES + 1,
    });
    expect(system.askFolder).not.toHaveBeenCalled();
    expect(tree(chosen)).toEqual({});
    listed.pop();
    system.askFolder.mockResolvedValue(undefined);
    await expect(saveAll()).resolves.toEqual({ state: "cancelled" });
    expect(system.askMany).toHaveBeenCalledTimes(2);
  });

  it("passes on what the daemon says is missing from its list", async () => {
    add("a");
    daemon.answers.set(FILES_LIST_METHOD, () => ({ entries: listed, incomplete: "Some are missing.", withheld: true }));
    expect(await saved()).toMatchObject({ count: 1, incomplete: "Some are missing.", withheld: true });
    listed.length = 0;
    await expect(saveAll()).resolves.toEqual({ state: "failed", detail: "There are no files to save." });
  });

  it("does not go round for ever over a list that repeats itself", async () => {
    add("a");
    daemon.answers.set(FILES_LIST_METHOD, () => ({ entries: listed, nextCursor: "again" }));
    await expect(saveAll()).resolves.toMatchObject({ state: "failed" });
    expect(system.askFolder).not.toHaveBeenCalled();
  });

  it("is told of with how many are done, and stops when it is cancelled, with what was saved kept", async () => {
    add("a");
    add("slow", "docs", "slow.txt", "x".repeat(PIECE + 1));
    add("never");
    daemon.beforePiece = (offset) => (offset === 0 ? undefined : new Promise(() => {}));
    const running = saveAll();
    await vi.waitFor(() => expect(told.at(-1)?.[0]?.file?.name).toBe("slow.txt"), { timeout: TOLD_AFTER_MS * 5 });
    const { id, action, files: many } = told.at(-1)![0]!;
    expect({ action, many }).toEqual({ action: "saveAll", many: { done: 1, total: 3 } });
    actions.cancel(WINDOW + 1, { id });
    actions.cancel(WINDOW, { id });
    await expect(running).resolves.toMatchObject({
      state: "savedAll",
      count: 1,
      missing: 2,
      failed: [],
      stopped: "The rest was cancelled.",
    });
    expect(tree(chosen)).toEqual({ "a.txt": "a" });
    expect(told.at(-1)).toEqual([]);
  });

  it.each([
    ["the connection becomes another one", () => (connection = { ...connection!, generation: "2:1" })],
    ["the page is left", () => files.windowGone(WINDOW)],
  ])("stops when %s, and asks the next daemon for nothing", async (_why, change) => {
    add("a");
    add("b");
    add("c");
    daemon.beforePiece = () => {
      daemon.beforePiece = () => undefined;
      change();
      files.connectionChanged();
    };
    const result = await saved();
    expect(result).toMatchObject({ count: 0, stopped: "The connection changed, so the rest was not tried." });
    expect(daemon.described).toHaveLength(1);
    expect(tree(chosen)).toEqual({});
  });

  it("does not try the rest once the daemon is away", async () => {
    for (const id of ["a", "b", "c", "d"]) add(id);
    system.askFolder.mockImplementation(async () => {
      await daemon.leave();
      return chosen;
    });
    const result = await saved();
    expect(result).toMatchObject({
      count: 0,
      missing: 4,
      failed: [{ name: "a.txt", detail: "The daemon could not be reached for this file." }],
      stopped: "The daemon could not be reached, so the rest was not tried.",
    });
    await daemon.comeBack();
  });

  it("gives no file its name once the connection changed, not even one that is all here", async () => {
    for (const id of ["a", "b", "c"]) add(id);
    const open = files.grant.bind(files);
    let watched = false;
    vi.spyOn(files, "grant").mockImplementation((...args) => {
      const found = open(...args);
      if (found?.view.name !== "b.txt" || watched) return found;
      watched = true;
      const read = found.transfer.read.bind(found.transfer);
      vi.spyOn(found.transfer, "read").mockImplementation(async (...at) => {
        const bytes = await read(...at);
        connection = { ...connection!, generation: "2:1" };
        return bytes;
      });
      return found;
    });
    expect(await saved()).toMatchObject({
      count: 1,
      missing: 2,
      stopped: "The connection changed, so the rest was not tried.",
    });
    expect(tree(chosen)).toEqual({ "a.txt": "a" });
  });

  it("says how many files the system's mark could not be set on", async () => {
    await actions.close();
    start({ marks: refusedMarks("win32") });
    add("a");
    add("b");
    expect(await saved()).toMatchObject({ count: 2, unmarked: 2 });
  });

  it("is refused where the daemon lists no files, and for a request that is not one", async () => {
    daemon.methods.splice(daemon.methods.indexOf(FILES_LIST_METHOD), 1);
    await expect(saveAll()).resolves.toMatchObject({ state: "failed" });
    await expect(saveAll({ runId: "run", folder: "/etc" })).rejects.toThrow();
    await expect(saveAll({})).rejects.toThrow();
  });
});
