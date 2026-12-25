/**
 * Where the actions on a file touch Electron (#2542): the system's opener, dialog, clipboard and
 * drag, and the bridge calls that reach them. Everything they decide with is in `file-actions.ts`.
 */
import {
  app,
  BrowserWindow,
  clipboard,
  ClipboardItem,
  dialog,
  nativeImage,
  shell,
  webContents,
  type IpcMain,
  type MessageBoxOptions,
  type NativeImage,
  type OpenDialogOptions,
  type SaveDialogOptions,
} from "electron";
import { ZodError } from "zod";
import type { BridgeResult } from "../../bridge.js";
import { extensionOf } from "../../file-types.js";
import type { ActionSystem, FileActions } from "./file-actions.js";
import { callingWindow } from "./window-wiring.js";

/** A sheet of paper, for a system that has no icon for a file: macOS drags nothing without one. */
function sheet(): NativeImage {
  const [width, height] = [24, 32];
  const pixels = Buffer.alloc(width * height * 4, 0xff);
  for (let y = 0; y < height; y += 1)
    for (let x = 0; x < width; x += 1)
      if (x === 0 || y === 0 || x === width - 1 || y === height - 1)
        pixels.fill(0x80, (y * width + x) * 4, (y * width + x) * 4 + 3);
  return nativeImage.createFromBitmap(pixels, { width, height });
}

const alive = (window: number) => {
  const contents = webContents.fromId(window);
  return contents && !contents.isDestroyed() ? contents : undefined;
};

/** The window a dialog belongs to. */
const ownerOf = (window: number) => {
  const contents = alive(window);
  return (contents && BrowserWindow.fromWebContents(contents)) ?? undefined;
};

export const electronActions: ActionSystem = {
  downloads: () => app.getPath("downloads"),
  askWhere: async (window, suggested) => {
    const extension = extensionOf(suggested);
    const options: SaveDialogOptions = {
      defaultPath: suggested,
      // Without the first, Linux replaces a file without a question.
      properties: ["showOverwriteConfirmation", "createDirectory"],
      ...(extension
        ? {
            filters: [
              { name: `${extension.toUpperCase()} file`, extensions: [extension] },
              { name: "All files", extensions: ["*"] },
            ],
          }
        : {}),
    };
    const owner = ownerOf(window);
    const { canceled, filePath } = await (owner
      ? dialog.showSaveDialog(owner, options)
      : dialog.showSaveDialog(options));
    return canceled || filePath === "" ? undefined : filePath;
  },
  askFolder: async (window) => {
    const options: OpenDialogOptions = {
      title: "Save all files",
      defaultPath: app.getPath("downloads"),
      buttonLabel: "Save here",
      properties: ["openDirectory", "createDirectory"],
    };
    const owner = ownerOf(window);
    const { canceled, filePaths } = await (owner
      ? dialog.showOpenDialog(owner, options)
      : dialog.showOpenDialog(options));
    return canceled ? undefined : filePaths[0];
  },
  askMany: async (window, { count, bytes }) => {
    const size = bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.ceil(bytes / 1e6)} MB`;
    const options: MessageBoxOptions = {
      type: "question",
      message: `Save ${count.toLocaleString("en-US")} files?`,
      detail: `They are ${size} in all.`,
      buttons: ["Choose a folder", "Cancel"],
      defaultId: 0,
      cancelId: 1,
    };
    const owner = ownerOf(window);
    const { response } = await (owner ? dialog.showMessageBox(owner, options) : dialog.showMessageBox(options));
    return response === 0;
  },
  open: async (path) => (await shell.openPath(path)) === "",
  showInFolder: (path) => shell.showItemInFolder(path),
  copyImage: async (bytes) => {
    // Decoded and encoded again: only the picture goes on, not what else its file holds.
    const image = nativeImage.createFromBuffer(bytes);
    if (image.isEmpty()) return false;
    const png = new Blob([new Uint8Array(image.toPNG())], { type: "image/png" });
    await clipboard.write([new ClipboardItem({ "image/png": png })]);
    return true;
  },
  icon: async (path) => {
    const icon = await app.getFileIcon(path).catch(() => undefined);
    return icon && !icon.isEmpty() ? icon : sheet();
  },
  drag: (window, file, icon) => alive(window)?.startDrag({ file, icon }),
  tell: (window, running) => alive(window)?.send("orrery:files.progress", running),
};

/** `window.orrery.files.actions`. `admit` throws for a call that belongs to an earlier connection. */
export function wireFileActions(
  ipcMain: Pick<IpcMain, "handle" | "on">,
  actions: Pick<FileActions, "run" | "saveAll" | "cancel" | "show" | "drag">,
  admit: (channel: string, epoch: number) => void,
): void {
  /* Not through `index.ts`'s `handle`: that holds the app's writer barrier until the answer, and a
     save may take as long as its file does. What is written in the app's own data takes a slot of
     its own (`opened-copies.ts`). */
  const answer = <R>(channel: string, run: (window: number, params: unknown) => R | Promise<R>) =>
    ipcMain.handle(channel, async (event, params: unknown, epoch: number): Promise<BridgeResult<R>> => {
      try {
        const window = callingWindow(event);
        admit(channel, epoch);
        return { ok: true, result: await run(window, params) };
      } catch (error) {
        const message =
          error instanceof ZodError || !(error instanceof Error) ? "Not a request for a file" : error.message;
        return { ok: false, error: { code: "AGENT_TRANSPORT", message } };
      }
    });
  answer("orrery:files.run", (window, params) => actions.run(window, params));
  answer("orrery:files.saveAll", (window, params) => actions.saveAll(window, params));
  answer("orrery:files.show", (window, params) => actions.show(window, params));
  // An action can be stopped whatever the connection does meanwhile.
  ipcMain.handle("orrery:files.cancel", (event, params: unknown): BridgeResult<null> => {
    try {
      actions.cancel(callingWindow(event), params);
    } catch {
      // Not a request: there is nothing it could mean to stop.
    }
    return { ok: true, result: null };
  });
  // Sent and not asked: the system's drag has to start while the page handles its `dragstart`.
  ipcMain.on("orrery:files.drag", (event, params: unknown, epoch: number) => {
    try {
      const window = event.senderFrame && event.senderFrame === event.sender.mainFrame ? event.sender.id : undefined;
      if (window === undefined) return;
      admit("orrery:files.drag", epoch);
      actions.drag(window, params);
    } catch {
      // Refused, so nothing is dragged.
    }
  });
}
