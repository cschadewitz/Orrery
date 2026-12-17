// @vitest-environment happy-dom
/**
 * A view's data (#1970): `ViewDataFeed`, which asks the daemon for a stored revision's
 * bindings, and `useViewData`, which gives it a component's lifetime.
 *
 * What is held: the app sends a view id, a revision and binding ids and nothing else; the
 * last good answer stays on screen when the daemon cannot be asked; a binding is asked again
 * when a notification its answer named arrives, at most once a second, and never while its
 * last ask is still out; nothing is asked off live; and a feed that is closed does nothing.
 *
 * And what it is bound to (#1970 review): the daemon, the app's grant on it and the exact
 * revision. A synthetic switch (two daemons, or two grants on one) hides what the last one read
 * in the render it happens in and drops its late answer; another revision that reuses a
 * binding's name never draws the old one's rows; a refusal of access holds nothing; only a
 * transient loss of the same daemon under the same grant keeps rows, as the last known.
 *
 * And the read itself is bound: it names the connection its view is drawn for, and an answer is
 * drawn only when it was read on that one. With the main process's own half behind the hook
 * (`main/ui-binding.ts`, two fake daemons) and the window's update delayed, a read started
 * after the main process moved reaches no daemon, and a valid answer from the next daemon is
 * never drawn under the last one's scope.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render } from "@testing-library/react";
import type { JSX } from "react";
import type { DaemonNotification, UiBindingResult, UiDataQueryParams, UiDataQueryResult } from "@orrery/protocol";
import { REFRESH_INTERVAL_MS, ViewDataFeed, useViewData, type ViewDataQuery } from "../src/agent-ui/use-view-data.js";
import { connectionScopeOf, readConnectionScope, useConnectionScope } from "../src/chrome/use-connection-scope.js";
import type { ViewData } from "../src/agent-ui/view-data.js";
import type { NotificationStream } from "../src/notifications.js";
import { NotificationProvider } from "../src/notifications-context.js";
import type { BridgeResult, ConnectionSnapshot, OrreryBridge, UiBound } from "../../src/bridge.js";
import { DaemonClientError } from "../../src/client/daemon-client.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { UI_BINDING_STALE, uiBindingHandlers, type UiClient } from "../../src/main/ui-binding.js";

const VIEW = "view_01JF2Q8ZK4M7N9P3R5T7V9XVW1";
const AS_OF = "2026-12-10T14:02:00.000Z";

const rows = (total: number, refreshOn: string[] = ["run.changed"]): UiBindingResult => ({
  state: "ok",
  rows: { fields: { status: { type: "status" } }, items: [], total, truncated: false },
  asOf: AS_OF,
  refreshOn,
});

const answer = (bindings: Record<string, unknown>, revision = 3): BridgeResult<UiDataQueryResult> => ({
  ok: true,
  result: { viewId: VIEW, revision, bindings: bindings as Record<string, UiBindingResult>, asOf: AS_OF },
});

const refusal = (code: string): BridgeResult<UiDataQueryResult> => ({ ok: false, error: { code, message: code } });

const DOWN: BridgeResult<UiDataQueryResult> = { ok: false, error: { code: "UNAVAILABLE", message: "down" } } as never;

/** The connection a feed made here reads for, where a test has no bridge to read one from. */
const HERE = "1#1";

/**
 * A query whose answers the test hands out, one call at a time. `params` is what the daemon is
 * sent and `expected` the connection the read named, which the main process checks and keeps
 * from the daemon. An answer is read on the connection the read named, as the main process
 * answers one it did not refuse, unless the test says another (`on`), or none (`null`).
 */
function scripted() {
  const calls: {
    params: UiDataQueryParams;
    expected: string;
    settle: (result: BridgeResult<UiDataQueryResult>, on?: string | null) => void;
    fail: () => void;
  }[] = [];
  const query: ViewDataQuery = ({ expected, ...params }) =>
    new Promise((resolve, reject) => {
      calls.push({
        params,
        expected,
        settle: (result, on = expected) =>
          resolve(
            (result.ok && on !== null
              ? { ok: true, result: { ...result.result, binding: on } }
              : result) as BridgeResult<UiBound<UiDataQueryResult>>,
          ),
        fail: () => reject(new Error("the bridge threw")),
      });
    });
  return { calls, query };
}

/** The total a binding's rows hold, or the state it is in when it holds none. */
const seen = (data: ViewData | undefined, id: string): number | string | undefined => {
  const binding = data?.[id];
  if (binding === undefined) return undefined;
  if (binding.state !== "ok") return binding.state;
  return binding.stale ? `last known ${binding.result.rows?.total}` : binding.result.rows?.total;
};

