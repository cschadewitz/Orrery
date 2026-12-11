/**
 * Agent-designed views bound to the connection they were read under (#1970 review): the main
 * process's half. `ui.data.query` answers with the binding it ran under and is refused when the
 * connection moved while the daemon was asked, whether to another daemon or to a new grant on
 * the same one. A synthetic switch: two fake daemons, the connection moved under a read.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";
import type { UiDataQueryResult } from "@orrery/protocol";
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
