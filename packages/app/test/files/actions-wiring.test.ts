/**
 * The bridge calls behind opening and saving (#2542), and what they ask Electron for. Electron is a
 * stand-in: which options it gets is checked here, and what a system does with them is not.
 */
import { EventEmitter } from "node:events";
import { beforeEach, expect, it, vi } from "vitest";
import { ZodError } from "zod";

const electron = vi.hoisted(() => ({
  contents: new Map<number, { isDestroyed: () => boolean; startDrag: unknown; send: unknown }>(),
  owner: {},
  showSaveDialog: vi.fn(),
  showOpenDialog: vi.fn(),
  showMessageBox: vi.fn(),
  openPath: vi.fn(),
  getFileIcon: vi.fn(),
  write: vi.fn(),
  createFromBuffer: vi.fn(),
  createFromBitmap: vi.fn(),
}));
vi.mock("electron", () => ({
  app: { getPath: (name: string) => `/home/tester/${name}`, getFileIcon: electron.getFileIcon },
  BrowserWindow: { fromWebContents: () => electron.owner },
  clipboard: { write: electron.write },
  ClipboardItem: class {
    constructor(readonly items: Record<string, Blob>) {}
  },
  dialog: {
    showSaveDialog: electron.showSaveDialog,
    showOpenDialog: electron.showOpenDialog,
    showMessageBox: electron.showMessageBox,
  },
  nativeImage: { createFromBuffer: electron.createFromBuffer, createFromBitmap: electron.createFromBitmap },
  shell: { openPath: electron.openPath, showItemInFolder: vi.fn() },
  webContents: { fromId: (id: number) => electron.contents.get(id) },
}));

const { electronActions, wireFileActions } = await import("../../src/main/files/actions-wiring.js");

const contents = { isDestroyed: () => false, startDrag: vi.fn(), send: vi.fn() };
beforeEach(() => {
  vi.clearAllMocks();
  electron.contents.clear();
  electron.contents.set(7, contents);
});

function wired() {
  const handlers = new Map<string, (...args: unknown[]) => unknown>();
  const events = new EventEmitter();
  const ipcMain = { on: events.on.bind(events), handle: (channel: string, run: never) => handlers.set(channel, run) };
  const actions = { run: vi.fn(), saveAll: vi.fn(), cancel: vi.fn(), show: vi.fn(), drag: vi.fn() };
  const admit = vi.fn((_channel: string, epoch: number) => {
    if (epoch !== 3) throw new Error("The connection changed");
  });
  wireFileActions(ipcMain as never, actions, admit);
  const page = {};
  const event = (senderFrame: unknown = page) => ({ sender: { id: 7, mainFrame: page }, senderFrame });
  return { handlers, events, actions, event };
}

it("runs an action for the window that asked, on the connection it was asked on", async () => {
  const { handlers, actions, event } = wired();
  const run = handlers.get("orrery:files.run")!;
  actions.run.mockResolvedValue({ state: "opened" });
  const params = { action: "open" };
  await expect(run(event(), params, 3)).resolves.toEqual({ ok: true, result: { state: "opened" } });
  expect(actions.run).toHaveBeenCalledExactlyOnceWith(7, params);
  // An earlier connection's call, and a frame inside the page.
  await expect(run(event(), params, 2)).resolves.toMatchObject({ ok: false });
  await expect(run(event({}), params, 3)).resolves.toMatchObject({ ok: false });
  expect(actions.run).toHaveBeenCalledTimes(1);
  // What was wrong with a request is not repeated to whoever made it.
  actions.run.mockRejectedValue(new ZodError([{ code: "custom", path: [], message: "/home/tester", input: "" }]));
  await expect(run(event(), params, 3)).resolves.toEqual({
    ok: false,
    error: { code: "AGENT_TRANSPORT", message: "Not a request for a file" },
  });
});

it("saves every file of a run for the window that asked, on the connection it was asked on (#2544)", async () => {
  const { handlers, actions, event } = wired();
  const saveAll = handlers.get("orrery:files.saveAll")!;
  actions.saveAll.mockResolvedValue({ state: "cancelled" });
  await expect(saveAll(event(), { runId: "r" }, 3)).resolves.toEqual({ ok: true, result: { state: "cancelled" } });
  expect(actions.saveAll).toHaveBeenCalledExactlyOnceWith(7, { runId: "r" });
  await expect(saveAll(event(), { runId: "r" }, 2)).resolves.toMatchObject({ ok: false });
  expect(actions.saveAll).toHaveBeenCalledTimes(1);
});

