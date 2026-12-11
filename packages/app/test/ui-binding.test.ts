/**
 * Agent-designed views bound to the connection they were read and shown under (#1970, #1971,
 * #1972 review): the main process's half. A read answers with the binding it ran under and is
 * refused when the connection moved while the daemon was asked. A person's choice about a view,
 * a comment and a resolve each carry the binding they were shown or begun under, and are refused
 * before any daemon client is touched once the connection has moved, whether to another daemon
 * or to a new grant on the same one. A synthetic switch: two fake daemons, the connection moved
 * between the read and the act, and neither daemon written to.
 */
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { describe, expect, it, vi } from "vitest";
import type {
  UiDataQueryResult,
  UiFeedbackListResult,
  UiFeedbackResult,
  UiViewResult,
  UiViewsDeleteResult,
  UiViewsGetResult,
  UiViewsListResult,
} from "@orrery/protocol";
import type { OrreryBridge } from "../src/bridge.js";
import { DaemonClientError } from "../src/client/daemon-client.js";
import { UI_BINDING_STALE, uiBindingHandlers } from "../src/main/ui-binding.js";

const asOf = "2026-12-10T14:02:00.000Z";
const A = { workspaceId: "ws-a", instanceId: "in-a" };
const B = { workspaceId: "ws-b", instanceId: "in-b" };
const VIEW = "view_01JF2Q8ZK4M7N9P3R5T7V9XVW1";

const answer = (from: string): UiDataQueryResult => ({
  viewId: VIEW,
  revision: 2,
  asOf,
  bindings: { week: { state: "forbidden", permission: from } },
});

const author = { kind: "person", principal: "local-client" } as const;
const summary = (title: string): UiViewResult["view"] => ({
  id: VIEW,
  title,
  status: "kept",
  pinned: false,
  currentRevision: 1,
  latestRevision: 2,
  latest: { author, at: asOf },
  seq: 3,
  createdAt: asOf,
  updatedAt: asOf,
});
const revision = { number: 1, digest: `sha256:${"a".repeat(64)}`, author, at: asOf };
const COMMENT = "vev_01JZ0000000000000000000002";
const comment = (text: string): UiFeedbackResult["feedback"] => ({ id: COMMENT, revision: 1, text, author, at: asOf });

function fakeDaemon(name: string) {
  const view = summary(name);
  const changed = (): Promise<UiViewResult> => Promise.resolve({ view, asOf });
  return {
    uiDataQuery: vi.fn(() => Promise.resolve(answer(name))),
    uiViewsList: vi.fn((): Promise<UiViewsListResult> =>
      Promise.resolve({ views: [view], quotas: { views: 100, drafts: 20, revisions: 50, draftDays: 14 }, asOf }),
    ),
    uiViewsGet: vi.fn((): Promise<UiViewsGetResult> =>
      Promise.resolve({ view, revision: { ...revision, spec: { title: name } }, history: [revision], asOf }),
    ),
    uiViewsActivate: vi.fn(changed),
    uiViewsPin: vi.fn(changed),
    uiViewsUnpin: vi.fn(changed),
    uiViewsRename: vi.fn(changed),
    uiViewsDelete: vi.fn((): Promise<UiViewsDeleteResult> =>
      Promise.resolve({ viewId: VIEW, purged: 3, remains: ["backups"], asOf }),
    ),
    uiFeedbackList: vi.fn((): Promise<UiFeedbackListResult> =>
      Promise.resolve({ view, feedback: [comment(name)], asOf }),
    ),
    uiFeedbackAdd: vi.fn((): Promise<UiFeedbackResult> => Promise.resolve({ feedback: comment(name), view, asOf })),
    uiFeedbackResolve: vi.fn((): Promise<UiFeedbackResult> =>
      Promise.resolve({ feedback: { ...comment(name), resolvedAt: asOf }, view, asOf }),
    ),
  };
}

