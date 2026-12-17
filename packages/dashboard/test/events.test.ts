/**
 * #2007: the page's side of the event stream. The stream replays nothing, so the page recovers
 * from a dropped one by rereading: every time the stream opens, and whenever it cannot read what
 * arrived. Time is a fake clock; the daemon is a `fetch` the test answers by hand.
 */
import { afterEach, describe, expect, it } from "vitest";
import {
  DASHBOARD_EVENTS_HEARTBEAT_MS,
  DASHBOARD_EVENTS_PATH,
  type DashboardInvalidatedParams,
} from "@orrery/protocol";
import { EVENTS_RETRY_MS, EVENTS_SILENCE_MS, followDashboardEvents } from "../src/events.js";

/** Timers that run only when the test moves the clock. */
function fakeClock() {
  let now = 0;
  let next = 1;
  const timers = new Map<number, { at: number; run: () => void }>();
  return {
    setTimeout(run: () => void, ms: number): unknown {
      timers.set(next, { at: now + ms, run });
      return next++;
    },
    clearTimeout(timer: unknown): void {
      timers.delete(timer as number);
    },
    get pending() {
      return timers.size;
    },
    advance(ms: number) {
      const until = now + ms;
      for (;;) {
        const due = [...timers].filter(([, t]) => t.at <= until).sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) break;
        timers.delete(due[0]);
        now = due[1].at;
        due[1].run();
      }
      now = until;
    },
  };
}

/** Lets the follower's promises run. */
async function settle() {
  for (let i = 0; i < 20; i++) await new Promise<void>((done) => setImmediate(done));
}

interface Stream {
  send(text: string): void;
  drop(): void;
  finish(): void;
  readonly aborted: boolean;
}

/** A daemon the test answers: each request waits in `requests` until it is given an answer. */
function fakeDaemon() {
  const requests: { input: string; init: RequestInit; answer(response: Response): void; fail(): void }[] = [];
  const fetcher = (input: string, init: RequestInit) =>
    new Promise<Response>((answer, fail) => {
      requests.push({ input, init, answer, fail: () => fail(new TypeError("network")) });
    });
  /** Answers the latest request with an open event stream. */
  const stream = (): Stream => {
    const request = requests.at(-1)!;
    let controller!: ReadableStreamDefaultController<Uint8Array>;
    const body = new ReadableStream<Uint8Array>({ start: (c) => void (controller = c) });
    const encoder = new TextEncoder();
    request.answer(
      new Response(body, { status: 200, headers: { "content-type": "text/event-stream; charset=utf-8" } }),
    );
    return {
      send: (text) => controller.enqueue(encoder.encode(text)),
      drop: () => controller.error(new TypeError("dropped")),
      finish: () => controller.close(),
      get aborted() {
        return request.init.signal?.aborted ?? false;
      },
    };
  };
  const status = (code: number) => requests.at(-1)!.answer(new Response("{}", { status: code }));
  return { requests, fetcher, stream, status };
}

const event = (params: DashboardInvalidatedParams) =>
  `event: dashboard.invalidated\ndata: ${JSON.stringify(params)}\n\n`;

function follow() {
  const clock = fakeClock();
  const daemon = fakeDaemon();
  const seen: (string | DashboardInvalidatedParams)[] = [];
  const follower = followDashboardEvents({
    onReread: () => seen.push("reread"),
    onInvalidated: (params) => seen.push(params),
    onEnd: (reason) => seen.push(`end:${reason}`),
    fetcher: daemon.fetcher,
    clock,
  });
  stops.push(() => follower.stop());
  return { clock, daemon, seen, follower };
}

const stops: (() => void)[] = [];
afterEach(() => {
  for (const stop of stops.splice(0)) stop();
});

