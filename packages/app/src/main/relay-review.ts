/**
 * The review of a relayed start (#1903, review round 2): where the person reads a remote
 * coordinator's start request whole and approves or denies it. `coordinator-relay.ts` decides what is
 * asked and what an answer allows; this only shows one prompt and reports the person's answer.
 *
 * Why not a native message box: it does not scroll reliably, so at the supported size of a request a
 * person could not be shown to reach its last line before Start; and an unparented one cannot be
 * dismissed by its abort signal on macOS. So:
 *
 * - **Only in a live window.** `parent` is the app's window, shown and not destroyed; without one the
 *   answer is `no-window` and nothing is opened (the relay refuses the request so).
 * - **Over the whole window.** A `WebContentsView` laid over the window's content, resized with it, so
 *   the app's own page beneath can be neither clicked nor drawn over it, and it closes with the window
 *   (`denied`). It is not a `BrowserWindow`: the rest of the main process counts its windows as the
 *   app's own documents (update drafts, IPC sender checks), and this is not one.
 * - **Its own contents.** Sandboxed, context-isolated, no Node, an in-memory session of its own, no
 *   navigation, no new windows; the page is static escaped HTML whose policy runs nothing
 *   (`relay-review-page.ts`), and the preload (`src/preload/relay-review.cts`) exposes nothing. The
 *   app window's bridge is untouched: no page in it can open, read or answer a review.
 * - **Scrolls, and Start waits for the end.** Every detail and every input line is in one scroll region;
 *   Start is enabled only once it has been scrolled to its end. Deny is focused; Escape, Deny, closing
 *   the window, the window hiding, the page crashing and the deadline (`signal`) all deny.
 * - **Bound to its snapshot.** The main process takes an approval only from this review's own main
 *   frame, only naming the snapshot it showed, and answers it with that snapshot, which the relay checks
 *   against what it admits.
 */
import { WebContentsView, type BrowserWindow, type Input } from "electron";
import { fileURLToPath } from "node:url";
import type { RelayStartPrompt, RelayStartReview } from "./coordinator-relay.js";
import { RELAY_REVIEW_DECIDE, relayReviewHtml } from "./relay-review-page.js";

/** The window's changes of size the view follows. */
const RESIZES = ["resize", "maximize", "unmaximize", "enter-full-screen", "leave-full-screen"] as "resize"[];

const PRELOAD = () => fileURLToPath(new URL("../preload/relay-review.cjs", import.meta.url));

/** The window a review may open in: shown and not destroyed, or none. */
export function liveReviewParent(window: BrowserWindow | undefined): BrowserWindow | undefined {
  return window && !window.isDestroyed() && window.isVisible() ? window : undefined;
}

/** Show `prompt` over `parent` until the person answers, `signal` aborts, or the window goes. */
export function reviewRelayStart(
  parent: BrowserWindow | undefined,
  prompt: RelayStartPrompt,
  signal: AbortSignal,
): Promise<RelayStartReview> {
  const live = liveReviewParent(parent);
  if (!live) return Promise.resolve({ decision: "no-window" });
  const window: BrowserWindow = live;
  if (signal.aborted) return Promise.resolve({ decision: "denied" });
  return new Promise((resolve) => {
    const view = new WebContentsView({
      webPreferences: {
        preload: PRELOAD(),
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        nodeIntegrationInSubFrames: false,
        webviewTag: false,
        spellcheck: false,
        // In memory, and nobody else's: no cookies, storage or permission grants in common with the app.
        partition: "relay-review",
      },
    });
    const contents = view.webContents;
    let done = false;
    const fit = () => {
      if (window.isDestroyed()) return;
      const [width = 0, height = 0] = window.getContentSize();
      view.setBounds({ x: 0, y: 0, width, height });
    };
    const denied = () => finish({ decision: "denied" });
    const onAbort = () => denied();
    const onInput = (event: Electron.Event, input: Input) => {
      if (input.type === "keyDown" && input.key === "Escape") {
        event.preventDefault();
        denied();
      }
    };
    const onDecide = (event: Electron.IpcMainEvent, payload: unknown) => {
      if (event.senderFrame !== contents.mainFrame) return;
      const answer = payload as { snapshot?: unknown; approve?: unknown } | null;
      // Only an answer about what this review showed counts; anything else is ignored.
      if (!answer || answer.snapshot !== prompt.snapshot) return;
      finish(answer.approve === true ? { decision: "approved", snapshot: prompt.snapshot } : { decision: "denied" });
    };
    function finish(review: RelayStartReview): void {
      if (done) return;
      done = true;
      signal.removeEventListener("abort", onAbort);
      contents.ipc.removeListener(RELAY_REVIEW_DECIDE, onDecide);
      if (!window.isDestroyed()) {
        for (const change of RESIZES) window.off(change, fit);
        window.off("hide", denied);
        window.off("closed", denied);
        window.contentView.removeChildView(view);
        window.webContents.focus();
      }
      if (!contents.isDestroyed()) contents.close();
      resolve(review);
    }
    contents.ipc.on(RELAY_REVIEW_DECIDE, onDecide);
    contents.on("before-input-event", onInput);
    contents.on("will-navigate", (event) => event.preventDefault());
    contents.on("will-redirect", (event) => event.preventDefault());
    contents.setWindowOpenHandler(() => ({ action: "deny" }));
    contents.on("render-process-gone", denied);
    signal.addEventListener("abort", onAbort, { once: true });
    for (const change of RESIZES) window.on(change, fit);
    window.once("hide", denied);
    window.once("closed", denied);
    window.contentView.addChildView(view);
    fit();
    if (!window.isFocused()) window.flashFrame(true);
    contents
      .loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(relayReviewHtml(prompt))}`)
      .then(() => {
        if (!done) contents.focus();
      })
      .catch(denied);
  });
}