const WRITES = [
  "uiViewsActivate",
  "uiViewsPin",
  "uiViewsUnpin",
  "uiViewsRename",
  "uiViewsDelete",
  "uiFeedbackAdd",
  "uiFeedbackResolve",
] as const;
/** How many writes a fake daemon has taken, of any kind. */
const written = (daemon: ReturnType<typeof fakeDaemon>): number =>
  WRITES.reduce((count, method) => count + daemon[method].mock.calls.length, 0);

function fixture() {
  const a = fakeDaemon("a");
  const b = fakeDaemon("b");
  const now: { epoch: number; authority: number | undefined; identity: typeof A | undefined; client: typeof a } = {
    epoch: 1,
    authority: 1,
    identity: A,
    client: a,
  };
  const handlers = uiBindingHandlers({
    connection: () => ({
      epoch: now.epoch,
      authority: now.authority,
      ...(now.identity ? { identity: now.identity } : {}),
    }),
    client: () => now.client,
  });
  return { a, b, now, handlers };
}

async function refusedAsStale(call: Promise<unknown>): Promise<void> {
  const outcome = await call.then(
    () => undefined,
    (reason: unknown) => reason,
  );
  expect(outcome).toBeInstanceOf(DaemonClientError);
  expect((outcome as DaemonClientError).error.code).toBe(UI_BINDING_STALE);
}

