/**
 * Agent-designed views bound to the connection they were read and shown under (#1970, #1971,
 * #1972 review): the main process's half. A read answers with the binding it ran under and is
 * refused when the connection moved while the daemon was asked. A person's choice about a view,
 * a comment and a resolve each carry the binding they were shown or begun under, and are refused
 * before any daemon client is touched once the connection has moved, whether to another daemon
 * or to a new grant on the same one. A synthetic switch: two fake daemons, the connection moved
 * between the read and the act, and neither daemon written to.
 *
 * And a read names the connection its view is drawn for (`expected`): when the main process
 * has moved and the window has not heard yet, a read that still names the old connection is
 * refused before a client is selected, so neither daemon is asked.
 */
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { transformSync } from "esbuild";
import { describe, expect, it, vi } from "vitest";
import type {
  CoordinatorSendResult,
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
import { uiConnectionBinding } from "../src/ui-connection-binding.js";

const asOf = "2026-12-10T14:02:00.000Z";
const A = { workspaceId: "ws-a", instanceId: "in-a" };
const B = { workspaceId: "ws-b", instanceId: "in-b" };
const VIEW = "view_01JF2Q8ZK4M7N9P3R5T7V9XVW1";
const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";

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
    coordinatorSend: vi.fn((): Promise<CoordinatorSendResult> =>
      Promise.resolve({ threadId: THREAD, seq: name === "a" ? 1 : 2, asOf }),
    ),
  };
}

