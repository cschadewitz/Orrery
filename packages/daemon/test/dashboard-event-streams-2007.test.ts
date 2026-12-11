/**
 * #2007: what an event stream is, over a scripted hub source and a clock the test moves. The
 * wire format, the heartbeat, the per-session limit, and that a stream ends with its session, its
 * credential or its grants. The route in front of it is in dashboard-events-2007.test.ts.
 */
import { describe, expect, it } from "vitest";
import type { OrreryEvent } from "@orrery/core";
import {
  DASHBOARD_EVENT_STREAMS_PER_SESSION,
  DASHBOARD_EVENTS_HEARTBEAT_MS,
  DASHBOARD_EVENTS_PATH,
  parseDashboardInvalidated,
} from "@orrery/protocol";
import { PRESETS, type Permission, type Principal } from "../src/auth/index.js";
import {
  DashboardEventStreams,
  EVENT_STREAM_BUFFER_BYTES,
  EVENT_STREAM_HEARTBEAT,
  EVENT_STREAM_OPEN,
  type EventSink,
} from "../src/dashboard/events.js";
import { DashboardInvalidations, type WatchClock } from "../src/dashboard/invalidations.js";
import type { DashboardSession } from "../src/dashboard/sessions.js";

class Clock implements WatchClock {
  private t = 0;
  private next = 0;
  readonly timers = new Map<number, { at: number; run: () => void }>();
  now = (): number => this.t;
  setTimeout = (run: () => void, ms: number): unknown => {
    const id = ++this.next;
    this.timers.set(id, { at: this.t + Math.max(0, ms), run });
    return id;
  };
  clearTimeout = (timer: unknown): void => void this.timers.delete(timer as number);
  async advance(ms: number): Promise<void> {
    const until = this.t + ms;
    for (;;) {
      const due = [...this.timers].filter(([, timer]) => timer.at <= until).sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) break;
      this.timers.delete(due[0]);
      this.t = Math.max(this.t, due[1].at);
      due[1].run();
      await settle();
    }
    this.t = until;
    await settle();
  }
}
async function settle(): Promise<void> {
  for (let index = 0; index < 50; index += 1) await new Promise<void>((resolve) => setImmediate(resolve));
}

const who = (id: string, permissions: readonly Permission[] = PRESETS.viewer.permissions): Principal => ({
  id,
  kind: "credential",
  credentialId: `cred-${id}`,
  permissions: new Set(permissions),
  scope: PRESETS.viewer.scope,
});
const sessionOf = (principal: Principal): DashboardSession => ({
  principal: principal.id,
  credentialId: principal.credentialId!,
  listener: "main",
  createdAt: 0,
  lastUsedAt: 0,
  expiresAt: Number.MAX_SAFE_INTEGER,
});

let seq = 0;
const runStarted = (runId: string): OrreryEvent =>
  ({ type: "run.started", runId, seq: ++seq, at: "2026-12-01T00:00:00.000Z", payload: {} }) as unknown as OrreryEvent;

function setup(options: { revalidateMs?: number } = {}) {
  const clock = new Clock();
  const listeners = new Set<(event: OrreryEvent) => void>();
  const watches = new DashboardInvalidations({
    source: {
      subscribe: (listener) => {
        listeners.add(listener);
        return () => void listeners.delete(listener);
      },
    },
    authorizer: { allowsNotification: async (principal) => principal.permissions.has("runs.read") },
    clock,
  });
  const streams = new DashboardEventStreams({ watches, clock, revalidateMs: options.revalidateMs ?? 5000 });
  const open = (principal: Principal, session: DashboardSession = sessionOf(principal), gone = false) => {
    const state = { principal: principal as Principal | undefined, began: 0, ended: 0, unsent: 0, reads: 0 };
    const written: string[] = [];
    const sink: EventSink = {
      begin: () => void (state.began += 1),
      write: (chunk) => {
        if (gone) throw new Error("write after end");
        written.push(chunk);
      },
      end: () => void (state.ended += 1),
      get writableLength() {
        return state.unsent;
      },
    };
    const started = streams.start({
      session,
      principal,
      current: () => {
        state.reads += 1;
        return state.principal;
      },
      sink,
    });
    return { state, written, started, session, stream: (started as { stream?: { close(): void } }).stream! };
  };
  const emit = async (...events: OrreryEvent[]) => {
    for (const one of events) for (const listener of [...listeners]) listener(one);
    await settle();
  };
  return { clock, watches, streams, open, emit };
}

