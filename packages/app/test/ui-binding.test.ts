/**
 * Agent-designed views bound to the connection they were read under (#1970 review): the main
 * process's half. `ui.data.query` answers with the binding it ran under and is refused when the
 * connection moved while the daemon was asked, whether to another daemon or to a new grant on
 * the same one. A synthetic switch: two fake daemons, the connection moved under a read.
 *
 * And the read names the connection its view is drawn for (`expected`): when the main process
 * has moved and the window has not heard yet, a read that still names the old connection is
 * refused before a client is selected, so neither daemon is asked.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";
import type { UiDataQueryResult } from "@orrery/protocol";
import { DaemonClientError } from "../src/client/daemon-client.js";
import { UI_BINDING_STALE, uiBindingHandlers } from "../src/main/ui-binding.js";
import { uiConnectionBinding } from "../src/ui-connection-binding.js";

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

function fakeDaemon(name: string) {
  return { uiDataQuery: vi.fn(() => Promise.resolve(answer(name))) };
}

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
    a.uiDataQuery.mockClear();
    /* Main moves; the window's update is still on its way, so a read started now names A. */
    move(now, b);
    await refusedAsStale(handlers.dataQuery({ viewId: VIEW, revision: 2, expected: onA.binding }));
    expect(selected).not.toHaveBeenCalled();
    expect(a.uiDataQuery).not.toHaveBeenCalled();
    expect(b.uiDataQuery).not.toHaveBeenCalled();
    /* Once the view is told, a read naming where main is now is answered under it. */
    const next = await handlers.dataQuery({ viewId: VIEW, revision: 2, expected: view() });
    expect(next.binding).toBe(handlers.current());
    expect(next.binding).not.toBe(onA.binding);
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
    }
    await refusedAsStale(handlers.dataQuery({ viewId: VIEW, revision: 2 } as never));
    await refusedAsStale(handlers.dataQuery(undefined as never));
    expect(selected).not.toHaveBeenCalled();
    expect(a.uiDataQuery).not.toHaveBeenCalled();
    await handlers.dataQuery({ viewId: VIEW, revision: 2, bindings: ["week"], expected: view() });
    expect(a.uiDataQuery).toHaveBeenCalledExactlyOnceWith({ viewId: VIEW, revision: 2, bindings: ["week"] });
  });
});