it("cancels whatever became of the connection, and drags only for the page itself", () => {
  const { handlers, events, actions, event } = wired();
  expect(handlers.get("orrery:files.cancel")!(event(), { id: "a" }, 2)).toEqual({
    ok: true,
    result: null,
  });
  expect(actions.cancel).toHaveBeenCalledExactlyOnceWith(7, { id: "a" });
  events.emit("orrery:files.drag", event({}), { drag: "a" }, 3);
  events.emit("orrery:files.drag", event(null), { drag: "a" }, 3);
  events.emit("orrery:files.drag", event(), { drag: "a" }, 2);
  expect(actions.drag).not.toHaveBeenCalled();
  events.emit("orrery:files.drag", event(), { drag: "a" }, 3);
  expect(actions.drag).toHaveBeenCalledExactlyOnceWith(7, { drag: "a" });
  actions.drag.mockImplementation(() => {
    throw new Error("not a request");
  });
  events.emit("orrery:files.drag", event(), 5, 3);
});

it("asks where to save over its own window, with the system's question about replacing", async () => {
  electron.showSaveDialog.mockResolvedValueOnce({ canceled: false, filePath: "/home/tester/mine.png" });
  await expect(electronActions.askWhere(7, "/home/tester/downloads/plot.png")).resolves.toBe("/home/tester/mine.png");
  const [owner, options] = electron.showSaveDialog.mock.calls[0]! as [unknown, Electron.SaveDialogOptions];
  expect(owner).toBe(electron.owner);
  expect(options.properties).toContain("showOverwriteConfirmation");
  expect(options.defaultPath).toBe("/home/tester/downloads/plot.png");
  expect(options.filters?.[0]?.extensions).toEqual(["png"]);
  electron.showSaveDialog.mockResolvedValueOnce({ canceled: true, filePath: "" });
  await expect(electronActions.askWhere(7, "README")).resolves.toBeUndefined();
});

it("asks for a folder over its own window, and whether so many files are wanted (#2544)", async () => {
  electron.showOpenDialog.mockResolvedValueOnce({ canceled: false, filePaths: ["/home/tester/there"] });
  await expect(electronActions.askFolder(7)).resolves.toBe("/home/tester/there");
  const [owner, options] = electron.showOpenDialog.mock.calls[0]! as [unknown, Electron.OpenDialogOptions];
  expect(owner).toBe(electron.owner);
  expect(options.properties).toEqual(["openDirectory", "createDirectory"]);
  electron.showOpenDialog.mockResolvedValueOnce({ canceled: true, filePaths: [] });
  await expect(electronActions.askFolder(7)).resolves.toBeUndefined();

  electron.showMessageBox.mockResolvedValueOnce({ response: 0 }).mockResolvedValueOnce({ response: 1 });
  await expect(electronActions.askMany(7, { count: 1234, bytes: 2_345_000_000 })).resolves.toBe(true);
  const [, question] = electron.showMessageBox.mock.calls[0]! as [unknown, Electron.MessageBoxOptions];
  expect(question).toMatchObject({ message: "Save 1,234 files?", detail: "They are 2.3 GB in all.", cancelId: 1 });
  await expect(electronActions.askMany(7, { count: 501, bytes: 10 })).resolves.toBe(false);
});

it("reads the system's answers", async () => {
  electron.openPath.mockResolvedValueOnce("").mockResolvedValueOnce("No application is registered for /home/tester");
  await expect(electronActions.open("/a")).resolves.toBe(true);
  await expect(electronActions.open("/a")).resolves.toBe(false);

  const [icon, none, sheet] = [{ isEmpty: () => false }, { isEmpty: () => true }, {}];
  electron.createFromBitmap.mockReturnValue(sheet);
  electron.getFileIcon.mockResolvedValueOnce(icon).mockResolvedValueOnce(none).mockRejectedValueOnce(new Error("none"));
  await expect(electronActions.icon("/a")).resolves.toBe(icon);
  await expect(electronActions.icon("/a")).resolves.toBe(sheet);
  await expect(electronActions.icon("/a")).resolves.toBe(sheet);
});

it("copies the decoded picture and not the file", async () => {
  electron.createFromBuffer.mockReturnValueOnce({ isEmpty: () => false, toPNG: () => Buffer.from("encoded again") });
  await expect(electronActions.copyImage(Buffer.from("a file"))).resolves.toBe(true);
  const [[item]] = electron.write.mock.calls[0]! as [[{ items: Record<string, Blob> }]];
  expect(Object.keys(item.items)).toEqual(["image/png"]);
  await expect(item.items["image/png"]!.text()).resolves.toBe("encoded again");
  electron.createFromBuffer.mockReturnValueOnce({ isEmpty: () => true });
  await expect(electronActions.copyImage(Buffer.from("a file"))).resolves.toBe(false);
  expect(electron.write).toHaveBeenCalledTimes(1);
});

it("says nothing to a window that is gone", () => {
  electronActions.tell(7, []);
  electronActions.drag(7, "/a", {} as never);
  electron.contents.set(8, { ...contents, isDestroyed: () => true });
  for (const window of [8, 9]) {
    electronActions.tell(window, []);
    electronActions.drag(window, "/a", {} as never);
  }
  expect(contents.send).toHaveBeenCalledExactlyOnceWith("orrery:files.progress", []);
  expect(contents.startDrag).toHaveBeenCalledExactlyOnceWith({ file: "/a", icon: {} });
});