/** Let the promises a settled query resolved run. */
const settled = async (): Promise<void> => {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
};

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-12-10T14:02:00.000Z"));
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("ViewDataFeed", () => {
  function feed(bindings: string[] = ["active", "week"]) {
    const { calls, query } = scripted();
    const changes: ViewData[] = [];
    const made = new ViewDataFeed({
      viewId: VIEW,
      revision: 3,
      bindings,
      query,
      expected: HERE,
      onChange: (data) => changes.push(data),
    });
    return { calls, changes, feed: made, last: () => changes[changes.length - 1] };
  }

  it("asks once for every binding, naming the revision and nothing about what to read", async () => {
    const { calls, changes, feed: made, last } = feed();
    made.start();
    expect(changes).toEqual([{ active: { state: "loading" }, week: { state: "loading" } }]);
    expect(calls).toHaveLength(1);
    /* Every binding is the default, so none is named; and there is no query, filter or source to send. */
    expect(calls[0]!.params).toEqual({ viewId: VIEW, revision: 3 });
    calls[0]!.settle(answer({ active: rows(6), week: rows(52) }));
    await settled();
    expect(seen(last(), "active")).toBe(6);
    expect(seen(last(), "week")).toBe(52);
    expect(calls).toHaveLength(1);
    made.close();
  });

  it("hands each change a new object, so a component sees it as one", async () => {
    const { calls, changes, feed: made } = feed(["active"]);
    made.start();
    calls[0]!.settle(answer({ active: rows(1) }));
    await settled();
    expect(changes).toHaveLength(2);
    expect(changes[0]).not.toBe(changes[1]);
    made.close();
  });

  it("reads each binding's own state, and one the daemon did not answer as unavailable", async () => {
    const { calls, feed: made, last } = feed(["a", "b", "c", "d", "e", "constructor"]);
    made.start();
    calls[0]!.settle(
      answer({
        a: { state: "forbidden", permission: "runs.read" },
        b: { state: "not-found" },
        c: { state: "unavailable" },
        d: { state: "ok", rows: "all of them" },
        /* `e` is missing, and `constructor` is only on the prototype. */
      }),
    );
    await settled();
    expect(last()).toEqual({
      a: { state: "forbidden" },
      b: { state: "not-found" },
      c: { state: "unavailable" },
      d: { state: "unavailable" },
      e: { state: "unavailable" },
      constructor: { state: "unavailable" },
    });
    made.close();
  });

  it("says the first ask failed when it did, whether the daemon refused or the bridge threw", async () => {
    for (const how of ["refused", "threw"] as const) {
      const { calls, feed: made, last } = feed();
      made.start();
      if (how === "refused") calls[0]!.settle(DOWN);
      else calls[0]!.fail();
      await settled();
      expect(last()).toEqual({ active: { state: "failed" }, week: { state: "failed" } });
      made.close();
    }
  });

  it("asks again for the bindings whose answer named the notification, a second after their last ask", async () => {
    const { calls, feed: made, last } = feed();
    made.start();
    calls[0]!.settle(answer({ active: rows(6, ["run.changed"]), week: rows(52, ["run.changed", "plan.changed"]) }));
    await settled();

    made.notify("agent.changed");
    vi.advanceTimersByTime(5 * REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(1);

    vi.advanceTimersByTime(200);
    made.notify("plan.changed");
    /* More than a second since the first ask, so it goes out at once: on the next turn of the timer. */
    vi.advanceTimersByTime(0);
    expect(calls).toHaveLength(2);
    expect(calls[1]!.params).toEqual({ viewId: VIEW, revision: 3, bindings: ["week"] });
    calls[1]!.settle(answer({ week: rows(53, ["run.changed", "plan.changed"]) }));
    await settled();
    expect(seen(last(), "week")).toBe(53);
    expect(seen(last(), "active")).toBe(6);

    /* `week` was asked just now and `active` long ago: `active` goes at once, `week` waits out its second. */
    made.notify("run.changed");
    vi.advanceTimersByTime(0);
    expect(calls).toHaveLength(3);
    expect(calls[2]!.params.bindings).toEqual(["active"]);
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS - 1);
    expect(calls).toHaveLength(3);
    vi.advanceTimersByTime(1);
    expect(calls).toHaveLength(4);
    expect(calls[3]!.params.bindings).toEqual(["week"]);
    made.close();
  });

  it("asks a binding at most once a second however many notifications arrive", async () => {
    const { calls, feed: made } = feed(["active"]);
    made.start();
    calls[0]!.settle(answer({ active: rows(6) }));
    await settled();
    for (let tick = 0; tick < 40; tick++) {
      made.notify("run.changed");
      vi.advanceTimersByTime(50);
      /* Answer whatever is out, so the only thing holding an ask back is the clock. */
      for (const call of calls) call.settle(answer({ active: rows(6) }));
      await settled();
    }
    /* Two seconds of notifications every 50 ms: the first ask and at most two more. */
    expect(calls.length).toBeLessThanOrEqual(3);
    expect(calls.length).toBeGreaterThanOrEqual(2);
    made.close();
  });

  it("does not ask for a binding whose answer is still on its way, and asks once it lands", async () => {
    const { calls, feed: made, last } = feed(["active"]);
    made.start();
    vi.advanceTimersByTime(3 * REFRESH_INTERVAL_MS);
    /* Nothing has answered, so nothing has named a notification: there is nothing to ask again. */
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(1);
    calls[0]!.settle(answer({ active: rows(6) }));
    await settled();

    made.notify("run.changed");
    vi.advanceTimersByTime(0);
    expect(calls).toHaveLength(2);
    vi.advanceTimersByTime(3 * REFRESH_INTERVAL_MS);
    made.notify("run.changed");
    made.notify("run.changed");
    vi.advanceTimersByTime(3 * REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(2);
    calls[1]!.settle(answer({ active: rows(7) }));
    await settled();
    expect(seen(last(), "active")).toBe(7);
    /* The notifications that arrived meanwhile are one more ask, now. */
    vi.advanceTimersByTime(0);
    expect(calls).toHaveLength(3);
    made.close();
  });

  it("keeps the last good answer when a later ask fails, marked as the last known", async () => {
    const { calls, feed: made, last } = feed();
    made.start();
    calls[0]!.settle(answer({ active: rows(6), week: { state: "forbidden" } }));
    await settled();
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    expect(calls[1]!.params.bindings).toEqual(["active"]);
    calls[1]!.settle(DOWN);
    await settled();
    expect(seen(last(), "active")).toBe("last known 6");
    /* A refusal is an answer, not rows: it stays what the daemon said. */
    expect(seen(last(), "week")).toBe("forbidden");

    /* The next good answer replaces it, and is not marked. */
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    calls[2]!.settle(answer({ active: rows(5) }));
    await settled();
    expect(seen(last(), "active")).toBe(5);
    made.close();
  });

  it("asks nothing off live, marks what it holds as the last known, and asks once on the way back", async () => {
    const { calls, feed: made, last } = feed();
    made.start();
    calls[0]!.settle(answer({ active: rows(6), week: rows(52) }));
    await settled();
    made.notify("run.changed");
    made.setLive(false);
    expect(seen(last(), "active")).toBe("last known 6");
    expect(seen(last(), "week")).toBe("last known 52");
    made.notify("run.changed");
    vi.advanceTimersByTime(10 * REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(1);
    made.setLive(false);
    expect(calls).toHaveLength(1);

    made.setLive(true);
    vi.advanceTimersByTime(0);
    expect(calls).toHaveLength(2);
    expect(calls[1]!.params).toEqual({ viewId: VIEW, revision: 3 });
    made.setLive(true);
    vi.advanceTimersByTime(10 * REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(2);
    calls[1]!.settle(answer({ active: rows(7), week: rows(53) }));
    await settled();
    expect(seen(last(), "active")).toBe(7);
    made.close();
  });

  it("says a binding that never answered could not load once the connection goes", () => {
    const { feed: made, last } = feed(["active"]);
    made.start();
    made.setLive(false);
    expect(last()).toEqual({ active: { state: "failed" } });
    made.close();
  });

  it("does nothing once closed: no ask, no change, no timer", async () => {
    const { calls, changes, feed: made } = feed(["active"]);
    made.start();
    calls[0]!.settle(answer({ active: rows(6) }));
    await settled();
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(2);
    const before = changes.length;
    made.close();
    calls[1]!.settle(answer({ active: rows(9) }));
    await settled();
    made.notify("run.changed");
    made.setLive(false);
    made.setLive(true);
    vi.advanceTimersByTime(10 * REFRESH_INTERVAL_MS);
    expect(changes).toHaveLength(before);
    expect(calls).toHaveLength(2);
    expect(vi.getTimerCount()).toBe(0);
    /* Closed before it started: nothing is asked. */
    const never = feed(["active"]);
    never.feed.close();
    never.feed.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    expect(never.calls).toHaveLength(0);
  });

  it("lets go of what it held when the daemon refuses access, and keeps it through any other failure", async () => {
    const { calls, feed: made, last } = feed(["active", "week"]);
    made.start();
    calls[0]!.settle(answer({ active: rows(6), week: rows(52, ["plan.changed"]) }));
    await settled();
    /* A hiccup: the rows stay, as the last known. */
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    calls[1]!.settle(refusal("AGENT_TRANSPORT"));
    await settled();
    expect(seen(last(), "active")).toBe("last known 6");
    /* The daemon refuses this caller: nothing read before the refusal is kept on screen. */
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    calls[2]!.settle(refusal("AUTH_FORBIDDEN"));
    await settled();
    expect(last()!["active"]).toEqual({ state: "forbidden" });
    /* The binding that was not asked is untouched by another's refusal. */
    expect(seen(last(), "week")).toBe(52);
    /* The method is gone from this daemon: not available, and not the rows from before. */
    made.notify("plan.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    calls[3]!.settle(refusal("PROTOCOL_METHOD"));
    await settled();
    expect(last()!["week"]).toEqual({ state: "unavailable" });
    /* A refused binding named no notification: only a recovery read asks for it again. */
    made.notify("run.changed");
    vi.advanceTimersByTime(10 * REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(4);
    made.close();
  });

  it("draws nothing from an answer about another view or another revision", async () => {
    const { calls, feed: made, last } = feed(["active"]);
    made.start();
    calls[0]!.settle(answer({ active: rows(6) }, 2));
    await settled();
    expect(last()).toEqual({ active: { state: "unavailable" } });
    made.setLive(false);
    made.setLive(true);
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    calls[1]!.settle({
      ok: true,
      result: { viewId: "view_01JF2Q8ZK4M7N9P3R5T7V9XVW2", revision: 3, bindings: { active: rows(6) }, asOf: AS_OF },
    });
    await settled();
    expect(last()).toEqual({ active: { state: "unavailable" } });
    made.close();
  });

  it("drops an answer that lands after the connection moved, and asks nothing more", async () => {
    const { calls, query } = scripted();
    const changes: ViewData[] = [];
    let here = true;
    const made = new ViewDataFeed({
      viewId: VIEW,
      revision: 3,
      bindings: ["active"],
      query,
      expected: HERE,
      onChange: (data) => changes.push(data),
      current: () => here,
    });
    made.start();
    calls[0]!.settle(answer({ active: rows(6) }));
    await settled();
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(2);
    const before = changes.length;
    /* Another daemon, or another grant, while the ask is out. */
    here = false;
    calls[1]!.settle(answer({ active: rows(9) }));
    await settled();
    expect(changes).toHaveLength(before);
    /* Even if the bridge came back to it: a feed that saw the move is done. */
    here = true;
    made.notify("run.changed");
    made.setLive(false);
    made.setLive(true);
    vi.advanceTimersByTime(10 * REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(2);
    expect(changes).toHaveLength(before);
    expect(vi.getTimerCount()).toBe(0);

    /* Moved before the first ask left: nothing is sent under a connection that is gone. */
    const late = scripted();
    const never = new ViewDataFeed({
      viewId: VIEW,
      revision: 3,
      bindings: ["active"],
      query: late.query,
      expected: HERE,
      onChange: () => {},
      current: () => false,
    });
    never.start();
    vi.advanceTimersByTime(10 * REFRESH_INTERVAL_MS);
    expect(late.calls).toHaveLength(0);
  });

  it("names the connection it reads for in every read, and never as something for the daemon", async () => {
    const { calls, feed: made } = feed();
    made.start();
    expect(calls[0]!.expected).toBe(HERE);
    expect(calls[0]!.params).not.toHaveProperty("expected");
    calls[0]!.settle(answer({ active: rows(6), week: rows(52, ["plan.changed"]) }));
    await settled();
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    expect(calls[1]!.params).toEqual({ viewId: VIEW, revision: 3, bindings: ["active"] });
    expect(calls[1]!.expected).toBe(HERE);
    made.close();
  });

  it("does not draw an answer read on another connection than the one it named, or on none", async () => {
    const { calls, feed: made, last } = feed(["active"]);
    made.start();
    /* The first answer was read by a main process that had already moved on: nothing of it is shown. */
    calls[0]!.settle(answer({ active: rows(9) }), "2#2");
    await settled();
    expect(last()).toEqual({ active: { state: "failed" } });
    /* It named nothing to refresh on either: only the way back to live asks again. */
    made.notify("run.changed");
    made.setLive(false);
    made.setLive(true);
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(2);
    calls[1]!.settle(answer({ active: rows(6) }));
    await settled();
    expect(seen(last(), "active")).toBe(6);
    /* A refresh answered on another connection keeps this one's rows, as the last known. */
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(3);
    calls[2]!.settle(answer({ active: rows(9) }), "2#2");
    await settled();
    expect(seen(last(), "active")).toBe("last known 6");
    /* And so does an answer that does not say where it was read. */
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(4);
    calls[3]!.settle(answer({ active: rows(9) }), null);
    await settled();
    expect(seen(last(), "active")).toBe("last known 6");
    made.close();
  });

  it("asks for nothing when a view has no bindings", () => {
    const { calls, changes, feed: made } = feed([]);
    made.start();
    made.notify("run.changed");
    vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(0);
    expect(changes).toEqual([{}]);
    made.close();
  });
});

describe("useViewData", () => {
  /** A notification stream the test speaks through. */
  function stream() {
    const listeners = new Set<(notification: DaemonNotification) => void>();
    const made: NotificationStream = {
      on: () => () => {},
      onAny: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      get listeners() {
        return listeners.size;
      },
    };
    const say = (method: string): void => {
      for (const listener of listeners) listener({ method, params: {} } as DaemonNotification);
    };
    return { stream: made, say, count: () => listeners.size };
  }

  let shown: ViewData = {};
  /** Every render's answer, with the revision it was rendered for: what a person could have seen. */
  let renders: { revision: number; scope: string; data: ViewData }[] = [];

  function Probe(props: {
    bindings: string[];
    query: ViewDataQuery | undefined;
    live?: boolean;
    revision?: number;
    scope?: string;
  }): JSX.Element {
    const revision = props.revision ?? 3;
    const scope = props.scope ?? "1#1";
    shown = useViewData({
      viewId: VIEW,
      revision,
      bindings: props.bindings,
      query: props.query,
      live: props.live ?? true,
      scope,
    });
    renders.push({ revision, scope, data: shown });
    return <input aria-label="elsewhere" />;
  }

  beforeEach(() => {
    shown = {};
    renders = [];
  });

  it("answers a view's bindings, asks again on a notification, and stops when the view goes away", async () => {
    const { calls, query } = scripted();
    const push = stream();
    const drawn = render(
      <NotificationProvider value={push.stream}>
        <Probe bindings={["active", "week"]} query={query} />
      </NotificationProvider>,
    );
    expect(shown).toEqual({ active: { state: "loading" }, week: { state: "loading" } });
    expect(calls).toHaveLength(1);
    expect(push.count()).toBe(1);
    await act(async () => {
      calls[0]!.settle(answer({ active: rows(6), week: rows(52, ["plan.changed"]) }));
      await settled();
    });
    expect(seen(shown, "active")).toBe(6);

    await act(async () => {
      push.say("run.changed");
      vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
      await settled();
    });
    expect(calls).toHaveLength(2);
    expect(calls[1]!.params.bindings).toEqual(["active"]);

    drawn.unmount();
    expect(push.count()).toBe(0);
    push.say("run.changed");
    vi.advanceTimersByTime(10 * REFRESH_INTERVAL_MS);
    expect(calls).toHaveLength(2);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("does not start again for the same bindings in another order, and does for another revision", async () => {
    const { calls, query } = scripted();
    const push = stream();
    const tree = (bindings: string[], revision = 3): JSX.Element => (
      <NotificationProvider value={push.stream}>
        <Probe bindings={bindings} query={query} revision={revision} />
      </NotificationProvider>
    );
    const drawn = render(tree(["active", "week"]));
    expect(calls).toHaveLength(1);
    drawn.rerender(tree(["week", "active"]));
    drawn.rerender(tree(["week", "active"]));
    expect(calls).toHaveLength(1);
    drawn.rerender(tree(["week", "active"], 4));
    expect(calls).toHaveLength(2);
    expect(calls[1]!.params).toEqual({ viewId: VIEW, revision: 4 });
    expect(push.count()).toBe(1);
    /* The answer to the revision that is gone changes nothing. */
    await act(async () => {
      calls[0]!.settle(answer({ active: rows(6), week: rows(52) }));
      await settled();
    });
    expect(shown).toEqual({ active: { state: "loading" }, week: { state: "loading" } });
    drawn.unmount();
  });

  it("marks what it holds as the last known when the connection goes, and asks once when it is back", async () => {
    const { calls, query } = scripted();
    const push = stream();
    const tree = (live: boolean): JSX.Element => (
      <NotificationProvider value={push.stream}>
        <Probe bindings={["active"]} query={query} live={live} />
      </NotificationProvider>
    );
    const drawn = render(tree(true));
    await act(async () => {
      calls[0]!.settle(answer({ active: rows(6) }));
      await settled();
    });
    drawn.rerender(tree(false));
    expect(seen(shown, "active")).toBe("last known 6");
    await act(async () => {
      push.say("run.changed");
      vi.advanceTimersByTime(10 * REFRESH_INTERVAL_MS);
      await settled();
    });
    expect(calls).toHaveLength(1);
    drawn.rerender(tree(true));
    await act(async () => {
      vi.advanceTimersByTime(0);
      await settled();
    });
    expect(calls).toHaveLength(2);
    drawn.unmount();
  });

  it("starts off live without asking, and says the view could not load", () => {
    const { calls, query } = scripted();
    const push = stream();
    render(
      <NotificationProvider value={push.stream}>
        <Probe bindings={["active"]} query={query} live={false} />
      </NotificationProvider>,
    );
    /* The first ask left before the connection was known to be down; nothing follows it. */
    expect(calls.length).toBeLessThanOrEqual(1);
    expect(shown).toEqual({ active: { state: "failed" } });
    vi.advanceTimersByTime(10 * REFRESH_INTERVAL_MS);
    expect(calls.length).toBeLessThanOrEqual(1);
  });

  it("says every binding is unavailable when this daemon has no such method, and asks nothing", () => {
    const push = stream();
    const drawn = render(
      <NotificationProvider value={push.stream}>
        <Probe bindings={["active", "week"]} query={undefined} />
      </NotificationProvider>,
    );
    expect(shown).toEqual({ active: { state: "unavailable" }, week: { state: "unavailable" } });
    expect(push.count()).toBe(0);
    drawn.rerender(
      <NotificationProvider value={push.stream}>
        <Probe bindings={[]} query={undefined} />
      </NotificationProvider>,
    );
    expect(shown).toEqual({});
    drawn.unmount();
  });

  it("moves no focus when an answer arrives", async () => {
    const { calls, query } = scripted();
    const push = stream();
    const drawn = render(
      <NotificationProvider value={push.stream}>
        <Probe bindings={["active"]} query={query} />
      </NotificationProvider>,
    );
    const elsewhere = drawn.getByLabelText("elsewhere");
    elsewhere.focus();
    await act(async () => {
      calls[0]!.settle(answer({ active: rows(6) }));
      await settled();
    });
    expect(seen(shown, "active")).toBe(6);
    expect(document.activeElement).toBe(elsewhere);
    drawn.unmount();
  });

  it("never draws one revision's rows under another that reuses the binding's name", async () => {
    const { calls, query } = scripted();
    const push = stream();
    const tree = (revision: number): JSX.Element => (
      <NotificationProvider value={push.stream}>
        <Probe bindings={["active"]} query={query} revision={revision} />
      </NotificationProvider>
    );
    const drawn = render(tree(3));
    await act(async () => {
      calls[0]!.settle(answer({ active: rows(6) }));
      await settled();
    });
    expect(seen(shown, "active")).toBe(6);
    /* A refresh of revision 3 is out when the person is shown revision 4. */
    await act(async () => {
      push.say("run.changed");
      vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
      await settled();
    });
    expect(calls).toHaveLength(2);

    drawn.rerender(tree(4));
    /* Not one render for revision 4 held revision 3's rows, the first included. */
    const under4 = renders.filter((made) => made.revision === 4);
    expect(under4.length).toBeGreaterThan(0);
    for (const made of under4) expect(made.data).toEqual({ active: { state: "loading" } });
    expect(calls).toHaveLength(3);
    expect(calls[2]!.params).toEqual({ viewId: VIEW, revision: 4 });

    /* Revision 3's late answer lands nowhere. */
    await act(async () => {
      calls[1]!.settle(answer({ active: rows(7) }));
      await settled();
    });
    expect(shown).toEqual({ active: { state: "loading" } });
    /* Nor does an answer to revision 4's own ask that is about revision 3. */
    await act(async () => {
      calls[2]!.settle(answer({ active: rows(8) }, 3));
      await settled();
    });
    expect(shown).toEqual({ active: { state: "unavailable" } });
    for (const made of renders.filter((one) => one.revision === 4)) expect(seen(made.data, "active")).not.toBe(6);
    drawn.unmount();
  });

  it("hides what one scope read in the render the scope moves, and reads again under the next", async () => {
    const { calls, query } = scripted();
    const push = stream();
    const tree = (scope: string): JSX.Element => (
      <NotificationProvider value={push.stream}>
        <Probe bindings={["active"]} query={query} scope={scope} />
      </NotificationProvider>
    );
    const drawn = render(tree("1#1"));
    await act(async () => {
      calls[0]!.settle(answer({ active: rows(6) }));
      await settled();
    });
    expect(calls[0]!.expected).toBe("1#1");
    drawn.rerender(tree("1#2"));
    for (const made of renders.filter((one) => one.scope === "1#2")) {
      expect(made.data).toEqual({ active: { state: "loading" } });
    }
    expect(calls).toHaveLength(2);
    /* Each read names the scope it was started under. */
    expect(calls[1]!.expected).toBe("1#2");
    await act(async () => {
      calls[1]!.settle(answer({ active: rows(9) }));
      await settled();
    });
    expect(seen(shown, "active")).toBe(9);
    drawn.unmount();
  });
});

/**
 * A synthetic switch, through the bridge as the app reads it: `useConnectionScope` for the scope
 * React has, `readConnectionScope` for where the bridge is right now.
 */
describe("a view's data across a switch of daemon or grant", () => {
  /** The two things the scope is made of, as the preload reports them, moved by the test. */
  function connectionBridge() {
    let target = { epoch: 1 } as DaemonTargetSnapshot;
    let snapshot = { state: "live", since: AS_OF, authority: 1 } as ConnectionSnapshot;
    const targets = new Set<(target: DaemonTargetSnapshot) => void>();
    const snapshots = new Set<(snapshot: ConnectionSnapshot) => void>();
    const bridge = {
      connection: {
        read: () => snapshot,
        subscribe: (listener: (snapshot: ConnectionSnapshot) => void) => {
          snapshots.add(listener);
          return () => snapshots.delete(listener);
        },
      },
      daemonConnection: {
        read: () => target,
        subscribe: (listener: (target: DaemonTargetSnapshot) => void) => {
          targets.add(listener);
          return () => targets.delete(listener);
        },
      },
    } as unknown as OrreryBridge;
    const had = Object.getOwnPropertyDescriptor(window, "orrery");
    Object.defineProperty(window, "orrery", { configurable: true, writable: true, value: bridge });
    return {
      restore: () => {
        if (had) Object.defineProperty(window, "orrery", had);
        else delete (window as { orrery?: unknown }).orrery;
      },
      /** Move the bridge. `told: false` is the moment before the window hears of it. */
      move(
        next: { epoch?: number; authority?: number | undefined; identity?: DaemonTargetSnapshot["identity"] },
        told = true,
      ) {
        if (next.epoch !== undefined) target = { ...target, epoch: next.epoch };
        if (next.identity !== undefined) target = { ...target, identity: next.identity };
        if ("authority" in next) {
          const { authority: _was, ...rest } = snapshot;
          snapshot = next.authority === undefined ? rest : { ...rest, authority: next.authority };
        }
        if (told) this.tell();
      },
      tell() {
        for (const listener of [...targets]) listener(target);
        for (const listener of [...snapshots]) listener(snapshot);
      },
      listeners: () => targets.size + snapshots.size,
    };
  }

  let wired: ReturnType<typeof connectionBridge>;
  let shown: ViewData = {};
  let renders: { scope: string; data: ViewData }[] = [];

  function Bound(props: { query: ViewDataQuery; live?: boolean }): JSX.Element {
    const scope = useConnectionScope();
    shown = useViewData({
      viewId: VIEW,
      revision: 3,
      bindings: ["active"],
      query: props.query,
      live: props.live ?? true,
      scope,
      readScope: readConnectionScope,
    });
    renders.push({ scope, data: shown });
    return <input aria-label="elsewhere" />;
  }

  const quiet: NotificationStream = { on: () => () => {}, onAny: () => () => {}, listeners: 0 };
  const tree = (query: ViewDataQuery, live = true): JSX.Element => (
    <NotificationProvider value={quiet}>
      <Bound query={query} live={live} />
    </NotificationProvider>
  );

  beforeEach(() => {
    wired = connectionBridge();
    shown = {};
    renders = [];
  });
  afterEach(() => wired.restore());

  /** Daemon A answered 6, and a recovery read (the link dropped and came back) is out. */
  async function onDaemonA() {
    const made = scripted();
    const drawn = render(tree(made.query));
    await act(async () => {
      made.calls[0]!.settle(answer({ active: rows(6) }));
      await settled();
    });
    expect(seen(shown, "active")).toBe(6);
    drawn.rerender(tree(made.query, false));
    drawn.rerender(tree(made.query, true));
    await act(async () => {
      vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
      await settled();
    });
    expect(made.calls).toHaveLength(2);
    return { ...made, drawn };
  }

  it.each([
    ["another daemon", { epoch: 2, authority: 2 }, connectionScopeOf(2, 2)],
    ["a new grant on the same daemon", { authority: 2 }, connectionScopeOf(1, 2)],
    ["the grant refused on the same daemon", { authority: undefined }, connectionScopeOf(1, undefined)],
    [
      "the daemon saying who it is, or that it is another",
      { identity: { workspaceId: "ws-b", instanceId: "in-b" } },
      connectionScopeOf(1, 1, { workspaceId: "ws-b", instanceId: "in-b" }),
    ],
  ] as const)("clears what was read at once on %s, and ignores the late reply", async (_name, next, scope) => {
    const { calls, drawn } = await onDaemonA();
    const before = renders.length;
    act(() => wired.move(next));
    /* Every render since the move is under the new scope, and none of them holds the old rows. */
    const since = renders.slice(before);
    expect(since.length).toBeGreaterThan(0);
    for (const made of since) {
      expect(made.scope).toBe(scope);
      expect(made.data).toEqual({ active: { state: "loading" } });
    }
    /* It is read again, under where the app is now. */
    expect(calls).toHaveLength(3);
    /* The old connection's refresh answers late: it lands nowhere. */
    await act(async () => {
      calls[1]!.settle(answer({ active: rows(7) }));
      await settled();
    });
    expect(shown).toEqual({ active: { state: "loading" } });
    await act(async () => {
      calls[2]!.settle(answer({ active: rows(9) }));
      await settled();
    });
    expect(seen(shown, "active")).toBe(9);
    for (const made of renders.slice(before)) expect(seen(made.data, "active")).not.toBe(7);
    drawn.unmount();
    expect(wired.listeners()).toBe(0);
  });

  it("drops a reply that lands after the bridge moved and before the window has heard", async () => {
    const { calls, drawn } = await onDaemonA();
    /* The main process is on another grant; this window's React has not rendered that yet. */
    wired.move({ authority: 2 }, false);
    await act(async () => {
      calls[1]!.settle(answer({ active: rows(7) }));
      await settled();
    });
    /* Still what it held while the recovery read was out; the reply changed nothing. */
    expect(seen(shown, "active")).toBe("last known 6");
    act(() => wired.tell());
    expect(shown).toEqual({ active: { state: "loading" } });
    for (const made of renders) expect(seen(made.data, "active")).not.toBe(7);
    drawn.unmount();
  });

  it("does not draw a valid answer from the next daemon under the last one's scope", async () => {
    const { calls, drawn } = await onDaemonA();
    expect(calls[1]!.expected).toBe(connectionScopeOf(1, 1));
    /* Nothing this window can read has moved: its bridge and its React agree on daemon A. But
       the main process had switched before it started the read, and answers from daemon B. */
    await act(async () => {
      calls[1]!.settle(answer({ active: rows(9) }), connectionScopeOf(2, 2));
      await settled();
    });
    expect(readConnectionScope()).toBe(connectionScopeOf(1, 1));
    expect(seen(shown, "active")).toBe("last known 6");
    /* The switch is heard: daemon A's rows go in that render, and B is read under B's scope. */
    act(() => wired.move({ epoch: 2, authority: 2 }));
    expect(shown).toEqual({ active: { state: "loading" } });
    expect(calls).toHaveLength(3);
    expect(calls[2]!.expected).toBe(connectionScopeOf(2, 2));
    await act(async () => {
      calls[2]!.settle(answer({ active: rows(9) }));
      await settled();
    });
    expect(seen(shown, "active")).toBe(9);
    for (const made of renders.filter((one) => one.scope === connectionScopeOf(1, 1))) {
      expect(seen(made.data, "active")).not.toBe(9);
    }
    drawn.unmount();
  });

  /**
   * The main process's own half behind the hook: the real `uiBindingHandlers`, two fake daemons,
   * and main's connection, which the test moves ahead of what this window's bridge reports. The
   * snapshot a window reads is the last one published, so main can be on the next daemon or
   * grant while everything the window can read still says the last.
   */
  function mainProcess() {
    const from =
      (total: number) =>
      (_params: UiDataQueryParams): Promise<UiDataQueryResult> =>
        Promise.resolve({ viewId: VIEW, revision: 3, bindings: { active: rows(total) }, asOf: AS_OF });
    const daemons = { a: vi.fn(from(6)), b: vi.fn(from(9)) };
    const main: {
      epoch: number;
      authority: number | undefined;
      identity?: DaemonTargetSnapshot["identity"];
      daemon: keyof typeof daemons;
    } = { epoch: 1, authority: 1, daemon: "a" };
    /** `client()`: counted, so a refusal can be shown to come before a daemon is selected. */
    const selected = vi.fn(() => ({ uiDataQuery: daemons[main.daemon] }) as unknown as UiClient);
    const handlers = uiBindingHandlers({
      connection: () => ({
        epoch: main.epoch,
        authority: main.authority,
        ...(main.identity ? { identity: main.identity } : {}),
      }),
      client: selected,
    });
    const refused: string[] = [];
    /* `handle` in `main/index.ts`: a refusal is an answer, never a rejection. */
    const query: ViewDataQuery = async (params) => {
      try {
        return { ok: true, result: await handlers.dataQuery(params) };
      } catch (e) {
        if (!(e instanceof DaemonClientError)) throw e;
        refused.push(e.error.code);
        return { ok: false, error: e.error };
      }
    };
    return { daemons, main, selected, query, refused };
  }

  it.each([
    ["another daemon", { epoch: 2, authority: 2, daemon: "b" }, { epoch: 2, authority: 2 }],
    ["a new grant on the same daemon", { authority: 2 }, { authority: 2 }],
    [
      "another daemon at the same address",
      { identity: { workspaceId: "ws-b", instanceId: "in-b" }, daemon: "b" },
      { identity: { workspaceId: "ws-b", instanceId: "in-b" } },
    ],
  ] as const)(
    "main is on %s and this window has not heard: a read started in between reaches no daemon",
    async (_name, moved, heard) => {
      const main = mainProcess();
      const listeners = new Set<(notification: DaemonNotification) => void>();
      const speaking: NotificationStream = {
        on: () => () => {},
        onAny: (listener) => {
          listeners.add(listener);
          return () => listeners.delete(listener);
        },
        listeners: 0,
      };
      const drawn = render(
        <NotificationProvider value={speaking}>
          <Bound query={main.query} />
        </NotificationProvider>,
      );
      await act(settled);
      expect(seen(shown, "active")).toBe(6);
      const before = connectionScopeOf(1, 1);
      expect(renders.at(-1)!.scope).toBe(before);
      main.selected.mockClear();
      main.daemons.a.mockClear();

      /* Main moves. The window's update is still on its way, and so is the published snapshot:
         React and the bridge both still say the last connection. */
      Object.assign(main.main, moved);
      expect(readConnectionScope()).toBe(before);
      /* A refresh starts in that interval. It names the connection the view is drawn for. */
      await act(async () => {
        for (const listener of listeners) listener({ method: "run.changed", params: {} } as DaemonNotification);
        vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
        await settled();
      });
      /* Refused before a daemon was selected: neither the old daemon nor the new one was asked. */
      expect(main.refused).toEqual([UI_BINDING_STALE]);
      expect(main.selected).not.toHaveBeenCalled();
      expect(main.daemons.a).not.toHaveBeenCalled();
      expect(main.daemons.b).not.toHaveBeenCalled();
      /* What the view holds is the last connection's, said as the last known; nothing of the next. */
      expect(seen(shown, "active")).toBe("last known 6");

      /* The update arrives: the last connection's rows go in that render, and it is read again. */
      const told = renders.length;
      act(() => wired.move(heard));
      for (const made of renders.slice(told)) {
        expect(made.scope).not.toBe(before);
        expect(made.data).toEqual({ active: { state: "loading" } });
      }
      await act(settled);
      expect(main.selected).toHaveBeenCalledTimes(1);
      const total = main.main.daemon === "b" ? 9 : 6;
      expect(seen(shown, "active")).toBe(total);
      /* Nothing drawn for the last connection ever held what the next one answers. */
      if (total === 9) {
        for (const made of renders.filter((one) => one.scope === before)) {
          expect(seen(made.data, "active")).not.toBe(9);
        }
        expect(main.daemons.a).not.toHaveBeenCalled();
      }
      drawn.unmount();
    },
  );

  it("keeps the rows as the last known through a transient loss of the same daemon and grant", async () => {
    const made = scripted();
    const drawn = render(tree(made.query));
    await act(async () => {
      made.calls[0]!.settle(answer({ active: rows(6) }));
      await settled();
    });
    /* The link dropped and came back: same target, same grant, a new subscription. */
    drawn.rerender(tree(made.query, false));
    act(() => wired.tell());
    expect(seen(shown, "active")).toBe("last known 6");
    drawn.rerender(tree(made.query, true));
    await act(async () => {
      vi.advanceTimersByTime(REFRESH_INTERVAL_MS);
      await settled();
    });
    expect(made.calls).toHaveLength(2);
    /* The recovery read fails: still the last known, never blank. */
    await act(async () => {
      made.calls[1]!.settle(DOWN);
      await settled();
    });
    expect(seen(shown, "active")).toBe("last known 6");
    drawn.unmount();
  });

  it("reads the scope with no daemon target on the bridge, as an older preload has none", () => {
    delete (window.orrery as { daemonConnection?: unknown }).daemonConnection;
    expect(readConnectionScope()).toBe(connectionScopeOf(0, 1));
    const made = scripted();
    const drawn = render(tree(made.query));
    expect(renders.at(-1)!.scope).toBe(connectionScopeOf(0, 1));
    drawn.unmount();
  });
});