describe("ui.data.query bound to the connection it ran under", () => {
  it("answers from the daemon in front, with the binding the read ran under", async () => {
    const { a, b, now, handlers } = fixture();
    const first = await handlers.dataQuery({ viewId: VIEW, revision: 2 });
    expect(first.bindings).toEqual(answer("a").bindings);
    expect(first.binding).toBe(handlers.current());
    expect(a.uiDataQuery).toHaveBeenCalledWith({ viewId: VIEW, revision: 2 });
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    const second = await handlers.dataQuery({ viewId: VIEW, revision: 2, bindings: ["week"] });
    expect(second.bindings).toEqual(answer("b").bindings);
    /* Another daemon is another binding: nothing compares equal across the switch. */
    expect(second.binding).not.toBe(first.binding);
    expect(b.uiDataQuery).toHaveBeenCalledWith({ viewId: VIEW, revision: 2, bindings: ["week"] });
    expect(a.uiDataQuery).toHaveBeenCalledTimes(1);
  });

  it.each([
    [
      "the app moved to another daemon",
      (now: ReturnType<typeof fixture>["now"], b: ReturnType<typeof fakeDaemon>) =>
        Object.assign(now, { epoch: 2, identity: B, client: b }),
    ],
    ["the same daemon granted the app anew", (now: ReturnType<typeof fixture>["now"]) => (now.authority = 2)],
    ["the daemon refused the app", (now: ReturnType<typeof fixture>["now"]) => (now.authority = undefined)],
    ["the same address is now another daemon", (now: ReturnType<typeof fixture>["now"]) => (now.identity = B)],
  ] as const)("refuses an answer read while %s", async (_name, move) => {
    const { a, b, now, handlers } = fixture();
    let release!: (value: UiDataQueryResult) => void;
    a.uiDataQuery.mockImplementationOnce(() => new Promise((resolve) => (release = resolve)));
    const read = handlers.dataQuery({ viewId: VIEW, revision: 2 });
    move(now, b);
    release(answer("a"));
    await refusedAsStale(read);
    expect(b.uiDataQuery).not.toHaveBeenCalled();
  });

  it("reads nothing without a grant, and tells one grant's binding from the next", async () => {
    const { a, now, handlers } = fixture();
    const granted = handlers.current();
    now.authority = undefined;
    expect(handlers.current()).toBeUndefined();
    await refusedAsStale(handlers.dataQuery({ viewId: VIEW, revision: 2 }));
    expect(a.uiDataQuery).not.toHaveBeenCalled();
    now.authority = 2;
    expect(handlers.current()).not.toBe(granted);
    /* A daemon that has not said who it is still has a binding: its epoch and the grant. */
    now.identity = undefined;
    expect(handlers.current()).toBe(JSON.stringify([1, 2, null, null]));
  });

  it("is how the main process answers the channel: no read reaches the client around it", () => {
    const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
    expect(main).toMatch(/handle\("orrery:ui\.data\.query",[^;]*uiBound\.dataQuery\(params\)/);
    expect(main).not.toMatch(/client\(\)\.uiDataQuery\(/);
    const drain = /const drainCompletionChannels = new Set\(\[([\s\S]*?)\]\);/.exec(main)?.[1] ?? "";
    expect(drain).not.toContain("orrery:ui.");
  });
});

/**
 * The dispatch boundary for a person's choices (#1971 review): use a revision or keep a draft,
 * pin, unpin, rename and delete.
 */
describe("a choice about a view bound to the connection it was shown under", () => {
  type Handlers = ReturnType<typeof uiBindingHandlers>;

  /** Every choice, sent under `binding`. */
  const choices = (handlers: Handlers, binding: string): Promise<unknown>[] => [
    handlers.viewsActivate({ viewId: VIEW, revision: 2, binding }),
    handlers.viewsPin({ viewId: VIEW, binding }),
    handlers.viewsUnpin({ viewId: VIEW, binding }),
    handlers.viewsRename({ viewId: VIEW, title: "What is running", binding }),
    handlers.viewsDelete({ viewId: VIEW, binding }),
  ];

  async function allRefused(handlers: Handlers, binding: string): Promise<void> {
    for (const choice of choices(handlers, binding)) await refusedAsStale(choice);
  }

  it("answers both reads with the binding they ran under, the same one while nothing moves", async () => {
    const { a, handlers } = fixture();
    const list = await handlers.viewsList();
    const pinned = await handlers.viewsList({ pinned: true });
    const got = await handlers.viewsGet({ viewId: VIEW, revision: 1 });
    expect(list.views.map((view) => view.title)).toEqual(["a"]);
    expect(got.revision.spec).toEqual({ title: "a" });
    expect(new Set([list.binding, pinned.binding, got.binding, handlers.current()]).size).toBe(1);
    expect(a.uiViewsList.mock.calls).toEqual([[{}], [{ pinned: true }]]);
    expect(a.uiViewsGet).toHaveBeenCalledWith({ viewId: VIEW, revision: 1 });
  });

  it("refuses every choice shown under daemon A once the app is on daemon B; neither is written to", async () => {
    const { a, b, now, handlers } = fixture();
    const shown = await handlers.viewsList();
    const open = await handlers.viewsGet({ viewId: VIEW });
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    await allRefused(handlers, shown.binding);
    await allRefused(handlers, open.binding);
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("refuses them after a new grant on the same daemon, and with no grant at all", async () => {
    const { a, b, now, handlers } = fixture();
    const shown = await handlers.viewsList();
    now.authority = 2;
    await allRefused(handlers, shown.binding);
    now.authority = undefined;
    await allRefused(handlers, shown.binding);
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("refuses them when the grant was refreshed on the daemon the app switched to", async () => {
    const { a, b, now, handlers } = fixture();
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    const shown = await handlers.viewsList();
    expect(b.uiViewsList).toHaveBeenCalledTimes(1);
    now.authority = 3;
    await allRefused(handlers, shown.binding);
    /* And a binding from daemon A is no better there. */
    await allRefused(handlers, JSON.stringify([1, 1, A.workspaceId, A.instanceId]));
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("refuses a choice with no binding, a forged one, or no params at all", async () => {
    const { a, b, handlers } = fixture();
    await handlers.viewsList();
    await allRefused(handlers, "");
    await allRefused(handlers, undefined as unknown as string);
    await allRefused(handlers, JSON.stringify([1, 1, B.workspaceId, B.instanceId]));
    await refusedAsStale(handlers.viewsDelete(undefined as never));
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("does not hand out a binding for a read answered across a switch or a new grant", async () => {
    for (const move of [
      (now: ReturnType<typeof fixture>["now"], b: ReturnType<typeof fakeDaemon>) =>
        Object.assign(now, { epoch: 2, identity: B, client: b }),
      (now: ReturnType<typeof fixture>["now"]) => (now.authority = 2),
    ]) {
      const { a, b, now, handlers } = fixture();
      let listed!: (value: UiViewsListResult) => void;
      let got!: (value: UiViewsGetResult) => void;
      a.uiViewsList.mockImplementationOnce(() => new Promise((resolve) => (listed = resolve)));
      a.uiViewsGet.mockImplementationOnce(() => new Promise((resolve) => (got = resolve)));
      const list = handlers.viewsList();
      const get = handlers.viewsGet({ viewId: VIEW });
      move(now, b);
      listed({ views: [], quotas: { views: 100, drafts: 20, revisions: 50, draftDays: 14 }, asOf });
      got(await fakeDaemon("a").uiViewsGet());
      await refusedAsStale(list);
      await refusedAsStale(get);
    }
  });

  it("lets a choice shown under the current connection through, to that daemon only, without the binding", async () => {
    const { a, b, now, handlers } = fixture();
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    const { binding } = await handlers.viewsList();
    expect((await handlers.viewsActivate({ viewId: VIEW, revision: 2, binding })).view.title).toBe("b");
    await handlers.viewsPin({ viewId: VIEW, binding });
    await handlers.viewsUnpin({ viewId: VIEW, binding });
    await handlers.viewsRename({ viewId: VIEW, title: "What is running", binding });
    expect(await handlers.viewsDelete({ viewId: VIEW, binding })).toMatchObject({ viewId: VIEW, purged: 3 });
    expect(b.uiViewsActivate).toHaveBeenCalledWith({ viewId: VIEW, revision: 2 });
    expect(b.uiViewsPin).toHaveBeenCalledWith({ viewId: VIEW });
    expect(b.uiViewsUnpin).toHaveBeenCalledWith({ viewId: VIEW });
    expect(b.uiViewsRename).toHaveBeenCalledWith({ viewId: VIEW, title: "What is running" });
    expect(b.uiViewsDelete).toHaveBeenCalledWith({ viewId: VIEW });
    expect(written(a)).toBe(0);
  });

  it("is how the main process answers every views channel: no call reaches the client around it", () => {
    const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
    for (const [channel, handler] of [
      ["list", "viewsList"],
      ["get", "viewsGet"],
      ["activate", "viewsActivate"],
      ["pin", "viewsPin"],
      ["unpin", "viewsUnpin"],
      ["rename", "viewsRename"],
      ["delete", "viewsDelete"],
    ]) {
      expect(main).toMatch(
        new RegExp(`handle\\("orrery:ui\\.views\\.${channel}",[^;]*uiBound\\.${handler}\\(params\\)`),
      );
    }
    expect(main).not.toMatch(/client\(\)\.uiViews\w+\(/);
  });
});

/**
 * The same boundary for a comment and a resolve (#1972 review): the draft's binding and the
 * comment list's binding, checked before any daemon client is touched.
 */
describe("a comment and a resolve bound to the connection they were shown under", () => {
  type Handlers = ReturnType<typeof uiBindingHandlers>;
  const acts = (handlers: Handlers, binding: string): Promise<unknown>[] => [
    handlers.feedbackAdd({ viewId: VIEW, revision: 1, text: "Too wide.", binding }),
    handlers.feedbackAdd({ viewId: VIEW, revision: 1, nodeId: "table", text: "Too wide.", binding }),
    handlers.feedbackResolve({ viewId: VIEW, feedbackId: COMMENT, binding }),
  ];
  async function allRefused(handlers: Handlers, binding: string): Promise<void> {
    for (const one of acts(handlers, binding)) await refusedAsStale(one);
  }

  it("answers the comments with the binding they were read under", async () => {
    const { a, handlers } = fixture();
    const read = await handlers.feedbackList({ viewId: VIEW });
    expect(read.feedback.map((item) => item.text)).toEqual(["a"]);
    expect(read.binding).toBe(handlers.current());
    expect(a.uiFeedbackList).toHaveBeenCalledWith({ viewId: VIEW });
  });

  it("refuses a comment and a resolve begun under daemon A once the app is on daemon B; neither is written to", async () => {
    const { a, b, now, handlers } = fixture();
    /* The revision the draft is written on, and the comments Resolve is offered on. */
    const open = await handlers.viewsGet({ viewId: VIEW });
    const shown = await handlers.feedbackList({ viewId: VIEW });
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    await allRefused(handlers, open.binding);
    await allRefused(handlers, shown.binding);
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("refuses them after a new grant on either daemon, and with no grant at all", async () => {
    const { a, b, now, handlers } = fixture();
    const onA = await handlers.feedbackList({ viewId: VIEW });
    now.authority = 2;
    await allRefused(handlers, onA.binding);
    Object.assign(now, { epoch: 2, authority: 3, identity: B, client: b });
    const onB = await handlers.feedbackList({ viewId: VIEW });
    now.authority = 4;
    await allRefused(handlers, onB.binding);
    await allRefused(handlers, onA.binding);
    now.authority = undefined;
    await allRefused(handlers, onB.binding);
    await refusedAsStale(handlers.feedbackList({ viewId: VIEW }));
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("refuses them with no binding or a forged one", async () => {
    const { a, b, handlers } = fixture();
    await handlers.feedbackList({ viewId: VIEW });
    await allRefused(handlers, "");
    await allRefused(handlers, undefined as unknown as string);
    await allRefused(handlers, JSON.stringify([1, 1, B.workspaceId, B.instanceId]));
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("does not hand out a binding for comments read across a switch", async () => {
    const { a, b, now, handlers } = fixture();
    let release!: (value: UiFeedbackListResult) => void;
    a.uiFeedbackList.mockImplementationOnce(() => new Promise((resolve) => (release = resolve)));
    const read = handlers.feedbackList({ viewId: VIEW });
    Object.assign(now, { epoch: 2, identity: B, client: b });
    release(await fakeDaemon("a").uiFeedbackList());
    await refusedAsStale(read);
  });

  it("lets a comment and a resolve under the current connection through, to that daemon only, without the binding", async () => {
    const { a, b, now, handlers } = fixture();
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    const { binding } = await handlers.feedbackList({ viewId: VIEW });
    const added = await handlers.feedbackAdd({
      viewId: VIEW,
      revision: 1,
      nodeId: "table",
      text: "Too wide.",
      binding,
    });
    expect(added.feedback.text).toBe("b");
    const resolved = await handlers.feedbackResolve({ viewId: VIEW, feedbackId: COMMENT, binding });
    expect(resolved.feedback.resolvedAt).toBe(asOf);
    expect(b.uiFeedbackAdd).toHaveBeenCalledWith({ viewId: VIEW, revision: 1, nodeId: "table", text: "Too wide." });
    expect(b.uiFeedbackResolve).toHaveBeenCalledWith({ viewId: VIEW, feedbackId: COMMENT });
    expect(written(a)).toBe(0);
  });

  it("is how the main process answers every feedback channel: no call reaches the client around it", () => {
    const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
    for (const [channel, handler] of [
      ["list", "feedbackList"],
      ["add", "feedbackAdd"],
      ["resolve", "feedbackResolve"],
    ]) {
      expect(main).toMatch(
        new RegExp(`handle\\("orrery:ui\\.feedback\\.${channel}",[^;]*uiBound\\.${handler}\\(params\\)`),
      );
    }
    expect(main).not.toMatch(/client\(\)\.uiFeedback\w+\(/);
  });
});

/** The real preload, with synthetic IPC: the binding leaves the window with the choice it belongs to. */
describe("the preload", () => {
  function preload() {
    let bridge: OrreryBridge | undefined;
    const invoke = vi.fn<(channel: string, params?: unknown, epoch?: number) => Promise<unknown>>();
    const electron = {
      contextBridge: {
        exposeInMainWorld: (_name: string, value: OrreryBridge) => {
          bridge = value;
        },
      },
      ipcRenderer: { sendSync: () => ({ epoch: 7 }), send: vi.fn(), invoke, on: vi.fn(), off: vi.fn() },
    };
    const source = readFileSync(new URL("../src/preload/index.cts", import.meta.url), "utf8");
    const compiled = transformSync(source, { loader: "ts", format: "cjs" }).code;
    runInNewContext(compiled, {
      require: () => electron,
      exports: {},
      process: { platform: "linux" },
      ArrayBuffer,
      Uint8Array,
      Promise,
    });
    if (!bridge) throw new Error("preload exposed nothing");
    return { bridge, invoke };
  }

  it("sends each view and comment method on its own channel, with the binding unchanged and the target's epoch", async () => {
    const { bridge, invoke } = preload();
    const views = bridge.ui!.views;
    invoke.mockResolvedValue({ ok: true, result: {} });
    const sent = async (run: () => Promise<unknown>): Promise<unknown[]> => {
      await run();
      return invoke.mock.calls.at(-1)!;
    };
    expect(await sent(() => views.list())).toEqual(["orrery:ui.views.list", {}, 7]);
    expect(await sent(() => views.get({ viewId: VIEW }))).toEqual(["orrery:ui.views.get", { viewId: VIEW }, 7]);
    expect(await sent(() => views.activate({ viewId: VIEW, revision: 2, binding: "opaque" }))).toEqual([
      "orrery:ui.views.activate",
      { viewId: VIEW, revision: 2, binding: "opaque" },
      7,
    ]);
    expect(await sent(() => views.pin({ viewId: VIEW, binding: "opaque" }))).toEqual([
      "orrery:ui.views.pin",
      { viewId: VIEW, binding: "opaque" },
      7,
    ]);
    expect(await sent(() => views.unpin({ viewId: VIEW, binding: "opaque" }))).toEqual([
      "orrery:ui.views.unpin",
      { viewId: VIEW, binding: "opaque" },
      7,
    ]);
    expect(await sent(() => views.rename({ viewId: VIEW, title: "Now", binding: "opaque" }))).toEqual([
      "orrery:ui.views.rename",
      { viewId: VIEW, title: "Now", binding: "opaque" },
      7,
    ]);
    expect(await sent(() => views.delete({ viewId: VIEW, binding: "opaque" }))).toEqual([
      "orrery:ui.views.delete",
      { viewId: VIEW, binding: "opaque" },
      7,
    ]);
    const feedback = bridge.ui!.feedback;
    expect(await sent(() => feedback.list({ viewId: VIEW }))).toEqual(["orrery:ui.feedback.list", { viewId: VIEW }, 7]);
    expect(await sent(() => feedback.add({ viewId: VIEW, revision: 1, text: "Too wide.", binding: "opaque" }))).toEqual(
      ["orrery:ui.feedback.add", { viewId: VIEW, revision: 1, text: "Too wide.", binding: "opaque" }, 7],
    );
    expect(await sent(() => feedback.resolve({ viewId: VIEW, feedbackId: COMMENT, binding: "opaque" }))).toEqual([
      "orrery:ui.feedback.resolve",
      { viewId: VIEW, feedbackId: COMMENT, binding: "opaque" },
      7,
    ]);
    expect(await sent(() => bridge.ui!.data.query({ viewId: VIEW, revision: 2 }))).toEqual([
      "orrery:ui.data.query",
      { viewId: VIEW, revision: 2 },
      7,
    ]);
  });
});
