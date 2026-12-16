/**
 * A relayed start's review (#1903, review round 2): its page (`relay-review-page.ts`), its preload
 * (`src/preload/relay-review.cts`, executed with a synthetic DOM and IPC) and the view that shows it
 * (`relay-review.ts`, against a stand-in Electron). The real window, at the supported size of a request
 * and the app's smallest window, is the App smoke test's (`test/smoke/app-shell.spec.ts`).
 */
import { EventEmitter } from "node:events";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { Window } from "happy-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RelayStartPrompt } from "../src/main/coordinator-relay.js";
import { RELAY_REVIEW_CSP, RELAY_REVIEW_DECIDE, relayReviewHtml } from "../src/main/relay-review-page.js";

const views: FakeView[] = [];
class FakeContents extends EventEmitter {
  readonly ipc = new EventEmitter();
  readonly mainFrame = { name: "main" };
  destroyed = false;
  url: string | undefined;
  openHandler: (() => { action: string }) | undefined;
  focus = vi.fn();
  setWindowOpenHandler(handler: () => { action: string }) {
    this.openHandler = handler;
  }
  loadURL(url: string) {
    this.url = url;
    return Promise.resolve();
  }
  isDestroyed() {
    return this.destroyed;
  }
  close() {
    this.destroyed = true;
  }
}
class FakeView {
  readonly webContents = new FakeContents();
  bounds: unknown;
  constructor(readonly options: { webPreferences: Record<string, unknown> }) {
    views.push(this);
  }
  setBounds(bounds: unknown) {
    this.bounds = bounds;
  }
}
vi.mock("electron", () => ({ WebContentsView: FakeView }));
const { reviewRelayStart } = await import("../src/main/relay-review.js");

class FakeWindow extends EventEmitter {
  destroyed = false;
  visible = true;
  readonly children: FakeView[] = [];
  readonly contentView = {
    addChildView: (view: FakeView) => this.children.push(view),
    removeChildView: (view: FakeView) => this.children.splice(this.children.indexOf(view), 1),
  };
  readonly webContents = { focus: vi.fn() };
  flashFrame = vi.fn();
  isDestroyed() {
    return this.destroyed;
  }
  isVisible() {
    return this.visible;
  }
  isFocused() {
    return true;
  }
  getContentSize() {
    return [560, 380];
  }
}

const PROMPT: RelayStartPrompt = {
  remote: { name: "build-box", workspaceId: "0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b" },
  thread: "thr_1",
  action: "act_1",
  workflowId: "build",
  workflowVersion: "1",
  revision: "rev-1",
  configGeneration: "gen-1",
  inputs: JSON.stringify({ branch: "<script>alert(1)</script>", notes: "a & b" }, null, 2),
  expiresAt: "2026-12-12T10:05:00.000Z",
  snapshot: "a".repeat(64),
};

function open(parent: FakeWindow | undefined, signal = new AbortController().signal) {
  return reviewRelayStart(parent as never, PROMPT, signal);
}

beforeEach(() => {
  views.splice(0);
});

describe("the review's page", () => {
  it("shows every detail and every input line as text, and runs nothing", () => {
    const html = relayReviewHtml(PROMPT);
    expect(html).toContain(`content="${RELAY_REVIEW_CSP.replace(/'/g, "&#39;")}"`);
    expect(RELAY_REVIEW_CSP).toContain("default-src 'none'");
    expect(RELAY_REVIEW_CSP).not.toContain("script-src");
    expect(html).not.toContain("<script>");
    const window = new Window();
    window.document.write(html);
    const lines = [...window.document.querySelectorAll("#inputs .line")].map((line) => line.textContent);
    expect(lines).toEqual(PROMPT.inputs.split("\n"));
    const text = window.document.body.textContent ?? "";
    for (const value of ["build-box", PROMPT.remote.workspaceId, "thr_1", "act_1", "rev-1", "gen-1", PROMPT.expiresAt])
      expect(text).toContain(value);
    expect(window.document.body.dataset.snapshot).toBe(PROMPT.snapshot);
    expect((window.document.getElementById("start") as unknown as { disabled: boolean }).disabled).toBe(true);
    expect(window.document.getElementById("deny")!.hasAttribute("autofocus")).toBe(true);
    // The end marker comes after the last input line, inside the scroll region.
    expect(window.document.querySelector("#details > #end")).not.toBeNull();
  });
});

