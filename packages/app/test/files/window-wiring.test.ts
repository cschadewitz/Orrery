/** Where remote files touch Electron (#2537), with Electron's parts stood in for. The real window is in `remote-files.spec.ts`. */
import { EventEmitter } from "node:events";
import type { IpcMainInvokeEvent, WebContents, WebRequest } from "electron";
import { describe, expect, it, vi } from "vitest";
import {
  callingWindow,
  followWindow,
  registerFileScheme,
  serveFileScheme,
} from "../../src/main/files/window-wiring.js";

const mainFrame = {};
const webContents = { id: 7, mainFrame };

/** One request through both of Electron's steps: `webRequest`, then the handler. */
async function request(details: Record<string, unknown>, headers: Record<string, string> = {}) {
  let stamp!: (details: unknown, callback: (answer: { requestHeaders: Record<string, string> }) => void) => void;
  let handler!: (request: Request) => Promise<Response>;
  const handle = vi.fn<(request: unknown, window: number | undefined) => Promise<Response>>(() =>
    Promise.resolve(new Response("ok")),
  );
  const onBeforeSendHeaders = vi.fn((_filter: unknown, listener: typeof stamp) => (stamp = listener));
  serveFileScheme(
    {
      webRequest: { onBeforeSendHeaders } as unknown as WebRequest,
      protocol: {
        handle: (_scheme: string, listener: typeof handler) => (handler = listener),
      },
    },
    { handle },
  );
  expect(onBeforeSendHeaders.mock.calls[0]![0]).toEqual({ urls: ["orrery-file://*/*"] });
  const sent = await new Promise<{ requestHeaders: Record<string, string> }>((resolve) =>
    stamp({ requestHeaders: headers, resourceType: "image", webContents, frame: mainFrame, ...details }, resolve),
  );
  await handler({ headers: new Headers(sent.requestHeaders) } as Request);
  return { window: handle.mock.calls[0]![1], headers: sent.requestHeaders };
}

describe("the scheme", () => {
  it("is registered with what showing needs, and nothing that would let a page read it", () => {
    const registerSchemesAsPrivileged = vi.fn();
    registerFileScheme({ registerSchemesAsPrivileged });
    expect(registerSchemesAsPrivileged.mock.calls).toEqual([
      [[{ scheme: "orrery-file", privileges: { standard: true, secure: true, stream: true } }]],
    ]);
  });

  it("knows which window's image or media element asks", async () => {
    expect(await request({}, { Range: "bytes=0-" })).toEqual({
      window: 7,
      headers: { Range: "bytes=0-", "x-orrery-window": "7" },
    });
    expect((await request({ resourceType: "media" })).window).toBe(7);
  });

  it.each([
    ["something else than an element", { resourceType: "xhr" }],
    ["the address opened as a page", { resourceType: "mainFrame" }],
    ["a frame inside the page", { frame: {} }],
    ["no window", { webContents: undefined }],
    ["no frame", { frame: null }],
  ])("knows nobody for %s, whatever the request claims", async (_what, details) => {
    const { window, headers } = await request(details, { "X-Orrery-Window": "7" });
    expect(window).toBeUndefined();
    expect(headers).toEqual({});
  });
});

describe("a window", () => {
  it.each(["did-navigate", "render-process-gone", "destroyed"])("loses its addresses on %s", (event) => {
    const contents = Object.assign(new EventEmitter(), { id: 7 });
    const windowGone = vi.fn();
    followWindow(contents as unknown as WebContents, { windowGone });
    contents.emit(event);
    expect(windowGone.mock.calls).toEqual([[7]]);
  });

  it("opens files only from its own page", () => {
    const from = (senderFrame: unknown) => ({ sender: webContents, senderFrame }) as unknown as IpcMainInvokeEvent;
    expect(callingWindow(from(mainFrame))).toBe(7);
    expect(() => callingWindow(from({}))).toThrow();
    expect(() => callingWindow(from(null))).toThrow();
  });
});