describe("the page's event stream follower", () => {
  it("asks the way the daemon's guard wants: same origin, the dashboard header, nothing in the URL", async () => {
    const { daemon } = follow();
    await settle();
    expect(daemon.requests).toHaveLength(1);
    const { input, init } = daemon.requests[0]!;
    expect(input).toBe(DASHBOARD_EVENTS_PATH);
    expect(init).toMatchObject({
      method: "GET",
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
      referrerPolicy: "no-referrer",
      headers: { "x-orrery-dashboard": "1", accept: "text/event-stream" },
    });
    expect(init.body).toBeUndefined();
  });

  it("rereads when the stream opens, then hands on each invalidation and nothing for a heartbeat", async () => {
    const { daemon, seen } = follow();
    await settle();
    const stream = daemon.stream();
    await settle();
    expect(seen).toEqual(["reread"]);
    stream.send(": open\n\n: hb\n\n");
    await settle();
    expect(seen).toEqual(["reread"]);
    stream.send(event({ collection: "runs", runId: "run-1", seq: 7, reason: "changed" }));
    stream.send(event({ collection: "overview", reason: "changed" }));
    await settle();
    expect(seen).toEqual([
      "reread",
      { collection: "runs", runId: "run-1", seq: 7, reason: "changed" },
      { collection: "overview", reason: "changed" },
    ]);
  });

  it("reads an event that arrives in pieces once, when it is whole", async () => {
    const { daemon, seen } = follow();
    await settle();
    const stream = daemon.stream();
    const text = event({ collection: "attention", runId: "run-2", seq: 3, reason: "changed" });
    stream.send(text.slice(0, 20));
    await settle();
    expect(seen).toEqual(["reread"]);
    stream.send(text.slice(20));
    await settle();
    expect(seen).toEqual(["reread", { collection: "attention", runId: "run-2", seq: 3, reason: "changed" }]);
  });

  it("recovers from a dropped stream by rereading once it is open again", async () => {
    const { clock, daemon, seen } = follow();
    await settle();
    const first = daemon.stream();
    await settle();
    first.send(event({ collection: "runs", runId: "run-1", seq: 1, reason: "changed" }));
    await settle();
    first.drop();
    await settle();
    // Nothing is reread while there is no stream, and the stream is not asked for early.
    expect(seen).toHaveLength(2);
    expect(daemon.requests).toHaveLength(1);
    clock.advance(EVENTS_RETRY_MS.first - 1);
    await settle();
    expect(daemon.requests).toHaveLength(1);
    clock.advance(1);
    await settle();
    expect(daemon.requests).toHaveLength(2);
    // Whatever changed in between is found by reading: the daemon replays nothing.
    daemon.stream();
    await settle();
    expect(seen).toEqual(["reread", { collection: "runs", runId: "run-1", seq: 1, reason: "changed" }, "reread"]);
  });

  it("opens the stream again after the daemon ends it, as it does after a session frame", async () => {
    const { clock, daemon, seen } = follow();
    await settle();
    const stream = daemon.stream();
    await settle();
    stream.send(event({ collection: "session", reason: "grant-changed" }));
    stream.finish();
    await settle();
    expect(seen).toEqual(["reread", { collection: "session", reason: "grant-changed" }]);
    clock.advance(EVENTS_RETRY_MS.first);
    await settle();
    daemon.stream();
    await settle();
    expect(seen.at(-1)).toBe("reread");
    expect(daemon.requests).toHaveLength(2);
  });

  it("takes two and a half heartbeats of silence as a drop, and a heartbeat as life", async () => {
    const { clock, daemon, seen } = follow();
    await settle();
    const stream = daemon.stream();
    await settle();
    expect(EVENTS_SILENCE_MS).toBe(DASHBOARD_EVENTS_HEARTBEAT_MS * 2.5);
    for (let beat = 0; beat < 4; beat++) {
      clock.advance(DASHBOARD_EVENTS_HEARTBEAT_MS);
      stream.send(": hb\n\n");
      await settle();
    }
    expect(stream.aborted).toBe(false);
    expect(daemon.requests).toHaveLength(1);
    clock.advance(EVENTS_SILENCE_MS);
    await settle();
    expect(stream.aborted).toBe(true);
    clock.advance(EVENTS_RETRY_MS.first);
    await settle();
    expect(daemon.requests).toHaveLength(2);
    daemon.stream();
    await settle();
    expect(seen).toEqual(["reread", "reread"]);
  });

  it("gives up on a request the daemon never answers and asks again", async () => {
    const { clock, daemon, seen } = follow();
    await settle();
    clock.advance(EVENTS_SILENCE_MS);
    await settle();
    expect(daemon.requests[0]!.init.signal?.aborted).toBe(true);
    // A real fetch rejects when its signal aborts.
    daemon.requests[0]!.fail();
    await settle();
    clock.advance(EVENTS_RETRY_MS.first);
    await settle();
    expect(daemon.requests).toHaveLength(2);
    expect(seen).toEqual([]);
  });

  it("rereads on anything it cannot read, and shows none of it", async () => {
    const { daemon, seen } = follow();
    await settle();
    const stream = daemon.stream();
    await settle();
    stream.send('event: dashboard.something\ndata: {"title":"canary"}\n\n');
    stream.send("event: dashboard.invalidated\ndata: not json\n\n");
    stream.send('event: dashboard.invalidated\ndata: {"collection":"runs","reason":"changed","title":"canary"}\n\n');
    await settle();
    // The third is readable: the field the contract does not name is dropped, not handed on.
    expect(seen).toEqual(["reread", "reread", "reread", { collection: "runs", reason: "changed" }]);
    expect(JSON.stringify(seen)).not.toContain("canary");
  });

  it("waits twice as long after each failure, up to the most, and starts over once a stream opens", async () => {
    const { clock, daemon } = follow();
    await settle();
    let wait: number = EVENTS_RETRY_MS.first;
    for (let attempt = 1; attempt <= 7; attempt++) {
      daemon.requests.at(-1)!.fail();
      await settle();
      clock.advance(wait - 1);
      await settle();
      expect(daemon.requests, `before wait ${attempt}`).toHaveLength(attempt);
      clock.advance(1);
      await settle();
      expect(daemon.requests, `after wait ${attempt}`).toHaveLength(attempt + 1);
      wait = Math.min(wait * 2, EVENTS_RETRY_MS.most);
    }
    expect(wait).toBe(EVENTS_RETRY_MS.most);
    const stream = daemon.stream();
    await settle();
    stream.drop();
    await settle();
    clock.advance(EVENTS_RETRY_MS.first);
    await settle();
    expect(daemon.requests).toHaveLength(9);
  });

  it("tries again later when the session already holds its streams (429) or the answer is not a stream", async () => {
    const { clock, daemon, seen } = follow();
    await settle();
    daemon.status(429);
    await settle();
    clock.advance(EVENTS_RETRY_MS.first);
    await settle();
    expect(daemon.requests).toHaveLength(2);
    daemon.requests.at(-1)!.answer(new Response("<html>", { status: 200, headers: { "content-type": "text/html" } }));
    await settle();
    clock.advance(EVENTS_RETRY_MS.first * 2);
    await settle();
    expect(daemon.requests).toHaveLength(3);
    expect(seen).toEqual([]);
  });

  it.each([
    [401, "end:signed-out"],
    [403, "end:unavailable"],
    [404, "end:unavailable"],
  ])("ends for good on %i", async (code, ended) => {
    const { clock, daemon, seen } = follow();
    await settle();
    daemon.status(code);
    await settle();
    expect(seen).toEqual([ended]);
    expect(clock.pending).toBe(0);
    clock.advance(EVENTS_RETRY_MS.most * 4);
    await settle();
    expect(daemon.requests).toHaveLength(1);
  });

  it("stop() closes the stream, leaves no timer, and hands on nothing more", async () => {
    const { clock, daemon, seen, follower } = follow();
    await settle();
    const stream = daemon.stream();
    await settle();
    follower.stop();
    expect(stream.aborted).toBe(true);
    await settle();
    expect(clock.pending).toBe(0);
    clock.advance(EVENTS_RETRY_MS.most * 4);
    await settle();
    expect(daemon.requests).toHaveLength(1);
    expect(seen).toEqual(["reread"]);
  });

  it("stop() while waiting to ask again asks no more", async () => {
    const { clock, daemon, follower } = follow();
    await settle();
    daemon.requests[0]!.fail();
    await settle();
    expect(clock.pending).toBe(1);
    follower.stop();
    expect(clock.pending).toBe(0);
    clock.advance(EVENTS_RETRY_MS.most);
    await settle();
    expect(daemon.requests).toHaveLength(1);
  });
});
