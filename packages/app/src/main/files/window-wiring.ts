/**
 * Where remote files touch Electron (#2537): the scheme, who asks for an address, and when a
 * window's addresses end. Everything it decides with is in `remote-files.ts`.
 *
 * **Who asks.** The request `protocol.handle` gets does not say which window made it. The
 * session's `webRequest` does, and headers set there reach the handler, so each request is
 * stamped there with its window: only one an app window's own page made, for an image or media
 * element. Whatever a page wrote under that header is removed first. A request without the stamp
 * is nobody's and gets the answer an unknown address gets, so if a later Electron stopped
 * stamping, files would stop showing rather than show to everyone.
 */
import type { IpcMainInvokeEvent, Protocol, WebContents, WebRequest } from "electron";
import { FILE_SCHEME } from "./tokens.js";
import type { RemoteFiles } from "./remote-files.js";

const WINDOW_HEADER = "x-orrery-window";

/**
 * Before the app is ready, and once per process: Electron keeps only the last call's schemes.
 * `standard` and `secure` let the page's content policy name the scheme, and `stream` lets media
 * play from it. No `supportFetchAPI`, `corsEnabled` or `bypassCSP`: the page can show a file and
 * never read it.
 */
export function registerFileScheme(protocol: Pick<Protocol, "registerSchemesAsPrivileged">): void {
  protocol.registerSchemesAsPrivileged([
    { scheme: FILE_SCHEME, privileges: { standard: true, secure: true, stream: true } },
  ]);
}

/** Once the app is ready and before its first window. Only this session serves the scheme. */
export function serveFileScheme(
  session: { protocol: Pick<Protocol, "handle">; webRequest: Pick<WebRequest, "onBeforeSendHeaders"> },
  files: Pick<RemoteFiles, "handle">,
): void {
  session.webRequest.onBeforeSendHeaders({ urls: [`${FILE_SCHEME}://*/*`] }, (details, callback) => {
    const requestHeaders = Object.fromEntries(
      Object.entries(details.requestHeaders).filter(([name]) => name.toLowerCase() !== WINDOW_HEADER),
    );
    const { webContents, frame, resourceType } = details;
    const shows = resourceType === "image" || resourceType === "media";
    if (shows && webContents && frame && frame === webContents.mainFrame)
      requestHeaders[WINDOW_HEADER] = String(webContents.id);
    callback({ requestHeaders });
  });
  session.protocol.handle(FILE_SCHEME, (request) => {
    const window = request.headers.get(WINDOW_HEADER);
    return files.handle(request, window === null ? undefined : Number(window));
  });
}

/** Ends the window's addresses when it closes, crashes, reloads or goes to another page. */
export function followWindow(contents: WebContents, files: Pick<RemoteFiles, "windowGone">): void {
  const { id } = contents;
  const gone = () => files.windowGone(id);
  contents.on("did-navigate", gone);
  contents.on("render-process-gone", gone);
  contents.on("destroyed", gone);
}

/** The window a bridge call came from: its own page, never a frame inside it. */
export function callingWindow(event: Pick<IpcMainInvokeEvent, "sender" | "senderFrame">): number {
  if (!event.senderFrame || event.senderFrame !== event.sender.mainFrame)
    throw new Error("Files are opened by the window's own page");
  return event.sender.id;
}