describe("the review's preload", () => {
  function load() {
    const window = new Window();
    window.document.write(relayReviewHtml(PROMPT));
    const details = window.document.getElementById("details")!;
    const scroll = { top: 0, client: 200, height: 1000 };
    Object.defineProperty(details, "scrollTop", { get: () => scroll.top });
    Object.defineProperty(details, "clientHeight", { get: () => scroll.client });
    Object.defineProperty(details, "scrollHeight", { get: () => scroll.height });
    const send = vi.fn();
    let exposed = false;
    const electron = {
      ipcRenderer: { send },
      contextBridge: { exposeInMainWorld: () => (exposed = true) },
    };
    const source = readFileSync(new URL("../src/preload/relay-review.cts", import.meta.url), "utf8");
    runInNewContext(transformSync(source, { loader: "ts", format: "cjs" }).code, {
      require: () => electron,
      exports: {},
      window,
      document: window.document,
    });
    window.dispatchEvent(new window.Event("DOMContentLoaded"));
    const start = window.document.getElementById("start") as unknown as { disabled: boolean; click(): void };
    const deny = window.document.getElementById("deny") as unknown as { click(): void };
    const scrollTo = (top: number) => {
      scroll.top = top;
      details.dispatchEvent(new window.Event("scroll"));
    };
    return { window, send, start, deny, scrollTo, exposed: () => exposed };
  }

  it("keeps Start disabled until the details are scrolled to their end, then approves that snapshot once", () => {
    const page = load();
    expect(page.exposed()).toBe(false);
    expect(page.start.disabled).toBe(true);
    page.start.click();
    page.scrollTo(700);
    expect(page.start.disabled).toBe(true);
    page.start.click();
    expect(page.send).not.toHaveBeenCalled();
    page.scrollTo(800);
    expect(page.start.disabled).toBe(false);
    // Reached once is enough: scrolling back up to re-read keeps it.
    page.scrollTo(0);
    expect(page.start.disabled).toBe(false);
    page.start.click();
    page.start.click();
    expect(page.send.mock.calls).toEqual([[RELAY_REVIEW_DECIDE, { snapshot: PROMPT.snapshot, approve: true }]]);
  });

  it("denies on Deny or Escape, before the end too", () => {
    const denied = load();
    denied.deny.click();
    expect(denied.send.mock.calls).toEqual([[RELAY_REVIEW_DECIDE, { snapshot: PROMPT.snapshot, approve: false }]]);
    const escaped = load();
    escaped.window.dispatchEvent(new escaped.window.KeyboardEvent("keydown", { key: "Escape" }));
    expect(escaped.send.mock.calls).toEqual([[RELAY_REVIEW_DECIDE, { snapshot: PROMPT.snapshot, approve: false }]]);
  });
});

