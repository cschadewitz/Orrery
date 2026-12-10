// @vitest-environment happy-dom
/**
 * A view's data (#1970): `ViewDataFeed`, which asks the daemon for a stored revision's
 * bindings, and `useViewData`, which gives it a component's lifetime.
 *
 * What is held: the app sends a view id, a revision and binding ids and nothing else; the
 * last good answer stays on screen when the daemon cannot be asked; a binding is asked again
 * when a notification its answer named arrives, at most once a second, and never while its
 * last ask is still out; nothing is asked off live; and a feed that is closed does nothing.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render } from "@testing-library/react";
import type { JSX } from "react";
import type { DaemonNotification, UiBindingResult, UiDataQueryParams, UiDataQueryResult } from "@orrery/protocol";
import { REFRESH_INTERVAL_MS, ViewDataFeed, useViewData, type ViewDataQuery } from "../src/agent-ui/use-view-data.js";
import type { ViewData } from "../src/agent-ui/view-data.js";
import type { NotificationStream } from "../src/notifications.js";
import { NotificationProvider } from "../src/notifications-context.js";
import type { BridgeResult } from "../../src/bridge.js";

const VIEW = "view_01JF2Q8ZK4M7N9P3R5T7V9XVW1";
const AS_OF = "2026-12-10T14:02:00.000Z";

const rows = (total: number, refreshOn: string[] = ["run.changed"]): UiBindingResult => ({
  state: "ok",
  rows: { fields: { status: { type: "status" } }, items: [], total, truncated: false },
  asOf: AS_OF,
  refreshOn,
});

const answer = (bindings: Record<string, unknown>): BridgeResult<UiDataQueryResult> => ({
  ok: true,
  result: { viewId: VIEW, revision: 3, bindings: bindings as Record<string, UiBindingResult>, asOf: AS_OF },
});

const DOWN: BridgeResult<UiDataQueryResult> = { ok: false, error: { code: "UNAVAILABLE", message: "down" } } as never;

/** A query whose answers the test hands out, one call at a time. */
function scripted() {
  const calls: {
    params: UiDataQueryParams;
    settle: (result: BridgeResult<UiDataQueryResult>) => void;
    fail: () => void;
  }[] = [];
  const query: ViewDataQuery = (params) =>
    new Promise((resolve, reject) => {
      calls.push({ params, settle: resolve, fail: () => reject(new Error("the bridge threw")) });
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

  function Probe(props: {
    bindings: string[];
    query: ViewDataQuery | undefined;
    live?: boolean;
    revision?: number;
  }): JSX.Element {
    shown = useViewData({
      viewId: VIEW,
      revision: props.revision ?? 3,
      bindings: props.bindings,
      query: props.query,
      live: props.live ?? true,
    });
    return <input aria-label="elsewhere" />;
  }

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
});
