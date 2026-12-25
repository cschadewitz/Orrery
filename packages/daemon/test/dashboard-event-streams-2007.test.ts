/**
 * #2007: what an event stream is, over a scripted hub source and a clock the test moves. The
 * wire format, the heartbeat, the per-session limit, that a stream names only the collections a
 * session's rpc allowlist reads, and that it ends with its session, its credential or its grants.
 * The route in front of it is in dashboard-events-2007.test.ts.
 */
import { describe, expect, it } from "vitest";
import type { OrreryEvent } from "@orrery/core";
import {
  DASHBOARD_COLLECTIONS,
  DASHBOARD_EVENT_STREAMS_PER_SESSION,
  DASHBOARD_EVENTS_HEARTBEAT_MS,
  DASHBOARD_EVENTS_PATH,
  DASHBOARD_METHODS as CONTRACT_METHODS,
  parseDashboardInvalidated,
  type DashboardInvalidatedParams,
  type LiveDecisionTarget,
} from "@orrery/protocol";
import { PRESETS, type Permission, type Principal } from "../src/auth/index.js";
import {
  DashboardEventStreams,
  EVENT_STREAM_BUFFER_BYTES,
  EVENT_STREAM_HEARTBEAT,
  EVENT_STREAM_OPEN,
  type EventSink,
} from "../src/dashboard/events.js";
import { DASHBOARD_WATCH_LIMITS, DashboardInvalidations, type WatchClock } from "../src/dashboard/invalidations.js";
import {
  collectionsReadBy,
  DASHBOARD_COLLECTION_READS,
  DASHBOARD_METHODS,
  DASHBOARD_SESSION_COLLECTIONS,
} from "../src/dashboard/methods.js";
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
  id: "ds_AAAAAAAAAAAAAAAA",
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
const stepStarted = (runId: string): OrreryEvent =>
  ({
    type: "step.started",
    runId,
    seq: ++seq,
    at: "2026-12-01T00:00:00.000Z",
    payload: { stepRunId: `${runId}-step` },
  }) as unknown as OrreryEvent;