/** Every read: each names the connection its screen is drawn for. */
const READS = ["uiDataQuery", "uiViewsList", "uiViewsGet", "uiFeedbackList"] as const;
const WRITES = [
  "uiViewsActivate",
  "uiViewsPin",
  "uiViewsUnpin",
  "uiViewsRename",
  "uiViewsDelete",
  "uiFeedbackAdd",
  "uiFeedbackResolve",
  "coordinatorSend",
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
  /** `client()`: counted, so a refusal can be shown to come before it is read. */
  const selected = vi.fn(() => now.client);
  const handlers = uiBindingHandlers({
    connection: () => ({
      epoch: now.epoch,
      authority: now.authority,
      ...(now.identity ? { identity: now.identity } : {}),
    }),
    client: selected,
  });
  /** The binding of a view that is up to date: what the renderer names when nothing has moved. */
  const view = (): string => handlers.current()!;
  return { a, b, now, handlers, selected, view };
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
    const { a, b, now, handlers, view } = fixture();
    const first = await handlers.dataQuery({ viewId: VIEW, revision: 2, expected: view() });
    expect(first.bindings).toEqual(answer("a").bindings);
    expect(first.binding).toBe(handlers.current());
    /* The daemon's params are strict: it is never sent the binding the view expected. */
    expect(a.uiDataQuery).toHaveBeenCalledWith({ viewId: VIEW, revision: 2 });
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    const second = await handlers.dataQuery({ viewId: VIEW, revision: 2, bindings: ["week"], expected: view() });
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
    const { a, b, now, handlers, view } = fixture();
    let release!: (value: UiDataQueryResult) => void;
    a.uiDataQuery.mockImplementationOnce(() => new Promise((resolve) => (release = resolve)));
    const read = handlers.dataQuery({ viewId: VIEW, revision: 2, expected: view() });
    move(now, b);
    release(answer("a"));
    await refusedAsStale(read);
    expect(b.uiDataQuery).not.toHaveBeenCalled();
  });

  it("withholds a refusal that comes back after a new grant, and passes it on when nothing moved", async () => {
    const { a, now, handlers, view } = fixture();
    const words = "the view belongs to another grant";
    const refuse = () => {
      let reject!: (reason: unknown) => void;
      a.uiDataQuery.mockImplementationOnce(() => new Promise((_resolve, no) => (reject = no)));
      const read = handlers.dataQuery({ viewId: VIEW, revision: 2, expected: view() });
      return { read, reject: () => reject(new DaemonClientError({ code: "UI_VIEW_NOT_FOUND", message: words })) };
    };
    const same = refuse();
    same.reject();
    await expect(same.read).rejects.toMatchObject({ error: { message: words } });
    const moved = refuse();
    now.authority = 2;
    moved.reject();
    await refusedAsStale(moved.read);
  });

  it("reads nothing without a grant, and tells one grant's binding from the next", async () => {
    const { a, now, handlers, selected } = fixture();
    const granted = handlers.current()!;
    now.authority = undefined;
    expect(handlers.current()).toBeUndefined();
    await refusedAsStale(handlers.dataQuery({ viewId: VIEW, revision: 2, expected: granted }));
    expect(selected).not.toHaveBeenCalled();
    expect(a.uiDataQuery).not.toHaveBeenCalled();
    now.authority = 2;
    expect(handlers.current()).not.toBe(granted);
    /* A daemon that has not said who it is still has a binding: its epoch and the grant. */
    now.identity = undefined;
    expect(handlers.current()).toBe(JSON.stringify([1, 2, null, null]));
    /* One function makes it on both sides of the bridge: what a window names is what is compared. */
    expect(handlers.current()).toBe(uiConnectionBinding(1, 2));
    expect(uiConnectionBinding(1, undefined, A)).toBeUndefined();
    expect(uiConnectionBinding(1, 2, A)).toBe(JSON.stringify([1, 2, "ws-a", "in-a"]));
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
    const { a, handlers, view } = fixture();
    const list = await handlers.viewsList({ expected: view() });
    const pinned = await handlers.viewsList({ pinned: true, expected: view() });
    const got = await handlers.viewsGet({ viewId: VIEW, revision: 1, expected: view() });
    expect(list.views.map((view) => view.title)).toEqual(["a"]);
    expect(got.revision.spec).toEqual({ title: "a" });
    expect(new Set([list.binding, pinned.binding, got.binding, handlers.current()]).size).toBe(1);
    expect(a.uiViewsList.mock.calls).toEqual([[{}], [{ pinned: true }]]);
    expect(a.uiViewsGet).toHaveBeenCalledWith({ viewId: VIEW, revision: 1 });
  });

  it("refuses every choice shown under daemon A once the app is on daemon B; neither is written to", async () => {
    const { a, b, now, handlers, view } = fixture();
    const shown = await handlers.viewsList({ expected: view() });
    const open = await handlers.viewsGet({ viewId: VIEW, expected: view() });
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    await allRefused(handlers, shown.binding);
    await allRefused(handlers, open.binding);
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("refuses them after a new grant on the same daemon, and with no grant at all", async () => {
    const { a, b, now, handlers, view } = fixture();
    const shown = await handlers.viewsList({ expected: view() });
    now.authority = 2;
    await allRefused(handlers, shown.binding);
    now.authority = undefined;
    await allRefused(handlers, shown.binding);
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("refuses them when the grant was refreshed on the daemon the app switched to", async () => {
    const { a, b, now, handlers, view } = fixture();
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    const shown = await handlers.viewsList({ expected: view() });
    expect(b.uiViewsList).toHaveBeenCalledTimes(1);
    now.authority = 3;
    await allRefused(handlers, shown.binding);
    /* And a binding from daemon A is no better there. */
    await allRefused(handlers, JSON.stringify([1, 1, A.workspaceId, A.instanceId]));
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("refuses a choice with no binding, a forged one, or no params at all", async () => {
    const { a, b, handlers, view } = fixture();
    await handlers.viewsList({ expected: view() });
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
      const { a, b, now, handlers, view } = fixture();
      let listed!: (value: UiViewsListResult) => void;
      let got!: (value: UiViewsGetResult) => void;
      a.uiViewsList.mockImplementationOnce(() => new Promise((resolve) => (listed = resolve)));
      a.uiViewsGet.mockImplementationOnce(() => new Promise((resolve) => (got = resolve)));
      const list = handlers.viewsList({ expected: view() });
      const get = handlers.viewsGet({ viewId: VIEW, expected: view() });
      move(now, b);
      listed({ views: [], quotas: { views: 100, drafts: 20, revisions: 50, draftDays: 14 }, asOf });
      got(await fakeDaemon("a").uiViewsGet());
      await refusedAsStale(list);
      await refusedAsStale(get);
    }
  });

  it("lets a choice shown under the current connection through, to that daemon only, without the binding", async () => {
    const { a, b, now, handlers, view } = fixture();
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    const { binding } = await handlers.viewsList({ expected: view() });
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
    const { a, handlers, view } = fixture();
    const read = await handlers.feedbackList({ viewId: VIEW, expected: view() });
    expect(read.feedback.map((item) => item.text)).toEqual(["a"]);
    expect(read.binding).toBe(handlers.current());
    expect(a.uiFeedbackList).toHaveBeenCalledWith({ viewId: VIEW });
  });

  it("refuses a comment and a resolve begun under daemon A once the app is on daemon B; neither is written to", async () => {
    const { a, b, now, handlers, view } = fixture();
    /* The revision the draft is written on, and the comments Resolve is offered on. */
    const open = await handlers.viewsGet({ viewId: VIEW, expected: view() });
    const shown = await handlers.feedbackList({ viewId: VIEW, expected: view() });
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    await allRefused(handlers, open.binding);
    await allRefused(handlers, shown.binding);
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("refuses them after a new grant on either daemon, and with no grant at all", async () => {
    const { a, b, now, handlers, view } = fixture();
    const onA = await handlers.feedbackList({ viewId: VIEW, expected: view() });
    now.authority = 2;
    await allRefused(handlers, onA.binding);
    Object.assign(now, { epoch: 2, authority: 3, identity: B, client: b });
    const onB = await handlers.feedbackList({ viewId: VIEW, expected: view() });
    now.authority = 4;
    await allRefused(handlers, onB.binding);
    await allRefused(handlers, onA.binding);
    now.authority = undefined;
    await allRefused(handlers, onB.binding);
    await refusedAsStale(handlers.feedbackList({ viewId: VIEW, expected: onB.binding }));
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("refuses them with no binding or a forged one", async () => {
    const { a, b, handlers, view } = fixture();
    await handlers.feedbackList({ viewId: VIEW, expected: view() });
    await allRefused(handlers, "");
    await allRefused(handlers, undefined as unknown as string);
    await allRefused(handlers, JSON.stringify([1, 1, B.workspaceId, B.instanceId]));
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("does not hand out a binding for comments read across a switch", async () => {
    const { a, b, now, handlers, view } = fixture();
    let release!: (value: UiFeedbackListResult) => void;
    a.uiFeedbackList.mockImplementationOnce(() => new Promise((resolve) => (release = resolve)));
    const read = handlers.feedbackList({ viewId: VIEW, expected: view() });
    Object.assign(now, { epoch: 2, identity: B, client: b });
    release(await fakeDaemon("a").uiFeedbackList());
    await refusedAsStale(read);
  });

  it("lets a comment and a resolve under the current connection through, to that daemon only, without the binding", async () => {
    const { a, b, now, handlers, view } = fixture();
    Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b });
    const { binding } = await handlers.feedbackList({ viewId: VIEW, expected: view() });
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

/** Ask the coordinator to revise (#1974): the person's message, bound to the view it names. */
describe("the coordinator message a view asks for, bound to the view's connection", () => {
  it("goes to the daemon in front without the binding, while the view's binding is current", async () => {
    const { a, b, handlers, view } = fixture();
    const sent = await handlers.coordinatorSend({ threadId: THREAD, text: "Revise it.", binding: view() });
    expect(sent.seq).toBe(1);
    expect(a.coordinatorSend).toHaveBeenCalledWith({ threadId: THREAD, text: "Revise it." });
    expect(written(b)).toBe(0);
  });

  it("is refused before any client is read once the daemon or the grant moved, and reaches neither daemon", async () => {
    const { a, b, now, handlers, selected, view } = fixture();
    const binding = view();
    Object.assign(now, { epoch: 2, identity: B, client: b });
    await refusedAsStale(handlers.coordinatorSend({ threadId: THREAD, text: "Revise it.", binding }));
    Object.assign(now, { epoch: 1, identity: A, authority: 2, client: a });
    await refusedAsStale(handlers.coordinatorSend({ threadId: THREAD, text: "Revise it.", binding }));
    expect(selected).not.toHaveBeenCalled();
    expect(written(a)).toBe(0);
    expect(written(b)).toBe(0);
  });

  it("is how the main process answers the channel: no call reaches the client around it", () => {
    const main = readFileSync(new URL("../src/main/index.ts", import.meta.url), "utf8");
    expect(main).toMatch(/handle\("orrery:ui\.coordinator\.send",[^;]*uiBound\.coordinatorSend\(params\)/);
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
    /* A read leaves with the connection it names, as an act leaves with its binding. */
    expect(await sent(() => views.list({ expected: "opaque" }))).toEqual([
      "orrery:ui.views.list",
      { expected: "opaque" },
      7,
    ]);
    expect(await sent(() => views.get({ viewId: VIEW, expected: "opaque" }))).toEqual([
      "orrery:ui.views.get",
      { viewId: VIEW, expected: "opaque" },
      7,
    ]);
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
    expect(await sent(() => feedback.list({ viewId: VIEW, expected: "opaque" }))).toEqual([
      "orrery:ui.feedback.list",
      { viewId: VIEW, expected: "opaque" },
      7,
    ]);
    expect(await sent(() => feedback.add({ viewId: VIEW, revision: 1, text: "Too wide.", binding: "opaque" }))).toEqual(
      ["orrery:ui.feedback.add", { viewId: VIEW, revision: 1, text: "Too wide.", binding: "opaque" }, 7],
    );
    expect(await sent(() => feedback.resolve({ viewId: VIEW, feedbackId: COMMENT, binding: "opaque" }))).toEqual([
      "orrery:ui.feedback.resolve",
      { viewId: VIEW, feedbackId: COMMENT, binding: "opaque" },
      7,
    ]);
    expect(
      await sent(() => bridge.ui!.coordinator!.send({ threadId: THREAD, text: "Revise it.", binding: "opaque" })),
    ).toEqual(["orrery:ui.coordinator.send", { threadId: THREAD, text: "Revise it.", binding: "opaque" }, 7]);
    expect(await sent(() => bridge.ui!.data.query({ viewId: VIEW, revision: 2, expected: "opaque" }))).toEqual([
      "orrery:ui.data.query",
      { viewId: VIEW, revision: 2, expected: "opaque" },
      7,
    ]);
  });
});

/**
 * The window hears of a switch, or of a new grant, by a pushed update. For a moment the main
 * process is on the new connection while the view is still drawn for the old one, and a read
 * started then names the old one.
 */
describe("a read names its view's connection, and is refused before a client is selected on any other", () => {
  it.each([
    [
      "another daemon",
      (now: ReturnType<typeof fixture>["now"], b: ReturnType<typeof fakeDaemon>) =>
        Object.assign(now, { epoch: 2, authority: 2, identity: B, client: b }),
    ],
    ["a new grant on the same daemon", (now: ReturnType<typeof fixture>["now"]) => (now.authority = 2)],
    ["the same address as another daemon", (now: ReturnType<typeof fixture>["now"]) => (now.identity = B)],
    [
      "the same workspace as another instance",
      (now: ReturnType<typeof fixture>["now"]) => (now.identity = { workspaceId: "ws-a", instanceId: "in-a2" }),
    ],
  ] as const)("main is on %s and the view has not heard: the read reaches no daemon", async (_name, move) => {
    const { a, b, now, handlers, selected, view } = fixture();
    /* The view is drawn for A, under the first grant. */
    const onA = await handlers.dataQuery({ viewId: VIEW, revision: 2, expected: view() });
    selected.mockClear();
    for (const read of READS) a[read].mockClear();
    /* Main moves; the window's update is still on its way, so a read started now names A. */
    move(now, b);
    await refusedAsStale(handlers.dataQuery({ viewId: VIEW, revision: 2, expected: onA.binding }));
    await refusedAsStale(handlers.viewsList({ expected: onA.binding }));
    await refusedAsStale(handlers.viewsGet({ viewId: VIEW, expected: onA.binding }));
    await refusedAsStale(handlers.feedbackList({ viewId: VIEW, expected: onA.binding }));
    expect(selected).not.toHaveBeenCalled();
    for (const read of READS) {
      expect(a[read]).not.toHaveBeenCalled();
      expect(b[read]).not.toHaveBeenCalled();
    }
    /* Once the view is told, a read naming where main is now is answered under it. */
    const next = await handlers.dataQuery({ viewId: VIEW, revision: 2, expected: view() });
    expect(next.binding).toBe(handlers.current());
    expect(next.binding).not.toBe(onA.binding);
    expect((await handlers.viewsList({ expected: view() })).binding).toBe(next.binding);
    expect((await handlers.viewsGet({ viewId: VIEW, expected: view() })).binding).toBe(next.binding);
    expect((await handlers.feedbackList({ viewId: VIEW, expected: view() })).binding).toBe(next.binding);
  });

  it("refuses a view that has heard of no identity when main has one, and the other way round", async () => {
    const { a, now, handlers, selected } = fixture();
    await refusedAsStale(handlers.dataQuery({ viewId: VIEW, revision: 2, expected: uiConnectionBinding(1, 1)! }));
    now.identity = undefined;
    await refusedAsStale(handlers.dataQuery({ viewId: VIEW, revision: 2, expected: uiConnectionBinding(1, 1, A)! }));
    expect(selected).not.toHaveBeenCalled();
    expect(a.uiDataQuery).not.toHaveBeenCalled();
  });

  it("refuses a missing or malformed expected binding, and never sends one to the daemon", async () => {
    const { a, handlers, selected, view } = fixture();
    const bad: unknown[] = [
      undefined,
      null,
      "",
      "1:1",
      1,
      [1, 1, "ws-a", "in-a"],
      { epoch: 1, authority: 1 },
      /* The renderer's key for a connection with no grant: no binding equals it. */
      JSON.stringify([1, "refused", "ws-a", "in-a"]),
    ];
    for (const expected of bad) {
      await refusedAsStale(handlers.dataQuery({ viewId: VIEW, revision: 2, expected } as never));
      await refusedAsStale(handlers.viewsList({ expected } as never));
      await refusedAsStale(handlers.viewsGet({ viewId: VIEW, expected } as never));
      await refusedAsStale(handlers.feedbackList({ viewId: VIEW, expected } as never));
    }
    await refusedAsStale(handlers.dataQuery({ viewId: VIEW, revision: 2 } as never));
    await refusedAsStale(handlers.dataQuery(undefined as never));
    await refusedAsStale(handlers.viewsList({} as never));
    await refusedAsStale(handlers.viewsList(undefined as never));
    await refusedAsStale(handlers.viewsGet({ viewId: VIEW } as never));
    await refusedAsStale(handlers.feedbackList({ viewId: VIEW } as never));
    expect(selected).not.toHaveBeenCalled();
    for (const read of READS) expect(a[read]).not.toHaveBeenCalled();
    /* What the daemon is sent never holds it: its params are strict. */
    await handlers.viewsList({ pinned: true, expected: view() });
    await handlers.viewsGet({ viewId: VIEW, revision: 1, expected: view() });
    expect(a.uiViewsList).toHaveBeenCalledExactlyOnceWith({ pinned: true });
    expect(a.uiViewsGet).toHaveBeenCalledExactlyOnceWith({ viewId: VIEW, revision: 1 });
    await handlers.feedbackList({ viewId: VIEW, open: true, expected: view() });
    expect(a.uiFeedbackList).toHaveBeenCalledExactlyOnceWith({ viewId: VIEW, open: true });
    await handlers.dataQuery({ viewId: VIEW, revision: 2, bindings: ["week"], expected: view() });
    expect(a.uiDataQuery).toHaveBeenCalledExactlyOnceWith({ viewId: VIEW, revision: 2, bindings: ["week"] });
  });
});