/** The `data:` of every event in what a stream wrote, decoded as the page decodes it. */
function events(written: string[]) {
  return written
    .filter((chunk) => chunk.startsWith("event:"))
    .map((chunk) => {
      expect(chunk).toMatch(/^event: dashboard\.invalidated\ndata: [^\n]+\n\n$/);
      const decoded = parseDashboardInvalidated(JSON.parse(chunk.split("\ndata: ")[1]!));
      if (!decoded.ok) throw new Error(decoded.reason);
      return decoded.value;
    });
}

describe("the event stream's wire", () => {
  it("is a route under the dashboard's api, with a 15 second heartbeat and 4 streams a session", () => {
    expect(DASHBOARD_EVENTS_PATH).toBe("/dashboard/api/events");
    expect(DASHBOARD_EVENTS_HEARTBEAT_MS).toBe(15_000);
    expect(DASHBOARD_EVENT_STREAMS_PER_SESSION).toBe(4);
  });

  it("begins the response, then writes one comment so the page sees the stream open", () => {
    const h = setup();
    const viewer = h.open(who("viewer"));
    expect(viewer.started.ok).toBe(true);
    expect(viewer.state.began).toBe(1);
    expect(viewer.written).toEqual([EVENT_STREAM_OPEN]);
    expect(EVENT_STREAM_OPEN.startsWith(":")).toBe(true);
  });

  it("writes an invalidation as one server-sent event holding the contract's params and nothing else", async () => {
    const h = setup();
    const viewer = h.open(who("viewer"));
    const changed = runStarted("run-a");
    await h.emit(changed);
    expect(viewer.written.slice(1)).toEqual([
      `event: dashboard.invalidated\ndata: {"collection":"runs","runId":"run-a","seq":${changed.seq},"reason":"changed"}\n\n`,
      `event: dashboard.invalidated\ndata: {"collection":"attention","runId":"run-a","seq":${changed.seq},"reason":"changed"}\n\n`,
      `event: dashboard.invalidated\ndata: {"collection":"overview","reason":"changed"}\n\n`,
    ]);
    expect(events(viewer.written)).toHaveLength(3);
  });

  it("sends a heartbeat every 15 seconds: a comment that names nothing", async () => {
    const h = setup({ revalidateMs: 3_600_000 });
    const viewer = h.open(who("viewer"));
    await h.clock.advance(14_999);
    expect(viewer.written).toEqual([EVENT_STREAM_OPEN]);
    await h.clock.advance(1);
    expect(viewer.written).toEqual([EVENT_STREAM_OPEN, EVENT_STREAM_HEARTBEAT]);
    await h.clock.advance(60_000);
    expect(viewer.written.filter((chunk) => chunk === EVENT_STREAM_HEARTBEAT)).toHaveLength(5);
    // A heartbeat is no invalidation: nothing is reread for it.
    expect(EVENT_STREAM_HEARTBEAT).toBe(": hb\n\n");
    expect(events(viewer.written)).toEqual([]);
  });

  it("starts empty: a stream opened after a change is not told of it", async () => {
    const h = setup();
    const first = h.open(who("viewer"));
    await h.emit(runStarted("run-a"));
    const late = h.open(who("viewer"));
    await h.clock.advance(5000);
    expect(events(first.written).length).toBeGreaterThan(0);
    expect(events(late.written)).toEqual([]);
  });
});