function setup(options: { revalidateMs?: number } = {}) {
  const clock = new Clock();
  const listeners = new Set<(event: OrreryEvent) => void>();
  const agents = new Set<(change: unknown) => void>();
  const live = new Set<(target: LiveDecisionTarget) => void>();
  /** The runs each principal's own reads show. Absent: every run. */
  const visible = new Map<string, Set<string>>();
  let checks = 0;
  const watches = new DashboardInvalidations({
    source: {
      subscribe: (listener) => {
        listeners.add(listener);
        return () => void listeners.delete(listener);
      },
    },
    agents: {
      onChange: (listener) => {
        agents.add(listener);
        return () => void agents.delete(listener);
      },
    },
    liveInputs: {
      onInvalidated: (listener) => {
        live.add(listener);
        return () => void live.delete(listener);
      },
    },
    authorizer: {
      allowsNotification: async (principal, method, params) => {
        checks += 1;
        if (method === "agent.changed") return principal.permissions.has("agents.read");
        if (!principal.permissions.has("runs.read")) return false;
        return visible.get(principal.id)?.has(String(params.runId)) ?? true;
      },
    },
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
  /** Settle until the hub has put everything it took to every watcher. */
  const quiesce = async () => {
    for (;;) {
      const asked = checks;
      await settle();
      if (checks === asked) return;
    }
  };
  const emit = async (...events: OrreryEvent[]) => {
    for (const one of events) for (const listener of [...listeners]) listener(one);
    await quiesce();
  };
  const agentChanged = async () => {
    for (const listener of [...agents]) listener({ agent: { id: "synthetic-agent" } });
    await quiesce();
  };
  const askLapsed = async (runId: string) => {
    for (const listener of [...live]) listener({ runId, requestId: `${runId}-ask` } as unknown as LiveDecisionTarget);
    await quiesce();
  };
  /** A bearer connection's `dashboard.watch` on the same hub: every collection, held by run. */
  const bearer = (principal: Principal) => {
    const frames: DashboardInvalidatedParams[] = [];
    const ended: string[] = [];
    const opened = watches.watch(
      {
        credentialId: principal.credentialId!,
        current: () => principal,
        send: (params) => void frames.push(params),
        ended: (reason) => void ended.push(reason),
      },
      principal,
    );
    if (!opened.ok) throw new Error(`no watch: ${opened.limit}`);
    return { frames, ended, watch: opened.watch };
  };
  return { clock, watches, streams, open, emit, agentChanged, askLapsed, bearer, visible, checks: () => checks };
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
    await h.emit(runStarted("run-a"));
    // One write per event, each the contract's params on one `data:` line.
    expect(viewer.written.slice(1)).toEqual([
      `event: dashboard.invalidated\ndata: {"collection":"runs","runId":"run-a","seq":${seq},"reason":"changed"}\n\n`,
      `event: dashboard.invalidated\ndata: {"collection":"attention","runId":"run-a","seq":${seq},"reason":"changed"}\n\n`,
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

/**
 * A synthetic daemon, one credential, two ways in. The browser session's rpc allowlist reads
 * `dashboard.session`, `dashboard.overview`, `dashboard.runs`, `dashboard.run`,
 * `dashboard.attention`, `dashboard.agents` (#2009), `dashboard.fleet` (#2013) and `dashboard.files`
 * (#2547, which no collection of its own announces), so its stream names `session`,
 * `overview`, `runs`, `attention`, `agents` and, on a hub, `fleet`. The bearer connection
 * beside it reaches every read and is told of every collection.
 */
describe("a stream names only what its session can reread", () => {
  it("derives the collections from the rpc allowlist, and from nothing else", () => {
    expect([...DASHBOARD_METHODS].sort()).toEqual([
      "dashboard.agents",
      "dashboard.attention",
      "dashboard.files",
      "dashboard.fleet",
      "dashboard.overview",
      "dashboard.run",
      "dashboard.runs",
      "dashboard.session",
    ]);
    // `fleet` with `dashboard.fleet` (#2013); only a hub announces it (dashboard-browser-fleet-2013).
    expect(DASHBOARD_SESSION_COLLECTIONS).toEqual(["session", "overview", "runs", "attention", "agents", "fleet"]);
    expect(DASHBOARD_SESSION_COLLECTIONS).toEqual(collectionsReadBy(DASHBOARD_METHODS));
    expect(Object.isFrozen(DASHBOARD_SESSION_COLLECTIONS)).toBe(true);
    expect(Object.isFrozen(DASHBOARD_COLLECTION_READS)).toBe(true);
    // Each collection is opened by its own read and by no other, and by nothing off the list.
    expect(collectionsReadBy([])).toEqual([]);
    expect(collectionsReadBy(["runs.list", "subscribe", "dashboard.watch", "dashboard.run"])).toEqual([]);
    expect(collectionsReadBy(["dashboard.runs"])).toEqual(["runs"]);
    expect(collectionsReadBy(["dashboard.overview", "dashboard.attention"])).toEqual(["overview", "attention"]);
    expect(collectionsReadBy(["dashboard.session", "dashboard.overview"])).toEqual(["session", "overview"]);
    // The table is the contract's: every collection, each read by a contract method.
    expect(Object.keys(DASHBOARD_COLLECTION_READS).sort()).toEqual([...DASHBOARD_COLLECTIONS].sort());
    for (const method of Object.values(DASHBOARD_COLLECTION_READS)) expect(CONTRACT_METHODS).toContain(method);
    expect(collectionsReadBy(["dashboard.fleet"])).toEqual(["fleet"]);
    expect(collectionsReadBy(["dashboard.files"])).toEqual([]);
  });

  it("invalidates runs, attention and agents, newly read, as the socket does, beside the overview", async () => {
    const h = setup({ revalidateMs: 3_600_000 });
    const principal = who("owner", PRESETS.owner.permissions);
    const page = h.open(principal);
    const socket = h.bearer(principal);
    await h.emit(runStarted("synthetic-run-a"), stepStarted("synthetic-run-a"));
    await h.agentChanged();
    await h.askLapsed("synthetic-run-b");
    await h.clock.advance(DASHBOARD_EVENTS_HEARTBEAT_MS - 1);
    const heard = events(page.written);
    // Every collection the page can now reread, and only those.
    expect(new Set(heard.map((event) => event.collection))).toEqual(
      new Set(["overview", "runs", "attention", "agents"]),
    );
    for (const event of heard) expect(DASHBOARD_SESSION_COLLECTIONS).toContain(event.collection);
    // A run is named with its position, so the run screen rereads only when it is behind.
    expect(
      heard.some(
        (event) => event.collection === "runs" && event.runId === "synthetic-run-a" && event.seq !== undefined,
      ),
    ).toBe(true);
    expect(heard.some((event) => event.collection === "attention" && event.runId === "synthetic-run-b")).toBe(true);
    // The same changes, to the same principal, as the socket was told them.
    const key = (event: DashboardInvalidatedParams) => JSON.stringify(event);
    expect(new Set(heard.map(key))).toEqual(new Set(socket.frames.map(key)));
    expect(page.written.join("")).not.toContain("fleet");
    expect(page.state.ended).toBe(0);
  });

  it("holds changes by run now that it reads runs: a burst past the limit ends it with overflow, as a socket", async () => {
    const h = setup({ revalidateMs: 3_600_000 });
    const principal = who("owner", PRESETS.owner.permissions);
    const page = h.open(principal);
    const socket = h.bearer(principal);
    const runs = Array.from({ length: 1000 }, (_, index) => `synthetic-run-${index}`);
    expect(runs.length).toBeGreaterThan(DASHBOARD_WATCH_LIMITS.maxPendingRuns);
    await h.emit(...runs.map((runId) => runStarted(runId)));
    await h.clock.advance(5000);
    expect(socket.ended).toEqual(["overflow"]);
    // The page is told to reread everything and the response ends: it reconnects and rereads.
    expect(events(page.written).at(-1)).toEqual({ collection: "session", reason: "overflow" });
    expect(page.state.ended).toBe(1);
    expect(h.streams.size).toBe(0);
    // A fresh stream on the same session hears the next change as ever.
    const again = h.open(principal, page.session);
    await h.emit(runStarted("synthetic-run-next"));
    expect(events(again.written).map((event) => event.collection)).toContain("runs");
  });

  it("says nothing at all of runs its session cannot see, and names its own", async () => {
    const h = setup({ revalidateMs: 3_600_000 });
    h.visible.set("alice", new Set(["synthetic-run-alice"]));
    const alice = h.open(who("alice", ["runs.read"]));
    // Another tenant's runs, far past what a watch holds: nothing of them, not even the overview.
    await h.emit(...Array.from({ length: 1000 }, (_, index) => runStarted(`synthetic-run-other-${index}`)));
    await h.agentChanged();
    await h.clock.advance(5000);
    expect(alice.written).toEqual([EVENT_STREAM_OPEN]);
    expect(alice.state.ended).toBe(0);
    // Her own run: the overview and the run, by its id; no agents, which she cannot read.
    await h.emit(runStarted("synthetic-run-alice"));
    await h.clock.advance(5000);
    const heard = events(alice.written);
    expect(heard.some((event) => event.collection === "overview")).toBe(true);
    expect(heard.some((event) => event.collection === "runs" && event.runId === "synthetic-run-alice")).toBe(true);
    expect(heard.some((event) => event.collection === "agents")).toBe(false);
    expect(alice.written.join("")).not.toContain("synthetic-run-other");
    expect(alice.written.join("")).not.toContain("synthetic-agent");
  });

  it("keeps the session frames: they end the stream and name nothing else", async () => {
    const h = setup({ revalidateMs: 5000 });
    const moved = h.open(who("viewer"));
    moved.state.principal = who("viewer", ["runs.read"]);
    await h.clock.advance(5000);
    expect(events(moved.written)).toEqual([{ collection: "session", reason: "grant-changed" }]);
    expect(moved.state.ended).toBe(1);
    expect(DASHBOARD_SESSION_COLLECTIONS).toContain("session");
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