describe("the review's view", () => {
  it("opens nothing without a live window: no window, a hidden one, or a destroyed one", async () => {
    expect(await open(undefined)).toEqual({ decision: "no-window" });
    const hidden = new FakeWindow();
    hidden.visible = false;
    expect(await open(hidden)).toEqual({ decision: "no-window" });
    const destroyed = new FakeWindow();
    destroyed.destroyed = true;
    expect(await open(destroyed)).toEqual({ decision: "no-window" });
    expect(views).toEqual([]);
  });

  it("is sandboxed, isolated and Node-free, over the whole window, on the static page", async () => {
    const parent = new FakeWindow();
    const answer = open(parent);
    const view = views[0]!;
    expect(view.options.webPreferences).toMatchObject({
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      webviewTag: false,
      partition: "relay-review",
    });
    expect(String(view.options.webPreferences.preload)).toMatch(/preload[\\/]relay-review\.cjs$/);
    expect(parent.children).toEqual([view]);
    expect(view.bounds).toEqual({ x: 0, y: 0, width: 560, height: 380 });
    expect(decodeURIComponent(view.webContents.url!.replace(/^data:text\/html;charset=utf-8,/, ""))).toBe(
      relayReviewHtml(PROMPT),
    );
    expect(view.webContents.openHandler!()).toEqual({ action: "deny" });
    view.webContents.ipc.emit(
      RELAY_REVIEW_DECIDE,
      { senderFrame: view.webContents.mainFrame },
      { approve: false, snapshot: PROMPT.snapshot },
    );
    expect(await answer).toEqual({ decision: "denied" });
    expect(parent.children).toEqual([]);
    expect(view.webContents.destroyed).toBe(true);
  });

  it("takes an approval only from its own page, and only for the snapshot it showed", async () => {
    const parent = new FakeWindow();
    const answer = open(parent);
    const contents = views[0]!.webContents;
    let settled = false;
    void answer.then(() => (settled = true));
    contents.ipc.emit(
      RELAY_REVIEW_DECIDE,
      { senderFrame: { name: "other" } },
      { approve: true, snapshot: PROMPT.snapshot },
    );
    contents.ipc.emit(
      RELAY_REVIEW_DECIDE,
      { senderFrame: contents.mainFrame },
      { approve: true, snapshot: "b".repeat(64) },
    );
    contents.ipc.emit(RELAY_REVIEW_DECIDE, { senderFrame: contents.mainFrame }, null);
    await Promise.resolve();
    expect(settled).toBe(false);
    contents.ipc.emit(
      RELAY_REVIEW_DECIDE,
      { senderFrame: contents.mainFrame },
      { approve: true, snapshot: PROMPT.snapshot },
    );
    expect(await answer).toEqual({ decision: "approved", snapshot: PROMPT.snapshot });
  });

  it.each([
    ["the deadline aborts it", (_p: FakeWindow, _c: FakeContents, abort: AbortController) => abort.abort()],
    ["the window closes", (p: FakeWindow) => p.emit("closed")],
    ["the window hides", (p: FakeWindow) => p.emit("hide")],
    ["the page crashes", (_p: FakeWindow, c: FakeContents) => c.emit("render-process-gone")],
    [
      "Escape is pressed",
      (_p: FakeWindow, c: FakeContents) =>
        c.emit("before-input-event", { preventDefault: vi.fn() }, { type: "keyDown", key: "Escape" }),
    ],
  ])("denies, and closes, when %s", async (_why, act) => {
    const parent = new FakeWindow();
    const abort = new AbortController();
    const answer = open(parent, abort.signal);
    const contents = views[0]!.webContents;
    act(parent, contents, abort);
    expect(await answer).toEqual({ decision: "denied" });
    expect(parent.children).toEqual([]);
    expect(contents.destroyed).toBe(true);
    // A late approval changes nothing.
    contents.ipc.emit(
      RELAY_REVIEW_DECIDE,
      { senderFrame: contents.mainFrame },
      { approve: true, snapshot: PROMPT.snapshot },
    );
    expect(await answer).toEqual({ decision: "denied" });
  });

  it("follows the window's size", async () => {
    const parent = new FakeWindow();
    const abort = new AbortController();
    const answer = open(parent, abort.signal);
    parent.getContentSize = () => [900, 640];
    parent.emit("resize");
    expect(views[0]!.bounds).toEqual({ x: 0, y: 0, width: 900, height: 640 });
    abort.abort();
    await answer;
  });
});