describe("how a stream ends", () => {
  it("ends the response within the revalidation interval once the session or its credential is gone", async () => {
    const h = setup({ revalidateMs: 5000 });
    const viewer = h.open(who("viewer"));
    await h.clock.advance(4000);
    viewer.state.principal = undefined;
    expect(viewer.state.ended).toBe(0);
    await h.clock.advance(1000);
    expect(viewer.state.ended).toBe(1);
    // It said nothing on the way out, and nothing after.
    expect(viewer.written).toEqual([EVENT_STREAM_OPEN]);
    expect([h.streams.size, h.watches.size, h.clock.timers.size]).toEqual([0, 0, 0]);
    await h.emit(runStarted("run-a"));
    await h.clock.advance(60_000);
    expect(viewer.written).toEqual([EVENT_STREAM_OPEN]);
    expect(viewer.state.ended).toBe(1);
  });

  it("ends before a frame when the credential went since the last look", async () => {
    const h = setup({ revalidateMs: 3_600_000 });
    const viewer = h.open(who("viewer"));
    viewer.state.principal = undefined;
    await h.emit(runStarted("run-a"));
    expect(viewer.written).toEqual([EVENT_STREAM_OPEN]);
    expect(viewer.state.ended).toBe(1);
  });

  it("sends one session invalidation and ends when the grants changed, on the interval or at a frame", async () => {
    const h = setup({ revalidateMs: 5000 });
    const idle = h.open(who("viewer"));
    idle.state.principal = who("viewer", ["runs.read"]);
    await h.clock.advance(5000);
    expect(events(idle.written)).toEqual([{ collection: "session", reason: "grant-changed" }]);
    expect(idle.state.ended).toBe(1);

    const busy = h.open(who("other"));
    busy.state.principal = who("other", ["agents.read"]);
    await h.emit(runStarted("run-a"));
    expect(events(busy.written)).toEqual([{ collection: "session", reason: "grant-changed" }]);
    expect(busy.state.ended).toBe(1);
  });

  it("writes no more for a reader that has stopped reading", async () => {
    const h = setup({ revalidateMs: 3_600_000 });
    const stalled = h.open(who("viewer"));
    stalled.state.unsent = EVENT_STREAM_BUFFER_BYTES + 1;
    await h.emit(runStarted("run-a"));
    // One last frame, then the response is ended.
    expect(events(stalled.written)).toEqual([{ collection: "session", reason: "overflow" }]);
    expect(stalled.state.ended).toBe(1);

    const quiet = h.open(who("other"));
    quiet.state.unsent = EVENT_STREAM_BUFFER_BYTES + 1;
    await h.clock.advance(DASHBOARD_EVENTS_HEARTBEAT_MS);
    expect(quiet.written).toEqual([EVENT_STREAM_OPEN]);
    expect(quiet.state.ended).toBe(1);
  });

  it("stops without ending the response when the browser goes away, and frees its timers", async () => {
    const h = setup();
    const viewer = h.open(who("viewer"));
    viewer.stream.close();
    viewer.stream.close();
    expect(viewer.state.ended).toBe(0);
    expect([h.streams.size, h.watches.size, h.clock.timers.size]).toEqual([0, 0, 0]);
    await h.emit(runStarted("run-a"));
    await h.clock.advance(60_000);
    expect(viewer.written).toEqual([EVENT_STREAM_OPEN]);
  });

  it("starts no timer for a connection that was gone before its first byte", async () => {
    const h = setup();
    const principal = who("viewer");
    const viewer = h.open(principal, sessionOf(principal), true);
    expect(viewer.started.ok).toBe(true);
    expect(viewer.written).toEqual([]);
    expect([h.streams.size, h.streams.count(viewer.session), h.watches.size, h.clock.timers.size]).toEqual([
      0, 0, 0, 0,
    ]);
    await h.clock.advance(60_000);
    expect(viewer.state.reads).toBe(0);
  });

  it("does not read the session while nothing is due", async () => {
    const h = setup({ revalidateMs: 5000 });
    const viewer = h.open(who("viewer"));
    await h.clock.advance(4999);
    expect(viewer.state.reads).toBe(0);
    await h.clock.advance(1);
    expect(viewer.state.reads).toBe(1);
  });
});

describe("how many streams", () => {
  it("refuses a fifth stream on one session before anything is written, and takes it once one closes", () => {
    const h = setup();
    const principal = who("viewer");
    const session = sessionOf(principal);
    const held = Array.from({ length: DASHBOARD_EVENT_STREAMS_PER_SESSION }, () => h.open(principal, session));
    expect(held.every((stream) => stream.started.ok)).toBe(true);
    expect(h.streams.count(session)).toBe(4);
    const fifth = h.open(principal, session);
    expect(fifth.started).toEqual({ ok: false, limit: "session" });
    expect([fifth.state.began, fifth.written.length, fifth.state.reads]).toEqual([0, 0, 0]);
    // Another session of the same credential has its own four.
    expect(h.open(principal, sessionOf(principal)).started.ok).toBe(true);
    held[0]!.stream.close();
    expect(h.streams.count(session)).toBe(3);
    expect(h.open(principal, session).started.ok).toBe(true);
  });

  it("is refused by the credential's and the daemon's own limits too, with nothing written", () => {
    const h = setup();
    const principal = who("viewer");
    // 16 watches a credential: four sessions of four streams.
    for (let index = 0; index < 4; index += 1) {
      const session = sessionOf(principal);
      for (let stream = 0; stream < 4; stream += 1) expect(h.open(principal, session).started.ok).toBe(true);
    }
    const refused = h.open(principal, sessionOf(principal));
    expect(refused.started).toEqual({ ok: false, limit: "credential" });
    expect([refused.state.began, refused.written.length]).toEqual([0, 0]);
    expect(h.streams.size).toBe(16);
  });
});
